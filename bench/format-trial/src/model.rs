//! The strongest way to pack: guesses every bit from many points of view at once, and weighs them by how right they have been.
//! Unpacking makes the same guesses, so it takes as long as packing.
use crate::{Kind, x86::X86};

pub struct Tables { stretch: Vec<i16>, squash: Vec<u16>, share: [i32; 1024] }
impl Tables {
    pub fn new() -> Self {
        let stretch = (0..4096).map(|i| { let p = (i as f64 + 0.5) / 4096.0; ((p / (1.0 - p)).ln() * 256.0).round().clamp(-2047.0, 2047.0) as i16 }).collect();
        let squash = (0..4096).map(|i| (65536.0 / (1.0 + (-(i as f64 - 2048.0) / 256.0).exp())).round().clamp(16.0, 65520.0) as u16).collect();
        let mut share = [0; 1024];
        for (n, s) in share.iter_mut().enumerate() { *s = (65536.0 / (n as f64 + 1.6)) as i32; }
        Tables { stretch, squash, share }
    }
    #[inline(always)] fn st(&self, p16: u32) -> i32 { self.stretch[(p16 >> 4) as usize & 4095] as i32 }
    #[inline(always)] fn sq(&self, d: i32) -> u32 { self.squash[(d.clamp(-2047, 2047) + 2048) as usize] as u32 }
}

const VIEWS: usize = 11; // points of view at most
const INPUTS: usize = 24; // two for each, two for the longest repeat (a whole number of SIMD steps)

#[repr(align(64))]
#[derive(Clone, Copy)]
struct Slot([u32; 16]); // [0] tells whose it is, 1 to 15 are the four bits' guesses: 22 bits of probability, 10 of how often seen

struct Mixer { w: Vec<i32>, at: usize, out: u32 }
impl Mixer {
    fn new(sets: usize, first: i32) -> Self { let mut w = vec![0; sets * INPUTS]; for s in w.chunks_mut(INPUTS) { for i in 0..INPUTS / 2 { s[i * 2] = first; } } Mixer { w, at: 0, out: 32768 } }
    #[inline(always)] fn mix(&mut self, x: &[i32; INPUTS], set: usize, t: &Tables) -> i32 {
        self.at = set * INPUTS; let w: &[i32; INPUTS] = self.w[self.at..self.at + INPUTS].try_into().unwrap();
        let mut sum = 0i32; for i in 0..INPUTS { sum = sum.wrapping_add((x[i].wrapping_mul(w[i] >> 2)) >> 8); }
        let d = (sum >> 6).clamp(-2047, 2047); self.out = t.sq(d); d
    }
    #[inline(always)] fn learn(&mut self, x: &[i32; INPUTS], bit: u32, rate: i32) {
        let err = (((bit << 16) as i32 - self.out as i32) * rate) >> 4; let w: &mut [i32; INPUTS] = (&mut self.w[self.at..self.at + INPUTS]).try_into().unwrap();
        for i in 0..INPUTS { w[i] += (x[i].wrapping_mul(err) + 0x8000) >> 16; }
    }
}

struct Apm { t: Vec<u16>, at: usize }
impl Apm {
    fn new(n: usize, tb: &Tables) -> Self { let mut t = Vec::with_capacity(n * 33); for _ in 0..n { for j in 0..33 { t.push(tb.sq((j - 16) * 128) as u16); } } Apm { t, at: 0 } }
    #[inline(always)] fn refine(&mut self, d: i32, ctx: usize) -> u32 {
        let v = d + 2048; let lo = (v >> 7) as usize; let w = (v & 127) as u32; let at = ctx * 33 + lo; let p = (self.t[at] as u32 * (128 - w) + self.t[at + 1] as u32 * w) >> 7; self.at = at + (w >= 64) as usize; p
    }
    #[inline(always)] fn learn(&mut self, bit: u32) { let g = if bit == 1 { 65535 } else { 0 }; let e = &mut self.t[self.at]; *e = (*e as i32 + ((g - *e as i32) >> 6)) as u16; }
}

pub struct Model<'a> {
    t: &'a Tables, kind: Kind, n: usize, slots: Vec<Slot>, mask: usize, hash: [u32; VIEWS], base: [usize; VIEWS], limit: u32,
    x: [i32; INPUTS], first: Mixer, second: Mixer, third: Mixer, top: Mixer, topx: [i32; INPUTS], a1: Apm, a2: Apm, p: u32,
    c0: usize, bits: u32, seen: Vec<u32>, m_at: usize, m_len: usize, m_table: Vec<[u32; 2]>, m_ctx: usize, m_side: i32,
    word: u32, before: u32, field: u32, field_no: u32, line: usize, above: usize, col: usize, word_for_top: usize, x86: X86,
}

#[inline(always)] fn mixh(a: u32, b: u32) -> u32 { (a ^ b.wrapping_mul(0x9E37_79B1)).rotate_left(13).wrapping_mul(0x85EB_CA6B) }
#[inline(always)] fn h2(tag: u32, a: u32) -> u32 { mixh(tag.wrapping_mul(0x27D4_EB2F) + 1, a) }
#[inline(always)] fn h3(tag: u32, a: u32, b: u32) -> u32 { mixh(h2(tag, a), b) }

impl<'a> Model<'a> {
    pub fn new(t: &'a Tables, kind: Kind, len: usize) -> Self {
        let n = match kind { Kind::Text | Kind::Exe => 11, Kind::Dxt(_) => 10, Kind::Picture(_) => 10, Kind::Rows(_) => 10, _ => 9 };
        let want = (len * n / 6).next_power_of_two().clamp(1 << 12, 1 << 21);
        Model {
            t, kind, n, slots: vec![Slot([1 << 31; 16]); want], mask: want - 1, hash: [0; VIEWS], base: [0; VIEWS], limit: if matches!(kind, Kind::Text | Kind::Exe) { 255 } else { 400 },
            x: [0; INPUTS], first: Mixer::new(256, 65536 / 5), second: Mixer::new(2048, 65536 / 5), third: Mixer::new(256 * 9, 65536 / 5), top: Mixer::new(256, 0), topx: [0; INPUTS], a1: Apm::new(256 * 256, t), a2: Apm::new(65536, t), p: 32768,
            c0: 1, bits: 0, seen: Vec::new(), m_at: 0, m_len: 0, m_table: vec![[1 << 31, 1 << 31]; 64], m_ctx: 0, m_side: 0,
            word: 0, before: 0, field: 0, field_no: 0, line: 0, above: 0, col: 0, word_for_top: 0, x86: X86::new(),
        }.ready()
    }
    fn ready(mut self) -> Self { for s in self.top.w.chunks_mut(INPUTS) { s[0] = 65536 / 3; s[1] = 65536 / 3; s[2] = 65536 / 3; } self.seen = vec![0; 1 << 20]; self }

    /// Finds the four bits' guesses of every view, at a byte's start and at its middle.
    #[inline(always)] fn find(&mut self) {
        let mid = if self.bits == 4 { self.c0 as u32 + 256 } else { 0 };
        for i in 0..self.n {
            let h = mixh(self.hash[i], mid + i as u32 * 7919); let at = (h >> 8) as usize & self.mask; let mark = (h & 0xff) << 16 | h >> 16 | 1; let mut use_ = at;
            if self.slots[at].0[0] != mark {
                let other = at ^ 1;
                if self.slots[other].0[0] == mark { use_ = other; }
                else { if (self.slots[other].0[1] & 1023) < (self.slots[at].0[1] & 1023) { use_ = other; } let s = &mut self.slots[use_].0; *s = [1 << 31; 16]; s[0] = mark; }
            }
            self.base[i] = use_;
        }
    }

    /// Everything that only changes with a whole byte. `row`: how far back the row above is (0: none), `col`: the place in the row of numbers.
    pub fn start(&mut self, b: &[u8], row: usize, col: usize) {
        let i = b.len(); let g = |back: usize| if back != 0 && i >= back { b[i - back] as u32 } else { 0 };
        let (b1, b2, b3, b4) = (g(1), g(2), g(3), g(4)); self.col = col;
        // The longest repeat.
        if i > 0 { if self.m_len > 0 && b[self.m_at] == b[i - 1] { self.m_len = (self.m_len + 1).min(65535); self.m_at += 1; } else { self.m_len = 0; } }
        if i >= 6 {
            let h = (u32::from_le_bytes([b[i - 1], b[i - 2], b[i - 3], b[i - 4]]).wrapping_mul(0x9E37_79B1) ^ (b[i - 5] as u32).wrapping_mul(0x85EB_CA6B)) as usize >> 12;
            if self.m_len == 0 { let at = self.seen[h] as usize; if at > 0 { let mut l = 0; while l < 400 && l < at && b[at - 1 - l] == b[i - 1 - l] { l += 1; } if l >= 5 { self.m_len = l; self.m_at = at; } } }
            self.seen[h] = i as u32;
        }
        let long = match self.m_len { 0 => 0, l @ 1..=15 => l, 16..=23 => 16, 24..=31 => 17, 32..=63 => 18, 64..=127 => 19, 128..=399 => 20, _ => 21 }; self.m_ctx = long;
        let said = if self.m_len > 0 { b[self.m_at] as u32 + 1 } else { 0 };
        let k = &mut self.hash;
        match self.kind {
            Kind::Text => {
                let c = b1 as u8;
                if i > 0 {
                    if c.is_ascii_alphanumeric() || c == b'_' || c >= 128 { self.word = mixh(self.word, c as u32 + 1); } else if self.word != 0 { self.before = self.word; self.word = 0; }
                    if c == b'\n' { self.above = self.line; self.line = i; self.field = 0; self.field_no = 0; }
                    else if matches!(c, b',' | b'\t' | b';' | b':' | b'|') { self.field = 0; self.field_no += 1; } else { self.field = mixh(self.field, c as u32 + 9); }
                }
                let up = self.above + (i - self.line); let up = if up < self.line { b[up] as u32 } else { 0 }; let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24; let o6 = mixh(o4, g(5) | g(6) << 8);
                *k = [h2(1, b1), h2(2, b1 | b2 << 8), h2(3, o4 & 0xff_ffff), h2(4, o4), h3(5, o4, g(5)), h2(6, o6), h3(7, self.word, b1), h3(8, self.word, self.before), h3(9, self.field, self.field_no), h3(10, up, b1), h3(11, said, long as u32)];
            }
            Kind::Exe => {
                let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24; let o6 = mixh(o4, g(5) | g(6) << 8);
                if i > 0 { self.x86.feed(b1 as u8); } let x = &self.x86; self.col = x.stage(); let at = x.place();
                *k = [h3(1, b1, at & 7), h2(2, b1 | b2 << 8), h2(3, o4 & 0xff_ffff), h2(4, o4), h2(5, o6), h2(6, at), h3(7, x.own, x.stage() as u32), h3(8, x.own, x.past & 255), h3(9, x.own, x.past & 0xff_ffff), h3(10, at, x.past & 0xffff), h3(11, said, long as u32)];
            }
            Kind::Dxt(s) => {
                let (s, c) = (s as usize, col as u32); let (w, u, uw) = (g(s), if row > 0 { g(row) } else { 0 }, if row > 0 { g(row + s) } else { 0 }); let part = col % 8; let mut own = part as u32; for j in 1..=part { own = mixh(own, g(j)); }
                *k = [h3(1, c, w | u << 8), h3(2, c, w | b1 << 8), h3(3, c, u | b1 << 8), h3(4, c, b1 | b2 << 8), h3(5, c, own), h2(6, c), h3(7, c, w | u << 8 | uw << 16), h3(8, c, w | u << 8 | b1 << 16), h3(9, c, b1 | b2 << 8 | g(8) << 16), h3(10, said, long as u32), 0];
            }
            Kind::Picture(s) => {
                let s = s as usize; let c = col as u32; let gi = |x: usize| g(x) as i32; let (w, ww, n, nw, ne, nn) = (gi(s), gi(2 * s), gi(row), gi(row + s), if row > s { gi(row - s) } else { 0 }, gi(2 * row));
                let cl = |v: i32| v.clamp(0, 255) as u32; let q = |v: i32| (32 - (v.unsigned_abs()).leading_zeros()).min(7); let act = q(w - nw) * 8 + q(n - nw); let (d1, d2) = if col > 0 { (cl(gi(1) - gi(s + 1) + w), cl(gi(1) - gi(row + 1) + n)) } else { (cl(w), cl(n)) };
                let a = cl(w + n - nw); let mean = ((w + n) >> 1) as u32;
                *k = [h3(1, c, a | act << 8), h3(2, c, mean | (d1 >> 3) << 8), h3(3, c, cl(2 * n - nn) | (w as u32 >> 4) << 8), h3(4, c, cl(2 * w - ww) | (n as u32 >> 4) << 8), h3(5, c, cl(w + ne - n) | act << 8), h3(6, c, d1 | act << 8), h3(7, c, d2 | (d1 >> 4) << 8), h3(8, c, (a + d1 + d2 + mean) >> 2), h3(9, c, (a + d1) >> 1 | ((d2 + mean) >> 4) << 8), h3(10, c, (w as u32 >> 3) | (n as u32 >> 3) << 5 | (b1 >> 3) << 10), 0];
            }
            Kind::Rows(s) => {
                let (s, c) = (s as usize, col as u32); let (n, nn) = (g(s), g(2 * s)); let line = (2 * n).wrapping_sub(nn) & 255;
                // Numbers of four bytes, the largest byte first (see `turn`): what a straight line through the last two would give.
                let (guess, right) = if s % 4 == 0 {
                    let at = col % 4; let num = |back: usize| u32::from_be_bytes([g(back + at) as u8, if at >= 1 || back > 0 { g(back + at - 1) as u8 } else { 0 }, if back + at >= 2 { g(back + at - 2) as u8 } else { 0 }, if back + at >= 3 { g(back + at - 3) as u8 } else { 0 }]);
                    let v = num(s).wrapping_mul(2).wrapping_sub(num(2 * s)).to_be_bytes(); let mut same = 1; for j in 0..at { if g(at - j) as u8 != v[j] { same = 0; } } (v[at] as u32, same)
                } else { (line, 2) };
                *k = [h3(1, c, n), h3(2, c, n | b1 << 8), h3(3, c, b1 | b2 << 8), h3(4, c, n | nn << 8), h3(5, c, b1 | b2 << 8 | b3 << 16), h3(6, c, line | b1 << 8), h3(7, c, guess | right << 8), h3(8, c, n | (b1.wrapping_sub(g(s + 1)) & 255) << 8), h2(9, c), h3(10, said, long as u32), 0];
            }
            _ => { let o4 = b1 | b2 << 8 | b3 << 16 | b4 << 24; *k = [h2(1, b1), h2(2, b1 | b2 << 8), h2(3, o4 & 0xff_ffff), h2(4, o4), h3(5, o4, g(5) | g(6) << 8), h2(6, b2 | b3 << 8), h3(7, b4, i as u32 & 3), h3(8, b1 | g(8) << 8, 1), h3(9, said, long as u32), 0, 0]; }
        }
        self.c0 = 1; self.bits = 0; self.word_for_top = b1 as usize; self.find(); self.guess(b);
    }

    #[inline(always)] fn guess(&mut self, b: &[u8]) {
        let t = self.t;
        let node = if self.bits < 4 { self.c0 } else { (self.c0 & ((1 << (self.bits - 4)) - 1)) | 1 << (self.bits - 4) };
        for i in 0..self.n {
            let e = self.slots[self.base[i]].0[node]; let n = (e & 1023) as i32; let p = e >> 16;
            if n == 0 { self.x[i * 2] = 0; self.x[i * 2 + 1] = 0; } else { self.x[i * 2] = t.st(p); self.x[i * 2 + 1] = ((p as i32 - 32768) * n.min(24)) >> 9; }
        }
        self.m_side = 0; let (mut a, mut c) = (0, 0);
        if self.m_len > 0 {
            let want = b[self.m_at] as usize | 256;
            if want >> (8 - self.bits) == self.c0 { let bit = want >> (7 - self.bits) & 1; let p = self.m_table[self.m_ctx][0] >> 16; let d = t.st(p); self.m_side = if bit == 1 { 1 } else { -1 }; a = d * self.m_side; c = (self.m_ctx as i32 * 48) * self.m_side; } else { self.m_len = 0; self.m_ctx = 0; }
        }
        self.x[22] = a; self.x[23] = c;
        let d1 = self.first.mix(&self.x, self.c0, t); let d2 = self.second.mix(&self.x, self.m_ctx * 8 + self.bits as usize + (self.col & 7) * 176, t); let d3 = self.third.mix(&self.x, self.word_for_top + 256 * self.bits as usize, t);
        self.topx[0] = d1; self.topx[1] = d2; self.topx[2] = d3; let d = self.top.mix(&self.topx, self.c0, t); let p = self.top.out;
        let r1 = self.a1.refine(d, self.c0 | self.word_for_top << 8); let r2 = self.a2.refine(d, (mixh(self.hash[1], self.c0 as u32) >> 16) as usize); self.p = ((2 * p + r1 + r2) >> 2).clamp(16, 65520);
    }

    #[inline(always)] pub fn p(&self) -> u32 { self.p }

    #[inline(always)] pub fn learn(&mut self, bit: u32, b: &[u8]) {
        let node = if self.bits < 4 { self.c0 } else { (self.c0 & ((1 << (self.bits - 4)) - 1)) | 1 << (self.bits - 4) }; let goal = if bit == 1 { (1i64 << 22) - 1 } else { 0 };
        for i in 0..self.n { let e = &mut self.slots[self.base[i]].0[node]; let n = *e & 1023; let p = (*e >> 10) as i64; let p = p + (((goal - p) * self.t.share[n as usize] as i64) >> 16); *e = (p as u32) << 10 | (n + (n < self.limit) as u32); }
        if self.m_side != 0 { let right = (self.m_side == 1) == (bit == 1); let e = &mut self.m_table[self.m_ctx][0]; let g = if right { u32::MAX } else { 0 }; *e = (*e as i64 + ((g as i64 - *e as i64) >> 7)) as u32; if !right { self.m_len = 0; } }
        self.first.learn(&self.x, bit, 6); self.second.learn(&self.x, bit, 6); self.third.learn(&self.x, bit, 6); self.top.learn(&self.topx, bit, 2); self.a1.learn(bit); self.a2.learn(bit);
        self.c0 = self.c0 << 1 | bit as usize; self.bits += 1;
        if self.bits < 8 { if self.bits == 4 { self.find(); } self.guess(b); }
    }
}

/// Where one stretch of a block's rows begins anew: its length, how far back the row above is, and the place in the row it begins with.
pub type Part = (u32, u32, u32);

struct Walk<'a> { parts: &'a [Part], at: usize, left: u32, col: usize, stride: usize }
impl<'a> Walk<'a> {
    fn new(parts: &'a [Part], kind: Kind) -> Self { Walk { parts, at: 0, left: parts.first().map_or(0, |p| p.0), col: parts.first().map_or(0, |p| p.2 as usize), stride: kind.stride() } }
    #[inline(always)] fn next(&mut self) -> (usize, usize) {
        while self.left == 0 && self.at + 1 < self.parts.len() { self.at += 1; self.left = self.parts[self.at].0; self.col = self.parts[self.at].2 as usize; }
        let r = (self.parts.get(self.at).map_or(0, |p| p.1 as usize), self.col); self.left = self.left.saturating_sub(1); self.col += 1; if self.col >= self.stride { self.col = 0; } r
    }
}

pub fn pack(t: &Tables, kind: Kind, parts: &[Part], data: &[u8]) -> Vec<u8> {
    let mut m = Model::new(t, kind, data.len()); let mut w = Walk::new(parts, kind); let mut out = Vec::with_capacity(data.len() / 3 + 16); let (mut lo, mut hi) = (0u32, u32::MAX);
    for i in 0..data.len() {
        let (row, col) = w.next(); let b = &data[..i]; m.start(b, row, col);
        for j in (0..8).rev() {
            let bit = data[i] as u32 >> j & 1; let mid = lo + (((hi - lo) as u64 * m.p() as u64) >> 16) as u32; if bit == 1 { hi = mid } else { lo = mid + 1 } m.learn(bit, b);
            while (lo ^ hi) & 0xff00_0000 == 0 { out.push((hi >> 24) as u8); lo <<= 8; hi = hi << 8 | 255; }
        }
    }
    out.extend_from_slice(&hi.to_be_bytes()); out
}

pub fn unpack(t: &Tables, kind: Kind, parts: &[Part], packed: &[u8], len: usize) -> Vec<u8> {
    let mut m = Model::new(t, kind, len); let mut w = Walk::new(parts, kind); let mut out: Vec<u8> = Vec::with_capacity(len); let (mut lo, mut hi) = (0u32, u32::MAX); let mut at = 4; let mut x = u32::from_be_bytes(packed[..4].try_into().unwrap());
    for _ in 0..len {
        let (row, col) = w.next(); m.start(&out, row, col); let mut c = 0u32;
        for _ in 0..8 {
            let mid = lo + (((hi - lo) as u64 * m.p() as u64) >> 16) as u32; let bit = (x <= mid) as u32; if bit == 1 { hi = mid } else { lo = mid + 1 } c = c << 1 | bit; m.learn(bit, &out);
            while (lo ^ hi) & 0xff00_0000 == 0 { lo <<= 8; hi = hi << 8 | 255; x = x << 8 | packed.get(at).copied().unwrap_or(0) as u32; at += 1; }
        }
        out.push(c as u8);
    }
    out
}
