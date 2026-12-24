// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! UDF, the file system on DVDs, Blu-rays and Windows installation images.

use crate::iso::{Data, Entry, Extent, MAX_DEPTH, MAX_FOLDER, SECTOR, moment, read, utf16};
use crate::parts::Parts;
use crate::{Control, Error, Limits, Result};
use shoko_words::tr;
use std::cell::Cell;
use std::collections::HashSet;
use std::io::Read;
use std::time::SystemTime;

/// Pieces one file may have. A 100 GB file usually has a hundred.
const MAX_EXTENTS: usize = 1 << 20;
/// How often lists may go on in another block, for the whole disc. Each holds up to 250 pieces.
const MAX_MORE: u32 = 1 << 18;

const ANCHOR: u16 = 2;
const PARTITION: u16 = 5;
const VOLUME: u16 = 6;
const END: u16 = 8;
const FILE_SET: u16 = 256;
const NAME: u16 = 257;
const MORE_EXTENTS: u16 = 258;
const FILE: u16 = 261;
const EXTENDED_FILE: u16 = 266;

const FOLDER: u8 = 4;
const LINK: u8 = 12;

fn number(b: &[u8], at: usize, len: usize) -> Option<u64> {
    Some(b.get(at..at.checked_add(len)?)?.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b)))
}

/// What kind of descriptor this is, if its checksum is right.
fn kind(d: &[u8]) -> Option<u16> {
    let tag = d.get(..16)?;
    let sum = tag.iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |sum, (_, b)| sum.wrapping_add(*b));
    (sum == tag[4]).then(|| u16::from_le_bytes([tag[0], tag[1]]))
}

enum Map {
    /// Where the partition starts.
    Plain(u64),
    /// Blocks are counted inside a file that holds all the file lists.
    Metadata(Vec<Extent>),
}

struct Disc<'a> {
    image: &'a Parts,
    maps: Vec<Map>,
    /// Blocks read so far that only continue a list.
    more: Cell<u32>,
}

struct File {
    kind: u8,
    size: u64,
    modified: Option<SystemTime>,
    data: Data,
}

/// A block, counted from the start of a partition.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Place {
    partition: usize,
    block: u64,
}

impl Place {
    /// From the long kind of address, which starts with a length.
    fn long(b: &[u8], at: usize) -> Option<Place> {
        Some(Place { block: number(b, at + 4, 4)?, partition: number(b, at + 8, 2)? as usize })
    }
}

/// `None` if there is no UDF file system here, or not one we can read.
pub(crate) fn read_all(image: &Parts, limits: &Limits, control: &Control) -> Result<Option<Vec<Entry>>> {
    let Some((disc, root)) = open(image) else { return Ok(None) };
    let damaged = || Error::corrupt(tr("the disc's file list is damaged"));
    let mut seen = HashSet::from([root]);
    let Some(root) = disc.file(root).filter(|f| f.kind == FOLDER) else { return Ok(None) };
    let mut entries = Vec::new();
    let mut used = 0u64;
    let mut folders = vec![(String::new(), root, 0)];
    while let Some((path, folder, depth)) = folders.pop() {
        if depth > MAX_DEPTH || folder.size > MAX_FOLDER {
            return Err(Error::corrupt(tr("a folder is too big or too deep")));
        }
        used += folder.size;
        limits.check_list(used)?;
        let mut list = Vec::new();
        let read = folder.data.reader(image).take(folder.size).read_to_end(&mut list);
        if !read.is_ok_and(|n| n as u64 == folder.size) {
            return Err(damaged());
        }
        let mut rest = list.as_slice();
        while rest.len() >= 38 {
            if kind(rest) != Some(NAME) {
                return Err(damaged());
            }
            let (flags, name_len) = (rest[18], usize::from(rest[19]));
            let start = 38 + usize::from(u16::from_le_bytes([rest[36], rest[37]]));
            let name = rest.get(start..start + name_len).ok_or_else(damaged)?;
            let place = Place::long(rest, 20).ok_or_else(damaged)?;
            rest = rest.get((start + name_len).next_multiple_of(4)..).unwrap_or(&[]);
            // Deleted, or the way back up.
            if flags & 0b1100 != 0 {
                continue;
            }
            control.check()?;
            limits.check_entries(entries.len() as u64 + 1)?;
            let name: String = match name.split_first() {
                Some((16 | 255, raw)) => utf16(raw),
                // One byte per letter, the first 256 of Unicode.
                Some((_, raw)) => raw.iter().map(|&b| b as char).collect(),
                None => return Err(damaged()),
            };
            let mut file = disc.file(place).ok_or_else(|| match disc.more.get() > MAX_MORE {
                true => Error::Limit(tr("the file list goes on forever").into()),
                false => damaged(),
            })?;
            let (is_dir, path) = (file.kind == FOLDER, format!("{path}{name}"));
            // Many names can lead to the same file, and each gets its own copy of where that is.
            used += (path.len() + file.data.inline.len() + size_of_val(&file.data.extents[..])) as u64;
            limits.check_list(used)?;
            let mut entry = Entry::new(path, file.size, file.modified, is_dir, file.kind == LINK);
            if !is_dir {
                entry.data = std::mem::take(&mut file.data);
            } else if seen.insert(place) {
                folders.push((format!("{}/", entry.info.name), file, depth + 1));
            } else {
                // A folder that contains itself would never end.
                return Err(damaged());
            }
            entries.push(entry);
        }
    }
    Ok(Some(entries))
}

fn open(image: &Parts) -> Option<(Disc<'_>, Place)> {
    let last = (image.len() / SECTOR).checked_sub(1)?;
    let sector = |n: u64| read(image, n.checked_mul(SECTOR)?, SECTOR);
    let mut anchors = [256, last, last.saturating_sub(256)].into_iter().filter_map(sector);
    let anchor = anchors.find(|d| kind(d) == Some(ANCHOR))?;
    let (len, start) = (number(&anchor, 16, 4)?, number(&anchor, 20, 4)?);

    let (mut partitions, mut volume) = (Vec::new(), None);
    for n in 0..(len / SECTOR).min(256) {
        let d = sector(start + n)?;
        match kind(&d) {
            Some(PARTITION) => partitions.push((number(&d, 22, 2)?, number(&d, 188, 4)? * SECTOR)),
            Some(VOLUME) => volume = Some(d),
            Some(END) | None => break,
            _ => {}
        }
    }
    let volume = volume.filter(|v| number(v, 212, 4) == Some(SECTOR))?;
    let start_of = |number: u64| partitions.iter().find(|p| p.0 == number).map(|p| p.1);
    let mut disc = Disc { image, maps: Vec::new(), more: Cell::default() };
    let mut rest = volume.get(440..)?;
    for _ in 0..number(&volume, 268, 4)?.min(8) {
        let (map, after) = rest.split_at_checked(usize::from(*rest.get(1)?))?;
        rest = after;
        let id = map.get(5..28).unwrap_or(&[]);
        let map = match map.first()? {
            1 => Map::Plain(start_of(number(map, 4, 2)?)?),
            2 if id.starts_with(b"*UDF Sparable Partition") => Map::Plain(start_of(number(map, 38, 2)?)?),
            2 if id.starts_with(b"*UDF Metadata Partition") => {
                let maps = vec![Map::Plain(start_of(number(map, 38, 2)?)?)];
                let base = Disc { image, maps, more: Cell::default() };
                // The file that holds the lists, or its copy.
                let lists = [40, 44].into_iter().find_map(|at| {
                    let file = base.file(Place { partition: 0, block: number(map, at, 4)? })?;
                    Some(file.data.extents)
                });
                Map::Metadata(lists?)
            }
            _ => return None,
        };
        disc.maps.push(map);
    }
    let files = disc.block(Place::long(&volume, 248)?).filter(|d| kind(d) == Some(FILE_SET))?;
    let root = Place::long(&files, 400)?;
    Some((disc, root))
}

impl Disc<'_> {
    /// Where a block is in the image.
    fn find(&self, p: Place) -> Option<u64> {
        let mut at = p.block.checked_mul(SECTOR)?;
        match self.maps.get(p.partition)? {
            Map::Plain(start) => start.checked_add(at),
            Map::Metadata(extents) => {
                for &(len, start) in extents {
                    if at < len {
                        return start?.checked_add(at);
                    }
                    at -= len;
                }
                None
            }
        }
    }

    fn block(&self, p: Place) -> Option<Vec<u8>> {
        read(self.image, self.find(p)?, SECTOR)
    }

    fn file(&self, place: Place) -> Option<File> {
        let d = self.block(place)?;
        let (time, lists) = match kind(&d)? {
            FILE => (84, 168),
            EXTENDED_FILE => (92, 208),
            _ => return None,
        };
        let (skip, len) = (number(&d, lists, 4)? as usize, number(&d, lists + 4, 4)? as usize);
        let list = d.get((lists + 8).checked_add(skip)?..)?.get(..len)?;
        let size = number(&d, 56, 8)?;
        let mut data = Data::default();
        match number(&d, 34, 2)? & 7 {
            3 => data.inline = list.get(..usize::try_from(size).ok()?)?.to_vec(),
            how @ (0 | 1) => data.extents = self.extents(list.to_vec(), how == 1, place.partition)?,
            _ => return None,
        }
        Some(File { kind: d[27], size, modified: modified(&d[time..time + 12]), data })
    }

    fn extents(&self, mut list: Vec<u8>, long: bool, partition: usize) -> Option<Vec<Extent>> {
        let mut extents = Vec::new();
        // A list can continue in other blocks, but not forever.
        for _ in 0..1 << 14 {
            let mut next = None;
            for item in list.chunks_exact(if long { 16 } else { 8 }) {
                let len = number(item, 0, 4)?;
                let place = if long { Place::long(item, 0)? } else { Place { partition, block: number(item, 4, 4)? } };
                // The top two bits say what kind of piece it is.
                match (len >> 30, len & 0x3FFF_FFFF) {
                    (_, 0) => break,
                    (0, len) => extents.push((len, Some(self.find(place)?))),
                    (3, _) => {
                        next = Some(place);
                        break;
                    }
                    (_, len) => extents.push((len, None)),
                }
            }
            let Some(place) = next else { return Some(extents) };
            let block = self.block(place).filter(|b| kind(b) == Some(MORE_EXTENTS))?;
            list = block.get(24..)?.get(..number(&block, 20, 4)? as usize)?.to_vec();
            self.more.set(self.more.get() + 1);
            if extents.len() > MAX_EXTENTS || self.more.get() > MAX_MORE {
                return None;
            }
        }
        None
    }
}

fn modified(t: &[u8]) -> Option<SystemTime> {
    // Twelve bits with a sign. -2047 means nobody knows.
    let offset = (i16::from_le_bytes([t[0], t[1]]) << 4) >> 4;
    let offset = if offset == -2047 { 0 } else { offset };
    moment(i16::from_le_bytes([t[2], t[3]]), [t[4], t[5], t[6], t[7], t[8]], offset.into())
}
