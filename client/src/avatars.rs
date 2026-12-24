//! History avatars. Only address normalization belongs on the render thread.
//! Local overrides and opt-in downloads are stored separately by email digest.

use image::{ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Cursor, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::NamedTempFile;

/// Square thumbnail size in pixels, also requested from each provider.
const EDGE: u32 = 128;
/// Maximum encoded bytes accepted from local files and network responses.
const LOCAL_LIMIT: usize = 8 * 1024 * 1024;
const REMOTE_LIMIT: usize = 1024 * 1024;
/// Revalidate cached downloads after one week, keeping the old image on failure.
const REFRESH: Duration = Duration::from_secs(7 * 86400);

/// A validated, normalized author email. Only its digest is used for file names.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Author(String);

/// Local pictures take precedence across repositories until explicitly removed.
pub struct Picture {
    pub png: Vec<u8>,
    pub local: bool,
}

impl Author {
    /// Trim and lowercase an address. Missing or malformed identities keep initials.
    pub fn new(email: &str) -> Option<Self> {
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

    /// Read a local override or, only when enabled, the cached or remote picture.
    /// A miss returns None so the UI retains the author's initials.
    pub fn load(&self, online: bool, refresh: bool) -> Option<Picture> {
        self.resolve(online, refresh, |url| {
            crate::updater::fetch_avatar(url, REMOTE_LIMIT)
        })
    }

    fn resolve(
        &self,
        online: bool,
        refresh: bool,
        fetch: impl FnOnce(&str) -> Option<Vec<u8>>,
    ) -> Option<Picture> {
        match fs::read(&self.local) {
            Ok(png) => return Some(Picture { png, local: true }),
            Err(err) if online && err.kind() == ErrorKind::NotFound => {}
            Err(_) => return None,
        }
        let cached = fs::read(&self.cache)
            .ok()
            .map(|png| Picture { png, local: false });
        if !refresh
            && cached.is_some()
            && fs::metadata(&self.cache)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < REFRESH))
        {
            return cached;
        }
        let Some(png) = fetch(self.url.as_deref()?).and_then(|bytes| thumbnail(&bytes).ok()) else {
            return cached;
        };
        // Keep a valid in-memory result even if the cache is read-only.
        let _ = save(&self.cache, &png);
        Some(Picture { png, local: false })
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
        if bytes.len() > LOCAL_LIMIT || image::guess_format(&bytes).ok() != Some(ImageFormat::Png) {
            return Err(ErrorKind::InvalidData.into());
        }
        let png = thumbnail(&bytes)?;
        save(&self.local, &png)?;
        Ok(Picture { png, local: true })
    }

    /// Forget this author's override. The originally selected file is never modified.
    pub fn remove_local(&self) -> io::Result<()> {
        match fs::remove_file(&self.local) {
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

/// Decode only the first frame. Crop before resizing so a very wide source
/// cannot force a huge intermediate allocation. The PNG contains no metadata.
fn thumbnail(bytes: &[u8]) -> io::Result<Vec<u8>> {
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
    square
        .thumbnail_exact(EDGE, EDGE)
        .into_rgba8()
        .write_to(&mut png, ImageFormat::Png)
        .map_err(|_| ErrorKind::InvalidData)?;
    Ok(png.into_inner())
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
        let portrait = image::load_from_memory(&first.png).unwrap();
        assert_eq!((portrait.width(), portrait.height()), (EDGE, EDGE));
        assert_eq!(files.resolve(true, false, blocked).unwrap().png, first.png);
        assert!(files.resolve(false, false, blocked).is_none());
        assert_eq!(
            files.resolve(true, true, |_| Some(vec![0])).unwrap().png,
            first.png
        );
        let refreshed = files.resolve(true, true, |_| Some(png(20))).unwrap();
        assert_ne!(refreshed.png, first.png);
        assert_eq!(
            files.resolve(true, false, blocked).unwrap().png,
            refreshed.png
        );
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
        let local = files.load(false, false).unwrap();
        save(&dest, &local.png).unwrap();
        files.remove_local().unwrap();
        assert!(files.load(false, false).is_none());
        assert_eq!(fs::read(dest).unwrap(), selected.png);
    }
}
