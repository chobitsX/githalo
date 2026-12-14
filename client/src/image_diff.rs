//! Read image versions as bytes. A textual Git patch is not a source of pixels.
//! All filesystem, Git and codec work runs on a background executor.
use image::{ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use crate::history::{self, ChangedFile};
use crate::staging::{ChangeDiff, ChangeKind, DiffSide};
use crate::stash::{StashEntry, StashFile, StashPart};
use crate::worktree::WorktreeTarget;

const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_TEXTURE: u32 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    Commit(String),
    Parent(String, u8),
    Index,
    Worktree,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side {
    pub version: Version,
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub target: WorktreeTarget,
    pub before: Option<Side>,
    pub after: Option<Side>,
    // A live preview depends on the active request, even when the path
    // and both labels match a previously displayed preview.
    pub generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    TooLarge,
    Unsupported,
    Invalid,
    Missing,
    Lfs,
}

pub struct Decoded {
    pub pixels: RgbaImage,
    pub width: u32,
    pub height: u32,
    pub bits: u16,
    pub bytes: usize,
    pub format: &'static str,
}

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| {
            ["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico"]
                .iter()
                .any(|e| ext.eq_ignore_ascii_case(e))
        })
}

pub fn supports_change(file: &ChangedFile) -> bool {
    supported(&file.path) || file.previous_path.as_deref().is_some_and(supported)
}

impl Request {
    pub fn between(
        target: &WorktreeTarget,
        file: &ChangedFile,
        before: Option<Version>,
        after: Version,
        generation: u64,
    ) -> Option<Self> {
        let old = file.previous_path.as_ref().unwrap_or(&file.path);
        if !supports_change(file) {
            return None;
        }
        let before = before
            .filter(|_| !file.status.starts_with('A'))
            .map(|version| Side {
                version,
                path: old.clone(),
            });
        let after = (!file.status.starts_with('D')).then(|| Side {
            version: after,
            path: file.path.clone(),
        });
        (before.is_some() || after.is_some()).then(|| Self {
            target: target.clone(),
            before,
            after,
            generation,
        })
    }

    pub fn working(diff: &ChangeDiff, generation: u64) -> Option<Self> {
        if !supported(&diff.file.path) && !diff.file.previous_path.as_deref().is_some_and(supported)
        {
            return None;
        }
        let (before, after) = match diff.side {
            DiffSide::Staged => (diff.head.oid.clone().map(Version::Commit), Version::Index),
            DiffSide::Unstaged => (Some(Version::Index), Version::Worktree),
        };
        let status = match diff.file.kind {
            ChangeKind::Added | ChangeKind::Untracked => "A",
            ChangeKind::Deleted => "D",
            ChangeKind::Conflicted(_) => return None,
            _ => "M",
        };
        let file = ChangedFile {
            path: diff.file.path.clone(),
            previous_path: diff.file.previous_path.clone(),
            status: status.into(),
        };
        Self::between(&diff.worktree, &file, before, after, generation)
    }

    pub fn stash(target: &WorktreeTarget, entry: &StashEntry, file: &StashFile) -> Option<Self> {
        let index = Version::Parent(entry.oid.clone(), 2);
        let (before, after) = match file.part {
            StashPart::Staged => (Some(Version::Commit(entry.base_oid.clone())), index),
            StashPart::Unstaged => (Some(index), Version::Commit(entry.oid.clone())),
            StashPart::Untracked => (None, Version::Parent(entry.oid.clone(), 3)),
        };
        Self::between(target, &file.change, before, after, 0)
    }
}

impl Side {
    pub fn load(&self, root: &Path) -> Result<Decoded, Problem> {
        let data = match &self.version {
            Version::Worktree => {
                let resolved = crate::project_files::resolve_existing(root, &self.path)
                    .map_err(|_| Problem::Missing)?;
                // Only regular files within this checkout. Do not render the
                // target of a Git symlink as though it were the changed blob.
                if resolved != root.join(&self.path) {
                    return Err(Problem::Unsupported);
                }
                let meta = std::fs::symlink_metadata(&resolved).map_err(|_| Problem::Missing)?;
                if !meta.is_file() {
                    return Err(Problem::Unsupported);
                }
                if meta.len() > MAX_BYTES as u64 {
                    return Err(Problem::TooLarge);
                }
                let f = std::fs::File::open(resolved).map_err(|_| Problem::Missing)?;
                let mut data = Vec::new();
                f.take((MAX_BYTES + 1) as u64)
                    .read_to_end(&mut data)
                    .map_err(|_| Problem::Missing)?;
                data
            }
            version => {
                let revision = match version {
                    Version::Commit(oid) if crate::git::is_oid(oid.as_bytes()) => oid.clone(),
                    Version::Parent(oid, n @ 1..=3) if crate::git::is_oid(oid.as_bytes()) => {
                        format!("{oid}^{n}")
                    }
                    Version::Index => ":0".to_owned(),
                    _ => return Err(Problem::Missing),
                };
                let spec = history::git_path_spec_arg(&revision, &self.path)
                    .map_err(|_| Problem::Missing)?;
                history::read_blob_bounded(root, &spec, MAX_BYTES + 1)
                    .map_err(|_| Problem::Missing)?
            }
        };
        decode(&data)
    }
}

pub fn decode(bytes: &[u8]) -> Result<Decoded, Problem> {
    if bytes.len() > MAX_BYTES {
        return Err(Problem::TooLarge);
    }
    if bytes.starts_with(b"version https://git-lfs.github.com/spec/v1") {
        return Err(Problem::Lfs);
    }
    let kind = image::guess_format(bytes).map_err(|_| Problem::Invalid)?;
    let format = match kind {
        ImageFormat::Png => "PNG",
        ImageFormat::Jpeg => "JPEG",
        ImageFormat::WebP => "WebP",
        ImageFormat::Gif => "GIF",
        ImageFormat::Bmp => "BMP",
        ImageFormat::Ico => "ICO",
        _ => return Err(Problem::Unsupported),
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(96 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), kind);
    reader.limits(limits);
    let map_error = |e| match e {
        image::ImageError::Limits(_) => Problem::TooLarge,
        _ => Problem::Invalid,
    };
    let decoder = reader.into_decoder().map_err(map_error)?;
    let (width, height) = decoder.dimensions();
    let bits = decoder.original_color_type().bits_per_pixel();
    if width == 0 || height == 0 {
        return Err(Problem::Invalid);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS || decoder.total_bytes() > 96 * 1024 * 1024
    {
        return Err(Problem::TooLarge);
    }
    // One frame only, including for animated GIF and WebP.
    let decoded = image::DynamicImage::from_decoder(decoder).map_err(map_error)?;
    let mut pixels = if width.max(height) > MAX_TEXTURE {
        decoded.thumbnail(MAX_TEXTURE, MAX_TEXTURE).into_rgba8()
    } else {
        decoded.into_rgba8()
    };
    // RenderImage expects BGRA on all platforms.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(Decoded {
        pixels,
        width,
        height,
        bits,
        bytes: bytes.len(),
        format,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::WorktreeId;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};

    #[test]
    fn rgba_is_uploaded_as_bgra_and_keeps_transparency_and_metadata() {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &[12, 34, 56, 120, 3, 7, 16, 0],
                2,
                1,
                ExtendedColorType::Rgba8,
            )
            .unwrap();
        let actual = decode(&bytes).unwrap();
        assert_eq!(actual.pixels.as_raw(), &[56, 34, 12, 120, 16, 7, 3, 0]);
        assert_eq!(
            (
                actual.width,
                actual.height,
                actual.format,
                actual.bits,
                actual.bytes
            ),
            (2, 1, "PNG", 32, bytes.len())
        );
        assert!(supported(Path::new("teSt.JpEg")));
        assert!(!supported(Path::new("plain.png.txt")));
    }

    #[test]
    fn supported_raster_formats_decode_from_their_bytes() {
        let img = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            4,
            3,
            image::Rgba([1, 2, 3, 255]),
        ));
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
            ImageFormat::Ico,
        ] {
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, format).unwrap();
            let result = decode(buf.get_ref()).unwrap();
            assert_eq!((result.width, result.height), (4, 3));
        }
    }

    #[test]
    fn image_limits_and_invalid_input_fail_without_decoding_a_full_bitmap() {
        let mut bytes = Vec::new();
        PngEncoder::new(&mut bytes)
            .write_image(
                &vec![0; MAX_EDGE as usize + 1],
                MAX_EDGE + 1,
                1,
                ExtendedColorType::L8,
            )
            .unwrap();
        assert_eq!(decode(&bytes).err(), Some(Problem::TooLarge));
        assert_eq!(
            decode(&vec![0; MAX_BYTES + 1]).err(),
            Some(Problem::TooLarge)
        );
        assert_eq!(
            decode(b"\x89PNG\r\n\x1a\ninvalid").err(),
            Some(Problem::Invalid)
        );
        assert_eq!(
            decode(b"version https://git-lfs.github.com/spec/v1\n").err(),
            Some(Problem::Lfs)
        );
    }

    #[test]
    fn renamed_deleted_and_added_images_use_only_their_existing_sides() {
        let target = WorktreeTarget {
            id: WorktreeId::new(1).unwrap(),
            root: "sample".into(),
            path_revision: 1,
        };
        let mut file = ChangedFile {
            path: "new.png".into(),
            status: "R100".into(),
            previous_path: Some("old.png".into()),
        };
        let make = |f: &ChangedFile| {
            Request::between(&target, f, Some(Version::Index), Version::Worktree, 1).unwrap()
        };
        let renamed = make(&file);
        assert_eq!(renamed.before.unwrap().path, Path::new("old.png"));
        assert_eq!(renamed.after.unwrap().path, Path::new("new.png"));
        file.previous_path = None;
        file.status = "A".into();
        assert!(make(&file).before.is_none());
        file.status = "D".into();
        assert!(make(&file).after.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn worktree_images_do_not_follow_external_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("repo");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(tmp.path().join("outside"), b"data").unwrap();
        std::os::unix::fs::symlink(tmp.path().join("outside"), root.join("file.png")).unwrap();
        let source = Side {
            path: "file.png".into(),
            version: Version::Worktree,
        };
        assert_eq!(source.load(&root).err(), Some(Problem::Missing));
    }
}
