// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! CAB reading, Microsoft's format for installers and drivers. Only the container is handled here,
//! the packed data goes to proven decoders.

use crate::extract::{EntryInfo, dos_time};
use crate::names::{self, NameEncoding};
use crate::output::{BUFFER, Output, fill};
use crate::parts::Parts;
use crate::{Error, Limits, Result, stream};
use flate2::{Decompress, FlushDecompress};
use lzxd::{Lzxd, WindowSize};
use shoko_words::tr;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Most data in one block once unpacked.
const BLOCK: usize = 32 << 10;

struct Folder {
    start: u64,
    blocks: u16,
    method: u16,
}

struct Entry {
    info: EntryInfo,
    /// `None` if it continues in another cabinet.
    folder: Option<usize>,
    /// Where it starts in the folder's unpacked data.
    offset: u64,
}

pub(crate) struct Cab {
    path: PathBuf,
    folders: Vec<Folder>,
    entries: Vec<Entry>,
    /// Bytes other programs keep in front of each block's data.
    reserved: u8,
}

fn bytes<const N: usize>(from: &mut impl Read) -> Result<[u8; N]> {
    let mut b = [0; N];
    from.read_exact(&mut b).map_err(Error::corrupt)?;
    Ok(b)
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn text(from: &mut impl BufRead) -> Result<Vec<u8>> {
    let mut text = Vec::new();
    from.take(1024).read_until(0, &mut text).map_err(Error::corrupt)?;
    match text.pop() {
        Some(0) => Ok(text),
        _ => Err(Error::corrupt(tr("a name does not end"))),
    }
}

impl Cab {
    pub fn open(path: &Path, encoding: NameEncoding, limits: &Limits) -> Result<Cab> {
        let mut file = BufReader::new(Parts::open(path)?);
        let head = bytes::<36>(&mut file)?;
        let (first_file, folder_count, file_count) = (u32_at(&head, 16), u16_at(&head, 26), u16_at(&head, 28));
        let flags = u16_at(&head, 30);
        limits.check_entries(file_count.into())?;
        let (mut per_folder, mut reserved) = (0, 0);
        if flags & 4 != 0 {
            let sizes = bytes::<4>(&mut file)?;
            (per_folder, reserved) = (sizes[2], sizes[3]);
            file.seek_relative(u16_at(&sizes, 0).into()).map_err(Error::corrupt)?;
        }
        // Names of the cabinets before and after this one.
        for _ in 0..2 * (flags & 3).count_ones() {
            text(&mut file)?;
        }
        let mut folders = Vec::new();
        for _ in 0..folder_count {
            let f = bytes::<8>(&mut file)?;
            folders.push(Folder { start: u32_at(&f, 0).into(), blocks: u16_at(&f, 4), method: u16_at(&f, 6) });
            file.seek_relative(per_folder.into()).map_err(Error::corrupt)?;
        }
        file.seek(SeekFrom::Start(first_file.into())).map_err(Error::corrupt)?;
        let (mut entries, mut raw) = (Vec::new(), Vec::new());
        for _ in 0..file_count {
            let f = bytes::<16>(&mut file)?;
            let (folder, utf8) = (usize::from(u16_at(&f, 8)), u16_at(&f, 14) & 0x80 != 0);
            let folder = match folder {
                0xFFFD..=0xFFFF => None,
                n if n < folders.len() => Some(n),
                _ => return Err(Error::corrupt(tr("a file is in a folder that does not exist"))),
            };
            let info = EntryInfo {
                name: String::new(),
                size: u32_at(&f, 0).into(),
                packed: None,
                modified: dos_time(u16_at(&f, 10), u16_at(&f, 12)),
                is_dir: false,
                encrypted: false,
            };
            entries.push(Entry { info, folder, offset: u32_at(&f, 4).into() });
            raw.push((text(&mut file)?, utf8));
        }
        let encoding = match encoding {
            NameEncoding::Auto => names::detect(raw.iter().filter(|r| !r.1).map(|r| r.0.as_slice())),
            e => e,
        };
        for (e, (raw, utf8)) in entries.iter_mut().zip(raw) {
            e.info.name = names::decode(&raw, if utf8 { NameEncoding::Utf8 } else { encoding });
        }
        Ok(Cab { path: path.to_owned(), folders, entries, reserved })
    }

    pub fn list(self) -> Vec<EntryInfo> {
        self.entries.into_iter().map(|e| e.info).collect()
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        out.expect(self.entries.iter().map(|e| (e.info.name.as_str(), e.info.size)));
        // Sorted once: there can be 65,000 folders with one file each.
        let mut wanted: Vec<(usize, &Entry)> = Vec::new();
        for e in self.entries.iter().filter(|e| out.wants(&e.info.name)) {
            match e.folder {
                Some(folder) => wanted.push((folder, e)),
                None => out.problem(&e.info.name, tr("it is spread over several CAB files, which Shoko can't join")),
            }
        }
        wanted.sort_by_key(|(folder, e)| (*folder, e.offset));
        stream::unpack(out, |taker| {
            let mut buf = vec![0; BLOCK];
            for group in wanted.chunk_by(|a, b| a.0 == b.0) {
                let mut data = match Blocks::new(&self.path, &self.folders[group[0].0], self.reserved) {
                    Ok(data) => data,
                    Err(e) => {
                        group.iter().for_each(|(_, file)| out.problem(&file.info.name, &e));
                        continue;
                    }
                };
                let mut at = 0;
                for (_, e) in group {
                    let Some(path) = out.accept(&e.info.name, false) else { continue };
                    if e.offset < at {
                        out.problem(&e.info.name, Error::corrupt(tr("files overlap")));
                        continue;
                    }
                    while at < e.offset {
                        let want = (e.offset - at).min(BLOCK as u64) as usize;
                        let n = fill(&mut data, &mut buf[..want]).unwrap_or(0);
                        if n == 0 {
                            data.broken = true;
                            break;
                        }
                        out.skip(n)?;
                        at += n as u64;
                    }
                    let mut file = (&mut data).take(e.info.size);
                    let result = taker.file(path, Some(e.info.size), e.info.modified, &mut file);
                    out.settle(&e.info.name, result)?;
                    // What could not be written still lies in front of the next file.
                    loop {
                        match fill(&mut file, &mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => out.skip(n)?,
                        }
                    }
                    at = e.offset + e.info.size;
                }
            }
            Ok(())
        })
    }
}

enum Method {
    Stored,
    /// Deflate, where each block continues from the one before.
    Zip(Box<Decompress>),
    Lzx(Box<Lzxd>),
}

/// A folder's unpacked data. After an error every later read fails too.
struct Blocks {
    file: BufReader<Parts>,
    left: u16,
    reserved: u8,
    method: Method,
    now: Vec<u8>,
    at: usize,
    broken: bool,
}

impl Blocks {
    fn new(path: &Path, folder: &Folder, reserved: u8) -> Result<Blocks> {
        let window = folder.method >> 8 & 31;
        let method = match (folder.method & 15, window) {
            (0, _) => Method::Stored,
            (1, _) => Method::Zip(Box::new(Decompress::new(false))),
            (2, _) => return Err(Error::Unsupported(tr("Quantum, a kind of CAB compression from the 1990s").into())),
            (3, 15..=21) => {
                use WindowSize::{KB32, KB64, KB128, KB256, KB512, MB1, MB2};
                let size = [KB32, KB64, KB128, KB256, KB512, MB1, MB2][usize::from(window) - 15];
                Method::Lzx(Box::new(Lzxd::new(size)))
            }
            _ => return Err(Error::corrupt(tr("unknown CAB compression"))),
        };
        let mut file = BufReader::with_capacity(BUFFER, Parts::open(path)?);
        file.seek(SeekFrom::Start(folder.start)).map_err(Error::corrupt)?;
        Ok(Blocks { file, left: folder.blocks, reserved, method, now: Vec::new(), at: 0, broken: false })
    }

    fn next(&mut self) -> Result<()> {
        let mut head = vec![0; 8 + usize::from(self.reserved)];
        self.file.read_exact(&mut head).map_err(Error::corrupt)?;
        let (packed, size) = (usize::from(u16_at(&head, 4)), usize::from(u16_at(&head, 6)));
        if size == 0 {
            return Err(Error::Unsupported(tr("a CAB file that continues in another one").into()));
        }
        if size > BLOCK {
            return Err(Error::corrupt(tr("a block is too big")));
        }
        let mut data = vec![0; packed];
        self.file.read_exact(&mut data).map_err(Error::corrupt)?;
        let expected = u32_at(&head, 0);
        if expected != 0 && expected != checksum(&head[4..], checksum(&data, 0)) {
            return Err(Error::corrupt(tr("checksum does not match")));
        }
        self.now = match &mut self.method {
            Method::Stored => data,
            Method::Zip(z) => {
                let data = data.strip_prefix(b"CK").ok_or_else(|| Error::corrupt(tr("a block has no start")))?;
                z.reset(false);
                if !self.now.is_empty() {
                    z.set_dictionary(&self.now).map_err(Error::corrupt)?;
                }
                let mut out = Vec::with_capacity(size);
                z.decompress_vec(data, &mut out, FlushDecompress::Finish).map_err(Error::corrupt)?;
                out
            }
            Method::Lzx(z) => z.decompress_next(&data, size).map_err(Error::corrupt)?.to_vec(),
        };
        self.at = 0;
        if self.now.len() == size { Ok(()) } else { Err(Error::corrupt(tr("a block has the wrong size"))) }
    }
}

impl Read for Blocks {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.broken {
            return Err(io::Error::new(io::ErrorKind::InvalidData, tr("lost, the data before it is damaged")));
        }
        if self.at == self.now.len() && self.left > 0 {
            self.left -= 1;
            if let Err(e) = self.next() {
                self.broken = true;
                return Err(io::Error::other(e.to_string()));
            }
        }
        let n = (self.now.len() - self.at).min(buf.len());
        buf[..n].copy_from_slice(&self.now[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Every four bytes as a number, all XORed. The last one to three bytes count backwards.
fn checksum(data: &[u8], start: u32) -> u32 {
    let (words, rest) = data.as_chunks::<4>();
    let sum = words.iter().fold(start, |sum, w| sum ^ u32::from_le_bytes(*w));
    sum ^ rest.iter().fold(0, |n, &b| n << 8 | u32::from(b))
}

#[cfg(test)]
mod tests {
    #[test]
    fn sums_like_microsoft() {
        assert_eq!(super::checksum(&[1, 0, 0, 0, 2, 3], 0), 1 ^ 0x0203);
    }
}
