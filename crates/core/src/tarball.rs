//! Tar reading, in two ways: any tar as a stream, and our indexed `.tar.zst` on all cores.

use crate::extract::EntryInfo;
use crate::format::Compression;
use crate::index::{self, Frame, Index, Item};
use crate::names::{self, NameEncoding};
use crate::output::{BUFFER, OutFile, Output, fill};
use crate::platform::read_exact_at;
use crate::sanitize::SafePath;
use crate::{Control, Error, Limits, Result, pipeline};
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use tar::EntryType;

/// Files up to this size are handed to the worker pool; creating files is the slow part.
const SMALL: u64 = 1 << 20;
/// Most header data one entry may have. Stops a fake "long name" from eating all memory.
const MAX_HEADERS: u64 = 4 << 20;

pub(crate) fn open_stream(path: &Path, compression: Compression) -> Result<Box<dyn Read>> {
    let file = File::open(path).map_err(|e| Error::io(path, e))?;
    let raw = BufReader::with_capacity(1 << 20, file);
    Ok(match compression {
        Compression::None => Box::new(raw),
        Compression::Gzip => Box::new(flate2::bufread::MultiGzDecoder::new(raw)),
        Compression::Zstd => Box::new(zstd::stream::read::Decoder::with_buffer(raw).map_err(Error::corrupt)?),
    })
}

pub(crate) fn open_index(path: &Path, compression: Compression, limits: &Limits) -> Option<(File, Index)> {
    if compression != Compression::Zstd {
        return None;
    }
    let file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let index = index::read(&file, len, limits.max_entries)?;
    Some((file, index))
}

fn unix_time(secs: u64) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs))
}

impl From<&Item> for EntryInfo {
    fn from(i: &Item) -> Self {
        EntryInfo {
            name: i.name.clone(),
            size: i.size,
            packed: None,
            modified: unix_time(i.mtime),
            is_dir: i.is_dir,
            encrypted: false,
        }
    }
}

// ---------------------------------------------------------------- streamed tar files

struct Guard<R> {
    inner: R,
    allowance: Rc<Cell<u64>>,
}

impl<R: Read> Read for Guard<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        let left = self.allowance.get().checked_sub(n as u64);
        self.allowance.set(left.ok_or_else(|| io::Error::other("oversized tar header"))?);
        Ok(n)
    }
}

/// Calls `each` for every entry, with a reader for its contents.
fn walk(
    stream: Box<dyn Read>,
    encoding: NameEncoding,
    limits: &Limits,
    mut each: impl FnMut(EntryInfo, EntryType, &mut dyn Read) -> Result<()>,
) -> Result<()> {
    let allowance = Rc::new(Cell::new(MAX_HEADERS));
    let mut archive = tar::Archive::new(Guard { inner: stream, allowance: allowance.clone() });
    let mut entries = archive.entries().map_err(Error::corrupt)?;
    let mut count = 0;
    loop {
        allowance.set(MAX_HEADERS);
        let Some(entry) = entries.next() else { return Ok(()) };
        let mut entry = entry.map_err(Error::corrupt)?;
        count += 1;
        limits.check_entries(count)?;
        let kind = entry.header().entry_type();
        let info = EntryInfo {
            name: names::decode(&entry.path_bytes(), encoding),
            size: entry.size(),
            packed: None,
            modified: entry.header().mtime().ok().and_then(unix_time),
            is_dir: kind.is_dir(),
            encrypted: false,
        };
        allowance.set(u64::MAX);
        each(info, kind, &mut entry)?;
        // Finish reading skipped entries here, while the header allowance is lifted.
        io::copy(&mut entry, &mut io::sink()).map_err(Error::corrupt)?;
    }
}

pub(crate) fn list_stream(
    stream: Box<dyn Read>,
    encoding: NameEncoding,
    limits: &Limits,
    control: &Control,
    archive_size: u64,
) -> Result<Vec<EntryInfo>> {
    let mut all = Vec::new();
    let mut buf = vec![0; BUFFER];
    let mut total = 0u64;
    walk(stream, encoding, limits, |info, _, mut data| {
        loop {
            control.check()?;
            let n = fill(&mut data, &mut buf).map_err(Error::corrupt)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            limits.check_bytes(total, archive_size)?;
        }
        all.push(info);
        Ok(())
    })?;
    Ok(all)
}

pub(crate) fn extract_stream(
    path: &Path,
    compression: Compression,
    encoding: NameEncoding,
    limits: &Limits,
    out: &Output,
) -> Result<()> {
    pipeline::run(
        256,
        false,
        |send| {
            let mut buf = vec![0; BUFFER];
            walk(open_stream(path, compression)?, encoding, limits, |info, kind, mut data| {
                let plain = kind.is_file() || kind == EntryType::Continuous || kind == EntryType::GNUSparse;
                if !plain && !info.is_dir {
                    out.problem(&info.name, "links and special files are not created");
                    return Ok(());
                }
                let Some(safe) = out.accept(&info.name, info.is_dir) else { return Ok(()) };
                if info.is_dir {
                    return out.settle(&info.name, out.make_dir(&safe));
                }
                if info.size <= SMALL {
                    let mut bytes = Vec::with_capacity(info.size as usize);
                    data.take(info.size + 1).read_to_end(&mut bytes).map_err(Error::corrupt)?;
                    if bytes.len() as u64 != info.size {
                        return Err(Error::Corrupt("the archive ends early".into()));
                    }
                    return send((info, safe, bytes));
                }
                let mut file = match out.create(&safe) {
                    Ok(Some(f)) => f,
                    Ok(None) => return Ok(()),
                    Err(e) => return out.settle(&info.name, Err(e)),
                };
                // A damaged stream loses every later entry too, so failures here stop the job.
                file.copy(&mut data, &mut buf, info.size, |_| {})?;
                if file.written != info.size {
                    return Err(Error::Corrupt("the archive ends early".into()));
                }
                file.finish(info.modified)
            })
        },
        || (),
        |_, (info, safe, bytes): (EntryInfo, SafePath, Vec<u8>)| {
            out.settle(&info.name, write_file(&safe, &bytes, info.modified, out))
        },
        pipeline::drain,
    )
}

fn write_file(path: &SafePath, data: &[u8], modified: Option<SystemTime>, out: &Output) -> Result<()> {
    let Some(mut file) = out.create(path)? else { return Ok(()) };
    file.write(data)?;
    file.finish(modified)
}

// ---------------------------------------------------------------- indexed tar.zst

/// A file spread over several frames. Workers take turns so it is written front to back;
/// NTFS would otherwise zero-fill every gap.
struct Spanning<'a> {
    /// The open file (`None` before the start, or if it was refused) and the next offset.
    state: Mutex<(Option<OutFile<'a>>, u64)>,
    turn: Condvar,
}

struct Worker {
    zstd: Option<zstd::bulk::Decompressor<'static>>,
    packed: Vec<u8>,
    plain: Vec<u8>,
}

/// Tells waiting workers to give up, even if this one crashed instead of returning.
struct FailFlag<'a> {
    flag: &'a AtomicBool,
    ok: bool,
}

impl Drop for FailFlag<'_> {
    fn drop(&mut self) {
        if !self.ok {
            self.flag.store(true, Relaxed);
        }
    }
}

/// Entries that touch a frame, with their positions in the list.
fn items_in<'i>(items: &'i [Item], f: &Frame) -> impl Iterator<Item = (usize, &'i Item)> {
    let (first, end) = (items.partition_point(|i| i.end() <= f.start), f.end());
    items.iter().enumerate().skip(first).take_while(move |(_, i)| i.start < end)
}

pub(crate) fn extract_indexed<'a>(file: &File, index: &Index, out: &'a Output<'a>) -> Result<()> {
    out.control.bytes_total.store(index.items.iter().map(|i| i.size).sum(), Relaxed);
    let mut spanning: HashMap<usize, Spanning<'a>> = HashMap::new();
    for f in &index.frames {
        for (n, i) in items_in(&index.items, f).filter(|(_, i)| i.start >= f.start) {
            // Our writer never splits headers across frames. Refuse anything that does.
            if i.data_start() > f.end() {
                return Err(Error::Corrupt("the index is malformed".into()));
            }
            if i.data_start() + i.size > f.end() {
                spanning.insert(n, Spanning { state: Mutex::new((None, 0)), turn: Condvar::new() });
            }
        }
    }
    let failed = AtomicBool::new(false);
    let work = |w: &mut Worker, f: Frame| -> Result<()> {
        out.control.check()?;
        w.packed.resize(f.packed as usize, 0);
        read_exact_at(file, &mut w.packed, f.packed_start).map_err(Error::corrupt)?;
        w.plain.clear();
        w.plain.reserve(f.size as usize);
        let zstd = w.zstd.as_mut().ok_or_else(|| Error::corrupt("could not start the decoder"))?;
        zstd.decompress_to_buffer(w.packed.as_slice(), &mut w.plain).map_err(Error::corrupt)?;
        let plain = w.plain.as_slice();
        if plain.len() != f.size as usize {
            return Err(Error::Corrupt("a block has the wrong size".into()));
        }
        let mut covered = f.start;
        for (n, i) in items_in(&index.items, &f) {
            covered = i.end();
            let starts_here = i.start >= f.start;
            if starts_here {
                verify_header(i, &plain[(i.start - f.start) as usize..])?;
            }
            let from = i.data_start().max(f.start);
            let to = (i.data_start() + i.size).min(f.end());
            let data = if from < to { &plain[(from - f.start) as usize..(to - f.start) as usize] } else { &[] };
            match spanning.get(&n) {
                None if starts_here => out.settle(&i.name, write_whole(i, data, out))?,
                Some(span) if !data.is_empty() => write_part(span, i, from - i.data_start(), data, out, &failed)?,
                _ => {}
            }
        }
        // After the last entry only the tar end marker (zeros) may follow.
        if covered < f.end() && plain[(covered - f.start) as usize..].iter().any(|&b| b != 0) {
            return Err(Error::Corrupt("unlisted data at the end".into()));
        }
        Ok(())
    };
    pipeline::run(
        pipeline::threads() * 2,
        false,
        |send| index.frames.iter().copied().try_for_each(send),
        || Worker { zstd: zstd::bulk::Decompressor::new().ok(), packed: Vec::new(), plain: Vec::new() },
        |w, f| {
            let mut flag = FailFlag { flag: &failed, ok: false };
            let result = work(w, f);
            flag.ok = result.is_ok();
            result
        },
        pipeline::drain,
    )
}

/// The index said what this entry is; the tar header has to agree, or other tools would
/// see a different archive than the one we showed the user.
fn verify_header(item: &Item, plain: &[u8]) -> Result<()> {
    let headers = plain.get(..item.header_len as usize).ok_or_else(|| Error::corrupt("the index is malformed"))?;
    let mut archive = tar::Archive::new(headers);
    let entry = archive.entries().map_err(Error::corrupt)?.next();
    let entry = entry.ok_or_else(|| Error::corrupt("missing entry"))?.map_err(Error::corrupt)?;
    let kind = entry.header().entry_type();
    let same = entry.path_bytes().as_ref() == item.name.as_bytes()
        && entry.size() == item.size
        && entry.raw_file_position() == u64::from(item.header_len)
        && kind.is_dir() == item.is_dir
        && (kind.is_dir() || kind.is_file());
    if same { Ok(()) } else { Err(Error::Corrupt("the index does not match the contents".into())) }
}

fn write_whole(item: &Item, data: &[u8], out: &Output) -> Result<()> {
    match out.accept(&item.name, item.is_dir) {
        None => Ok(()),
        Some(path) if item.is_dir => out.make_dir(&path),
        Some(path) => write_file(&path, data, unix_time(item.mtime), out),
    }
}

fn write_part<'a>(
    span: &Spanning<'a>,
    item: &Item,
    offset: u64,
    data: &[u8],
    out: &'a Output<'a>,
    failed: &AtomicBool,
) -> Result<()> {
    let mut state = span.state.lock().unwrap_or_else(PoisonError::into_inner);
    while state.1 != offset {
        out.control.check()?;
        if failed.load(Relaxed) {
            // Another worker holds the real error; this one only needs to get out of the way.
            return Ok(());
        }
        state = span.turn.wait_timeout(state, Duration::from_millis(50)).unwrap_or_else(PoisonError::into_inner).0;
    }
    if offset == 0
        && let Some(path) = out.accept(&item.name, false)
    {
        match out.create(&path) {
            Ok(file) => state.0 = file,
            Err(e) => out.settle(&item.name, Err(e))?,
        }
    }
    // If the file could not be opened or written it was reported once; skip its later parts.
    if let Some(file) = &mut state.0
        && let Err(e) = file.write(data)
    {
        state.0 = None;
        out.settle(&item.name, Err(e))?;
    }
    state.1 = offset + data.len() as u64;
    if state.1 == item.size
        && let Some(file) = state.0.take()
    {
        out.settle(&item.name, file.finish(unix_time(item.mtime)))?;
    }
    span.turn.notify_all();
    Ok(())
}
