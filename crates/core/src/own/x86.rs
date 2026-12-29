// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Follows the instructions of 64-bit programs byte by byte: where one begins, what it does, and which bytes say how
//! far away something is. What it does must never change: old archives rely on it.

#[derive(Clone, Copy, PartialEq, Eq)]
enum At {
    Start,
    Op2,
    Op38,
    Op3a,
    Vex(u8),
    Modrm,
    Sib,
    Disp,
    Imm,
}

#[derive(Clone, Copy)]
pub(crate) struct X86 {
    at: At,
    wide: bool,
    small: bool,
    left: u8,
    imm: u8,
    rel: bool,
    op: u32,
    modrm: u32,
    /// All bytes of this instruction so far, as one number.
    pub own: u32,
    /// The instructions before.
    pub past: u32,
}

impl X86 {
    pub fn new() -> X86 {
        X86 { at: At::Start, wide: false, small: false, left: 0, imm: 0, rel: false, op: 0, modrm: 0, own: 0, past: 0 }
    }

    /// Four bytes come next that say how far away something is, and this many more belong to the instruction after them.
    #[inline(always)]
    fn far(&self) -> Option<usize> {
        (self.rel && self.left == 4).then_some(if self.at == At::Disp { self.imm.into() } else { 0 })
    }

    /// 0 to 7.
    #[inline(always)]
    pub fn stage(&self) -> usize {
        match self.at {
            At::Start => 0,
            At::Op2 | At::Op38 | At::Op3a | At::Vex(_) => 1,
            At::Modrm => 2,
            At::Sib => 3,
            At::Disp if self.rel => 4,
            At::Disp => 5,
            At::Imm if self.rel => 6,
            At::Imm => 7,
        }
    }

    #[inline(always)]
    pub fn place(&self) -> u32 {
        self.stage() as u32 | u32::from(self.left) << 3 | (self.op & 0xfff) << 8 | self.modrm << 20
    }

    fn end(&mut self) {
        let what = self.op ^ ((self.modrm >> 3 & 7) << 5) ^ ((self.op >> 8) * 57);
        *self = X86 { past: (self.past << 8) | (what & 255), ..X86::new() };
    }

    fn tail(&mut self) {
        self.rel = false;
        if self.imm > 0 {
            (self.at, self.left) = (At::Imm, self.imm);
        } else {
            self.end();
        }
    }

    pub fn feed(&mut self, b: u8) {
        self.own = (self.own ^ (u32::from(b) + 1)).wrapping_mul(0x9E37_79B1).rotate_left(11);
        let z = if self.small { 2 } else { 4 };
        match self.at {
            At::Start => match b {
                0x66 => self.small = true,
                0xf2 | 0xf3 | 0x2e | 0x3e | 0x64 | 0x65 | 0xf0 | 0x40..=0x47 => {}
                0x48..=0x4f => self.wide = true,
                0x0f => self.at = At::Op2,
                0xc5 => self.at = At::Vex(1),
                0xc4 => self.at = At::Vex(2),
                _ => {
                    self.op = b.into();
                    let (modrm, imm) = one_byte(b, z, self.wide);
                    self.imm = imm;
                    if modrm {
                        self.at = At::Modrm;
                    } else if imm > 0 {
                        (self.at, self.left, self.rel) = (At::Imm, imm, matches!(b, 0xe8 | 0xe9));
                    } else {
                        self.end();
                    }
                }
            },
            At::Vex(n) => self.at = if n > 1 { At::Vex(n - 1) } else { At::Op2 },
            At::Op2 => {
                self.op = 0x100 | u32::from(b);
                match b {
                    0x38 => self.at = At::Op38,
                    0x3a => self.at = At::Op3a,
                    0x80..=0x8f => (self.at, self.left, self.rel) = (At::Imm, 4, true),
                    0x05 | 0x0b | 0x30..=0x37 | 0x77 | 0xa0..=0xa2 | 0xa8..=0xaa | 0xc8..=0xcf => self.end(),
                    _ => {
                        self.imm = matches!(b, 0x70..=0x73 | 0xa4 | 0xac | 0xba | 0xc2 | 0xc4..=0xc6).into();
                        self.at = At::Modrm;
                    }
                }
            }
            At::Op38 => (self.op, self.at) = (0x200 | u32::from(b), At::Modrm),
            At::Op3a => (self.op, self.imm, self.at) = (0x300 | u32::from(b), 1, At::Modrm),
            At::Modrm => {
                self.modrm = b.into();
                if b & 0x30 == 0 {
                    match self.op {
                        0xf6 => self.imm = 1,
                        0xf7 => self.imm = z,
                        _ => {}
                    }
                }
                match (b >> 6, b & 7) {
                    (3, _) => self.tail(),
                    (_, 4) => self.at = At::Sib,
                    (0, 5) => (self.at, self.left, self.rel) = (At::Disp, 4, true),
                    (0, _) => self.tail(),
                    (m, _) => (self.at, self.left) = (At::Disp, if m == 1 { 1 } else { 4 }),
                }
            }
            At::Sib => match self.modrm >> 6 {
                1 => (self.at, self.left) = (At::Disp, 1),
                m if m == 2 || b & 7 == 5 => (self.at, self.left) = (At::Disp, 4),
                _ => self.tail(),
            },
            At::Disp => {
                self.left -= 1;
                if self.left == 0 {
                    self.tail();
                }
            }
            At::Imm => {
                self.left -= 1;
                if self.left == 0 {
                    self.end();
                }
            }
        }
    }
}

/// Whether more about its operands follows, and how many bytes of a fixed number. `z`: how long those usually are.
fn one_byte(b: u8, z: u8, wide: bool) -> (bool, u8) {
    match b {
        0..=0x3f => match b & 7 {
            0..=3 => (true, 0),
            4 => (false, 1),
            5 => (false, z),
            _ => (false, 0),
        },
        0x63 | 0x84..=0x8f | 0xd0..=0xd3 | 0xd8..=0xdf | 0xf6 | 0xf7 | 0xfe | 0xff => (true, 0),
        0x68 | 0xe8 | 0xe9 => (false, 4),
        0x69 | 0x81 | 0xc7 => (true, z),
        0x6b | 0x80 | 0x82 | 0x83 | 0xc0 | 0xc1 | 0xc6 => (true, 1),
        0x6a | 0x70..=0x7f | 0xa8 | 0xb0..=0xb7 | 0xe0..=0xe7 | 0xeb => (false, 1),
        0xa0..=0xa3 => (false, 8),
        0xa9 => (false, z),
        0xb8..=0xbf => (false, if wide { 8 } else { z }),
        0xc2 => (false, 2),
        0xc8 => (false, 3),
        _ => (false, 0),
    }
}

/// Programs say how far something is, not where. Where is the same each time, so it packs better, the largest byte
/// first. `base`: where the first byte ends up in memory.
pub(crate) fn places(b: &mut [u8], base: usize, back: bool) {
    const N: i64 = 1 << 26;
    let mut x = X86::new();
    let mut i = 0;
    while i < b.len() {
        let Some((word, more)) = x.far().and_then(|more| Some((b.get_mut(i..)?.first_chunk_mut::<4>()?, more))) else {
            x.feed(b[i]);
            i += 1;
            continue;
        };
        let here = base.saturating_add(i + 4 + more).min(i64::MAX as usize) as i64;
        if here < N {
            // Every number has exactly one other, so it always finds its way back.
            *word = if back {
                let v = i64::from(i32::from_be_bytes(*word));
                let far = match v {
                    _ if (0..N).contains(&v) => v - here,
                    _ if (-here..0).contains(&v) => v + N,
                    _ => v,
                };
                (far as i32).to_le_bytes()
            } else {
                let v = i64::from(i32::from_le_bytes(*word));
                let place = match v {
                    _ if (-here..N - here).contains(&v) => v + here,
                    _ if (N - here..N).contains(&v) => v - N,
                    _ => v,
                };
                (place as i32).to_be_bytes()
            };
        }
        (0..4).for_each(|_| x.feed(0));
        i += 4;
    }
}

pub(crate) struct Section {
    pub at: usize,
    pub len: usize,
    /// Where it goes in memory.
    pub memory: usize,
    pub runs: bool,
}

/// The parts of a program file, in order. Most instructions of 32-bit ones look the same.
pub(crate) fn sections(head: &[u8], whole: u64) -> Option<Vec<Section>> {
    let le = |at: usize, n: usize| -> Option<usize> {
        head.get(at..at + n).map(|s| s.iter().rev().fold(0, |sum, &x| sum << 8 | usize::from(x)))
    };
    let pe = le(60, 4)?;
    if head.get(pe..pe + 4)? != b"PE\0\0" || !matches!(le(pe + 4, 2)?, 0x8664 | 0x14c) {
        return None;
    }
    let (count, more) = (le(pe + 6, 2)?, le(pe + 20, 2)?);
    let mut all = Vec::new();
    let mut last = 0;
    for i in 0..count {
        let q = pe + 24 + more + 40 * i;
        let (memory, len, at, flags) = (le(q + 12, 4)?, le(q + 16, 4)?, le(q + 20, 4)?, le(q + 36, 4)?);
        if len == 0 {
            continue;
        }
        if at < last || (at + len) as u64 > whole {
            return None;
        }
        all.push(Section { at, len, memory, runs: flags & 0x2000_0000 != 0 });
        last = at + len;
    }
    Some(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_find_their_way_back() {
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        let mut bytes = vec![0u8; 60_000];
        for (i, b) in bytes.iter_mut().enumerate() {
            x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(1);
            // Many calls, some of them to the edges of what counts as near.
            *b = match i % 9 {
                0 => 0xe8,
                4 => [0, 0xff, 3, 4][(x >> 60) as usize % 4],
                _ => (x >> 56) as u8,
            };
        }
        for base in [0, 4096, (1 << 26) - 9, usize::MAX - 5] {
            for cut in [bytes.len(), 1, 4, 5, 9, 777] {
                let mut b = bytes[..cut].to_vec();
                places(&mut b, base, false);
                assert!(cut < 9 || base > 1 << 26 || b != bytes[..cut], "{base} {cut}");
                places(&mut b, base, true);
                assert!(b == bytes[..cut], "{base} {cut}");
            }
        }
    }
}
