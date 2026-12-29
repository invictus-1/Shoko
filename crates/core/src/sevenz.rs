// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! 7z reading. Blocks are unpacked side by side, long LZMA2 streams are split over all cores, and
//! small files are written by a pool because creating files is the slowest part on Windows.

use crate::extract::EntryInfo;
use crate::output::{BUFFER, Output, fill};
use crate::parts::Parts;
use crate::sanitize::SafePath;
use crate::secret::Password;
use crate::{Error, Limits, Result, pipeline};
use lzma_rust2::Lzma2Reader;
use sevenz_rust2::{Archive, ArchiveEntry, BlockDecoder, EncoderMethod, Error as LibError, Password as LibPassword};
use shoko_words::{self as words, tr};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

const MB: u64 = 1 << 20;
/// Where the packed data starts.
const DATA_START: u64 = 32;
/// Files up to this size go to the writer pool.
const SMALL: u64 = 256 << 10;
/// LZMA2 blocks with less to unpack than this are not worth splitting.
const SPLIT_FROM: u64 = 64 * MB;
const LOST: &str = words::key("lost, the data before it is damaged");
/// The largest dictionary we open. 7-Zip itself rarely goes past 1 GB.
const MAX_DICTIONARY: u64 = 2048 * MB;

/// Memory for dictionaries and buffers while packing or unpacking 7z. Grows with the number of
/// cores, because computers with many cores have the memory to match.
pub(crate) fn memory_budget() -> u64 {
    pipeline::threads() as u64 * 256 * MB
}

static ROOM: AtomicU64 = AtomicU64::new(0);

/// Tells Shoko how much memory is free right now. A 7z may use half of it. More keeps more cores busy
/// while packing, and less keeps the computer usable.
pub fn set_free_memory(bytes: u64) {
    ROOM.store((bytes / 2).max(1), Relaxed);
}

/// Like `workers_for`, for packing.
pub(crate) fn packers_for(each: u64) -> usize {
    ((pack_budget() / each.max(1)) as usize).clamp(1, pipeline::threads())
}

/// Memory all packers together may take.
pub(crate) fn pack_budget() -> u64 {
    match ROOM.load(Relaxed) {
        0 => memory_budget(),
        room => room,
    }
}

/// How many jobs of `each` bytes may run at once.
pub(crate) fn workers_for(each: u64) -> usize {
    ((unpack_budget() / each.max(1)) as usize).clamp(1, pipeline::threads())
}

/// Memory all of them together may take while unpacking.
pub(crate) fn unpack_budget() -> u64 {
    match ROOM.load(Relaxed) {
        0 => memory_budget(),
        room => memory_budget().min(room),
    }
}

pub(crate) struct SevenZ {
    path: PathBuf,
    archive: Archive,
    password: LibPassword,
}

/// The files of one block that are needed, in stream order.
struct Block {
    index: usize,
    files: Vec<usize>,
    /// Bytes up to the end of the last wanted file.
    needed: u64,
}

struct Small {
    file: usize,
    data: Vec<u8>,
}

/// Everything the threads share while unpacking.
struct Job<'a> {
    files: &'a [ArchiveEntry],
    /// Where each file goes. `None` for files that are not wanted.
    paths: &'a [Option<SafePath>],
    out: &'a Output<'a>,
    send: Mutex<&'a mut (dyn FnMut(Small) -> Result<()> + Send)>,
}

impl SevenZ {
    pub fn open(path: &Path, password: Option<&Password>, limits: &Limits) -> Result<SevenZ> {
        let file = Parts::open(path)?;
        let size = file.len();
        // A tiny file must not be able to claim a gigantic file list. The same number limits the dictionary
        // the list was packed with, which is 8 MB in ours.
        let limit = size.saturating_mul(16).saturating_add(10 * MB).min(256 * MB);
        let mut reader = BufReader::new(file);
        let mut read = |p: &LibPassword| Archive::read_with_memory_limit(&mut reader, p, (limit / 1024) as usize);
        let password = password.map_or_else(LibPassword::empty, |p| LibPassword::from(p.text()));
        let archive = match read(&password) {
            // With an encrypted file list, a wrong password looks like damage.
            Err(_)
                if !password.is_empty() && matches!(read(&LibPassword::empty()), Err(LibError::PasswordRequired)) =>
            {
                return Err(Error::Password { wrong: true });
            }
            result => result.map_err(library_error)?,
        };
        limits.check_entries(archive.files.len() as u64)?;
        Ok(SevenZ { path: path.to_owned(), archive, password })
    }

    pub fn list(&self) -> Vec<EntryInfo> {
        let map = &self.archive.stream_map.file_block_index;
        let mut per_block = vec![0u32; self.archive.blocks.len()];
        for (f, block) in self.archive.files.iter().zip(map) {
            if let (true, Some(b)) = (f.has_stream, *block) {
                per_block[b] += 1;
            }
        }
        let info = |(i, f): (usize, &ArchiveEntry)| {
            // Files packed together have no packed size of their own.
            let alone = map[i].is_some_and(|b| per_block[b] == 1);
            EntryInfo {
                name: f.name.clone(),
                size: size(f),
                packed: (f.has_stream && alone).then_some(f.compressed_size),
                modified: modified(f),
                is_dir: f.is_directory,
                encrypted: f.has_stream && self.archive.is_file_encrypted(i),
            }
        };
        self.archive.files.iter().enumerate().map(info).collect()
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        let files = &self.archive.files;
        self.try_password(out)?;
        out.expect(files.iter().map(|f| (f.name.as_str(), size(f))));
        let mut paths = Vec::with_capacity(files.len());
        for f in files {
            let mut path = out.accept(&f.name, f.is_directory);
            let refuse = |why: &str| Err(Error::Unsupported(why.into()));
            let result = match &path {
                None => Ok(()),
                Some(_) if f.is_anti_item => refuse(tr("only marks a deleted file")),
                Some(p) if f.is_directory => out.make_dir(p),
                Some(_) if is_link(f) => refuse(tr("links inside archives are not created")),
                Some(_) => Ok(()),
            };
            if result.is_err() || f.is_directory {
                path = None;
            }
            out.settle(&f.name, result)?;
            paths.push(path);
        }
        let (blocks, empty) = self.plan(&paths)?;

        pipeline::run(
            1024,
            false,
            |send| {
                let job = Job { files, paths: &paths, out, send: Mutex::new(send) };
                for file in empty {
                    job.hand_over(Small { file, data: Vec::new() })?;
                }
                self.unpack(blocks, &job)
            },
            || (),
            |(), small: Small| {
                let Some(path) = &paths[small.file] else { return Ok(()) };
                let f = &files[small.file];
                let write = || {
                    let mut file = out.create(path)?;
                    file.write(&small.data)?;
                    file.finish(modified(f))
                };
                out.settle(&f.name, write())
            },
            pipeline::drain,
        )
    }

    /// Asks for a password before anything is written, and tries it on one file: the smallest that
    /// is first in its block.
    fn try_password(&self, out: &Output) -> Result<()> {
        let map = &self.archive.stream_map.file_block_index;
        let mut seen = None;
        let mut best: Option<(u64, usize)> = None;
        let mut first = None;
        for (i, f) in self.archive.files.iter().enumerate().filter(|(_, f)| f.has_stream) {
            let (Some(block), true) = (map[i], self.archive.is_file_encrypted(i)) else { continue };
            if seen != Some(block) {
                (seen, first) = (Some(block), Some((f.size, block)));
            }
            if first.is_some() && out.wants(&f.name) {
                best = [best, first.take()].into_iter().flatten().min();
            }
        }
        let Some((_, block)) = best else { return Ok(()) };
        if self.password.is_empty() {
            return Err(Error::Password { wrong: false });
        }
        let file = Parts::open(&self.path)?;
        let mut source = BufReader::with_capacity(64 << 10, file);
        let decoder = self.decoder(block, &mut source);
        // A wrong password fails at once in compressed data. Stored data needs its checksum.
        let result = decoder.for_each_entries(&mut |entry, reader| {
            if entry.has_stream {
                io::copy(&mut reader.take(64 * MB), &mut io::sink())?;
            }
            Ok(!entry.has_stream)
        });
        result.map(drop).map_err(|e| match library_error(e) {
            Error::Corrupt(_) => Error::Password { wrong: true },
            e => e,
        })
    }

    fn decoder<'a>(&'a self, block: usize, source: &'a mut BufReader<Parts>) -> BlockDecoder<'a, BufReader<Parts>> {
        // The library's own threads could be made to use unlimited memory, so it gets one.
        let limit = (MAX_DICTIONARY / 1024) as usize + 1024;
        BlockDecoder::new_with_memory_limit(1, limit, block, &self.archive, &self.password, source)
    }

    /// Groups wanted files by block, and lists the wanted files that have no data.
    fn plan(&self, paths: &[Option<SafePath>]) -> Result<(Vec<Block>, Vec<usize>)> {
        let (mut blocks, mut empty): (Vec<Block>, _) = (Vec::new(), Vec::new());
        let mut at = 0u64;
        // Files waiting to see whether a wanted one follows them in the same block.
        let mut before = Vec::new();
        let mut current = None;
        for (i, f) in self.archive.files.iter().enumerate() {
            if !f.has_stream {
                if paths[i].is_some() {
                    empty.push(i);
                }
                continue;
            }
            let index = self.archive.stream_map.file_block_index[i];
            let index = index.ok_or_else(|| Error::corrupt(tr("a file has no data")))?;
            if current != Some(index) {
                (current, at) = (Some(index), 0);
                before.clear();
            }
            at = at.saturating_add(f.size);
            before.push(i);
            if paths[i].is_none() {
                continue;
            }
            if blocks.last().is_none_or(|b| b.index != index) {
                blocks.push(Block { index, files: Vec::new(), needed: 0 });
            }
            if let Some(block) = blocks.last_mut() {
                block.files.append(&mut before);
                block.needed = at;
            }
        }
        Ok((blocks, empty))
    }

    fn unpack(&self, blocks: Vec<Block>, job: &Job) -> Result<()> {
        let (mut split, mut whole): (Vec<_>, Vec<_>) =
            blocks.into_iter().partition(|b| b.needed > SPLIT_FROM && self.lzma2_only(b).is_some());
        if split.len() > pipeline::threads() / 2 {
            whole.append(&mut split);
        }
        whole.sort_by_key(|b| std::cmp::Reverse(b.needed));
        std::thread::scope(|scope| {
            let side = scope.spawn(|| self.unpack_whole(&whole, job));
            let main = self.unpack_split(&split, job);
            side.join().unwrap_or_else(|_| Err(Error::corrupt(tr("the decoder failed")))).and(main)
        })
    }

    /// One core per block.
    fn unpack_whole(&self, blocks: &[Block], job: &Job) -> Result<()> {
        if blocks.is_empty() {
            return Ok(());
        }
        let memory = blocks.iter().map(|b| self.dictionary(b)).max().unwrap_or(0);
        pipeline::run(
            workers_for(memory + MB),
            false,
            |send| blocks.iter().try_for_each(send),
            || (Parts::open(&self.path).map(|f| BufReader::with_capacity(64 << 10, f)), vec![0; BUFFER]),
            |(source, buf), block: &Block| {
                let source = source.as_mut().map_err(Error::corrupt)?;
                let (mut done, mut stopped, mut mismatch) = (0, None, false);
                let decoder = self.decoder(block.index, source);
                // A panic in here is turned into an error by the pipeline and would stop the whole job.
                let result = decoder.for_each_entries(&mut |entry, mut reader| {
                    if !entry.has_stream {
                        return Ok(true);
                    }
                    let Some(&file) = block.files.get(done) else { return Ok(false) };
                    match job.one(file, &mut reader, buf) {
                        Ok(good) => mismatch = !good,
                        Err(e) => {
                            stopped = Some(e);
                            return Err(LibError::Other("stopped".into()));
                        }
                    }
                    done += 1;
                    if mismatch {
                        // Already reported, and the library refuses to go on after a bad checksum.
                        return Ok(false);
                    }
                    // The library reads to the end of a block to check it. Only useful if we need all of it.
                    Ok(done < block.files.len() || self.is_last(file, block.index))
                });
                if mismatch {
                    block.files[done..].iter().for_each(|&i| job.fail(i, tr(LOST)));
                    return Ok(());
                }
                let error = match (stopped, result) {
                    (Some(e), _) => e,
                    (None, Err(e)) => library_error(e),
                    (None, Ok(_)) if done < block.files.len() => Error::corrupt(tr("data is missing")),
                    (None, Ok(_)) => return Ok(()),
                };
                job.broken(block, done, error)
            },
            pipeline::drain,
        )
    }

    fn is_last(&self, file: usize, block: usize) -> bool {
        let map = &self.archive.stream_map.file_block_index;
        let mut rest = self.archive.files.iter().zip(map).skip(file + 1).take_while(|(_, b)| **b == Some(block));
        !rest.any(|(f, _)| f.has_stream)
    }

    /// Rough memory needed to decode a block.
    fn dictionary(&self, block: &Block) -> u64 {
        let need = |c: &sevenz_rust2::Coder| match c.encoder_method_id() {
            EncoderMethod::ID_LZMA2 => lzma2_dictionary(c.properties()).unwrap_or(0),
            EncoderMethod::ID_LZMA | EncoderMethod::ID_PPMD => {
                let size = c.properties().get(1..5).and_then(|b| b.try_into().ok());
                size.map_or(0, |b| u32::from_le_bytes(b).into())
            }
            EncoderMethod::ID_ZSTD => 128 * MB,
            _ => MB,
        };
        self.archive.blocks[block.index].coders.iter().map(need).fold(0, u64::saturating_add)
    }

    /// The dictionary size if a block is plain LZMA2 and every file can be verified.
    fn lzma2_only(&self, block: &Block) -> Option<u32> {
        let [coder] = self.archive.blocks[block.index].coders.as_slice() else { return None };
        if coder.encoder_method_id() != EncoderMethod::ID_LZMA2
            || block.files.iter().any(|&i| !self.archive.files[i].has_crc)
        {
            return None;
        }
        let size = lzma2_dictionary(coder.properties())?;
        // Splitting only pays off if at least two pieces fit in memory.
        (size * 10 <= memory_budget()).then_some(size as u32)
    }

    /// LZMA2 streams from 7-Zip restart every so often. Those pieces are unpacked in parallel and
    /// handed back in order. A piece too long to hold in memory is decoded as a plain stream.
    fn unpack_split(&self, blocks: &[Block], job: &Job) -> Result<()> {
        let Some(dictionary) = blocks.iter().filter_map(|b| self.lzma2_only(b)).max() else { return Ok(()) };
        let max_piece = (u64::from(dictionary) * 4).max(SPLIT_FROM);
        let stop = AtomicBool::new(false);
        pipeline::run(
            workers_for(max_piece + u64::from(dictionary)),
            true,
            |send| blocks.iter().enumerate().try_for_each(|(i, b)| self.find_pieces(i, b, max_piece, send)),
            || Parts::open(&self.path),
            |file, piece: Piece| {
                if piece.unpacked == 0 {
                    return Ok((piece, Ok(Vec::new())));
                }
                let mut decode = || -> Result<Vec<u8>> {
                    let file = file.as_mut().map_err(Error::corrupt)?;
                    let mut reader = piece.reader(file).map_err(Error::corrupt)?;
                    let mut data = vec![0; piece.unpacked as usize];
                    for part in data.chunks_mut(MB as usize) {
                        job.out.control.check()?;
                        if stop.load(Relaxed) {
                            return Err(Error::Cancelled);
                        }
                        reader.read_exact(part).map_err(Error::corrupt)?;
                    }
                    Ok(data)
                };
                match decode() {
                    Err(e) if e.is_fatal() => Err(e),
                    data => Ok((piece, data)),
                }
            },
            |next| {
                let mut buf = vec![0; BUFFER];
                let mut pieces = Pieces { next, path: &self.path, block: 0, now: None, waiting: None, fatal: None };
                let mut all = || {
                    for (i, block) in blocks.iter().enumerate() {
                        (pieces.block, pieces.now) = (i, None);
                        for (done, &file) in block.files.iter().enumerate() {
                            if let Err(e) = job.one(file, &mut pieces, &mut buf) {
                                job.broken(block, done, pieces.fatal.take().unwrap_or(e))?;
                                break;
                            }
                        }
                    }
                    Ok(())
                };
                let result = all();
                // Lets workers give up at once instead of finishing pieces nobody wants.
                stop.store(true, Relaxed);
                result
            },
        )
    }

    /// Walks the chunk headers. Reading through a buffer also warms Windows' cache for the workers.
    fn find_pieces(
        &self,
        block: usize,
        b: &Block,
        max_piece: u64,
        send: &mut (dyn FnMut(Piece) -> Result<()> + Send),
    ) -> Result<()> {
        let Some(dictionary) = self.lzma2_only(b) else { return Ok(()) };
        let map = &self.archive.stream_map;
        let stream = map.block_first_pack_stream_index()[b.index];
        let start = [self.archive.pack_pos(), map.pack_stream_offsets()[stream]];
        let start = start.into_iter().fold(DATA_START, u64::saturating_add);
        let end = start.saturating_add(self.archive.pack_sizes()[stream]);
        let file = Parts::open(&self.path)?;
        let mut headers = Headers { file, buf: vec![0; MB as usize], start: 0, len: 0 };

        let mut piece = Piece { block, start, end: start, unpacked: 0, dictionary };
        let mut found = 0;
        loop {
            // After damage the stream simply ends, and the files in the rest of it get reported.
            let Some((restarts, packed, unpacked)) = headers.chunk(piece.end, end) else {
                return match piece.unpacked {
                    0 => Ok(()),
                    _ => send(piece),
                };
            };
            if restarts && piece.unpacked > 0 {
                let next = Piece { start: piece.end, unpacked: 0, ..piece };
                send(std::mem::replace(&mut piece, next))?;
            }
            piece.end += packed;
            piece.unpacked += unpacked;
            found += unpacked;
            if found >= b.needed && piece.unpacked <= max_piece {
                return send(piece);
            }
            if piece.unpacked > max_piece {
                return send(Piece { end, unpacked: 0, ..piece });
            }
        }
    }
}

impl Job<'_> {
    fn hand_over(&self, small: Small) -> Result<()> {
        (self.send.lock().unwrap_or_else(PoisonError::into_inner))(small)
    }

    fn fail(&self, file: usize, why: &str) {
        if self.paths[file].is_some() {
            self.out.problem(&self.files[file].name, why);
        }
    }

    /// Reads exactly one file from the stream. An error means the stream itself is unusable (or the
    /// job must stop); anything wrong with only this file is reported here. False if its checksum was wrong.
    fn one(&self, index: usize, from: &mut dyn Read, buf: &mut [u8]) -> Result<bool> {
        let f = &self.files[index];
        let mut crc = crc32fast::Hasher::new();
        let matches = |crc: crc32fast::Hasher| !f.has_crc || u64::from(crc.finalize()) == f.crc;
        let mismatch = || {
            self.out.problem(&f.name, Error::Corrupt(tr("checksum does not match").into()));
            Ok(false)
        };
        let ended = || Error::corrupt(tr("the data ends too early"));
        let path = self.paths[index].as_ref();
        if path.is_some() && f.size <= SMALL {
            let mut data = vec![0; f.size as usize];
            if fill(from, &mut data).map_err(Error::corrupt)? < data.len() {
                return Err(ended());
            }
            crc.update(&data);
            if !matches(crc) {
                return mismatch();
            }
            return self.hand_over(Small { file: index, data }).map(|()| true);
        }
        let mut file = match path.map(|p| self.out.create(p)) {
            None => None,
            Some(Ok(file)) => Some(file),
            Some(Err(e)) => {
                self.out.settle(&f.name, Err(e))?;
                None
            }
        };
        let mut left = f.size;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let n = fill(from, &mut buf[..want]).map_err(Error::corrupt)?;
            if n == 0 {
                return Err(ended());
            }
            left -= n as u64;
            let Some(open) = &mut file else {
                self.out.skip(n)?;
                continue;
            };
            crc.update(&buf[..n]);
            if let Err(e) = open.write(&buf[..n]) {
                file = None;
                self.out.settle(&f.name, Err(e))?;
            }
        }
        match file {
            Some(_) if !matches(crc) => mismatch(),
            Some(file) => self.out.settle(&f.name, file.finish(modified(f))).map(|()| true),
            None => Ok(true),
        }
    }

    /// Reports every file that could not be read because the block broke at number `done`.
    fn broken(&self, block: &Block, done: usize, error: Error) -> Result<()> {
        if error.is_fatal() {
            return Err(error);
        }
        // Damage after the last file still deserves a mention.
        let first = done.min(block.files.len() - 1);
        let rest = match &error {
            Error::Unsupported(_) => error.to_string(),
            _ => tr(LOST).into(),
        };
        self.out.problem(&self.files[block.files[first]].name, error);
        block.files[first + 1..].iter().for_each(|&i| self.fail(i, &rest));
        Ok(())
    }
}

/// A stretch of an LZMA2 stream that can be decoded by itself.
#[derive(Clone, Copy)]
struct Piece {
    block: usize,
    start: u64,
    end: u64,
    /// Zero for "decode this as a stream, it may be long".
    unpacked: u64,
    dictionary: u32,
}

impl Piece {
    fn reader<F: Read + Seek>(&self, mut file: F) -> io::Result<Lzma2Reader<BufReader<io::Take<F>>>> {
        file.seek(SeekFrom::Start(self.start))?;
        let packed = BufReader::with_capacity(BUFFER, file.take(self.end - self.start));
        Ok(Lzma2Reader::new(packed, self.dictionary, None))
    }
}

struct Headers {
    file: Parts,
    buf: Vec<u8>,
    start: u64,
    len: usize,
}

impl Headers {
    /// Whether the chunk at `at` starts afresh, its packed size and its unpacked size. `None` at the
    /// end of the stream or if it is damaged.
    fn chunk(&mut self, at: u64, end: u64) -> Option<(bool, u64, u64)> {
        if at.checked_add(6)? > self.start + self.len as u64 || at < self.start {
            self.len = end.checked_sub(at)?.min(self.buf.len() as u64) as usize;
            self.start = at;
            self.file.read_exact_at(&mut self.buf[..self.len], at).ok()?;
        }
        let head = &self.buf[(at - self.start) as usize..self.len];
        let control = *head.first()?;
        let number = |i: usize| Some(u64::from(u16::from_be_bytes([*head.get(i)?, *head.get(i + 1)?])) + 1);
        Some(match control {
            1 | 2 => (control == 1, 3 + number(1)?, number(1)?),
            0x80.. => {
                let header = if control >= 0xC0 { 6 } else { 5 };
                (control >= 0xE0, header + number(3)?, (u64::from(control & 31) << 16) + number(1)?)
            }
            _ => return None,
        })
    }
}

type Decoded = (Piece, Result<Vec<u8>>);

/// The decoded pieces of one block, as a stream.
struct Pieces<'a> {
    next: &'a mut dyn FnMut() -> Result<Option<Decoded>>,
    path: &'a Path,
    block: usize,
    now: Option<Box<dyn Read>>,
    /// Arrived early: belongs to a later block.
    waiting: Option<Decoded>,
    /// The real reason for a read error, which `io::Error` cannot carry.
    fatal: Option<Error>,
}

impl Pieces<'_> {
    fn advance(&mut self) -> Result<ControlFlow<()>> {
        let next = match self.waiting.take() {
            Some(p) => Some(p),
            None => (self.next)()?,
        };
        let Some((piece, data)) = next else { return Ok(ControlFlow::Break(())) };
        if piece.block > self.block {
            self.waiting = Some((piece, data));
            return Ok(ControlFlow::Break(()));
        }
        // Pieces of an earlier block are left over from one that broke.
        if piece.block == self.block {
            self.now = Some(if piece.unpacked == 0 {
                let file = Parts::open(self.path)?;
                Box::new(piece.reader(file).map_err(Error::corrupt)?)
            } else {
                Box::new(Cursor::new(data?))
            });
        }
        Ok(ControlFlow::Continue(()))
    }
}

impl Read for Pieces<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if let Some(now) = &mut self.now {
                match now.read(buf)? {
                    0 => self.now = None,
                    n => return Ok(n),
                }
            }
            match self.advance() {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => return Ok(0),
                Err(e) => {
                    self.fatal = Some(e);
                    return Err(io::ErrorKind::InvalidData.into());
                }
            }
        }
    }
}

fn lzma2_dictionary(properties: &[u8]) -> Option<u64> {
    match *properties.first()? {
        bits @ 0..=39 => Some((2 | u64::from(bits & 1)) << (bits / 2 + 11)),
        _ => None,
    }
}

fn size(f: &ArchiveEntry) -> u64 {
    if f.has_stream { f.size } else { 0 }
}

/// Unix tools keep the file mode in the upper half of the attributes.
fn is_link(f: &ArchiveEntry) -> bool {
    f.has_windows_attributes && f.windows_attributes & 0x8000 != 0 && f.windows_attributes >> 28 == 0xA
}

/// Windows counts 100 ns steps since 1601.
fn modified(f: &ArchiveEntry) -> Option<SystemTime> {
    const TO_1970: u64 = 116_444_736_000_000_000;
    let since = u64::from(f.last_modified_date).checked_sub(TO_1970).filter(|_| f.has_last_modified_date)?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::new(since / 10_000_000, (since % 10_000_000) as u32 * 100))
}

pub(crate) fn library_error(e: LibError) -> Error {
    match e {
        LibError::PasswordRequired => Error::Password { wrong: false },
        LibError::UnsupportedCompressionMethod(m) => {
            Error::Unsupported(words::fill("7z compression method {method}", &[("method", &m)]))
        }
        LibError::MaxMemLimited { actaul_kb, .. } => {
            Error::Limit(words::count("needs {n} MB of memory to open", (actaul_kb / 1024) as u64, &[]))
        }
        LibError::Unsupported(m) => Error::Unsupported(m.into()),
        LibError::ExternalUnsupported => Error::Unsupported(tr("this kind of 7z file list").into()),
        LibError::ChecksumVerificationFailed => Error::Corrupt(tr("checksum does not match").into()),
        LibError::NextHeaderCrcMismatch => Error::Corrupt(tr("the file list is damaged").into()),
        LibError::Io(e, _) | LibError::MaybeBadPassword(e) => Error::corrupt(e),
        e => Error::corrupt(e),
    }
}
