// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! ISO disc images. The container is simple enough to read here; nothing in it is compressed.
//! Modern discs also carry a UDF file system, which then is the complete one.

use crate::extract::EntryInfo;
use crate::names::{self, NameEncoding};
use crate::output::Output;
use crate::parts::Parts;
use crate::{Control, Error, Limits, Result, stream, udf};
use shoko_words::tr;
use std::collections::HashSet;
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

pub(crate) const SECTOR: u64 = 2048;
/// No real folder has a file list this long.
pub(crate) const MAX_FOLDER: u64 = 64 << 20;
pub(crate) const MAX_DEPTH: usize = 128;
/// Linux allows 255 bytes.
const MAX_NAME: usize = 1024;

/// A piece of a file: its length, and where it is in the image. `None` is a gap full of zeros.
pub(crate) type Extent = (u64, Option<u64>);

#[derive(Default)]
pub(crate) struct Data {
    pub extents: Vec<Extent>,
    /// Very small files can be kept right in the file list.
    pub inline: Vec<u8>,
}

impl Data {
    pub fn reader<'a>(&'a self, image: &'a Parts) -> impl Read + 'a {
        self.inline.chain(Extents { image, extents: &self.extents, at: 0 })
    }
}

pub(crate) struct Entry {
    pub info: EntryInfo,
    pub data: Data,
    pub link: bool,
}

impl Entry {
    pub fn new(name: String, size: u64, modified: Option<SystemTime>, is_dir: bool, link: bool) -> Entry {
        let size = if is_dir { 0 } else { size };
        let info = EntryInfo { name, size, packed: Some(size), modified, is_dir, encrypted: false };
        Entry { info, data: Data::default(), link }
    }
}

pub(crate) struct Iso {
    image: Parts,
    entries: Vec<Entry>,
}

/// Which names to use. An image can hold the same files under several sets of names.
#[derive(Clone, Copy, PartialEq)]
enum Names {
    Plain,
    /// Long names from Linux tools.
    RockRidge(NameEncoding),
    /// Long names from Microsoft.
    Joliet,
}

pub(crate) fn read(image: &Parts, at: u64, len: u64) -> Option<Vec<u8>> {
    if at.checked_add(len)? > image.len() {
        return None;
    }
    let mut buf = vec![0; usize::try_from(len).ok()?];
    image.read_exact_at(&mut buf, at).ok()?;
    Some(buf)
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn utf16(raw: &[u8]) -> String {
    let units: Vec<u16> = raw.as_chunks::<2>().0.iter().map(|u| u16::from_be_bytes(*u)).collect();
    String::from_utf16_lossy(&units)
}

impl Iso {
    pub fn open(path: &Path, encoding: NameEncoding, limits: &Limits, control: &Control) -> Result<Iso> {
        let image = Parts::open(path)?;
        let entries = match udf::read_all(&image, limits, control)? {
            Some(entries) => entries,
            None => read_all(&image, encoding, limits, control)?,
        };
        Ok(Iso { image, entries })
    }

    pub fn list(self) -> Vec<EntryInfo> {
        self.entries.into_iter().map(|e| e.info).collect()
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        out.expect(self.entries.iter().map(|e| (e.info.name.as_str(), e.info.size)));
        stream::unpack(out, |taker| {
            for e in &self.entries {
                let Some(path) = out.accept(&e.info.name, e.info.is_dir) else { continue };
                let result = if e.link {
                    Err(Error::Unsupported(tr("links inside archives are not created").into()))
                } else if e.info.is_dir {
                    out.make_dir(&path)
                } else {
                    let mut data = e.data.reader(&self.image).take(e.info.size);
                    taker.file(path, Some(e.info.size), e.info.modified, &mut data)
                };
                out.settle(&e.info.name, result)?;
            }
            Ok(())
        })
    }
}

struct Extents<'a> {
    image: &'a Parts,
    extents: &'a [Extent],
    /// Position in the first one.
    at: u64,
}

impl Read for Extents<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while let Some((&(len, place), rest)) = self.extents.split_first() {
            if len == self.at {
                (self.extents, self.at) = (rest, 0);
                continue;
            }
            let mut n = (len - self.at).min(buf.len() as u64) as usize;
            match place {
                None => buf[..n].fill(0),
                Some(start) => n = self.image.read_at(&mut buf[..n], start.saturating_add(self.at))?,
            }
            self.at += n as u64;
            return Ok(n);
        }
        Ok(0)
    }
}

struct Folder {
    /// With a slash at the end, or empty for the top.
    path: String,
    at: u64,
    len: u64,
    depth: usize,
}

fn read_all(image: &Parts, encoding: NameEncoding, limits: &Limits, control: &Control) -> Result<Vec<Entry>> {
    let damaged = || Error::corrupt(tr("the disc image has no readable file list"));
    let (mut root, mut names) = (None, Names::Plain);
    for n in 16..80 {
        let Some(d) = read(image, n * SECTOR, SECTOR) else { break };
        if &d[1..6] != b"CD001" || d[0] == 255 {
            break;
        }
        let joliet = d[0] == 2 && matches!(&d[88..91], b"%/@" | b"%/C" | b"%/E");
        let place = u32_at(&d, 158).zip(u32_at(&d, 166)).map(|(at, len)| (u64::from(at) * SECTOR, u64::from(len)));
        if d[0] == 1 && root.is_none() {
            root = place;
            // The first record of the top folder says whether the Linux names are there.
            let first = place.and_then(|(at, _)| read(image, at, 41));
            if first.is_some_and(|f| &f[34..36] == b"SP" && f[38..40] == [0xBE, 0xEF]) {
                names = Names::RockRidge(encoding);
            }
        } else if joliet && names == Names::Plain {
            (root, names) = (place, Names::Joliet);
        }
    }
    let (at, len) = root.ok_or_else(damaged)?;
    let mut folders = vec![Folder { path: String::new(), at, len, depth: 0 }];
    let mut seen = HashSet::from([at]);
    let mut entries: Vec<Entry> = Vec::new();
    let mut used = 0u64;
    while let Some(folder) = folders.pop() {
        if folder.len > MAX_FOLDER || folder.depth > MAX_DEPTH {
            return Err(Error::corrupt(tr("a folder is too big or too deep")));
        }
        used += folder.len;
        limits.check_list(used)?;
        let list = read(image, folder.at, folder.len).ok_or_else(damaged)?;
        let mut more = false;
        for mut rest in list.chunks(SECTOR as usize) {
            while let Some(&len) = rest.first().filter(|&&l| l >= 34) {
                let (record, after) = rest.split_at_checked(len.into()).ok_or_else(damaged)?;
                rest = after;
                control.check()?;
                let record = Record::parse(image, record, names).ok_or_else(damaged)?;
                let Some(name) = record.name else { continue };
                // Files over 4 GB are in several pieces, one record after another.
                let continues = std::mem::replace(&mut more, record.more);
                if continues && let Some(last) = entries.last_mut() {
                    last.data.extents.push((record.len, Some(record.at)));
                    last.info.size = last.info.size.saturating_add(record.len);
                    last.info.packed = Some(last.info.size);
                    continue;
                }
                limits.check_entries(entries.len() as u64 + 1)?;
                let path = format!("{}{name}", folder.path);
                used += path.len() as u64;
                limits.check_list(used)?;
                if record.is_dir {
                    // A folder that contains itself would never end.
                    if !seen.insert(record.at) {
                        return Err(damaged());
                    }
                    let len = if record.moved { folder_len(image, record.at).ok_or_else(damaged)? } else { record.len };
                    folders.push(Folder { path: format!("{path}/"), at: record.at, len, depth: folder.depth + 1 });
                }
                let mut entry = Entry::new(path, record.len, record.modified, record.is_dir, record.link);
                entry.data.extents.push((record.len, Some(record.at)));
                entries.push(entry);
            }
        }
    }
    Ok(entries)
}

/// A folder's first record is about the folder itself.
fn folder_len(image: &Parts, at: u64) -> Option<u64> {
    u32_at(&read(image, at, 34)?, 10).map(u64::from)
}

struct Record {
    /// `None` for the folder itself, its parent, and folders that belong somewhere else.
    name: Option<String>,
    at: u64,
    len: u64,
    modified: Option<SystemTime>,
    is_dir: bool,
    link: bool,
    more: bool,
    /// A folder that was too deep for the format and is kept elsewhere.
    moved: bool,
}

impl Record {
    /// Takes at least 34 bytes.
    fn parse(image: &Parts, r: &[u8], names: Names) -> Option<Record> {
        let len = usize::from(r[32]);
        let raw = r.get(33..33 + len)?;
        let mut record = Record {
            name: None,
            at: (u64::from(u32_at(r, 2)?) + u64::from(r[1])) * SECTOR,
            len: u32_at(r, 10)?.into(),
            modified: moment(i16::from(r[18]) + 1900, [r[19], r[20], r[21], r[22], r[23]], i32::from(r[24] as i8) * 15),
            is_dir: r[25] & 2 != 0,
            link: false,
            more: r[25] & 0x80 != 0,
            moved: false,
        };
        if matches!(raw, [0 | 1] | []) {
            return Some(record);
        }
        let text = if names == Names::Joliet { utf16(raw) } else { String::from_utf8_lossy(raw).into_owned() };
        // "README.TXT;1", and "README.;1" for names without an ending.
        let text = text.rsplit_once(';').map_or(text.as_str(), |t| t.0);
        record.name = Some(text.strip_suffix('.').unwrap_or(text).to_owned());
        if let Names::RockRidge(encoding) = names {
            record.rock_ridge(image, encoding, r.get(33 + len + (len + 1) % 2..).unwrap_or(&[]).to_vec());
        }
        Some(record)
    }

    fn rock_ridge(&mut self, image: &Parts, encoding: NameEncoding, mut area: Vec<u8>) {
        let mut name = Vec::new();
        // The fields can continue elsewhere, but not forever.
        for _ in 0..32 {
            let (mut rest, mut next) = (area.as_slice(), None);
            while let Some(len) = rest.get(2).map(|&l| usize::from(l)).filter(|&l| l >= 4) {
                let Some((field, after)) = rest.split_at_checked(len) else { break };
                rest = after;
                match &field[..2] {
                    b"NM" if len > 5 && name.len() < MAX_NAME => name.extend(&field[5..]),
                    b"SL" => self.link = true,
                    b"RE" => {
                        self.name = None;
                        return;
                    }
                    b"CL" => {
                        let Some(at) = u32_at(field, 4) else { break };
                        (self.at, self.is_dir, self.moved) = (u64::from(at) * SECTOR, true, true);
                    }
                    b"CE" => next = u32_at(field, 4).zip(u32_at(field, 12)).zip(u32_at(field, 20)),
                    b"ST" => break,
                    _ => {}
                }
            }
            let Some(((block, offset), len)) = next else { break };
            let at = u64::from(block) * SECTOR + u64::from(offset);
            let Some(more) = read(image, at, u64::from(len).min(SECTOR)) else { break };
            area = more;
        }
        if !name.is_empty() {
            self.name = Some(names::decode(&name, encoding));
        }
    }
}

/// From month, day, hour, minute and second, with the distance to UTC in minutes.
pub(crate) fn moment(year: i16, rest: [u8; 5], offset: i32) -> Option<SystemTime> {
    let [month, day, hour, minute, second] = rest.map(|n| n as i8);
    let local = jiff::civil::DateTime::new(year, month, day, hour, minute, second, 0).ok()?;
    let zone = jiff::tz::Offset::from_seconds(offset * 60).ok()?;
    zone.to_timestamp(local).ok()?.try_into().ok()
}
