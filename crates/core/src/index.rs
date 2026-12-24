// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The index that lets a `.tar.zst` be listed instantly and unpacked on every core.
//!
//! File layout: independent zstd frames holding an ordinary tar stream, then two skippable
//! frames other tools ignore: our file list, and a standard zstd "seekable format" table.
//! The file list is never trusted: extraction checks each entry against the real tar header.

use crate::parts::Parts;
use crate::{Error, Result};
use shoko_words::tr;

const LIST_MAGIC: u32 = 0x184D_2A5D;
const SEEK_MAGIC: u32 = 0x184D_2A5E;
const SEEK_FOOTER: u32 = 0x8F92_EAB1;
const LIST_TAG: &[u8; 8] = b"TARIDX01";
/// Frames this size or smaller are decoded in memory, one per worker.
const MAX_FRAME: u32 = 16 << 20;
const MAX_LIST: u64 = 512 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Item {
    /// Position of the entry's headers in the uncompressed tar stream.
    pub start: u64,
    pub header_len: u32,
    pub size: u64,
    pub mtime: u64,
    pub is_dir: bool,
    pub name: String,
}

impl Item {
    pub fn data_start(&self) -> u64 {
        self.start + u64::from(self.header_len)
    }
    /// End including tar padding. Only valid once the layout has been checked.
    pub fn end(&self) -> u64 {
        self.data_start() + self.size.next_multiple_of(512)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub packed_start: u64,
    pub packed: u32,
    pub start: u64,
    pub size: u32,
}

impl Frame {
    pub fn end(&self) -> u64 {
        self.start + u64::from(self.size)
    }
}

pub(crate) struct Index {
    pub frames: Vec<Frame>,
    pub items: Vec<Item>,
}

/// Bytes to append after the data frames, whose `(packed, unpacked)` sizes are given.
pub(crate) fn encode(frames: &[(u32, u32)], items: &[Item]) -> Result<Vec<u8>> {
    let mut list = Vec::with_capacity(items.len() * 80);
    for i in items {
        list.extend(i.start.to_le_bytes());
        list.extend(i.header_len.to_le_bytes());
        list.extend(i.size.to_le_bytes());
        list.extend(i.mtime.to_le_bytes());
        list.push(i.is_dir.into());
        list.extend((i.name.len() as u32).to_le_bytes());
        list.extend(i.name.as_bytes());
    }
    let packed = zstd::bulk::compress(&list, 3).map_err(Error::corrupt)?;
    let too_big = |_| Error::Unsupported(tr("too many files for one archive").into());
    let mut out = Vec::new();
    out.extend(LIST_MAGIC.to_le_bytes());
    out.extend(u32::try_from(packed.len() + 16).map_err(too_big)?.to_le_bytes());
    out.extend(LIST_TAG);
    out.extend((list.len() as u64).to_le_bytes());
    out.extend(packed);
    let list_frame = u32::try_from(out.len()).map_err(too_big)?;

    let count = u32::try_from(frames.len() + 1).map_err(too_big)?;
    out.extend(SEEK_MAGIC.to_le_bytes());
    out.extend((count * 8 + 9).to_le_bytes());
    for (packed, size) in frames.iter().copied().chain([(list_frame, 0)]) {
        out.extend(packed.to_le_bytes());
        out.extend(size.to_le_bytes());
    }
    out.extend(count.to_le_bytes());
    out.push(0);
    out.extend(SEEK_FOOTER.to_le_bytes());
    Ok(out)
}

/// `None` when there is no index, or it is not one we can rely on. The caller then streams.
pub(crate) fn read(file: &Parts, max_entries: u64) -> Option<Index> {
    let file_len = file.len();
    let at = |len: u64, offset: u64| -> Option<Vec<u8>> {
        // Never allocate more than the file actually holds.
        if offset.checked_add(len)? > file_len {
            return None;
        }
        let mut buf = vec![0; usize::try_from(len).ok()?];
        file.read_exact_at(&mut buf, offset).ok()?;
        Some(buf)
    };
    let footer = at(9, file_len.checked_sub(9)?)?;
    if u32_at(&footer, 5)? != SEEK_FOOTER || footer[4] != 0 {
        return None;
    }
    let count = u64::from(u32_at(&footer, 0)?);
    let table_len = count * 8 + 17;
    let table_start = file_len.checked_sub(table_len)?;
    let table = at(table_len, table_start)?;
    if u32_at(&table, 0)? != SEEK_MAGIC || u64::from(u32_at(&table, 4)?) != table_len - 8 {
        return None;
    }
    let (mut packed_start, mut start) = (0u64, 0u64);
    let mut frames = Vec::with_capacity(count as usize);
    for row in table[8..table.len() - 9].as_chunks::<8>().0 {
        let (packed, size) = (u32_at(row, 0)?, u32_at(row, 4)?);
        frames.push(Frame { packed_start, packed, start, size });
        packed_start += u64::from(packed);
        start += u64::from(size);
    }
    let list = frames.pop()?;
    let usable = |f: &Frame| (1..=MAX_FRAME).contains(&f.size) && f.packed <= MAX_FRAME * 2;
    if packed_start != table_start || list.size != 0 || !frames.iter().all(usable) {
        return None;
    }
    let raw = at(list.packed.into(), list.packed_start)?;
    if raw.len() < 24
        || u32_at(&raw, 0)? != LIST_MAGIC
        || u32_at(&raw, 4)? as usize != raw.len() - 8
        || &raw[8..16] != LIST_TAG
    {
        return None;
    }
    let list_len = u64_at(&raw, 16)?;
    if list_len > MAX_LIST {
        return None;
    }
    let list = zstd::bulk::decompress(&raw[24..], list_len as usize).ok()?;
    let items = parse_items(&list, max_entries)?;
    check_layout(&items, start).then_some(Index { frames, items })
}

fn parse_items(mut list: &[u8], max_entries: u64) -> Option<Vec<Item>> {
    let mut items = Vec::new();
    while !list.is_empty() {
        let (head, rest) = list.split_at_checked(33)?;
        let (name, rest) = rest.split_at_checked(u32_at(head, 29)? as usize)?;
        items.push(Item {
            start: u64_at(head, 0)?,
            header_len: u32_at(head, 8)?,
            size: u64_at(head, 12)?,
            mtime: u64_at(head, 20)?,
            is_dir: head[28] != 0,
            name: std::str::from_utf8(name).ok()?.to_owned(),
        });
        if items.len() as u64 > max_entries {
            return None;
        }
        list = rest;
    }
    Some(items)
}

/// Entries must cover the tar stream exactly, so nothing can hide between or after them.
fn check_layout(items: &[Item], total: u64) -> bool {
    let mut at = 0u64;
    for i in items {
        if i.start != at || i.header_len < 512 || i.header_len % 512 != 0 || (i.is_dir && i.size != 0) {
            return false;
        }
        let end = i.size.checked_next_multiple_of(512).and_then(|s| s.checked_add(i.data_start()));
        match end {
            Some(end) if end <= total => at = end,
            _ => return false,
        }
    }
    total - at == 1024
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}
