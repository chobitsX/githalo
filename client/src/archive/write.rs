use super::*;
use chrono::{Datelike, Timelike};
use flate2::{Compression, write::GzEncoder};
use std::{fs::File, io::BufWriter, time::Duration};
use zip::{ZipWriter, write::SimpleFileOptions};

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    #[default]
    Zip,
    TarGz,
}
impl Format {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::TarGz => ".tar.gz",
        }
    }
}
pub fn valid_name(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    let base = lower.split('.').next().unwrap_or_default();
    let device = base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"));
    !stem.is_empty()
        && stem.len() <= 160
        && stem.trim() == stem
        && !stem.ends_with('.')
        && !stem
            .chars()
            .any(|c| c.is_control() || r#"/\:*?"<>|"#.contains(c))
        && !matches!(base, "con" | "prn" | "aux" | "nul")
        && !device.is_some_and(|n| matches!(n.as_bytes(), [b'1'..=b'9']))
        && lower != ".git"
        && !lower.ends_with(".zip")
        && !lower.ends_with(".tar.gz")
}

pub struct Request {
    pub oid: String,
    pub format: Format,
    pub folder: bool,
    /// None is a complete snapshot and never requires loading a manifest first.
    pub subset: Option<(Arc<Manifest>, Arc<Vec<bool>>)>,
}
#[derive(Default)]
pub struct Progress {
    pub cancel: AtomicBool,
    pub written: AtomicUsize,
}
#[derive(Debug)]
pub struct Report {
    pub files: usize,
    pub bytes: u64,
}

impl Request {
    pub fn stem<'a>(&self, path: &'a Path) -> Result<&'a str, String> {
        path.file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.strip_suffix(self.format.extension()))
            .filter(|s| valid_name(s))
            .ok_or_else(|| tr!(ARCHIVE_BAD_NAME).into())
    }

    /// Paths are always literal, never shell expressions. When the selection
    /// exceeds the OS argument budget, select from one sequential stream.
    fn paths(&self) -> Result<Option<HashSet<&str>>, String> {
        let Some((manifest, marks)) = &self.subset else {
            return Ok(None);
        };
        if manifest.oid != self.oid
            || marks.len() != manifest.selectable
            || marks.len() > manifest.files.len()
        {
            return Err(invalid());
        }
        let mut paths = HashSet::new();
        for (entry, &selected) in manifest.files.iter().zip(marks.iter()) {
            if selected {
                validate_path(&entry.path)?;
                paths.insert(entry.path.as_str());
            }
        }
        if paths.is_empty() {
            return Err(tr!(ARCHIVE_EMPTY).into());
        }
        Ok(Some(paths))
    }

    pub fn write(
        &self,
        root: &Path,
        path: &Path,
        replace: bool,
        progress: &Progress,
    ) -> Result<Report, String> {
        let stem = self.stem(path)?;
        if !is_oid(self.oid.as_bytes()) {
            return Err(invalid());
        }
        let cancel = &progress.cancel;
        check(cancel)?;
        let paths = self.paths()?;
        let prefix = if self.folder {
            format!("{stem}/")
        } else {
            String::new()
        };
        let dir = path.parent().ok_or_else(invalid)?;
        let mut cmd = git_stream::archive_command(root, cancel)?;
        cmd.arg(&self.oid).arg("--");
        if let Some(files) = &paths
            && files.iter().map(|s| s.len() + 3).sum::<usize>() <= arg_budget()
        {
            cmd.args(files);
        }
        let mut temp = tempfile::Builder::new()
            .prefix(".githalo-")
            .tempfile_in(dir)
            .map_err(err)?;
        let mut output = BufWriter::with_capacity(256 * 1024, temp.as_file_mut());
        let files = git_stream::stream(cmd, None, cancel, Duration::from_secs(1800), |input| {
            let mut archive = tar::Archive::new(Checked { input, cancel });
            let mut writer = Writer::new(&mut output, self)?;
            let mut count = 0;
            let mut names = 0;
            for entry in archive.entries().map_err(err)? {
                let mut entry = entry.map_err(err)?;
                let kind = entry.header().entry_type();
                if kind.is_dir() || kind.is_pax_global_extensions() {
                    continue;
                }
                if !kind.is_file() && !kind.is_symlink() {
                    return Err(invalid());
                }
                let raw = entry.path_bytes();
                let file = text(&raw)?;
                if paths.as_ref().is_some_and(|p| !p.contains(file)) {
                    continue;
                }
                validate_path(file)?;
                let name = format!("{prefix}{file}");
                names += name.len();
                if count >= MAX_FILES || names > MAX_BYTES || entry.size() > 16 * 1024 * 1024 * 1024
                {
                    return Err(limit());
                }
                writer.append(&name, &mut entry)?;
                count += 1;
                progress.written.store(count, Ordering::Relaxed);
            }
            // Drain the remaining tar padding before checking the exit status.
            io::copy(&mut archive.into_inner(), &mut io::sink()).map_err(err)?;
            if paths.as_ref().is_some_and(|p| count != p.len()) {
                return Err(tr!(ARCHIVE_MISMATCH).into());
            }
            writer.finish()?;
            Ok(count)
        })?;
        if files == 0 {
            return Err(tr!(ARCHIVE_EMPTY).into());
        }
        output.flush().map_err(err)?;
        drop(output);
        temp.as_file().sync_all().map_err(err)?;
        let bytes = temp.as_file().metadata().map_err(err)?.len();
        check(cancel)?;
        if replace {
            temp.persist(path)
        } else {
            temp.persist_noclobber(path)
        }
        .map_err(|e| err(e.error))?;
        Ok(Report { files, bytes })
    }
}

fn arg_budget() -> usize {
    if cfg!(windows) { 12_000 } else { 96_000 }
}

struct Checked<'a, R> {
    input: R,
    cancel: &'a AtomicBool,
}
impl<R: Read> Read for Checked<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        check(self.cancel).map_err(io::Error::other)?;
        self.input.read(buf)
    }
}

type Output<'a, 'b> = &'a mut BufWriter<&'b mut File>;
enum Writer<'a, 'b> {
    Zip(Box<ZipWriter<Output<'a, 'b>>>),
    Tar(Box<tar::Builder<GzEncoder<Output<'a, 'b>>>>),
}
impl<'a, 'b> Writer<'a, 'b> {
    fn new(out: Output<'a, 'b>, req: &Request) -> Result<Self, String> {
        Ok(match req.format {
            Format::Zip => {
                let mut zip = ZipWriter::new(out);
                zip.set_comment(req.oid.clone()).map_err(err)?;
                Self::Zip(Box::new(zip))
            }
            Format::TarGz => Self::Tar(Box::new(tar::Builder::new(GzEncoder::new(
                out,
                Compression::fast(),
            )))),
        })
    }
    fn append<R: Read>(&mut self, name: &str, entry: &mut tar::Entry<'_, R>) -> Result<(), String> {
        let link = entry
            .link_name_bytes()
            .map(|b| text(&b).map(str::to_owned))
            .transpose()?;
        let mut h = entry.header().clone();
        if h.entry_type().is_symlink() != link.is_some() {
            return Err(invalid());
        }
        let mode = if link.is_some() {
            0o777
        } else if h.mode().map_err(err)? & 0o111 != 0 {
            0o755
        } else {
            0o644
        };
        match self {
            Self::Zip(zip) => {
                let mut options = SimpleFileOptions::default()
                    .unix_permissions(mode)
                    .compression_level(Some(3))
                    .large_file(entry.size() >= u32::MAX as u64);
                if let Some(d) = chrono::DateTime::from_timestamp(h.mtime().unwrap_or(0) as i64, 0)
                    && let Ok(dt) = zip::DateTime::from_date_and_time(
                        d.year() as u16,
                        d.month() as u8,
                        d.day() as u8,
                        d.hour() as u8,
                        d.minute() as u8,
                        d.second() as u8,
                    )
                {
                    options = options.last_modified_time(dt);
                }
                if let Some(to) = link {
                    zip.add_symlink(name, to, options.compression_level(None))
                        .map_err(err)?
                } else {
                    zip.start_file(name, options).map_err(err)?;
                    let expected = entry.size();
                    if io::copy(entry, zip).map_err(err)? != expected {
                        return Err(invalid());
                    }
                }
            }
            Self::Tar(tar) => {
                h.set_mode(mode);
                h.set_size(entry.size());
                if let Some(to) = link {
                    tar.append_link(&mut h, name, to).map_err(err)?
                } else {
                    tar.append_data(&mut h, name, entry).map_err(err)?
                }
            }
        }
        Ok(())
    }
    fn finish(self) -> Result<(), String> {
        match self {
            Self::Zip(zip) => {
                zip.finish().map_err(err)?;
            }
            Self::Tar(tar) => {
                tar.into_inner().map_err(err)?.finish().map_err(err)?;
            }
        }
        Ok(())
    }
}
