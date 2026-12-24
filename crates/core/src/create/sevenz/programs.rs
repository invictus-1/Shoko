// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! BCJ2, 7-Zip's filter for programs. It moves jump addresses into streams of their own, which makes
//! the rest compress better. The library reads it but cannot write it, so the block's description
//! is written here as a tiny 7z archive, which the library then copies from.

use super::{Source, entry_7z};
use crate::{Control, Error, Result};
use lzma_rust2::filter::bcj2::{Bcj2Options, Bcj2Writer};
use lzma_rust2::{Lzma2Options, Lzma2Writer, LzmaOptions, LzmaWriter};
use sevenz_rust2::{Archive, ArchiveWriter, Error as LibError, Password};
use shoko_words::fill;
use std::io::{Cursor, Seek, Write};
use std::sync::atomic::Ordering::Relaxed;

/// Dictionary for the address streams.
const SIDE: u32 = 1 << 20;

pub(super) struct Block {
    mini: Vec<u8>,
    /// Size and checksum of each file.
    files: Vec<(u64, u32)>,
}

/// `dictionary` must be a power of two.
pub(super) fn pack(files: &[Vec<u8>], level: u32, dictionary: u32, control: &Control) -> Result<Block> {
    let total: u64 = files.iter().map(|f| f.len() as u64).sum();
    // The jump limit and `lc` gave the smallest result on a mix of Windows and Rust programs.
    let jumps = Bcj2Options { relative_limit: 32 << 20, uncompressed_size: Some(total) };
    let mut filter = Bcj2Writer::new(std::array::from_fn(|_| Vec::new()), &jumps).map_err(failed)?;
    for file in files {
        control.check()?;
        filter.write_all(file).map_err(failed)?;
    }
    let [main, call, jump, range] = filter.finish().map_err(failed)?;

    let mut options = Lzma2Options::with_preset(level);
    options.lzma_options.dict_size = dictionary;
    options.lzma_options.lc = 4;
    if level == 9 {
        options.lzma_options.nice_len = 273;
    }
    let mut lzma = Lzma2Writer::new(Vec::new(), options);
    for part in main.chunks(64 << 10) {
        control.check()?;
        lzma.write_all(part).map_err(failed)?;
        control.bytes_done.fetch_add(part.len() as u64, Relaxed);
    }
    let packed_main = lzma.finish().map_err(failed)?;
    control.bytes_done.fetch_add(total.saturating_sub(main.len() as u64), Relaxed);

    // Addresses are four bytes each, which these settings take into account.
    let side = LzmaOptions { dict_size: SIDE, lc: 0, lp: 2, ..LzmaOptions::with_preset(level) };
    let squeeze = |data: &[u8]| {
        let mut lzma = LzmaWriter::new_no_header(Vec::new(), &side, false)?;
        lzma.write_all(data)?;
        lzma.finish()
    };
    let streams = [packed_main, squeeze(&call).map_err(failed)?, squeeze(&jump).map_err(failed)?, range];

    let infos: Vec<_> = files.iter().map(|f| (f.len() as u64, crc32fast::hash(f))).collect();
    let mut list = vec![1, 4];
    list.extend([6, 0, 4, 9]);
    streams.iter().for_each(|s| number(&mut list, s.len() as u64));
    list.push(0);
    // One block of four coders: BCJ2 with four inputs, fed by LZMA2, LZMA, LZMA and a plain stream.
    list.extend([7, 11, 1, 0, 4]);
    list.extend([0x14, 3, 3, 1, 0x1B, 4, 1]);
    list.extend([0x21, 0x21, 1, (dictionary.ilog2() as u8 - 12) * 2]);
    for _ in 0..2 {
        list.extend([0x23, 3, 1, 1, 5, side.get_props()]);
        list.extend(SIDE.to_le_bytes());
    }
    list.extend([0, 1, 1, 2, 2, 3]);
    list.extend([4, 5, 6, 3]);
    list.push(12);
    [total, main.len() as u64, call.len() as u64, jump.len() as u64].iter().for_each(|n| number(&mut list, *n));
    list.push(0);
    // The files in it. The last size follows from the total.
    list.extend([8, 13]);
    number(&mut list, infos.len() as u64);
    list.push(9);
    infos[..infos.len() - 1].iter().for_each(|f| number(&mut list, f.0));
    list.extend([10, 1]);
    infos.iter().for_each(|f| list.extend(f.1.to_le_bytes()));
    list.extend([0, 0]);
    list.push(5);
    number(&mut list, infos.len() as u64);
    list.extend([0, 0]);

    let mut start = Vec::new();
    start.extend((streams.iter().map(Vec::len).sum::<usize>() as u64).to_le_bytes());
    start.extend((list.len() as u64).to_le_bytes());
    start.extend(crc32fast::hash(&list).to_le_bytes());
    let mut mini = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 4];
    mini.extend(crc32fast::hash(&start).to_le_bytes());
    mini.extend(start);
    streams.iter().for_each(|s| mini.extend(s));
    mini.extend(list);
    Ok(Block { mini, files: infos })
}

impl Block {
    pub fn add_to<W: Write + Seek>(
        self,
        archive: &mut ArchiveWriter<W>,
        sources: &[Source],
    ) -> std::result::Result<(), LibError> {
        let mut from = Cursor::new(self.mini);
        let mut mini = Archive::read(&mut from, &Password::empty())?;
        for ((entry, source), (size, crc)) in mini.files.iter_mut().zip(sources).zip(self.files) {
            *entry = entry_7z(source, true);
            (entry.size, entry.crc, entry.has_crc) = (size, crc.into(), true);
        }
        archive.push_raw_block(&mini, 0, &mut from, |e| e.name.clone())?;
        Ok(())
    }
}

fn failed(e: std::io::Error) -> Error {
    Error::Unsupported(fill("program data could not be packed ({why})", &[("why", &e)]))
}

/// 7z's variable-length numbers, always in the simplest long form when above 127.
fn number(out: &mut Vec<u8>, n: u64) {
    if n < 128 {
        out.push(n as u8);
    } else {
        out.push(0xFF);
        out.extend(n.to_le_bytes());
    }
}
