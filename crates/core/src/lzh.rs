// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! LZH (LHA) reading, the old Japanese standard.

use crate::extract::{EntryInfo, dos_time};
use crate::names::{self, NameEncoding};
use crate::output::{Output, fill};
use crate::parts::Parts;
use crate::{Error, Limits, Result, stream};
use delharc::decode::DecoderAny;
use delharc::{LhaDecodeReader, LhaHeader};
use shoko_words::{self as words, tr};
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const FILE: u8 = 1;
const FOLDER: u8 = 2;
const WIDE_FILE: u8 = 0x44;
const WIDE_FOLDER: u8 = 0x45;
const UNIX_TIME: u8 = 0x54;

struct Entry {
    info: EntryInfo,
    header: LhaHeader,
    /// Where its data starts.
    start: u64,
}

pub(crate) struct Lzh {
    path: PathBuf,
    entries: Vec<Entry>,
    /// The headers stop making sense after the last entry.
    damaged: bool,
}

impl Lzh {
    pub fn open(path: &Path, encoding: NameEncoding, limits: &Limits) -> Result<Lzh> {
        let file = Parts::open(path)?;
        let len = file.len();
        let mut reader = BufReader::new(file);
        let (mut found, mut damaged) = (Vec::new(), false);
        loop {
            limits.check_entries(found.len() as u64 + 1)?;
            match LhaHeader::read(&mut reader) {
                Ok(Some(header)) => {
                    let start = reader.stream_position().map_err(Error::corrupt)?;
                    let end = start.checked_add(header.compressed_size).filter(|&e| e <= len);
                    found.push((header, start));
                    let Some(end) = end else {
                        damaged = true;
                        break;
                    };
                    reader.seek_relative((end - start) as i64).map_err(Error::corrupt)?;
                }
                Ok(None) => break,
                Err(e) if found.is_empty() => return Err(Error::corrupt(e)),
                // Often the end mark is missing and the file simply stops.
                Err(_) => {
                    damaged = reader.stream_position().is_ok_and(|at| at < len);
                    break;
                }
            }
        }
        let raw: Vec<Vec<u8>> = found.iter().map(|(h, _)| raw_name(h).concat()).collect();
        let encoding = match encoding {
            NameEncoding::Auto => names::detect(raw.iter().flat_map(|n| n.split(|&b| b == 0xFF))),
            e => e,
        };
        let entry = |(header, start): (LhaHeader, u64)| {
            let info = EntryInfo {
                name: name(&header, encoding),
                size: header.original_size,
                packed: Some(header.compressed_size),
                modified: modified(&header),
                is_dir: header.is_directory(),
                encrypted: false,
            };
            Entry { info, header, start }
        };
        Ok(Lzh { path: path.to_owned(), entries: found.into_iter().map(entry).collect(), damaged })
    }

    pub fn list(self) -> Vec<EntryInfo> {
        self.entries.into_iter().map(|e| e.info).collect()
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        out.expect(self.entries.iter().map(|e| (e.info.name.as_str(), e.info.size)));
        stream::unpack(out, |taker| {
            let mut file = BufReader::with_capacity(256 << 10, Parts::open(&self.path)?);
            for e in &self.entries {
                let Some(path) = out.accept(&e.info.name, e.info.is_dir) else { continue };
                // Links are folders with the target behind a bar.
                let result = if e.info.is_dir && e.info.name.contains('|') {
                    Err(Error::Unsupported(tr("links inside archives are not created").into()))
                } else if e.info.is_dir {
                    out.make_dir(&path)
                } else {
                    file.seek(SeekFrom::Start(e.start)).map_err(Error::corrupt)?;
                    let mut data = LhaDecodeReader::default();
                    let decoder = DecoderAny::new_from_header(&e.header, &mut file);
                    if decoder.is_supported() {
                        data.begin_with_header_and_decoder(e.header.clone(), decoder);
                        taker.file(path, Some(e.info.size), e.info.modified, &mut Checked(data))
                    } else {
                        let method = String::from_utf8_lossy(&e.header.compression).into_owned();
                        Err(Error::Unsupported(words::fill("LZH compression method {method}", &[("method", &method)])))
                    }
                };
                out.settle(&e.info.name, result)?;
            }
            Ok(())
        })?;
        if self.damaged && out.takes_all() {
            out.problem(tr("The end of the archive"), tr("it is damaged, so files may be missing"));
        }
        Ok(())
    }
}

/// Turns a wrong checksum into a read error at the end of the data.
struct Checked<R>(LhaDecodeReader<R>);

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = fill(&mut self.0, buf)?;
        if n < buf.len() && !self.0.crc_is_ok() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, tr("checksum does not match")));
        }
        Ok(n)
    }
}

fn extra(header: &LhaHeader, kind: u8) -> Option<&[u8]> {
    header.iter_extra().find_map(|e| e.split_first().filter(|e| *e.0 == kind).map(|e| e.1))
}

/// The folders and the file name, still undecoded. Folders end with byte 255.
fn raw_name(header: &LhaHeader) -> [&[u8]; 2] {
    let own = header.filename.split(|&b| b == 0).next().unwrap_or(&[]);
    [extra(header, FOLDER).unwrap_or(&[]), extra(header, FILE).unwrap_or(own)]
}

fn name(header: &LhaHeader, encoding: NameEncoding) -> String {
    let wide = |kind| {
        let units = extra(header, kind)?.as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u));
        let units: Vec<u16> = units.map(|u| if u == 0xFFFF { u16::from(b'/') } else { u }).collect();
        Some(String::from_utf16_lossy(&units))
    };
    let plain = |raw: &[u8]| {
        let parts: Vec<String> = raw.split(|&b| b == 0xFF).map(|p| names::decode(p, encoding)).collect();
        parts.join("/")
    };
    let [folder, file] = raw_name(header);
    let folder = wide(WIDE_FOLDER).unwrap_or_else(|| plain(folder));
    let file = wide(WIDE_FILE).unwrap_or_else(|| plain(file));
    if folder.is_empty() || folder.ends_with(['/', '\\']) { folder + &file } else { format!("{folder}/{file}") }
}

fn modified(header: &LhaHeader) -> Option<SystemTime> {
    let unix = extra(header, UNIX_TIME).and_then(|t| Some(u32::from_le_bytes(*t.first_chunk()?)));
    match unix.or((header.level >= 2).then_some(header.last_modified)) {
        Some(secs) => SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(secs.into())),
        None => dos_time((header.last_modified >> 16) as u16, header.last_modified as u16),
    }
}
