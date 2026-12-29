//! Follows the instructions of 64-bit programs byte by byte: where one begins, what it does, and which bytes say how far away something is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum At { Start, Op2, Op38, Op3a, Vex(u8), Modrm, Sib, Disp, Imm }
#[derive(Clone, Copy)]
pub struct X86 { at: At, wide: bool, small: bool, left: u8, imm: u8, rel: bool, pub op: u32, pub modrm: u32, /** All bytes of this instruction so far, as one number. */ pub own: u32, /** The instructions before. */ pub past: u32 }
impl X86 {
    pub fn new() -> Self { X86 { at: At::Start, wide: false, small: false, left: 0, imm: 0, rel: false, op: 0, modrm: 0, own: 0, past: 0 } }
    /// Four bytes come next that say how far away something is, and this many more belong to the instruction after them.
    #[inline(always)] pub fn far(&self) -> Option<usize> { if self.rel && self.left == 4 { Some(if self.at == At::Disp { self.imm as usize } else { 0 }) } else { None } }
    #[inline(always)] pub fn stage(&self) -> usize { match self.at { At::Start => 0, At::Op2 | At::Op38 | At::Op3a | At::Vex(_) => 1, At::Modrm => 2, At::Sib => 3, At::Disp if self.rel => 4, At::Disp => 5, At::Imm if self.rel => 6, At::Imm => 7 } }
    #[inline(always)] pub fn place(&self) -> u32 { (self.stage() as u32) | (self.left as u32) << 3 | (self.op & 0xfff) << 8 | self.modrm << 20 }
    fn end(&mut self) { self.past = (self.past << 8) | ((self.op ^ (self.modrm >> 3 & 7) << 5 ^ (self.op >> 8) * 57) & 255); self.at = At::Start; self.wide = false; self.small = false; self.left = 0; self.imm = 0; self.rel = false; self.op = 0; self.modrm = 0; self.own = 0; }
    fn tail(&mut self) { self.rel = false; if self.imm > 0 { self.at = At::Imm; self.left = self.imm; } else { self.end(); } }
    fn z(&self) -> u8 { if self.small { 2 } else { 4 } }
    pub fn feed(&mut self, b: u8) {
        self.own = (self.own ^ (b as u32 + 1)).wrapping_mul(0x9E37_79B1).rotate_left(11);
        match self.at {
            At::Start => match b {
                0x66 => self.small = true, 0xf2 | 0xf3 | 0x2e | 0x3e | 0x64 | 0x65 | 0xf0 | 0x40..=0x47 => {} 0x48..=0x4f => self.wide = true,
                0x0f => self.at = At::Op2, 0xc5 => self.at = At::Vex(1), 0xc4 => self.at = At::Vex(2),
                _ => { self.op = b as u32; let z = self.z();
                    let (m, i) = match b { 0..=0x3f => match b & 7 { 0..=3 => (true, 0), 4 => (false, 1), 5 => (false, z), _ => (false, 0) }, 0x63 => (true, 0), 0x68 => (false, 4), 0x69 => (true, z), 0x6a => (false, 1), 0x6b => (true, 1), 0x70..=0x7f => (false, 1), 0x81 => (true, z), 0x80 | 0x82 | 0x83 => (true, 1), 0x84..=0x8f => (true, 0),
                        0xa0..=0xa3 => (false, 8), 0xa8 => (false, 1), 0xa9 => (false, z), 0xb0..=0xb7 => (false, 1), 0xb8..=0xbf => (false, if self.wide { 8 } else { z }), 0xc0 | 0xc1 | 0xc6 => (true, 1), 0xc2 => (false, 2), 0xc7 => (true, z), 0xc8 => (false, 3), 0xd0..=0xd3 | 0xd8..=0xdf | 0xf6 | 0xf7 | 0xfe | 0xff => (true, 0), 0xe0..=0xe7 | 0xeb => (false, 1), 0xe8 | 0xe9 => (false, 4), _ => (false, 0) };
                    self.imm = i; if m { self.at = At::Modrm; } else if i > 0 { self.at = At::Imm; self.left = i; self.rel = b == 0xe8 || b == 0xe9; } else { self.end(); } }
            },
            At::Vex(n) => if n > 1 { self.at = At::Vex(n - 1); } else { self.at = At::Op2; },
            At::Op2 => { self.op = 0x100 | b as u32; match b { 0x38 => self.at = At::Op38, 0x3a => self.at = At::Op3a, 0x80..=0x8f => { self.at = At::Imm; self.left = 4; self.rel = true; } 0x05 | 0x0b | 0x30..=0x37 | 0x77 | 0xa0..=0xa2 | 0xa8..=0xaa | 0xc8..=0xcf => self.end(), _ => { self.imm = matches!(b, 0x70..=0x73 | 0xa4 | 0xac | 0xba | 0xc2 | 0xc4..=0xc6) as u8; self.at = At::Modrm; } } }
            At::Op38 => { self.op = 0x200 | b as u32; self.at = At::Modrm; } At::Op3a => { self.op = 0x300 | b as u32; self.imm = 1; self.at = At::Modrm; }
            At::Modrm => { self.modrm = b as u32; if self.op == 0xf6 && b & 0x30 == 0 { self.imm = 1; } if self.op == 0xf7 && b & 0x30 == 0 { self.imm = self.z(); } let (m, r) = (b >> 6, b & 7);
                if m == 3 { self.tail(); } else if r == 4 { self.at = At::Sib; } else if m == 0 && r == 5 { self.at = At::Disp; self.left = 4; self.rel = true; } else if m == 0 { self.tail(); } else { self.at = At::Disp; self.left = if m == 1 { 1 } else { 4 }; } }
            At::Sib => { let m = self.modrm >> 6; if m == 1 { self.at = At::Disp; self.left = 1; } else if m == 2 || b & 7 == 5 { self.at = At::Disp; self.left = 4; } else { self.tail(); } }
            At::Disp => { self.left -= 1; if self.left == 0 { self.tail(); } } At::Imm => { self.left -= 1; if self.left == 0 { self.end(); } }
        }
    }
}

/// Programs say how far something is, not where. Where is the same each time, so it packs better, the largest byte first. `base`: where the first byte ends up in memory.
pub fn places(b: &mut [u8], base: usize, back: bool) {
    const N: i64 = 1 << 26; let mut x = X86::new(); let mut i = 0;
    while i < b.len() {
        if let Some(more) = x.far() && i + 4 <= b.len() {
            let w: [u8; 4] = b[i..i + 4].try_into().unwrap(); let c = (base + i + 4 + more) as i64;
            if c < N {
                // Every number has exactly one other, so it always finds its way back.
                if back { let v = i32::from_be_bytes(w) as i64; let o = if (0..N).contains(&v) { v - c } else if (-c..0).contains(&v) { v + N } else { v }; b[i..i + 4].copy_from_slice(&(o as i32).to_le_bytes()); }
                else { let v = i32::from_le_bytes(w) as i64; let o = if (-c..N - c).contains(&v) { v + c } else if (N - c..N).contains(&v) { v - N } else { v }; b[i..i + 4].copy_from_slice(&(o as i32).to_be_bytes()); }
            }
            for _ in 0..4 { x.feed(0); } i += 4;
        } else { x.feed(b[i]); i += 1; }
    }
}

/// The sections of a program: (where in the file, how long, where in memory, does it run).
pub fn sections(b: &[u8]) -> Option<Vec<(usize, usize, usize, bool)>> {
    let le = |at: usize, n: usize| b.get(at..at + n).map(|s| s.iter().rev().fold(0usize, |a, &x| a << 8 | x as usize)); let pe = le(60, 4)?; if b.get(pe..pe + 4)? != b"PE\0\0" { return None; }
    let (many, more) = (le(pe + 6, 2)?, le(pe + 20, 2)?); let mut v = vec![]; let mut last = 0;
    for i in 0..many { let q = pe + 24 + more + 40 * i; let (va, len, at, flags) = (le(q + 12, 4)?, le(q + 16, 4)?, le(q + 20, 4)?, le(q + 36, 4)?); if len == 0 { continue; } if at < last || at + len > b.len() { return None; } v.push((at, len, va, flags & 0x2000_0000 != 0)); last = at + len; }
    Some(v)
}
