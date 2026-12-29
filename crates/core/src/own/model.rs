// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The strongest way to pack: guesses every bit from many points of view at once, and weighs them by how right they
//! have been. Unpacking makes the same guesses, so it takes as long as packing. What it does must never change: old
//! archives rely on it.

use super::look::Kind;
use super::maths::{exp, ln};
use super::x86::X86;
use crate::Result;
use std::sync::OnceLock;

struct Tables {
    stretch: Vec<i16>,
    squash: Vec<u16>,
    share: [i32; 1024],
}

impl Tables {
    fn get() -> &'static Tables {
        static TABLES: OnceLock<Tables> = OnceLock::new();
        TABLES.get_or_init(|| {
            let stretch = |i: i32| {
                let p = (f64::from(i) + 0.5) / 4096.0;
                (ln(p / (1.0 - p)) * 256.0).round().clamp(-2047.0, 2047.0) as i16
            };
            let squash = |i: i32| {
                let p = 65536.0 / (1.0 + exp(-(f64::from(i) - 2048.0) / 256.0));
                p.round().clamp(16.0, 65520.0) as u16
            };
            Tables {
                stretch: (0..4096).map(stretch).collect(),
                squash: (0..4096).map(squash).collect(),
                share: std::array::from_fn(|n| (65536.0 / (n as f64 + 1.6)) as i32),
            }
        })
    }
    #[inline(always)]
    fn st(&self, p: u32) -> i32 {
        self.stretch[(p >> 4) as usize & 4095].into()
    }
    #[inline(always)]
    fn sq(&self, d: i32) -> u32 {
        self.squash[(d.clamp(-2047, 2047) + 2048) as usize].into()
    }
}

/// Points of view at most.
const VIEWS: usize = 11;
/// Two for each, and two for the longest repeat. A whole number of SIMD steps.
const INPUTS: usize = 24;

/// The first tells whose it is, the others are the guesses for four bits: 22 bits of probability, 10 of how often seen.
#[repr(align(64))]
#[derive(Clone, Copy)]
struct Slot([u32; 16]);

/// Memory for one block of `len` bytes.
pub(crate) fn memory(len: usize) -> u64 {
    (slots(len, VIEWS) * size_of::<Slot>()) as u64 + (8 << 20)
}

fn slots(len: usize, views: usize) -> usize {
    (len * views / 6).next_power_of_two().clamp(1 << 12, 1 << 21)
}

struct Mixer {
    w: Vec<[i32; INPUTS]>,
    at: usize,
    out: u32,
}

impl Mixer {
    fn new(sets: usize, first: i32) -> Self {
        let row = std::array::from_fn(|i| if i % 2 == 0 { first } else { 0 });
        Mixer { w: vec![row; sets], at: 0, out: 32768 }
    }

    #[inline(always)]
    fn mix(&mut self, x: &[i32; INPUTS], set: usize, t: &Tables) -> i32 {
        self.at = set;
        let w = &self.w[set];
        let mut sum = 0i32;
        for i in 0..INPUTS {
            sum = sum.wrapping_add(x[i].wrapping_mul(w[i] >> 2) >> 8);
        }
        let d = (sum >> 6).clamp(-2047, 2047);
        self.out = t.sq(d);
        d
    }

    #[inline(always)]
    fn learn(&mut self, x: &[i32; INPUTS], bit: u32, rate: i32) {
        let error = (((bit << 16) as i32 - self.out as i32) * rate) >> 4;
        let w = &mut self.w[self.at];
        for i in 0..INPUTS {
            w[i] = w[i].wrapping_add(x[i].wrapping_mul(error).wrapping_add(0x8000) >> 16);
        }
    }
}

/// Learns how right the final guesses really are.
struct Refiner {
    t: Vec<u16>,
    at: usize,
}

impl Refiner {
    fn new(n: usize, tables: &Tables) -> Self {
        let row: [u16; 33] = std::array::from_fn(|j| tables.sq((j as i32 - 16) * 128) as u16);
        Refiner { t: row.repeat(n), at: 0 }
    }

    #[inline(always)]
    fn refine(&mut self, d: i32, set: usize) -> u32 {
        let v = d + 2048;
        let (lo, w) = ((v >> 7) as usize, (v & 127) as u32);
        let at = set * 33 + lo;
        self.at = at + usize::from(w >= 64);
        (u32::from(self.t[at]) * (128 - w) + u32::from(self.t[at + 1]) * w) >> 7
    }

    #[inline(always)]
    fn learn(&mut self, bit: u32) {
        let goal = if bit == 1 { 65535 } else { 0 };
        let e = &mut self.t[self.at];
        *e = (i32::from(*e) + ((goal - i32::from(*e)) >> 6)) as u16;
    }
}

struct Model {
    t: &'static Tables,
    kind: Kind,
    n: usize,
    slots: Vec<Slot>,
    mask: usize,
    hash: [u32; VIEWS],
    base: [usize; VIEWS],
    limit: u32,
    x: [i32; INPUTS],
    first: Mixer,
    second: Mixer,
    third: Mixer,
    top: Mixer,
    topx: [i32; INPUTS],
    r1: Refiner,
    r2: Refiner,
    p: u32,
    /// The bits of this byte so far, with a one in front.
    c0: usize,
    bits: u32,
    /// Where each run of five bytes was last seen, and the longest repeat that goes on right now.
    seen: Vec<u32>,
    m_at: usize,
    m_len: usize,
    m_table: [u32; 64],
    m_set: usize,
    m_side: i32,
    word: u32,
    before: u32,
    field: u32,
    field_no: u32,
    line: usize,
    above: usize,
    col: usize,
    last: usize,
    x86: X86,
}

#[inline(always)]
fn mix(a: u32, b: u32) -> u32 {
    (a ^ b.wrapping_mul(0x9E37_79B1)).rotate_left(13).wrapping_mul(0x85EB_CA6B)
}
#[inline(always)]
fn h2(view: u32, a: u32) -> u32 {
    mix(view.wrapping_mul(0x27D4_EB2F) + 1, a)
}
#[inline(always)]
fn h3(view: u32, a: u32, b: u32) -> u32 {
    mix(h2(view, a), b)
}

/// What `back` bytes before the end was, or 0.
#[inline(always)]
fn get(b: &[u8], back: usize) -> u32 {
    if back != 0 && b.len() >= back { b[b.len() - back].into() } else { 0 }
}

impl Model {
    fn new(kind: Kind, len: usize) -> Self {
        let t = Tables::get();
        let n = match kind {
            Kind::Text | Kind::Exe => 11,
            Kind::Dxt(_) | Kind::Picture(_) | Kind::Rows(_) => 10,
            _ => 9,
        };
        let slots = slots(len, n);
        let mut top = Mixer::new(256, 0);
        top.w.iter_mut().for_each(|w| w[..3].fill(65536 / 3));
        Model {
            t,
            kind,
            n,
            slots: vec![Slot([1 << 31; 16]); slots],
            mask: slots - 1,
            hash: [0; VIEWS],
            base: [0; VIEWS],
            limit: if matches!(kind, Kind::Text | Kind::Exe) { 255 } else { 400 },
            x: [0; INPUTS],
            first: Mixer::new(256, 65536 / 5),
            second: Mixer::new(2048, 65536 / 5),
            third: Mixer::new(256 * 9, 65536 / 5),
            top,
            topx: [0; INPUTS],
            r1: Refiner::new(65536, t),
            r2: Refiner::new(65536, t),
            p: 32768,
            c0: 1,
            bits: 0,
            seen: vec![0; 1 << 20],
            m_at: 0,
            m_len: 0,
            m_table: [1 << 31; 64],
            m_set: 0,
            m_side: 0,
            word: 0,
            before: 0,
            field: 0,
            field_no: 0,
            line: 0,
            above: 0,
            col: 0,
            last: 0,
            x86: X86::new(),
        }
    }

    /// Finds the four bits' guesses of every view, at a byte's start and at its middle.
    #[inline(always)]
    fn find(&mut self) {
        let mid = if self.bits == 4 { self.c0 as u32 + 256 } else { 0 };
        for i in 0..self.n {
            let h = mix(self.hash[i], mid + i as u32 * 7919);
            let mark = (h & 0xff) << 16 | h >> 16 | 1;
            let mut at = (h >> 8) as usize & self.mask;
            if self.slots[at].0[0] != mark {
                let other = at ^ 1;
                let known = self.slots[other].0[0] == mark;
                // The one less used makes room.
                if known || (self.slots[other].0[1] & 1023) < (self.slots[at].0[1] & 1023) {
                    at = other;
                }
                if !known {
                    let slot = &mut self.slots[at].0;
                    *slot = [1 << 31; 16];
                    slot[0] = mark;
                }
            }
            self.base[i] = at;
        }
    }

    /// The longest repeat. Returns the byte it promises plus one, and which of 22 lengths it has.
    #[inline(always)]
    fn repeat(&mut self, b: &[u8]) -> (u32, u32) {
        let i = b.len();
        if i > 0 {
            if self.m_len > 0 && b[self.m_at] == b[i - 1] {
                self.m_len = (self.m_len + 1).min(65535);
                self.m_at += 1;
            } else {
                self.m_len = 0;
            }
        }
        if i >= 6 {
            let four = u32::from_le_bytes([b[i - 1], b[i - 2], b[i - 3], b[i - 4]]);
            let h = four.wrapping_mul(0x9E37_79B1) ^ u32::from(b[i - 5]).wrapping_mul(0x85EB_CA6B);
            let h = (h >> 12) as usize;
            let at = self.seen[h] as usize;
            if self.m_len == 0 && at > 0 {
                let len = (0..at.min(400)).take_while(|&l| b[at - 1 - l] == b[i - 1 - l]).count();
                if len >= 5 {
                    (self.m_len, self.m_at) = (len, at);
                }
            }
            self.seen[h] = i as u32;
        }
        self.m_set = match self.m_len {
            l @ 0..=15 => l,
            16..=23 => 16,
            24..=31 => 17,
            32..=63 => 18,
            64..=127 => 19,
            128..=399 => 20,
            _ => 21,
        };
        (if self.m_len > 0 { u32::from(b[self.m_at]) + 1 } else { 0 }, self.m_set as u32)
    }

    /// Everything that only changes with a whole byte. `row`: how far back the row above is (0: none), `col`: the place
    /// in the row of numbers.
    #[inline(always)]
    fn start(&mut self, b: &[u8], row: usize, col: usize) {
        self.col = col;
        let (said, long) = self.repeat(b);
        let b1 = get(b, 1);
        self.hash = match self.kind {
            Kind::Text => self.text(b, said, long),
            Kind::Exe => self.exe(b, said, long),
            Kind::Dxt(s) => dxt(b, s.into(), row, col, said, long),
            Kind::Picture(s) => picture(b, s.into(), row, col),
            Kind::Rows(s) => rows(b, s.into(), col, said, long),
            _ => {
                let (b2, b3, b4) = (get(b, 2), get(b, 3), get(b, 4));
                let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24;
                [
                    h2(1, b1),
                    h2(2, b1 | b2 << 8),
                    h2(3, o4 & 0xff_ffff),
                    h2(4, o4),
                    h3(5, o4, get(b, 5) | get(b, 6) << 8),
                    h2(6, b2 | b3 << 8),
                    h3(7, b4, b.len() as u32 & 3),
                    h3(8, b1 | get(b, 8) << 8, 1),
                    h3(9, said, long),
                    0,
                    0,
                ]
            }
        };
        (self.c0, self.bits, self.last) = (1, 0, b1 as usize);
        self.find();
        self.guess(b);
    }

    #[inline(always)]
    fn text(&mut self, b: &[u8], said: u32, long: u32) -> [u32; VIEWS] {
        let i = b.len();
        let (b1, b2, b3, b4) = (get(b, 1), get(b, 2), get(b, 3), get(b, 4));
        if let Some(&c) = b.last() {
            if c.is_ascii_alphanumeric() || c == b'_' || c >= 128 {
                self.word = mix(self.word, u32::from(c) + 1);
            } else if self.word != 0 {
                (self.before, self.word) = (self.word, 0);
            }
            match c {
                b'\n' => (self.above, self.line, self.field, self.field_no) = (self.line, i, 0, 0),
                b',' | b'\t' | b';' | b':' | b'|' => (self.field, self.field_no) = (0, self.field_no + 1),
                _ => self.field = mix(self.field, u32::from(c) + 9),
            }
        }
        let up = self.above + (i - self.line);
        let up = if up < self.line { b[up].into() } else { 0 };
        let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24;
        let o6 = mix(o4, get(b, 5) | get(b, 6) << 8);
        [
            h2(1, b1),
            h2(2, b1 | b2 << 8),
            h2(3, o4 & 0xff_ffff),
            h2(4, o4),
            h3(5, o4, get(b, 5)),
            h2(6, o6),
            h3(7, self.word, b1),
            h3(8, self.word, self.before),
            h3(9, self.field, self.field_no),
            h3(10, up, b1),
            h3(11, said, long),
        ]
    }

    #[inline(always)]
    fn exe(&mut self, b: &[u8], said: u32, long: u32) -> [u32; VIEWS] {
        let (b1, b2, b3, b4) = (get(b, 1), get(b, 2), get(b, 3), get(b, 4));
        if let Some(&c) = b.last() {
            self.x86.feed(c);
        }
        let x = &self.x86;
        self.col = x.stage();
        let at = x.place();
        let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24;
        [
            h3(1, b1, at & 7),
            h2(2, b1 | b2 << 8),
            h2(3, o4 & 0xff_ffff),
            h2(4, o4),
            h2(5, mix(o4, get(b, 5) | get(b, 6) << 8)),
            h2(6, at),
            h3(7, x.own, x.stage() as u32),
            h3(8, x.own, x.past & 255),
            h3(9, x.own, x.past & 0xff_ffff),
            h3(10, at, x.past & 0xffff),
            h3(11, said, long),
        ]
    }

    /// Which of a slot's guesses the next bit has.
    #[inline(always)]
    fn node(&self) -> usize {
        match self.bits {
            0..4 => self.c0 & 15,
            bits => (self.c0 & ((1 << (bits - 4)) - 1)) | 1 << (bits - 4),
        }
    }

    #[inline(always)]
    fn guess(&mut self, b: &[u8]) {
        let t = self.t;
        let node = self.node() & 15;
        for i in 0..self.n {
            let e = self.slots[self.base[i]].0[node];
            let (n, p) = ((e & 1023) as i32, e >> 16);
            let sure = ((p as i32 - 32768) * n.min(24)) >> 9;
            (self.x[i * 2], self.x[i * 2 + 1]) = if n == 0 { (0, 0) } else { (t.st(p), sure) };
        }
        (self.m_side, self.x[22], self.x[23]) = (0, 0, 0);
        if self.m_len > 0 {
            let want = usize::from(b[self.m_at]) | 256;
            if want >> (8 - self.bits) == self.c0 {
                self.m_side = if want >> (7 - self.bits) & 1 == 1 { 1 } else { -1 };
                self.x[22] = t.st(self.m_table[self.m_set] >> 16) * self.m_side;
                self.x[23] = self.m_set as i32 * 48 * self.m_side;
            } else {
                (self.m_len, self.m_set) = (0, 0);
            }
        }
        let bits = self.bits as usize;
        self.topx[0] = self.first.mix(&self.x, self.c0, t);
        self.topx[1] = self.second.mix(&self.x, self.m_set * 8 + bits + (self.col & 7) * 176, t);
        self.topx[2] = self.third.mix(&self.x, self.last + 256 * bits, t);
        let d = self.top.mix(&self.topx, self.c0, t);
        let r1 = self.r1.refine(d, self.c0 | self.last << 8);
        let r2 = self.r2.refine(d, (mix(self.hash[1], self.c0 as u32) >> 16) as usize);
        self.p = ((2 * self.top.out + r1 + r2) >> 2).clamp(16, 65520);
    }

    #[inline(always)]
    fn learn(&mut self, bit: u32, b: &[u8]) {
        let node = self.node() & 15;
        let goal = if bit == 1 { (1i64 << 22) - 1 } else { 0 };
        for i in 0..self.n {
            let e = &mut self.slots[self.base[i]].0[node];
            let (n, p) = (*e & 1023, i64::from(*e >> 10));
            let p = p + (((goal - p) * i64::from(self.t.share[n as usize])) >> 16);
            *e = (p as u32) << 10 | (n + u32::from(n < self.limit));
        }
        if self.m_side != 0 {
            let right = (self.m_side == 1) == (bit == 1);
            let e = &mut self.m_table[self.m_set];
            let goal = if right { i64::from(u32::MAX) } else { 0 };
            *e = (i64::from(*e) + ((goal - i64::from(*e)) >> 7)) as u32;
            if !right {
                self.m_len = 0;
            }
        }
        self.first.learn(&self.x, bit, 6);
        self.second.learn(&self.x, bit, 6);
        self.third.learn(&self.x, bit, 6);
        self.top.learn(&self.topx, bit, 2);
        self.r1.learn(bit);
        self.r2.learn(bit);
        self.c0 = self.c0 << 1 | bit as usize;
        self.bits += 1;
        if self.bits < 8 {
            if self.bits == 4 {
                self.find();
            }
            self.guess(b);
        }
    }
}

#[inline(always)]
fn dxt(b: &[u8], s: usize, row: usize, col: usize, said: u32, long: u32) -> [u32; VIEWS] {
    let c = col as u32;
    let (b1, b2) = (get(b, 1), get(b, 2));
    let (left, up, both) = match row {
        0 => (get(b, s), 0, 0),
        _ => (get(b, s), get(b, row), get(b, row + s)),
    };
    let part = col % 8;
    let own = (1..=part).fold(part as u32, |own, j| mix(own, get(b, j)));
    [
        h3(1, c, left | up << 8),
        h3(2, c, left | b1 << 8),
        h3(3, c, up | b1 << 8),
        h3(4, c, b1 | b2 << 8),
        h3(5, c, own),
        h2(6, c),
        h3(7, c, left | up << 8 | both << 16),
        h3(8, c, left | up << 8 | b1 << 16),
        h3(9, c, b1 | b2 << 8 | get(b, 8) << 16),
        h3(10, said, long),
        0,
    ]
}

#[inline(always)]
fn picture(b: &[u8], s: usize, row: usize, col: usize) -> [u32; VIEWS] {
    let c = col as u32;
    let g = |back: usize| get(b, back) as i32;
    let (w, ww, n, nw, nn) = (g(s), g(2 * s), g(row), g(row + s), g(2 * row));
    let ne = if row > s { g(row - s) } else { 0 };
    let dot = |v: i32| v.clamp(0, 255) as u32;
    let rough = |v: i32| (32 - v.unsigned_abs().leading_zeros()).min(7);
    let act = rough(w - nw) * 8 + rough(n - nw);
    let (d1, d2) = match col {
        0 => (dot(w), dot(n)),
        _ => (dot(g(1) - g(s + 1) + w), dot(g(1) - g(row + 1) + n)),
    };
    let (a, mean) = (dot(w + n - nw), ((w + n) >> 1) as u32);
    let (w4, n4) = (w as u32 >> 4, n as u32 >> 4);
    [
        h3(1, c, a | act << 8),
        h3(2, c, mean | (d1 >> 3) << 8),
        h3(3, c, dot(2 * n - nn) | w4 << 8),
        h3(4, c, dot(2 * w - ww) | n4 << 8),
        h3(5, c, dot(w + ne - n) | act << 8),
        h3(6, c, d1 | act << 8),
        h3(7, c, d2 | (d1 >> 4) << 8),
        h3(8, c, (a + d1 + d2 + mean) >> 2),
        h3(9, c, (a + d1) >> 1 | ((d2 + mean) >> 4) << 8),
        h3(10, c, (w as u32 >> 3) | (n as u32 >> 3) << 5 | (g(1) as u32 >> 3) << 10),
        0,
    ]
}

#[inline(always)]
fn rows(b: &[u8], s: usize, col: usize, said: u32, long: u32) -> [u32; VIEWS] {
    let c = col as u32;
    let (b1, b2, b3) = (get(b, 1), get(b, 2), get(b, 3));
    let (n, nn) = (get(b, s), get(b, 2 * s));
    let line = (2 * n).wrapping_sub(nn) & 255;
    // Numbers of four bytes, the largest byte first (see `turn`): what a straight line through the last two would give.
    let (guess, right) = if s.is_multiple_of(4) {
        let at = col % 4;
        let num = |back: usize| {
            let byte = |i: usize| if back + at >= i { get(b, back + at - i) as u8 } else { 0 };
            u32::from_be_bytes([byte(0), byte(1), byte(2), byte(3)])
        };
        let v = num(s).wrapping_mul(2).wrapping_sub(num(2 * s)).to_be_bytes();
        let same = (0..at).all(|j| get(b, at - j) as u8 == v[j]);
        (v[at].into(), same.into())
    } else {
        (line, 2)
    };
    [
        h3(1, c, n),
        h3(2, c, n | b1 << 8),
        h3(3, c, b1 | b2 << 8),
        h3(4, c, n | nn << 8),
        h3(5, c, b1 | b2 << 8 | b3 << 16),
        h3(6, c, line | b1 << 8),
        h3(7, c, guess | right << 8),
        h3(8, c, n | (b1.wrapping_sub(get(b, s + 1)) & 255) << 8),
        h2(9, c),
        h3(10, said, long),
        0,
    ]
}

/// A piece of a block with rows of its own: its length, how far back the row above is, and where in the row it begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Part {
    pub len: usize,
    pub row: usize,
    pub col: usize,
}

/// Goes through all bytes of a block, and says for each where it stands in its row.
fn walk(parts: &[Part], stride: usize) -> impl Iterator<Item = (usize, usize)> {
    parts.iter().flat_map(move |p| {
        let mut col = p.col;
        (0..p.len).map(move |_| {
            let now = col;
            col = if col + 1 >= stride { 0 } else { col + 1 };
            (p.row, now)
        })
    })
}

pub(crate) fn pack(kind: Kind, parts: &[Part], data: &[u8], tick: &dyn Fn() -> Result<()>) -> Result<Vec<u8>> {
    let mut m = Model::new(kind, data.len());
    let mut out = Vec::with_capacity(data.len() / 3 + 16);
    let (mut lo, mut hi) = (0u32, u32::MAX);
    for (i, (row, col)) in walk(parts, kind.stride()).take(data.len()).enumerate() {
        if i % 65536 == 0 {
            tick()?;
        }
        let b = &data[..i];
        m.start(b, row, col);
        for j in (0..8).rev() {
            let bit = u32::from(data[i]) >> j & 1;
            let mid = lo + ((u64::from(hi - lo) * u64::from(m.p)) >> 16) as u32;
            if bit == 1 {
                hi = mid
            } else {
                lo = mid + 1
            }
            m.learn(bit, b);
            while (lo ^ hi) & 0xff00_0000 == 0 {
                out.push((hi >> 24) as u8);
                lo <<= 8;
                hi = hi << 8 | 255;
            }
        }
    }
    out.extend_from_slice(&hi.to_be_bytes());
    Ok(out)
}

pub(crate) fn unpack(
    kind: Kind,
    parts: &[Part],
    packed: &[u8],
    len: usize,
    tick: &dyn Fn() -> Result<()>,
) -> Result<Vec<u8>> {
    let mut m = Model::new(kind, len);
    let mut out: Vec<u8> = Vec::with_capacity(len);
    let (mut lo, mut hi) = (0u32, u32::MAX);
    let mut packed = packed.iter().map(|&b| u32::from(b)).chain(std::iter::repeat(0));
    let mut next = move || packed.next().unwrap_or(0);
    let mut x = (0..4).fold(0, |x, _| x << 8 | next());
    for (i, (row, col)) in walk(parts, kind.stride()).take(len).enumerate() {
        if i % 65536 == 0 {
            tick()?;
        }
        m.start(&out, row, col);
        let mut c = 0;
        for _ in 0..8 {
            let mid = lo + ((u64::from(hi - lo) * u64::from(m.p)) >> 16) as u32;
            let bit = u32::from(x <= mid);
            if bit == 1 {
                hi = mid
            } else {
                lo = mid + 1
            }
            c = c << 1 | bit;
            m.learn(bit, &out);
            while (lo ^ hi) & 0xff00_0000 == 0 {
                lo <<= 8;
                hi = hi << 8 | 255;
                x = x << 8 | next();
            }
        }
        out.push(c as u8);
    }
    Ok(out)
}
