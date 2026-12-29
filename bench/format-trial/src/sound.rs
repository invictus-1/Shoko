//! Sound without compression: foretells each sample from the ones before it and from the other side, and keeps only the error.
struct Coder<'a> { lo: u32, hi: u32, x: u32, at: usize, from: Option<&'a [u8]>, out: Vec<u8> }
impl<'a> Coder<'a> {
    fn new(from: Option<&'a [u8]>) -> Self { let x = from.map_or(0, |f| u32::from_be_bytes(f[..4].try_into().unwrap())); Coder { lo: 0, hi: u32::MAX, x, at: 4, from, out: Vec::new() } }
    #[inline(always)] fn bit(&mut self, p: &mut u16, bit: u32) -> u32 {
        let mid = self.lo + (((self.hi - self.lo) as u64 * (*p).clamp(32, 65503) as u64) >> 16) as u32; let bit = if self.from.is_some() { (self.x <= mid) as u32 } else { bit };
        if bit == 1 { self.hi = mid; *p += (65535 - *p) >> 6; } else { self.lo = mid + 1; *p -= *p >> 6; }
        while (self.lo ^ self.hi) & 0xff00_0000 == 0 {
            if let Some(f) = self.from { self.x = self.x << 8 | f.get(self.at).copied().unwrap_or(0) as u32; self.at += 1; } else { self.out.push((self.hi >> 24) as u8); }
            self.lo <<= 8; self.hi = self.hi << 8 | 255;
        }
        bit
    }
}

const OWN: usize = 16; const OTHER: usize = 8; const ALL: usize = OWN + OTHER; const FAR: usize = 32;
/// Finds the best weights for the last few thousand samples as it goes, then a second, slower guess mends what is left.
struct Side { p: [[f64; ALL]; ALL], w: [f64; ALL], x: [f64; ALL], own: [f64; OWN], far: [f64; FAR], fw: [f64; FAR], sum: f64, slow: f64, quick: f64, odds: Vec<u16>, fine: Vec<u16>, first: f64, both: f64 }
impl Side {
    fn new() -> Self { let mut s = Side { p: [[0.0; ALL]; ALL], w: [0.0; ALL], x: [0.0; ALL], own: [0.0; OWN], far: [0.0; FAR], fw: [0.0; FAR], sum: 1.0, slow: 64.0, quick: 64.0, odds: vec![32768; 64 * 40 * 40], fine: vec![32768; 40 * 16], first: 0.0, both: 0.0 }; s.calm(); s }
    fn calm(&mut self) { self.p = [[0.0; ALL]; ALL]; for i in 0..ALL { self.p[i][i] = 1.0; } }
    fn guess(&mut self, other: &[f64; OTHER]) -> i64 {
        self.x[..OWN].copy_from_slice(&self.own); self.x[OWN..].copy_from_slice(other); self.first = (0..ALL).map(|i| self.w[i] * self.x[i]).sum();
        let far: f64 = (0..FAR).map(|i| self.fw[i] * self.far[i]).sum(); self.both = self.first + far; if !self.both.is_finite() || self.both.abs() > 3e7 { self.w = [0.0; ALL]; self.fw = [0.0; FAR]; self.calm(); self.first = self.own[0]; self.both = self.own[0]; } self.both.round() as i64
    }
    fn learn(&mut self, s: i64) {
        const KEEP: f64 = 0.9995; let s = s as f64; let e = s - self.first; let mut k = [0.0; ALL];
        for i in 0..ALL { let r = &self.p[i]; let mut v = 0.0; for j in 0..ALL { v += r[j] * self.x[j]; } k[i] = v; }
        let mut d = KEEP; for i in 0..ALL { d += k[i] * self.x[i]; } let g = 1.0 / d;
        for i in 0..ALL { self.w[i] += k[i] * g * e; let ki = k[i] * g; let r = &mut self.p[i]; for j in 0..ALL { r[j] = (r[j] - ki * k[j]) * (1.0 / KEEP); } }
        if !d.is_finite() || self.p[0][0] > 1e12 { self.calm(); }
        let left = s - self.both; let step = 0.004 * left / (self.sum + 1.0); for i in 0..FAR { self.fw[i] += step * self.far[i]; }
        self.sum += e * e - self.far[FAR - 1] * self.far[FAR - 1]; if self.sum < 0.0 { self.sum = 0.0; } self.far.copy_within(0..FAR - 1, 1); self.far[0] = e; self.own.copy_within(0..OWN - 1, 1); self.own[0] = s;
    }
    fn error(&mut self, c: &mut Coder, e: i64) -> i64 {
        let u = if e < 0 { (-e * 2 - 1) as u64 } else { (e * 2) as u64 }; let bits = 64 - u.leading_zeros() as usize;
        let a = ((self.slow + 1.0).log2() * 2.5) as usize; let q = ((self.quick + 1.0).log2()) as usize; let base = (a.min(63) * 40 + q.min(39)) * 40; let mut n = 0; while n < 39 { let b = c.bit(&mut self.odds[base + n], (n == bits) as u32); if b == 1 { break; } n += 1; }
        let mut v = (n > 0) as u64; if n > 1 { let mut node = 1; for j in (0..n - 1).rev() { let deep = n - 2 - j; let bit = (u >> j & 1) as u32; let b = if deep < 3 { let b = c.bit(&mut self.fine[n * 16 + node], bit); node = node * 2 + b as usize; b } else { c.bit(&mut 32768, bit) }; v = v << 1 | b as u64; } }
        let size = v as f64; self.slow += (size - self.slow) / 128.0; self.quick += (size - self.quick) / 12.0; if v & 1 == 1 { -(v.div_ceil(2) as i64) } else { (v / 2) as i64 }
    }
}

/// `sides` samples of `wide` bytes each make a step. What doesn't fill one goes along as it is.
pub fn run(data: Option<&[u8]>, packed: Option<&[u8]>, len: usize, sides: usize, wide: usize) -> Vec<u8> {
    let step = sides * wide; let steps = len / step; let rest = len - steps * step; let shift = 64 - 8 * wide as u32; let mut out = Vec::with_capacity(len);
    let mut c = Coder::new(packed.map(|p| &p[rest..])); let mut s: Vec<Side> = (0..sides).map(|_| Side::new()).collect();
    for i in 0..steps {
        for k in 0..sides {
            let mut other = [0.0; OTHER]; if sides > 1 { let o = &s[if k == 0 { sides - 1 } else { k - 1 }].own; other.copy_from_slice(&o[..OTHER]); }
            let g = s[k].guess(&other); let truth = data.map_or(0, |d| { let at = i * step + k * wide; let mut v = 0i64; for j in 0..wide { v |= (d[at + j] as i64) << (8 * j); } v << shift >> shift });
            let e = s[k].error(&mut c, truth - g); let v = g + e; s[k].learn(v); if packed.is_some() { for j in 0..wide { out.push((v >> (8 * j)) as u8); } }
        }
    }
    if let Some(d) = data { c.out.extend_from_slice(&c.hi.to_be_bytes()); let mut r = d[steps * step..].to_vec(); r.append(&mut c.out); r } else { out.extend_from_slice(&packed.unwrap()[..rest]); out }
}
