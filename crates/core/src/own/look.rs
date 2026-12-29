// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What a piece of a file is, so that it can be packed as such. A wrong guess only costs size.

use super::x86;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) enum Kind {
    Text,
    /// Instructions of a 64-bit program.
    Exe,
    /// Texture blocks for graphics cards, 8 or 16 bytes each.
    Dxt(u8),
    /// Dots of 1 to 4 bytes.
    Picture(u8),
    /// Numbers in rows of 2 to 96 bytes.
    Rows(u8),
    /// 1 or 2 sides, samples of 2 or 3 bytes.
    Sound(u8, u8),
    Other,
    /// Packed already.
    Packed,
}

impl Kind {
    pub fn stride(self) -> usize {
        match self {
            Kind::Dxt(s) | Kind::Picture(s) | Kind::Rows(s) => s.into(),
            Kind::Sound(sides, wide) => usize::from(sides) * usize::from(wide),
            _ => 1,
        }
    }

    pub fn code(self) -> [u8; 3] {
        match self {
            Kind::Text => [0, 0, 0],
            Kind::Exe => [1, 0, 0],
            Kind::Dxt(s) => [2, s, 0],
            Kind::Picture(s) => [3, s, 0],
            Kind::Rows(s) => [4, s, 0],
            Kind::Sound(sides, wide) => [5, sides, wide],
            Kind::Other => [6, 0, 0],
            Kind::Packed => [7, 0, 0],
        }
    }

    pub fn from_code(code: [u8; 3]) -> Option<Kind> {
        Some(match code {
            [0, 0, 0] => Kind::Text,
            [1, 0, 0] => Kind::Exe,
            [2, s @ (8 | 16), 0] => Kind::Dxt(s),
            [3, s @ 1..=4, 0] => Kind::Picture(s),
            [4, s @ 2..=96, 0] => Kind::Rows(s),
            [5, sides @ 1..=2, wide @ 2..=3] => Kind::Sound(sides, wide),
            [6, 0, 0] => Kind::Other,
            [7, 0, 0] => Kind::Packed,
            _ => return None,
        })
    }
}

/// A stretch of one kind. `row` is how many bytes back the row above is, or where in memory a program's code goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Seg {
    pub at: usize,
    pub len: usize,
    pub kind: Kind,
    pub row: usize,
}

/// The same for a whole file, which can be bigger than what is in memory. Without a kind, its bytes have to tell.
#[derive(Clone, Copy)]
pub(crate) struct Span {
    from: u64,
    to: u64,
    what: Option<(Kind, usize)>,
}

pub(crate) fn le(b: &[u8], at: usize, n: usize) -> usize {
    b.get(at..at + n).map_or(0, |s| s.iter().rev().fold(0, |sum, &x| sum << 8 | usize::from(x)))
}

/// What the start of a file says about all of it. `whole`: how long the file is.
pub(crate) fn spans(head: &[u8], whole: u64) -> Vec<Span> {
    let mut all: Vec<Span> = Vec::new();
    let mut at = 0u64;
    // Whatever nobody claims has to tell by itself.
    let mut put = |from: u64, len: u64, kind: Kind, row: usize| {
        let (from, to) = (from.max(at).min(whole), from.saturating_add(len).min(whole));
        if from > at {
            all.push(Span { from: at, to: from, what: None });
        }
        if to > from {
            all.push(Span { from, to, what: Some((kind, row)) });
        }
        at = at.max(to);
    };
    let known = |at: usize, what: &[u8]| head.get(at..at + what.len()) == Some(what);
    if known(0, b"DDS ") && (known(84, b"DXT1") || known(84, b"DXT5")) {
        let s = if known(84, b"DXT1") { 8 } else { 16 };
        let (mut high, mut wide, mut p) = (le(head, 12, 4).max(1), le(head, 16, 4).max(1), 128u64);
        put(0, 128, Kind::Other, 0);
        // The picture, then the same in half the size, and so on.
        for _ in 0..le(head, 28, 4).clamp(1, 32) {
            let row = wide.div_ceil(4) * s;
            // A size like that is nonsense.
            if row > u32::MAX as usize {
                break;
            }
            let len = (row as u64).saturating_mul(high.div_ceil(4) as u64);
            put(p, len, Kind::Dxt(s as u8), row);
            p = p.saturating_add(len);
            (wide, high) = ((wide / 2).max(1), (high / 2).max(1));
        }
    } else if known(0, b"RIFF") && known(8, b"WAVE") {
        let (mut p, mut sides, mut bits, mut plain) = (12, 0, 0, false);
        while p + 8 <= head.len() {
            let len = le(head, p + 4, 4);
            if known(p, b"fmt ") {
                plain = matches!(le(head, p + 8, 2), 1 | 0xfffe);
                (sides, bits) = (le(head, p + 10, 2), le(head, p + 22, 2));
            }
            if known(p, b"data") {
                if plain && matches!(sides, 1 | 2) && matches!(bits, 16 | 24) {
                    put(0, p as u64 + 8, Kind::Other, 0);
                    put(p as u64 + 8, len as u64, Kind::Sound(sides as u8, bits as u8 / 8), 0);
                }
                break;
            }
            p += 8 + len + (len & 1);
        }
    } else if head.len() > 18 && head[1] == 0 && head[2] == 2 && matches!(head[16], 24 | 32) {
        // TGA has no mark of its own, so its size has to fit.
        let (wide, high, s) = (le(head, 12, 2), le(head, 14, 2), usize::from(head[16] / 8));
        let (from, len) = (18 + u64::from(head[0]), (wide * high * s) as u64);
        if len > 0 && (from + len..from + len + 100).contains(&whole) {
            put(from, len, Kind::Picture(s as u8), wide * s);
        }
    } else if known(0, &[0xff, 0xd8, 0xff]) || known(0, b"\x89PNG") {
        put(0, whole, Kind::Packed, 0);
    } else if known(0, b"MZ") {
        for s in x86::sections(head, whole).unwrap_or_default().into_iter().filter(|s| s.runs) {
            put(s.at as u64, s.len as u64, Kind::Exe, s.memory);
        }
    }
    if at < whole {
        all.push(Span { from: at, to: whole, what: None });
    }
    all
}

/// The part of `spans` that `b` holds, which begins at `from` in the file.
pub(crate) fn clip(spans: &[Span], b: &[u8], from: u64) -> Vec<Seg> {
    let mut out = Vec::new();
    let end = from + b.len() as u64;
    for s in spans.iter().filter(|s| s.from < end && s.to > from) {
        let (start, stop) = (s.from.max(from), s.to.min(end));
        let (at, len) = ((start - from) as usize, (stop - start) as usize);
        let Some((kind, row)) = s.what else {
            guess(&b[at..at + len], at, &mut out);
            continue;
        };
        let inside = (start - s.from) as usize;
        match kind {
            Kind::Exe => out.push(Seg { at, len, kind, row: row + inside }),
            _ => {
                // Begins with a whole dot, block or sample.
                let skip = (kind.stride() - inside % kind.stride()) % kind.stride();
                let skip = skip.min(len);
                out.push(Seg { at, len: skip, kind: Kind::Other, row: 0 });
                out.push(Seg { at: at + skip, len: len - skip, kind, row });
            }
        }
    }
    out.retain(|s| s.len > 0);
    out
}

pub(crate) fn look(b: &[u8]) -> Vec<Seg> {
    clip(&spans(b, b.len() as u64), b, 0)
}

fn guess(b: &[u8], at: usize, out: &mut Vec<Seg>) {
    let mut p = 0;
    let first = out.len();
    while p < b.len() {
        let e = if b.len() - p < 1 << 17 { b.len() } else { p + (1 << 16) };
        let kind = feel(&b[p..e]);
        match out[first..].last_mut() {
            Some(last) if last.kind == kind => last.len += e - p,
            _ => out.push(Seg { at: at + p, len: e - p, kind, row: 0 }),
        }
        p = e;
    }
}

fn is_text(b: &[u8]) -> bool {
    let plain = b.iter().filter(|&&c| (c >= 32 && c != 127) || matches!(c, 9 | 10 | 13)).count();
    !b.is_empty()
        && !b.contains(&0)
        && plain * 100 >= b.len() * 99
        && b.iter().filter(|&&c| c >= 128).count() * 4 < b.len()
}

/// Bits that a byte really holds.
fn entropy(b: &[u8]) -> f64 {
    let mut seen = [0u32; 256];
    for &x in b {
        seen[usize::from(x)] += 1;
    }
    let share = |n: u32| f64::from(n) / b.len() as f64;
    seen.into_iter().filter(|&n| n > 0).map(|n| -share(n) * share(n).log2()).sum()
}

/// Words, rows of numbers with a fixed length, packed already, or something else.
fn feel(b: &[u8]) -> Kind {
    if is_text(b) {
        return Kind::Text;
    }
    if b.len() < 2048 {
        return Kind::Other;
    }
    let sample = &b[..b.len().min(1 << 16)];
    let mut same = [0usize; 97];
    for (s, n) in same.iter_mut().enumerate().skip(1) {
        *n = sample[s..].iter().zip(sample).filter(|(a, b)| a == b).count();
    }
    let best = same.iter().copied().max().unwrap_or(0);
    let first = (1..97).find(|&s| same[s] * 100 >= best * 94).unwrap_or(1);
    let mut usual = same;
    usual[1..].sort_unstable();
    if first > 1 && best * 8 > sample.len() && best * 2 > usual[49] * 3 {
        return Kind::Rows(first as u8);
    }
    if entropy(sample) > 7.95 { Kind::Packed } else { Kind::Other }
}
