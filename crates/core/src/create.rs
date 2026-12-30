// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Archive creation. Big files are cut into pieces and small ones grouped, so both use all cores.

use crate::index::{self, Item};
use crate::output::{create_numbered, numbered, printable};
use crate::parts;
use crate::platform::{PATIENCE, read_exact_at, rename};
use crate::secret::{AES_FIELD, Password, Seal};
use crate::tidy::Unfinished;
use crate::{Control, Error, Result, pipeline};
use flate2::{Compress, Compression, FlushCompress, Status};
use rawzip::extra_fields::ExtraFieldId;
use rawzip::{CompressionMethod, DataDescriptorOutput, Header, ZipArchiveWriter, time::UtcDateTime};
use shoko_words::{fill, tr};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

mod own;
mod sevenz;
pub use own::create_shoko;
pub use sevenz::create_7z;

/// Independent zstd blocks. Bigger compresses slightly better; smaller uses less memory.
const FAST_CHUNK: usize = 4 << 20;
const ZIP_CHUNK: usize = 1 << 20;
const BATCH_FILES: usize = 256;

#[derive(Debug, Clone)]
pub struct CreateOptions {
    /// 1 to 9.
    pub zip_level: u32,
    /// 1 to 19.
    pub zstd_level: i32,
    /// For .7z, 1 to 9.
    pub lzma_level: u32,
    /// For .shoko: as small as possible. Packing and unpacking both take several times longer.
    pub strong: bool,
    /// For .shoko: about 5 % more, which `repair` needs to put a damaged archive right.
    pub repair: bool,
    /// AES-256. For .zip, .7z and .shoko only; the last two also hide the file names.
    pub password: Option<Password>,
    /// Puts everything inside this folder of the archive. Forward slashes, empty for none.
    pub folder: String,
    /// Cuts the archive into parts of this many bytes, if it is bigger.
    pub split: Option<u64>,
    /// The contents of this folder go in too. Where names clash, the inputs win and the file here is deleted.
    /// The second part gives folders their dates back, in seconds since 1970.
    pub base: Option<(PathBuf, HashMap<String, u64>)>,
    /// Names in lowercase that the archive already has. Files that need a number don't get one of these.
    pub taken: HashSet<String>,
}

impl Default for CreateOptions {
    fn default() -> Self {
        CreateOptions {
            zip_level: 6,
            zstd_level: 3,
            lzma_level: 5,
            strong: false,
            repair: false,
            password: None,
            folder: String::new(),
            split: None,
            base: None,
            taken: HashSet::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct CreateReport {
    /// The archive, or its first part.
    pub output: PathBuf,
    /// How many files the archive was cut into.
    pub parts: usize,
    pub files: u64,
    pub bytes_in: u64,
    pub bytes_out: u64,
    /// Files that could not be read and links that were left out.
    pub problems: Vec<String>,
    /// Harmless changes, such as a name Windows does not allow being adjusted.
    pub notes: Vec<String>,
}

type Problems = Mutex<Vec<String>>;

#[derive(Debug, Clone)]
struct Source {
    path: PathBuf,
    /// Forward slashes, no trailing slash.
    name: String,
    size: u64,
    mtime: u64,
    is_dir: bool,
}

fn unix_secs(meta: &fs::Metadata) -> u64 {
    let since = meta.modified().ok().and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok());
    since.map_or(0, |d| d.as_secs())
}

type Top = (PathBuf, String, fs::Metadata);

/// Files from different folders can have the same name. The second one gets a number, which is not in `taken`.
fn tell_apart(tops: &mut [Top], folder: &str, taken: &HashSet<String>, notes: &mut Vec<String>) {
    let mut all: HashSet<String> = tops.iter().map(|t| t.1.to_lowercase()).collect();
    let mut seen = HashSet::new();
    for (path, name, meta) in tops {
        if seen.insert(name.to_lowercase()) {
            continue;
        }
        let plain = path.file_name().unwrap_or_default().to_string_lossy();
        let number = |n| if meta.is_dir() { format!("{plain} ({n})") } else { numbered(&plain, n) };
        let full = |name: String| if folder.is_empty() { name } else { format!("{folder}/{name}") };
        let free = |n: &String| !taken.contains(&n.to_lowercase()) && all.insert(n.to_lowercase());
        *name = (2..).map(|n| full(number(n))).find(free).unwrap_or_default();
        let with: [(&str, &dyn std::fmt::Display); 2] = [("name", &printable(&plain)), ("saved", &printable(name))];
        notes.push(fill("there is more than one {name}, so one was saved as {saved}", &with));
    }
}

fn scan(
    inputs: &[PathBuf],
    folder: &str,
    control: &Control,
    problems: &mut Vec<String>,
    apart: impl FnOnce(&mut [Top]),
) -> Result<Vec<Source>> {
    let mut found = Vec::new();
    let mut stack = Vec::new();
    for input in inputs {
        let full = fs::canonicalize(input).map_err(|e| Error::io(input, e))?;
        let name = full.file_name().and_then(|n| n.to_str()).map(str::to_owned);
        let name =
            name.ok_or_else(|| Error::Unsupported(fill("{file} cannot be archived", &[("file", &input.display())])))?;
        let name = if folder.is_empty() { name } else { format!("{folder}/{name}") };
        let meta = fs::metadata(&full).map_err(|e| Error::io(input, e))?;
        stack.push((full, name, meta));
    }
    apart(&mut stack);
    stack.reverse();
    while let Some((path, name, meta)) = stack.pop() {
        control.check()?;
        let is_dir = meta.is_dir();
        if is_dir {
            let children = match fs::read_dir(&path) {
                Ok(c) => c,
                Err(e) => {
                    problems.push(format!("{name}: {e}"));
                    continue;
                }
            };
            for child in children {
                let child = child.map_err(|e| Error::io(&path, e))?;
                let file_name = child.file_name();
                let Some(text) = file_name.to_str() else {
                    problems.push(format!(
                        "{name}/{}: {}",
                        file_name.display(),
                        tr("the name is not valid text, skipped")
                    ));
                    continue;
                };
                let child_name = format!("{name}/{text}");
                match child.metadata() {
                    Ok(m) if m.file_type().is_symlink() => {
                        problems.push(format!("{child_name}: {}", tr("link, skipped")))
                    }
                    Ok(m) => stack.push((child.path(), child_name, m)),
                    Err(e) => problems.push(format!("{child_name}: {e}")),
                }
            }
        }
        let size = if is_dir { 0 } else { meta.len() };
        found.push(Source { size, mtime: unix_secs(&meta), path, name, is_dir });
    }
    Ok(found)
}

/// Adds the contents of `base`, dropping what the new sources replace.
fn join_base(
    base: &Path,
    mut sources: Vec<Source>,
    control: &Control,
    problems: &mut Vec<String>,
) -> Result<Vec<Source>> {
    let mut clash = None;
    sources.retain(|s| {
        let old = base.join(&s.name);
        match (s.is_dir, fs::symlink_metadata(&old)) {
            (_, Err(_)) => true,
            (true, Ok(m)) if m.is_dir() => false,
            (false, Ok(m)) if m.is_file() && fs::remove_file(&old).is_ok() => true,
            _ => {
                clash = Some(s.name.clone());
                true
            }
        }
    });
    if let Some(name) = clash {
        return Err(Error::Unsupported(fill(
            "replacing a folder with a file, or the other way round ({name})",
            &[("name", &name)],
        )));
    }
    let contents = fs::read_dir(base).and_then(|d| d.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>());
    let mut all = scan(&contents.map_err(|e| Error::io(base, e))?, "", control, problems, |_| {})?;
    all.append(&mut sources);
    Ok(all)
}

/// One slice of a big file.
struct Part {
    source: Source,
    file: Arc<File>,
    offset: u64,
    len: usize,
    compress: bool,
}

impl Part {
    fn is_last(&self) -> bool {
        self.offset + self.len as u64 == self.source.size
    }
    fn read(&self, buf: &mut Vec<u8>) -> Result<()> {
        buf.resize(self.len, 0);
        read_exact_at(&self.file, buf, self.offset).map_err(|e| Error::io(&self.source.path, e))
    }
}

enum Job {
    /// Several whole small files (or folders).
    Batch(Vec<Source>),
    Part(Part),
}

fn plan(
    sources: Vec<Source>,
    chunk: usize,
    sample: impl Fn(&File, u64) -> bool,
    problems: &Problems,
    send: &mut dyn FnMut(Job) -> Result<()>,
) -> Result<()> {
    let (mut batch, mut batch_size) = (Vec::new(), 0);
    for mut source in sources {
        if source.size <= chunk as u64 {
            if batch_size + source.size > chunk as u64 || batch.len() >= BATCH_FILES {
                send(Job::Batch(std::mem::take(&mut batch)))?;
                batch_size = 0;
            }
            batch_size += source.size;
            batch.push(source);
            continue;
        }
        // Opened here so an unreadable file is skipped cleanly before any of it is written.
        let opened = File::open(&source.path).and_then(|f| f.metadata().map(|m| (f, m.len())));
        let (file, size) = match opened {
            Ok((f, size)) => (Arc::new(f), size),
            Err(e) => {
                note(problems, &source, e);
                continue;
            }
        };
        source.size = size;
        if size == 0 {
            batch.push(source);
            continue;
        }
        let compress = sample(&file, size);
        let mut offset = 0;
        while offset < size {
            let len = (size - offset).min(chunk as u64) as usize;
            send(Job::Part(Part { source: source.clone(), file: file.clone(), offset, len, compress }))?;
            offset += len as u64;
        }
    }
    if batch.is_empty() { Ok(()) } else { send(Job::Batch(batch)) }
}

fn note(problems: &Problems, source: &Source, e: io::Error) {
    let text = format!("{}: {e}", printable(&source.name));
    problems.lock().unwrap_or_else(PoisonError::into_inner).push(text);
}

/// Samples a big file so videos and other already-compressed data are not squeezed for nothing.
fn looks_compressible(file: &File, size: u64) -> bool {
    const SAMPLE: usize = 64 << 10;
    let mut buf = vec![0; SAMPLE];
    (0..8u64).any(|i| {
        let offset = size.saturating_sub(SAMPLE as u64) / 7 * i;
        match read_exact_at(file, &mut buf, offset) {
            Ok(()) => zstd::bulk::compress(&buf, 1).map_or(true, |c| c.len() < SAMPLE * 97 / 100),
            Err(_) => true,
        }
    })
}

fn read_small(source: &Source, buf: &mut Vec<u8>) -> std::io::Result<()> {
    /// Small files can grow after they were counted, but this one goes into memory.
    const MOST: u64 = 64 << 20;
    buf.clear();
    if !source.is_dir {
        let most = source.size.max(MOST);
        File::open(&source.path)?.take(most + 1).read_to_end(buf)?;
        if buf.len() as u64 > most {
            buf.clear();
            return Err(io::Error::other(tr("it grew too much while it was being packed")));
        }
    }
    Ok(())
}

/// The archive being written, whole or in parts. Everything has a temporary name until it is complete,
/// and is deleted if it never is.
pub(crate) struct Sink<'a> {
    dir: &'a Path,
    name: &'a str,
    part: u64,
    files: Vec<(PathBuf, File)>,
    notes: Vec<Unfinished>,
    at: u64,
    len: u64,
}

impl<'a> Sink<'a> {
    pub(crate) fn new(dir: &'a Path, name: &'a str, split: Option<u64>) -> Result<Sink<'a>> {
        let part = split.map_or(u64::MAX, |s| s.max(64 << 10));
        let mut sink = Sink { dir, name, part, files: Vec::new(), notes: Vec::new(), at: 0, len: 0 };
        sink.add_part()?;
        Ok(sink)
    }

    fn add_part(&mut self) -> Result<()> {
        let made = create_numbered(self.dir, &crate::tidy::work_name("partial")?)?;
        self.notes.push(Unfinished::new(&made.0, None));
        self.files.push(made);
        Ok(())
    }

    pub(crate) fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            let (i, at) = ((offset / self.part) as usize, offset % self.part);
            let (now, rest) = buf.split_at_mut((self.part - at).min(buf.len() as u64) as usize);
            let (_, file) = self.files.get(i).ok_or(io::ErrorKind::UnexpectedEof)?;
            read_exact_at(file, now, at)?;
            offset += now.len() as u64;
            buf = rest;
        }
        Ok(())
    }

    /// The names its files have until it is complete.
    pub(crate) fn paths(&self) -> impl Iterator<Item = &Path> {
        self.files.iter().map(|f| f.0.as_path())
    }

    /// Gives every part its real name and returns the first.
    pub(crate) fn finish(mut self) -> Result<(PathBuf, usize)> {
        let files = std::mem::take(&mut self.files);
        let count = files.len();
        let name = |i: usize| match count {
            1 => self.dir.join(self.name),
            _ => self.dir.join(format!("{}.{:03}", self.name, i + 1)),
        };
        // Renaming would replace a file that appeared in the meantime.
        let taken = (0..count).map(name).find(|p| fs::symlink_metadata(p).is_ok());
        let mut result = taken.map_or(Ok(()), |p| Err(Error::io(&p, io::ErrorKind::AlreadyExists.into())));
        let temps: Vec<PathBuf> = files.into_iter().map(|(temp, _)| temp).collect();
        let mut done = 0;
        while done < count && result.is_ok() {
            result = rename(&temps[done], &name(done), false, &mut { PATIENCE }).map_err(|e| Error::io(&name(done), e));
            done += usize::from(result.is_ok());
        }
        if result.is_err() {
            (0..done).map(name).chain(temps.into_iter().skip(done)).for_each(|p| drop(fs::remove_file(p)));
        }
        result.map(|()| (name(0), count))
    }
}

impl Write for Sink<'_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let (i, offset) = (self.at / self.part, self.at % self.part);
        while self.files.len() as u64 <= i {
            if self.files.len() >= parts::MOST as usize {
                return Err(io::Error::other(tr("too many parts, choose a bigger size")));
            }
            self.add_part().map_err(io::Error::other)?;
        }
        let room = (self.part - offset).min(data.len() as u64) as usize;
        let file = &mut self.files[i as usize].1;
        file.seek(SeekFrom::Start(offset))?;
        let n = file.write(&data[..room])?;
        self.at += n as u64;
        self.len = self.len.max(self.at);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Sink<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
            SeekFrom::End(n) => self.len.checked_add_signed(n),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl Drop for Sink<'_> {
    fn drop(&mut self) {
        for (temp, file) in self.files.drain(..) {
            drop(file);
            let _ = fs::remove_file(temp);
        }
    }
}

/// Writes to a temporary name and only takes the final name once complete.
fn write_output(
    output: &Path,
    inputs: &[PathBuf],
    options: &CreateOptions,
    control: &Control,
    body: impl FnOnce(Vec<Source>, &mut BufWriter<Sink>, &Problems) -> Result<(u64, u64)>,
) -> Result<CreateReport> {
    let mut problems = Vec::new();
    // Scanned before the output exists, so an archive never tries to contain itself.
    let mut notes = Vec::new();
    let apart = |tops: &mut [Top]| tell_apart(tops, &options.folder, &options.taken, &mut notes);
    let mut sources = scan(inputs, &options.folder, control, &mut problems, apart)?;
    if let Some((base, dates)) = &options.base {
        let own = problems.len();
        sources = join_base(base, sources, control, &mut problems)?;
        // These come from the old archive, and may be nowhere else.
        if let Some(why) = problems.get(own) {
            return Err(Error::Unsupported(fill("leaving out a file that cannot be read ({why})", &[("why", why)])));
        }
        for s in sources.iter_mut().filter(|s| s.is_dir) {
            s.mtime = dates.get(&s.name).copied().unwrap_or(s.mtime);
        }
    }
    let skipped = problems.len();
    control.bytes_total.store(sources.iter().map(|s| s.size).sum(), Relaxed);
    let dir = match output.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let name = output.file_name().and_then(|n| n.to_str());
    let name = name.ok_or_else(|| Error::Unsupported(tr("invalid output name").into()))?;
    // A leftover part of another archive would be taken for one of this.
    if output.exists() || (options.split.is_some() && parts::taken(dir, name)) {
        return Err(Error::io(output, io::ErrorKind::AlreadyExists.into()));
    }
    let problems = Mutex::new(problems);
    let mut writer = BufWriter::with_capacity(1 << 20, Sink::new(dir, name, options.split)?);
    let totals = body(sources, &mut writer, &problems);
    // Taken apart by hand: dropping it would write out the rest of a cancelled archive.
    let sink = match totals.is_ok() {
        true => writer.into_inner().map_err(|e| Error::io(output, e.into_error()))?,
        false => writer.into_parts().0,
    };
    let (files, bytes_in) = totals?;
    let problems = problems.into_inner().unwrap_or_else(PoisonError::into_inner);
    // Leaving out a file that replaced an older one would lose both.
    if let (Some(_), Some(why)) = (&options.base, problems.get(skipped)) {
        return Err(Error::Unsupported(fill("leaving out a file that cannot be read ({why})", &[("why", why)])));
    }
    let bytes_out = sink.len;
    let (output, parts) = sink.finish()?;
    Ok(CreateReport { output, parts, files, bytes_in, bytes_out, problems, notes })
}

// ---------------------------------------------------------------- .zip

struct ZipPiece {
    /// Set on an entry's first piece.
    start: Option<Source>,
    data: Vec<u8>,
    crc: crc32fast::Hasher,
    size: u64,
    last: bool,
    /// Encrypts this piece and the ones after it. Entries of one piece are already done.
    seal: Option<Seal>,
}

/// Compressors are reused: setting one up costs more than compressing a small file.
struct ZipWorker<'a> {
    password: Option<&'a Password>,
    buf: Vec<u8>,
    squeeze: Compress,
    store: Compress,
}

impl ZipWorker<'_> {
    fn new(level: u32, password: Option<&Password>) -> ZipWorker<'_> {
        let compress = |level| Compress::new(Compression::new(level), false);
        ZipWorker { password, buf: Vec::new(), squeeze: compress(level), store: compress(0) }
    }

    /// Turns the contents of `buf` into the next piece of an entry.
    fn piece(&mut self, start: Option<Source>, compress: bool, last: bool) -> Result<ZipPiece> {
        let mut crc = crc32fast::Hasher::new();
        crc.update(&self.buf);
        let z = if compress { &mut self.squeeze } else { &mut self.store };
        let mut data = deflate(z, &self.buf, last)?;
        let mut seal = match self.password {
            Some(p) if start.as_ref().is_some_and(|s| !s.is_dir) => Some(Seal::new(p)?),
            _ => None,
        };
        if last && let Some(mut seal) = seal.take() {
            seal.encrypt(&mut data)?;
            data.splice(0..0, std::mem::take(&mut seal.head));
            data.extend(seal.tag());
        }
        Ok(ZipPiece { start, data, crc, size: self.buf.len() as u64, last, seal })
    }
}

/// Raw deflate. Every piece but the last ends on a byte boundary, so pieces compressed on
/// different cores can simply be joined into one valid stream.
fn deflate(z: &mut Compress, input: &[u8], last: bool) -> Result<Vec<u8>> {
    z.reset();
    let mut out = Vec::with_capacity(input.len() / 2 + 64);
    let flush = if last { FlushCompress::Finish } else { FlushCompress::Sync };
    loop {
        if out.capacity() - out.len() < 64 {
            out.reserve(out.capacity().max(4096));
        }
        let used = z.total_in() as usize;
        let status = z.compress_vec(&input[used..], &mut out, flush).map_err(Error::corrupt)?;
        // A flush is complete once all input is taken and there is output space to spare.
        let flushed = !last && z.total_in() as usize == input.len() && out.len() < out.capacity();
        if status == Status::StreamEnd || flushed {
            return Ok(out);
        }
    }
}

pub fn create_zip(
    output: &Path,
    inputs: &[PathBuf],
    options: &CreateOptions,
    control: &Control,
) -> Result<CreateReport> {
    let level = options.zip_level.clamp(1, 9);
    let work = |w: &mut ZipWorker, job: Job, problems: &Problems| -> Result<Vec<ZipPiece>> {
        control.check()?;
        let mut pieces = Vec::new();
        match job {
            Job::Batch(batch) => {
                for source in batch {
                    control.set_current(&source.name);
                    if let Err(e) = read_small(&source, &mut w.buf) {
                        note(problems, &source, e);
                        continue;
                    }
                    pieces.push(w.piece(Some(source), true, true)?);
                    control.bytes_done.fetch_add(w.buf.len() as u64, Relaxed);
                }
            }
            Job::Part(part) => {
                control.set_current(&part.source.name);
                part.read(&mut w.buf)?;
                let (compress, last) = (part.compress, part.is_last());
                pieces.push(w.piece((part.offset == 0).then_some(part.source), compress, last)?);
                control.bytes_done.fetch_add(w.buf.len() as u64, Relaxed);
            }
        }
        Ok(pieces)
    };
    write_output(output, inputs, options, control, |sources, writer, problems| {
        let (mut files, mut total) = (0, 0);
        pipeline::run(
            pipeline::threads() * 8,
            true,
            |send| plan(sources, ZIP_CHUNK, looks_compressible, problems, send),
            || ZipWorker::new(level, options.password.as_ref()),
            |w, job| work(w, job, problems),
            |next| {
                let mut zip = ZipArchiveWriter::new(&mut *writer);
                let mut queue = Vec::new().into_iter();
                let mut pull = || -> Result<Option<ZipPiece>> {
                    loop {
                        if let Some(p) = queue.next() {
                            return Ok(Some(p));
                        }
                        let Some(more) = next()? else { return Ok(None) };
                        queue = more.into_iter();
                    }
                };
                while let Some(mut piece) = pull()? {
                    let source = piece.start.take().ok_or_else(|| Error::corrupt(tr("pieces out of order")))?;
                    let time = UtcDateTime::from_unix(source.mtime as i64);
                    if source.is_dir {
                        let name = format!("{}/", source.name);
                        zip.new_dir(name.as_str()).last_modified(time).create().map_err(Error::corrupt)?;
                        continue;
                    }
                    // Always deflate, even for data that does not shrink: "stored" entries written
                    // as a stream are refused by some other tools.
                    let entry = zip.new_file(source.name.as_str()).last_modified(time);
                    let entry = match options.password {
                        Some(_) => entry
                            .compression_method(CompressionMethod::AES)
                            .encrypted(true)
                            .extra_field(ExtraFieldId::AES, &AES_FIELD, Header::default())
                            .map_err(Error::corrupt)?,
                        None => entry.compression_method(CompressionMethod::DEFLATE),
                    };
                    let (mut entry, _) = entry.start().map_err(Error::corrupt)?;
                    let mut seal = piece.seal.take();
                    if let Some(seal) = &seal {
                        entry.write_all(&seal.head).map_err(|e| Error::io(output, e))?;
                    }
                    let mut crc = crc32fast::Hasher::new();
                    let mut size = 0;
                    loop {
                        if let Some(seal) = &mut seal {
                            seal.encrypt(&mut piece.data)?;
                        }
                        entry.write_all(&piece.data).map_err(|e| Error::io(output, e))?;
                        crc.combine(&piece.crc);
                        size += piece.size;
                        if piece.last {
                            break;
                        }
                        piece = pull()?.ok_or(Error::Cancelled)?;
                    }
                    if let Some(seal) = seal {
                        entry.write_all(&seal.tag()).map_err(|e| Error::io(output, e))?;
                    }
                    // A checksum of the contents would give away what is inside. The signature replaces it.
                    let crc = if options.password.is_some() { 0 } else { crc.finalize() };
                    entry.finish(DataDescriptorOutput::new(crc, size)).map_err(Error::corrupt)?;
                    files += 1;
                    total += size;
                    control.files_done.fetch_add(1, Relaxed);
                }
                zip.finish().map_err(Error::corrupt)?;
                Ok(())
            },
        )?;
        Ok((files, total))
    })
}

// ---------------------------------------------------------------- indexed .tar.zst

/// Appends the tar headers for one entry and describes it for the index.
fn tar_headers(out: &mut Vec<u8>, source: &Source, size: u64) -> Item {
    let start = out.len();
    let name = if source.is_dir { format!("{}/", source.name) } else { source.name.clone() };
    let plain = name.is_ascii() && name.len() <= 100;
    let mut extra = Vec::new();
    if !plain {
        // The one tar name field that is defined to be UTF-8, so Japanese names survive anywhere.
        pax_record(&mut extra, "path", &name);
    }
    if size >= 8 << 30 {
        pax_record(&mut extra, "size", &size.to_string());
    }
    if !extra.is_empty() {
        out.extend_from_slice(&tar_block("pax-header", tar::EntryType::XHeader, extra.len() as u64, 0));
        out.extend_from_slice(&extra);
        out.resize(start + 512 + extra.len().next_multiple_of(512), 0);
    }
    let kind = if source.is_dir { tar::EntryType::Directory } else { tar::EntryType::Regular };
    let short = if plain { name.as_str() } else { "long-name" };
    out.extend_from_slice(&tar_block(short, kind, size, source.mtime));
    let header_len = (out.len() - start) as u32;
    Item { start: start as u64, header_len, size, mtime: source.mtime, is_dir: source.is_dir, name }
}

/// `name` must be at most 100 bytes.
fn tar_block(name: &str, kind: tar::EntryType, size: u64, mtime: u64) -> [u8; 512] {
    let mut header = tar::Header::new_ustar();
    header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
    header.set_entry_type(kind);
    header.set_mode(if kind.is_dir() { 0o755 } else { 0o644 });
    header.set_uid(0);
    header.set_gid(0);
    header.set_size(size);
    header.set_mtime(mtime);
    header.set_cksum();
    *header.as_bytes()
}

/// `"<length> key=value\n"`, where the length counts its own digits.
fn pax_record(out: &mut Vec<u8>, key: &str, value: &str) {
    let rest = key.len() + value.len() + 3;
    let mut len = rest + 1;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    out.extend_from_slice(format!("{len} {key}={value}\n").as_bytes());
}

struct FastPiece {
    frame: Vec<u8>,
    plain: u32,
    /// Starts are relative to this piece.
    items: Vec<Item>,
}

#[derive(Default)]
struct FastWorker {
    zstd: Option<zstd::bulk::Compressor<'static>>,
    plain: Vec<u8>,
    buf: Vec<u8>,
}

impl FastWorker {
    fn new(level: i32) -> FastWorker {
        let mut zstd = zstd::bulk::Compressor::new(level).ok();
        if zstd.as_mut().is_some_and(|z| z.include_checksum(true).is_err()) {
            zstd = None;
        }
        FastWorker { zstd, ..Default::default() }
    }

    fn run(&mut self, job: Job, control: &Control, problems: &Problems) -> Result<FastPiece> {
        control.check()?;
        let (plain, buf) = (&mut self.plain, &mut self.buf);
        plain.clear();
        let mut items = Vec::new();
        match job {
            Job::Batch(batch) => {
                for source in batch {
                    control.set_current(&source.name);
                    if let Err(e) = read_small(&source, buf) {
                        note(problems, &source, e);
                        continue;
                    }
                    items.push(tar_headers(plain, &source, buf.len() as u64));
                    plain.extend_from_slice(buf);
                    plain.resize(plain.len().next_multiple_of(512), 0);
                    control.bytes_done.fetch_add(buf.len() as u64, Relaxed);
                }
            }
            Job::Part(part) => {
                if part.offset == 0 {
                    items.push(tar_headers(plain, &part.source, part.source.size));
                }
                control.set_current(&part.source.name);
                part.read(buf)?;
                plain.extend_from_slice(buf);
                if part.is_last() {
                    let size = part.source.size;
                    plain.resize(plain.len() + (size.next_multiple_of(512) - size) as usize, 0);
                }
                control.bytes_done.fetch_add(buf.len() as u64, Relaxed);
            }
        }
        let size =
            u32::try_from(plain.len()).map_err(|_| Error::Unsupported(tr("a file grew while being read").into()))?;
        let zstd = self.zstd.as_mut().ok_or_else(|| Error::corrupt(tr("could not start the compressor")))?;
        let frame = if size == 0 { Vec::new() } else { zstd.compress(plain).map_err(Error::corrupt)? };
        Ok(FastPiece { frame, plain: size, items })
    }
}

pub fn create_fast(
    output: &Path,
    inputs: &[PathBuf],
    options: &CreateOptions,
    control: &Control,
) -> Result<CreateReport> {
    // Never quietly write something unprotected.
    if options.password.is_some() {
        return Err(Error::Unsupported(tr("passwords on .tar.zst, use 7z or zip").into()));
    }
    let level = options.zstd_level.clamp(1, 19);
    write_output(output, inputs, options, control, |sources, writer, problems| {
        let (mut frames, mut items) = (Vec::new(), Vec::<Item>::new());
        let mut position = 0u64;
        pipeline::run(
            pipeline::threads() * 2,
            true,
            // Always compressed, so there is nothing to find out. On a hard disk the samples would cost a lot.
            |send| plan(sources, FAST_CHUNK, |_, _| true, problems, send),
            || FastWorker::new(level),
            |worker, job| worker.run(job, control, problems),
            |next| {
                while let Some(piece) = next()? {
                    if piece.plain == 0 {
                        continue;
                    }
                    writer.write_all(&piece.frame).map_err(|e| Error::io(output, e))?;
                    frames.push((piece.frame.len() as u32, piece.plain));
                    control.files_done.fetch_add(piece.items.len() as u64, Relaxed);
                    items.extend(piece.items.into_iter().map(|i| Item { start: i.start + position, ..i }));
                    position += u64::from(piece.plain);
                }
                Ok(())
            },
        )?;
        // The end-of-archive marker every tar file needs.
        let end = zstd::bulk::compress(&[0; 1024], 1).map_err(Error::corrupt)?;
        frames.push((end.len() as u32, 1024));
        let index = index::encode(&frames, &items)?;
        writer.write_all(&end).and_then(|()| writer.write_all(&index)).map_err(|e| Error::io(output, e))?;
        let files = items.iter().filter(|i| !i.is_dir).count() as u64;
        Ok((files, items.iter().map(|i| i.size).sum()))
    })
}
