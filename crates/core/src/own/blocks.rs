// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! One block of data of one kind, packed in the way that suits it. The numbers of the ways are part of the format.

use super::look::Kind;
use super::model::{self, Part};
use super::sound;
use crate::{Error, Result};
use lzma_rust2::{LzmaOptions, LzmaReader, LzmaWriter};
use ppmd_rust::{Ppmd7Decoder, Ppmd7Encoder};
use shoko_words::tr;
use std::io::{Read, Write};

/// More than any block has.
pub(crate) const MOST: usize = 32 << 20;

type Tick<'a> = &'a dyn Fn() -> Result<()>;

/// What is tried. The smallest result wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Way {
    Quick,
    Sound,
    Model,
    Words,
    /// LZMA, with this many bits of the place in it.
    Repeats(u32),
    /// Numbers in columns, if that helps, then as words or as repeats.
    ColumnWords,
    ColumnRepeats,
}

pub(crate) fn ways(kind: Kind, strong: bool) -> &'static [Way] {
    match kind {
        Kind::Packed => &[Way::Quick],
        Kind::Sound(..) => &[Way::Sound],
        _ if strong => &[Way::Model],
        Kind::Text => &[Way::Words],
        Kind::Exe => &[Way::Repeats(0)],
        Kind::Dxt(_) | Kind::Rows(_) | Kind::Picture(_) => &[Way::ColumnRepeats, Way::ColumnWords],
        Kind::Other => &[Way::Repeats(2), Way::Words],
    }
}

const STORED: u8 = 0;
const ZSTD: u8 = 1;
const SOUND: u8 = 2;
const MODEL: u8 = 3;
const PPMD: u8 = 4;
const LZMA: u8 = 5;
/// Columns: as they are, less the one before, less the row above, or as dots. With `TEN` more it is PPMd inside.
const PLAIN: u8 = 6;
const BEFORE: u8 = 7;
const ABOVE: u8 = 8;
const DOTS: u8 = 9;
const TEN: u8 = 10;

impl Way {
    /// Memory while packing `len` bytes.
    pub fn need(self, len: usize) -> u64 {
        match self {
            Way::Quick | Way::Sound => len as u64 * 2 + (4 << 20),
            Way::Model => len as u64 * 2 + model::memory(len),
            Way::Words => len as u64 * 2 + u64::from(ppmd_memory(len)),
            Way::ColumnWords => len as u64 * 4 + u64::from(ppmd_memory(len)),
            Way::Repeats(_) | Way::ColumnRepeats => len as u64 * 14 + (4 << 20),
        }
    }

    /// The number of the way, and the packed data.
    pub fn pack(self, kind: Kind, parts: &[Part], b: &[u8], tick: Tick) -> Result<(u8, Vec<u8>)> {
        Ok(match self {
            Way::Quick => (ZSTD, zstd::bulk::compress(b, 3).map_err(Error::corrupt)?),
            Way::Sound => match kind {
                Kind::Sound(sides, wide) => (SOUND, sound::pack(b, (sides.into(), wide.into()), tick)?),
                _ => (STORED, b.to_vec()),
            },
            Way::Model => (MODEL, model::pack(kind, parts, b, tick)?),
            Way::Words => (PPMD, ppmd(b, tick)?),
            Way::Repeats(pb) => (LZMA, lzma(b, pb, tick)?),
            Way::ColumnWords | Way::ColumnRepeats => {
                let words = self == Way::ColumnWords;
                match best_columns(kind, parts, b)? {
                    None if words => (PPMD, ppmd(b, tick)?),
                    None => (LZMA, lzma(b, 0, tick)?),
                    Some((how, laid)) if words => (how + TEN, ppmd(&laid, tick)?),
                    Some((how, laid)) => (how, lzma(&laid, 0, tick)?),
                }
            }
        })
    }
}

/// Memory for unpacking a block.
pub(crate) fn need(how: u8, len: usize) -> u64 {
    let own = match how {
        MODEL => model::memory(len),
        PPMD | TEN.. => ppmd_memory(len).into(),
        _ => 0,
    };
    len as u64 * 3 + own + (1 << 20)
}

pub(crate) fn unpack(how: u8, kind: Kind, parts: &[Part], d: &[u8], len: usize, tick: Tick) -> Result<Vec<u8>> {
    let columns = |raw: Vec<u8>, how: u8| match how {
        PLAIN..=DOTS => Ok(lay(how, kind, parts, &raw, true)),
        _ => Err(damaged()),
    };
    let out = match (how, kind) {
        (STORED, _) => d.to_vec(),
        (ZSTD, _) => zstd::bulk::decompress(d, len).map_err(Error::corrupt)?,
        (SOUND, Kind::Sound(sides, wide)) => sound::unpack(d, len, (sides.into(), wide.into()), tick)?,
        (MODEL, _) => model::unpack(kind, parts, d, len, tick)?,
        (PPMD, _) => unppmd(d, len, tick)?,
        (LZMA, _) => unlzma(d, len, tick)?,
        (PLAIN..=DOTS, _) => columns(unlzma(d, len, tick)?, how)?,
        (TEN.., _) => columns(unppmd(d, len, tick)?, how - TEN)?,
        _ => return Err(damaged()),
    };
    if out.len() == len { Ok(out) } else { Err(damaged()) }
}

fn damaged() -> Error {
    Error::corrupt(tr("the decoder failed on malformed data"))
}

/// The best way to lay out the columns shows on a sample. `None`: as it is.
fn best_columns(kind: Kind, parts: &[Part], b: &[u8]) -> Result<Option<(u8, Vec<u8>)>> {
    let sample = &b[..b.len().min(1 << 18)];
    let row = parts.first().map_or(0, |p| p.row);
    let size = |b: &[u8]| zstd::bulk::compress(b, 6).map(|p| p.len()).map_err(Error::corrupt);
    let mut best = (size(sample)?, None);
    let fits = |how: &u8| match *how {
        ABOVE => row > 0,
        DOTS => matches!(kind, Kind::Picture(_)),
        _ => true,
    };
    for how in (PLAIN..=DOTS).filter(fits) {
        let size = size(&lay(how, kind, parts, sample, false))?;
        if size < best.0 {
            best = (size, Some(how));
        }
    }
    Ok(best.1.map(|how| (how, lay(how, kind, parts, b, false))))
}

fn lay(how: u8, kind: Kind, parts: &[Part], b: &[u8], back: bool) -> Vec<u8> {
    let s = kind.stride();
    let row = parts.first().map_or(0, |p| p.row);
    match (how, back) {
        (BEFORE, _) => columns(b, s, s, back),
        (ABOVE, _) => columns(b, s, row, back),
        (DOTS, false) => columns(&dots(b.to_vec(), parts, s, false), s, 0, false),
        (DOTS, true) => dots(columns(b, s, 0, true), parts, s, true),
        _ => columns(b, s, 0, back),
    }
}

/// All first bytes of the rows, then all second ones and so on, each less the one `less` back (0: as it is).
fn columns(b: &[u8], s: usize, less: usize, back: bool) -> Vec<u8> {
    let n = b.len();
    let mut out = vec![0; n];
    let before = |b: &[u8], i: usize| if less > 0 && i >= less { b[i - less] } else { 0 };
    if back {
        let mut starts = Vec::with_capacity(s);
        let mut at = 0;
        for c in 0..s {
            starts.push(at);
            at += (n + s - 1 - c) / s;
        }
        for i in 0..n {
            out[i] = b[starts[i % s] + i / s].wrapping_add(before(&out, i));
        }
    } else {
        let places = (0..s).flat_map(|c| (c..n).step_by(s));
        for (o, i) in out.iter_mut().zip(places) {
            *o = b[i].wrapping_sub(before(b, i));
        }
    }
    out
}

/// Each dot less what its three neighbours say it is, and red and blue less green.
fn dots(mut b: Vec<u8>, parts: &[Part], s: usize, back: bool) -> Vec<u8> {
    let raw = if back { Vec::new() } else { b.clone() };
    let mut from = 0;
    for p in parts {
        let e = (from + p.len).min(b.len());
        let near = |b: &[u8], i: usize| -> u8 {
            let k = i - from;
            let left = if k >= s { b[i - s] } else { 0 };
            if p.row == 0 || k < p.row {
                return left;
            }
            let up = b[i - p.row];
            let both = if k >= p.row + s { b[i - p.row - s] } else { up };
            match both {
                _ if both >= left.max(up) => left.min(up),
                _ if both <= left.min(up) => left.max(up),
                _ => left.wrapping_add(up).wrapping_sub(both),
            }
        };
        let first = from + (s - p.col % s) % s;
        let green = |b: &mut [u8]| {
            if s >= 3 && first < e {
                for dot in b[first..e].chunks_exact_mut(s) {
                    let g = if back { dot[1] } else { dot[1].wrapping_neg() };
                    dot[0] = dot[0].wrapping_add(g);
                    dot[2] = dot[2].wrapping_add(g);
                }
            }
        };
        if back {
            green(&mut b);
            for i in from..e {
                b[i] = b[i].wrapping_add(near(&b, i));
            }
        } else {
            for (i, b) in b.iter_mut().enumerate().take(e).skip(from) {
                *b = b.wrapping_sub(near(&raw, i));
            }
            green(&mut b);
        }
        from = e;
    }
    b
}

/// Packs or unpacks a little at a time, so that it can be stopped.
const PIECE: usize = 1 << 20;

fn lzma(b: &[u8], pb: u32, tick: Tick) -> Result<Vec<u8>> {
    let mut options = LzmaOptions::with_preset(6);
    options.dict_size = (b.len() as u32).max(4096);
    options.pb = pb;
    options.nice_len = 128;
    let mut w = LzmaWriter::new_use_header(Vec::new(), &options, Some(b.len() as u64)).map_err(Error::corrupt)?;
    for piece in b.chunks(PIECE) {
        tick()?;
        w.write_all(piece).map_err(Error::corrupt)?;
    }
    w.finish().map_err(Error::corrupt)
}

fn unlzma(d: &[u8], len: usize, tick: Tick) -> Result<Vec<u8>> {
    // In KB. The dictionary is as big as the block.
    let most = (MOST as u32 >> 10) + 1024;
    read_all(LzmaReader::new_mem_limit(d, most, None).map_err(Error::corrupt)?, len, tick)
}

const ORDER: u32 = 8;

/// Part of the format: both sides need the same.
fn ppmd_memory(len: usize) -> u32 {
    (len.min(16 << 20) as u32 * 12).clamp(2 << 20, 192 << 20)
}

fn ppmd(b: &[u8], tick: Tick) -> Result<Vec<u8>> {
    let mut w = Ppmd7Encoder::new(Vec::new(), ORDER, ppmd_memory(b.len())).map_err(Error::corrupt)?;
    for piece in b.chunks(PIECE) {
        tick()?;
        w.write_all(piece).map_err(Error::corrupt)?;
    }
    w.finish(false).map_err(Error::corrupt)
}

fn unppmd(d: &[u8], len: usize, tick: Tick) -> Result<Vec<u8>> {
    read_all(Ppmd7Decoder::new(d, ORDER, ppmd_memory(len)).map_err(Error::corrupt)?, len, tick)
}

fn read_all(mut from: impl Read, len: usize, tick: Tick) -> Result<Vec<u8>> {
    let mut out = vec![0; len];
    for piece in out.chunks_mut(PIECE) {
        tick()?;
        from.read_exact(piece).map_err(Error::corrupt)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Something with a pattern, so that every way has something to find.
    fn made_up(len: usize) -> Vec<u8> {
        let mut x = 7u32;
        let step = |i: usize| {
            x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (i / 40) as u8 ^ (i % 7 * 9) as u8 ^ (x >> 29) as u8
        };
        (0..len).map(step).collect()
    }

    #[test]
    fn every_way_leads_back() {
        let kinds = [
            Kind::Text,
            Kind::Exe,
            Kind::Dxt(8),
            Kind::Dxt(16),
            Kind::Picture(1),
            Kind::Picture(3),
            Kind::Picture(4),
            Kind::Rows(12),
            Kind::Rows(7),
            Kind::Sound(1, 2),
            Kind::Sound(2, 3),
            Kind::Other,
            Kind::Packed,
        ];
        let tick = || Ok(());
        for kind in kinds {
            let s = kind.stride();
            for len in [1, s, 5 * s + 1, 6000] {
                let b = made_up(len);
                let half = len / 2;
                let parts = [Part { len: half, row: s * 10, col: 0 }, Part { len: len - half, row: 0, col: 1 % s }];
                for way in ways(kind, true).iter().chain(ways(kind, false)) {
                    let (how, packed) = way.pack(kind, &parts, &b, &tick).unwrap();
                    let back = unpack(how, kind, &parts, &packed, len, &tick).unwrap();
                    assert!(back == b, "{kind:?} {way:?} {len}");
                    // Damage may end in an error or in nonsense, but it ends.
                    for cut in [0, packed.len() / 2] {
                        let _ = crate::guard(|| unpack(how, kind, &parts, &packed[..cut], len, &tick));
                    }
                }
                for how in PLAIN..=DOTS {
                    let laid = lay(how, kind, &parts, &b, false);
                    assert!(lay(how, kind, &parts, &laid, true) == b, "{kind:?} {how} {len}");
                }
            }
        }
    }
}
