//! Bounded, read-only workbook previews. The child reads one inherited file
//! descriptor, never a path supplied in a command line or an extracted ZIP.
use bincode::Options;
use calamine::{Data, Reader, SheetType, SheetVisible, Xls, XlsError, XlsOptions, Xlsx};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Cursor, Read, Write},
    path::Path,
    process::Stdio,
    sync::{Mutex, Weak},
    time::{Duration, Instant},
};

const WORKER: &str = "--githalo-sheet-reader";
const MIB: usize = 1024 * 1024;
const MAX_INPUT: usize = 16 * MIB;
const MAX_TEXT: usize = 8 * MIB;
const MAX_CELLS: usize = 200_000;
const MAX_FRAME: u64 = 16 * 1024 * 1024;
const FIRST_BATCH: usize = 400;
const TIMEOUT: Duration = Duration::from_secs(3);

pub fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("xlsx") || e.eq_ignore_ascii_case("xls"))
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub enum Problem {
    Limit,
    Invalid,
    Unavailable,
    NoSheets,
    Timeout,
}

#[derive(Debug, Serialize, Deserialize)]
struct Cell {
    row: u32,
    col: u32,
    start: u32,
    split: u32,
    end: u32,
    numeric: bool,
}

#[derive(Clone, Copy)]
pub struct CellView<'a> {
    pub value: &'a str,
    pub formula: &'a str,
    pub numeric: bool,
}

/// Cells share one string pool. Looking up an arbitrary coordinate needs a
/// binary search, and dropping a large sheet doesn't free thousands of strings.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Sheet {
    pub names: Vec<String>,
    pub index: usize,
    pub rows: u32,
    pub cols: u32,
    pub complete: bool,
    pub limited: bool,
    /// Prefix sums of sampled widths, in logical pixels. Never proportional
    /// to the largest column coordinate in an arbitrary workbook.
    widths: Vec<u32>,
    cells: Vec<Cell>,
    text: String,
}

impl Sheet {
    pub fn memory(&self) -> usize {
        self.text.capacity()
            + self.cells.capacity() * std::mem::size_of::<Cell>()
            + self
                .names
                .iter()
                .map(|n| n.capacity() + std::mem::size_of::<String>())
                .sum::<usize>()
    }

    pub fn cell(&self, row: u32, col: u32) -> Option<CellView<'_>> {
        let i = self
            .cells
            .binary_search_by_key(&(row, col), |c| (c.row, c.col))
            .ok()?;
        let c = &self.cells[i];
        Some(CellView {
            value: self.text.get(c.start as usize..c.split as usize)?,
            formula: self.text.get(c.split as usize..c.end as usize)?,
            numeric: c.numeric,
        })
    }

    fn begin(sheets: &[calamine::Sheet], index: usize) -> Result<Self, Problem> {
        if sheets.len() > 128 || sheets.iter().any(|s| s.name.len() > 256) {
            return Err(Problem::Limit);
        }
        let names: Vec<_> = sheets
            .iter()
            .filter(|s| s.visible == SheetVisible::Visible && s.typ == SheetType::WorkSheet)
            .map(|s| s.name.clone())
            .collect();
        if names.is_empty() {
            return Err(Problem::NoSheets);
        }
        Ok(Self {
            index: if index < names.len() { index } else { 0 },
            names,
            ..Self::default()
        })
    }

    fn add(&mut self, (row, col): (u32, u32), data: Data, formula: &str) -> bool {
        if row >= 1_048_576
            || col >= 16_384
            || self.cells.len() >= MAX_CELLS
            || formula.len() > 32_768
        {
            self.limited = true;
            return false;
        }
        if matches!(data, Data::Empty) && formula.is_empty() {
            return true;
        }
        let numeric = matches!(data, Data::Float(_) | Data::Int(_) | Data::DateTime(_));
        let value = match data {
            Data::DateTime(date) if date.is_datetime() => {
                let (y, m, d, h, min, s, ms) = date.to_ymd_hms_milli();
                let mut v = if date.as_f64() >= 1. {
                    format!("{y:04}-{m:02}-{d:02}")
                } else {
                    String::new()
                };
                if v.is_empty() || h > 0 || min > 0 || s > 0 || ms > 0 {
                    if !v.is_empty() {
                        v.push(' ');
                    }
                    v.push_str(&format!("{h:02}:{min:02}:{s:02}"));
                    if ms > 0 {
                        v.push_str(&format!(".{ms:03}"));
                    }
                }
                v
            }
            Data::String(v) => v,
            Data::Bool(v) => if v { "TRUE" } else { "FALSE" }.to_owned(),
            v => v.to_string(),
        };
        let start = self.text.len();
        if value.len() > 131072 || start + formula.len() + value.len() > MAX_TEXT {
            self.limited = true;
            return false;
        }
        self.text.push_str(&value);
        let split = self.text.len();
        self.text.push_str(formula);
        self.cells.push(Cell {
            row,
            col,
            start: start as u32,
            split: split as u32,
            end: self.text.len() as u32,
            numeric,
        });
        self.rows = self.rows.max(row + 1);
        self.cols = self.cols.max(col + 1);
        true
    }

    pub fn column_start(&self, col: u32) -> f32 {
        let n = (col as usize).min(self.widths.len());
        let prefix = if n == 0 { 0 } else { self.widths[n - 1] };
        (prefix + (col - n as u32) * 118) as f32
    }

    fn order(&mut self) {
        self.cells.sort_unstable_by_key(|c| (c.row, c.col));
        let mut widths = vec![0u32; self.cols.min(96) as usize];
        for c in self.cells.iter().take(FIRST_BATCH) {
            if let Some(w) = widths.get_mut(c.col as usize) {
                let estimate = self.text[c.start as usize..c.split as usize]
                    .chars()
                    .take(40)
                    .map(|ch| if ch.is_ascii() { 8 } else { 13 })
                    .sum::<u32>()
                    + 22;
                *w = (*w).max(estimate.clamp(70, 234));
            }
        }
        let mut sum = 0;
        self.widths = widths
            .into_iter()
            .map(|w| {
                sum += if w == 0 { 118 } else { w };
                sum
            })
            .collect();
    }
}

fn check_archive(bytes: &[u8]) -> Result<(), Problem> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| Problem::Invalid)?;
    if archive.len() > 4096 {
        return Err(Problem::Limit);
    }
    let mut total = 0u64;
    for i in 0..archive.len() {
        let f = archive.by_index_raw(i).map_err(|_| Problem::Invalid)?;
        if f.encrypted() {
            return Err(Problem::Invalid);
        }
        total = total.saturating_add(f.size());
        let limit = if f.name_raw().eq_ignore_ascii_case(b"xl/sharedStrings.xml") {
            8
        } else {
            32
        };
        if f.size() > limit * MIB as u64 || total > 64 * MIB as u64 {
            return Err(Problem::Limit);
        }
    }
    Ok(())
}

fn parse(
    bytes: &[u8],
    legacy: bool,
    index: usize,
    mut first: impl FnMut(&Sheet),
) -> Result<Sheet, Problem> {
    if bytes.len() > MAX_INPUT {
        return Err(Problem::Limit);
    }
    let mut sheet;
    if legacy {
        if bytes.len() > 4 * MIB {
            return Err(Problem::Limit);
        }
        let mut opts = XlsOptions::default();
        opts.max_cells = MAX_CELLS;
        let mut book = Xls::new_with_options(Cursor::new(bytes), opts).map_err(|e| match e {
            XlsError::CellLimitExceeded { .. } => Problem::Limit,
            _ => Problem::Invalid,
        })?;
        sheet = Sheet::begin(book.sheets_metadata(), index)?;
        let name = &sheet.names[sheet.index];
        let values = book.worksheet_range(name).map_err(|_| Problem::Invalid)?;
        let formulas = book.worksheet_formula(name).map_err(|_| Problem::Invalid)?;
        let (r, c) = values.start().unwrap_or_default();
        for (i, j, v) in values.used_cells() {
            let pos = (r + i as u32, c + j as u32);
            if !sheet.add(
                pos,
                v.clone(),
                formulas.get_value(pos).map_or("", String::as_str),
            ) {
                break;
            }
        }
        let (r, c) = formulas.start().unwrap_or_default();
        for (i, j, f) in formulas.used_cells() {
            let pos = (r + i as u32, c + j as u32);
            if values
                .get_value(pos)
                .is_none_or(|v| matches!(v, Data::Empty))
                && !sheet.add(pos, Data::Empty, f)
            {
                break;
            }
        }
    } else {
        check_archive(bytes)?;
        let mut book = Xlsx::new(Cursor::new(bytes)).map_err(|_| Problem::Invalid)?;
        sheet = Sheet::begin(book.sheets_metadata(), index)?;
        let mut reader = book
            .worksheet_cells_reader(&sheet.names[sheet.index])
            .map_err(|_| Problem::Invalid)?;
        let mut sent = false;
        while let Some(cell) = reader
            .next_cell_with_formula()
            .map_err(|_| Problem::Invalid)?
        {
            if !sheet.add(
                cell.pos,
                cell.value.into(),
                cell.formula.as_deref().unwrap_or_default(),
            ) {
                break;
            }
            if !sent && sheet.cells.len() >= FIRST_BATCH {
                sheet.order();
                first(&sheet);
                sent = true;
            }
        }
    }
    sheet.order();
    sheet.complete = true;
    Ok(sheet)
}

fn wire() -> impl Options {
    bincode::DefaultOptions::new().with_limit(MAX_FRAME)
}

fn send(sheet: Result<&Sheet, Problem>) -> io::Result<()> {
    let bytes = wire().serialize(&sheet).map_err(io::Error::other)?;
    let mut out = io::stdout().lock();
    out.write_all(&(bytes.len() as u32).to_le_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

fn receive(r: &mut impl Read) -> Result<Sheet, Problem> {
    let mut header = [0; 4];
    r.read_exact(&mut header).map_err(|_| Problem::Invalid)?;
    let len = u32::from_le_bytes(header);
    if u64::from(len) > MAX_FRAME {
        return Err(Problem::Limit);
    }
    let mut bytes = vec![0; len as usize];
    r.read_exact(&mut bytes).map_err(|_| Problem::Invalid)?;
    let result: Result<Sheet, Problem> =
        wire().deserialize(&bytes).map_err(|_| Problem::Invalid)?;
    let s = result?;
    if s.index >= s.names.len()
        || s.names.len() > 128
        || s.cells.len() > MAX_CELLS
        || s.rows > 1_048_576
        || s.cols > 16_384
    {
        return Err(Problem::Invalid);
    }
    Ok(s)
}

// These limits apply only after re-entry as a document worker. The main
// application retains its normal address space, event loop and file handles.
#[cfg(target_os = "linux")]
fn memory_guard() {
    let bytes = 384 * 1024 * 1024;
    let limit = libc::rlimit {
        rlim_cur: bytes,
        rlim_max: bytes,
    };
    // SAFETY: the pointer refers to a fully initialized rlimit for this child.
    unsafe {
        libc::setrlimit(libc::RLIMIT_AS, &limit);
    }
}

#[cfg(target_os = "macos")]
fn memory_guard() {
    // A macOS executable already maps a large shared cache. Bound physical
    // memory instead of setting an address-space limit below those mappings.
    std::thread::spawn(|| {
        loop {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
            // SAFETY: getrusage initializes the supplied buffer on success.
            let exceeded = unsafe {
                libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) == 0
                    && usage.assume_init().ru_maxrss > 256 * 1024 * 1024
            };
            if exceeded {
                std::process::exit(72);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    });
}

#[cfg(windows)]
fn memory_guard() {
    use windows_sys::Win32::System::{JobObjects::*, Threading::GetCurrentProcess};
    // SAFETY: handles remain local to the short-lived child. The process
    // owns the job handle for the remainder of its lifetime.
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limits.ProcessMemoryLimit = 256 * 1024 * 1024;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            std::ptr::from_ref(&limits).cast(),
            std::mem::size_of_val(&limits) as u32,
        ) != 0
        {
            AssignProcessToJobObject(job, GetCurrentProcess());
        }
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn memory_guard() {}

/// Enter before initializing preferences, GPUI, the registry or Git.
pub fn run_worker() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(WORKER.as_ref()) {
        return false;
    }
    if let Some(index) = args.next().and_then(|s| s.to_str()?.parse::<usize>().ok()) {
        memory_guard();
        let legacy = args.next().as_deref() == Some("xls".as_ref());
        let mut bytes = Vec::new();
        let result = io::stdin()
            .lock()
            .take(MAX_INPUT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Problem::Unavailable)
            .and_then(|_| {
                parse(&bytes, legacy, index, |sheet| {
                    let _ = send(Ok(sheet));
                })
            });
        let _ = send(result.as_ref().map_err(|e| *e));
    }
    true
}

/// Called off the UI thread. At most one child per process. Losing the view
/// (or requesting another sheet) revokes the ticket even during a blocked read.
pub fn load(
    root: &Path,
    path: &Path,
    index: usize,
    live: Weak<()>,
    tx: async_channel::Sender<Result<Sheet, Problem>>,
) {
    static ACTIVE: Mutex<()> = Mutex::new(());
    let result = (|| {
        if live.strong_count() == 0 {
            return Ok(());
        }
        let real =
            crate::project_files::resolve_existing(root, path).map_err(|_| Problem::Unavailable)?;
        let metadata = real.metadata().map_err(|_| Problem::Unavailable)?;
        if !metadata.is_file() {
            return Err(Problem::Unavailable);
        }
        if metadata.len() > MAX_INPUT as u64 {
            return Err(Problem::Limit);
        }
        let file = File::open(real).map_err(|_| Problem::Unavailable)?;
        let legacy = path
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("xls"));
        let mut cmd = crate::platform::background_command(
            std::env::current_exe().map_err(|_| Problem::Unavailable)?,
        );
        cmd.env_clear();
        // Preserve only the loader configuration needed by packaged builds.
        for key in ["SystemRoot", "WINDIR", "LD_LIBRARY_PATH"] {
            if let Some(value) = std::env::var_os(key) {
                cmd.env(key, value);
            }
        }
        let _slot = ACTIVE.lock().map_err(|_| Problem::Unavailable)?;
        if live.strong_count() == 0 {
            return Ok(());
        }
        let mut child = cmd
            .arg(WORKER)
            .arg(index.to_string())
            .arg(if legacy { "xls" } else { "xlsx" })
            .stdin(Stdio::from(file))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Problem::Unavailable)?;
        let start = Instant::now();
        let mut pipe = child.stdout.take().ok_or(Problem::Unavailable)?;
        std::thread::scope(|scope| {
            let reader = scope.spawn(|| {
                let sheet = receive(&mut pipe)?;
                if sheet.complete {
                    return Ok(sheet);
                }
                let _ = tx.try_send(Ok(sheet));
                receive(&mut pipe)
            });
            loop {
                if live.strong_count() == 0 || start.elapsed() >= TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Problem::Timeout);
                }
                match child.try_wait() {
                    Ok(Some(status)) if status.success() => break,
                    Ok(Some(status)) if status.code() == Some(72) => return Err(Problem::Limit),
                    Ok(Some(_)) => return Err(Problem::Invalid),
                    Ok(None) => std::thread::sleep(Duration::from_millis(12)),
                    Err(_) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(Problem::Unavailable);
                    }
                }
            }
            let sheet = reader.join().map_err(|_| Problem::Invalid)??;
            if !sheet.complete {
                return Err(Problem::Invalid);
            }
            let _ = tx.try_send(Ok(sheet));
            Ok(())
        })
    })();
    if let Err(error) = result {
        let _ = tx.try_send(Err(error));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn workbook() -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let mut part = |name: &str, xml: &str| {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(xml.as_bytes()).unwrap();
        };
        let main = "http://schemas.openxmlformats.org/spreadsheetml/2006/main";
        let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
        part(
            "_rels/.rels",
            &format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{rel}/officeDocument" Target="xl/workbook.xml"/></Relationships>"#
            ),
        );
        part(
            "xl/workbook.xml",
            &format!(
                r#"<workbook xmlns="{main}" xmlns:r="{rel}"><sheets>
        <sheet name="Hidden" sheetId="1" state="hidden" r:id="rId1"/>
        <sheet name="交易" sheetId="2" r:id="rId2"/>
        <sheet name="Totals" sheetId="3" r:id="rId3"/>
        </sheets></workbook>"#
            ),
        );
        let rels:String=(1..=3).map(|n|format!(r#"<Relationship Id="rId{n}" Type="{rel}/worksheet" Target="worksheets/sheet{n}.xml"/>"#)).collect();
        part(
            "xl/_rels/workbook.xml.rels",
            &format!(
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{rels}</Relationships>"#
            ),
        );
        let rows: String = (1..=450)
            .map(|i| format!(r#"<row r="{i}"><c r="A{i}"><v>{i}</v></c></row>"#))
            .collect();
        part(
            "xl/worksheets/sheet2.xml",
            &format!(
                r#"<worksheet xmlns="{main}"><sheetData>{rows}<row r="600">
            <c r="C600"><f>A1+A2</f><v>3</v></c><c r="D600"><f>A1*8</f></c>
            </row></sheetData></worksheet>"#
            ),
        );
        part(
            "xl/worksheets/sheet3.xml",
            &format!(
                r#"<worksheet xmlns="{main}"><sheetData><row r="8"><c r="B8" t="inlineStr"><is><t>0015</t></is></c></row></sheetData></worksheet>"#
            ),
        );
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn spreadsheet_visible_worksheets_preserve_offsets_cached_values_and_leading_zeros() {
        let bytes = workbook();
        let mut batches = 0;
        let s = parse(&bytes, false, 0, |first| {
            batches += 1;
            assert!(!first.complete);
            assert_eq!(first.cell(399, 0).unwrap().value, "400");
            assert!(first.cell(400, 0).is_none());
        })
        .unwrap();
        assert_eq!(batches, 1);
        assert!(s.complete && !s.limited);
        assert_eq!(s.names, ["交易", "Totals"]);
        assert_eq!((s.rows, s.cols), (600, 4));
        assert_eq!(s.cell(599, 2).unwrap().formula, "A1+A2");
        assert_eq!(s.cell(599, 2).unwrap().value, "3");
        assert_eq!(s.cell(599, 3).unwrap().value, "");
        assert!(s.cell(599, 1).is_none());
        let second = parse(&bytes, false, 1, |_| panic!()).unwrap();
        assert_eq!(second.cell(7, 1).unwrap().value, "0015");
        assert_ne!(second.index, s.index);
        let data = wire().serialize(&Ok::<_, Problem>(&second)).unwrap();
        let raw = [(data.len() as u32).to_le_bytes().as_slice(), &data].concat();
        assert_eq!(
            receive(&mut raw.as_slice())
                .unwrap()
                .cell(7, 1)
                .unwrap()
                .value,
            "0015"
        );
    }

    #[test]
    fn spreadsheet_rejects_unreadable_and_oversized_inputs() {
        for legacy in [true, false] {
            assert!(matches!(
                parse(b"bad", legacy, 0, |_| panic!()),
                Err(Problem::Invalid)
            ));
        }
        assert!(matches!(
            parse(&vec![0; MAX_INPUT + 1], false, 0, |_| panic!()),
            Err(Problem::Limit)
        ));
        assert!(matches!(
            receive(&mut u32::MAX.to_le_bytes().as_slice()),
            Err(Problem::Limit)
        ));
        let mut sheet = Sheet::default();
        assert!(sheet.add((1_048_575, 16_383), Data::String("Last".into()), ""));
        assert!(!sheet.add((1_048_576, 0), Data::Int(0), ""));
        sheet.order();
        assert!(sheet.limited && sheet.memory() < 4096);
        assert_eq!(sheet.cell(1_048_575, 16_383).unwrap().value, "Last");
        assert!(supported(Path::new("book.XLS")));
        assert!(supported(Path::new("book.XLSX")));
        assert!(!supported(Path::new("book.xlsm")));
    }

    #[test]
    fn spreadsheet_limits_expanded_shared_strings() {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        writer
            .start_file(
                "xl/sharedStrings.xml",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
            )
            .unwrap();
        writer.write_all(&vec![b'x'; MAX_TEXT + 1]).unwrap();
        let bytes = writer.finish().unwrap().into_inner();
        assert!(bytes.len() < 100_000);
        assert_eq!(check_archive(&bytes), Err(Problem::Limit));
    }
}
