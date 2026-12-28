//! Discover a short list on demand. No directory traversal or shell commands.
use githalo::platform::terminal;
use gpui::RenderImage;
use std::{path::Path, sync::Arc};

#[derive(Clone)]
pub(super) struct Program {
    pub path: String,
    pub icon: Option<Arc<RenderImage>>,
}

impl Program {
    pub fn load(path: &Path) -> Self {
        Self {
            path: path.to_string_lossy().into_owned(),
            icon: icon(path),
        }
    }

    pub fn label(&self) -> &str {
        if self.path.is_empty() {
            #[cfg(target_os = "macos")]
            return githalo::tr!(TERMINAL_SYSTEM_NAME);
            #[cfg(not(target_os = "macos"))]
            return githalo::tr!(TERMINAL_AUTOMATIC);
        }
        let stem = Path::new(&self.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.path);
        match stem {
            "iTerm" => "iTerm2",
            "wt" => "Windows Terminal",
            _ => stem,
        }
    }
}

pub(super) fn discover(saved: Option<&str>) -> Vec<Program> {
    let mut paths = terminal::installed();
    if let Some(path) = saved.filter(|s| !s.is_empty()).map(Path::new)
        && !paths.iter().any(|p| p == path)
        && terminal::valid_program(path)
    {
        paths.push(path.to_owned());
    }
    let mut items = Vec::with_capacity(paths.len() + 1);
    items.push(Program::load(Path::new("")));
    items.extend(paths.iter().map(|p| Program::load(p)));
    items
}

#[cfg(not(target_os = "macos"))]
fn icon(_: &Path) -> Option<Arc<RenderImage>> {
    None
}

// Read a small PNG rendition from the installed bundle, never bundle or
// redistribute application artwork. Unknown formats use the terminal glyph.
#[cfg(target_os = "macos")]
fn icon(path: &Path) -> Option<Arc<RenderImage>> {
    let app = if path.as_os_str().is_empty() {
        Path::new("/System/Applications/Utilities/Terminal.app")
    } else {
        path
    };
    if !app.extension()?.eq_ignore_ascii_case("app") {
        return None;
    }
    let resources = app.join("Contents/Resources");
    let file = match app.file_stem()?.to_str()? {
        "Terminal" => "Terminal.icns",
        "Ghostty" => "Ghostty.icns",
        "kitty" => "kitty.icns",
        "Alacritty" => "alacritty.icns",
        "WezTerm" => "terminal.icns",
        _ => "AppIcon.icns",
    };
    read_icon(std::fs::File::open(resources.join(file)).ok()?)
}

#[cfg(target_os = "macos")]
fn read_icon(mut stream: impl std::io::Read + std::io::Seek) -> Option<Arc<RenderImage>> {
    use std::io::{Cursor, SeekFrom};
    let mut header = [0u8; 8];
    stream.read_exact(&mut header).ok()?;
    let len = |h: [u8; 8]| u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as u64;
    let total = len(header);
    if &header[..4] != b"icns" || total > 16 * 1024 * 1024 {
        return None;
    }
    let mut offset = 8;
    let mut fallback = None;
    for _ in 0..64 {
        if offset + 8 > total {
            break;
        }
        stream.seek(SeekFrom::Start(offset)).ok()?;
        stream.read_exact(&mut header).ok()?;
        let n = len(header);
        if n <= 8 || offset + n > total {
            return None;
        }
        if n <= 256 * 1024 && matches!(&header[..4], b"ic11" | b"ic12" | b"ic07") {
            fallback = Some((offset + 8, n - 8));
            if &header[..4] == b"ic07" {
                break;
            }
        }
        offset += n;
    }
    let (start, size) = fallback?;
    stream.seek(SeekFrom::Start(start)).ok()?;
    let mut png = vec![0; size as usize];
    stream.read_exact(&mut png).ok()?;
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(128);
    limits.max_image_height = Some(128);
    limits.max_alloc = Some(2 * 1024 * 1024);
    reader.limits(limits);
    let mut bitmap = reader.decode().ok()?.into_rgba8();
    for pixel in bitmap.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(bitmap)])))
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn bad_icon_chunks_fall_back_to_the_generic_glyph() {
    use std::io::Cursor;
    for input in [
        b"icns\x00\x00\x00\x10ic07\x00\x00\x00\x00",
        b"icns\x00\x00\x00\x10ic07\xff\xff\xff\xff",
        b"icns\xff\xff\xff\xffic07\x00\x00\x00\x0a",
    ] {
        assert!(read_icon(Cursor::new(input)).is_none());
    }
}
