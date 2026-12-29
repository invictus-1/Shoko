// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Sound without compression: foretells each sample from the ones before it and from the other side, and keeps only
//! the error. What it does must never change: old archives rely on it.

use super::maths::{exp, power};
use crate::{Error, Result};
use shoko_words::tr;
use std::sync::OnceLock;

struct Coder<'a> {
    lo: u32,
    hi: u32,
    x: u32,
    at: usize,
    from: Option<&'a [u8]>,
    out: Vec<u8>,
}

impl<'a> Coder<'a> {
    fn new(from: Option<&'a [u8]>) -> Self {
        let x = from.and_then(|f| f.first_chunk()).map_or(0, |f| u32::from_be_bytes(*f));
        Coder { lo: 0, hi: u32::MAX, x, at: 4, from, out: Vec::new() }
    }

    #[inline(always)]
    fn bit(&mut self, p: &mut u16, bit: u32) -> u32 {
        let share = u64::from((*p).clamp(32, 65503));
        let mid = self.lo + ((u64::from(self.hi - self.lo) * share) >> 16) as u32;
        let bit = if self.from.is_some() { (self.x <= mid).into() } else { bit };
        if bit == 1 {
            self.hi = mid;
            *p += (65535 - *p) >> 6;
        } else {
            self.lo = mid + 1;
            *p -= *p >> 6;
        }
        while (self.lo ^ self.hi) & 0xff00_0000 == 0 {
            if let Some(f) = self.from {
                self.x = self.x << 8 | u32::from(f.get(self.at).copied().unwrap_or(0));
                self.at += 1;
            } else {
                self.out.push((self.hi >> 24) as u8);
            }
            self.lo <<= 8;
            self.hi = self.hi << 8 | 255;
        }
        bit
    }
}

const OWN: usize = 16;
const OTHER: usize = 8;
const ALL: usize = OWN + OTHER;
const FAR: usize = 32;

/// How loud it is, in steps of two fifths of a doubling: where each step begins.
fn steps() -> &'static [f64; 66] {
    static STEPS: OnceLock<[f64; 66]> = OnceLock::new();
    STEPS.get_or_init(|| std::array::from_fn(|i| exp(i as f64 * (std::f64::consts::LN_2 / 2.5))))
}

/// The step of `x`, which is at least 1.
#[inline(always)]
fn step(steps: &[f64; 66], x: f64) -> usize {
    let mut at = (power(x) * 5 / 2).min(63);
    while at < 63 && steps[at + 1] <= x {
        at += 1;
    }
    at
}

/// Finds the best weights for the last few thousand samples as it goes, then a second, slower guess mends what is left.
struct Side {
    p: [[f64; ALL]; ALL],
    w: [f64; ALL],
    x: [f64; ALL],
    own: [f64; OWN],
    far: [f64; FAR],
    fw: [f64; FAR],
    sum: f64,
    slow: f64,
    quick: f64,
    odds: Vec<u16>,
    fine: Vec<u16>,
    first: f64,
    both: f64,
}

impl Side {
    fn new() -> Self {
        let mut side = Side {
            p: [[0.0; ALL]; ALL],
            w: [0.0; ALL],
            x: [0.0; ALL],
            own: [0.0; OWN],
            far: [0.0; FAR],
            fw: [0.0; FAR],
            sum: 1.0,
            slow: 64.0,
            quick: 64.0,
            odds: vec![32768; 64 * 40 * 40],
            fine: vec![32768; 40 * 16],
            first: 0.0,
            both: 0.0,
        };
        side.calm();
        side
    }

    fn calm(&mut self) {
        self.p = [[0.0; ALL]; ALL];
        for i in 0..ALL {
            self.p[i][i] = 1.0;
        }
    }

    fn guess(&mut self, other: &[f64; OTHER]) -> i64 {
        self.x[..OWN].copy_from_slice(&self.own);
        self.x[OWN..].copy_from_slice(other);
        self.first = 0.0;
        for i in 0..ALL {
            self.first += self.w[i] * self.x[i];
        }
        let mut far = 0.0;
        for i in 0..FAR {
            far += self.fw[i] * self.far[i];
        }
        self.both = self.first + far;
        if !self.both.is_finite() || self.both.abs() > 3e7 {
            self.w = [0.0; ALL];
            self.fw = [0.0; FAR];
            self.calm();
            self.first = self.own[0];
            self.both = self.own[0];
        }
        self.both.round() as i64
    }

    fn learn(&mut self, s: i64) {
        const KEEP: f64 = 0.9995;
        let s = s as f64;
        let e = s - self.first;
        let mut k = [0.0; ALL];
        for (k, r) in k.iter_mut().zip(&self.p) {
            for (r, x) in r.iter().zip(&self.x) {
                *k += r * x;
            }
        }
        let mut d = KEEP;
        for (k, x) in k.iter().zip(&self.x) {
            d += k * x;
        }
        let g = 1.0 / d;
        for i in 0..ALL {
            self.w[i] += k[i] * g * e;
            let ki = k[i];
            for (r, k) in self.p[i].iter_mut().zip(&k) {
                // In this order both halves of the table get the very same numbers. Otherwise they drift apart until
                // nothing fits any more.
                *r = (*r - ki * k * g) * (1.0 / KEEP);
            }
        }
        if !d.is_finite() || d < KEEP {
            // Can't be less, so it is off the track.
            self.calm();
        }
        for i in 0..ALL {
            // Nothing was heard there for long. It starts anew, or it would grow without end.
            if self.p[i][i] > 1e12 {
                for j in 0..ALL {
                    self.p[i][j] = 0.0;
                    self.p[j][i] = 0.0;
                }
                self.p[i][i] = 1.0;
            }
        }
        let left = s - self.both;
        let step = 0.004 * left / (self.sum + 1.0);
        for (w, far) in self.fw.iter_mut().zip(&self.far) {
            *w += step * far;
        }
        self.sum += e * e - self.far[FAR - 1] * self.far[FAR - 1];
        if self.sum < 0.0 {
            self.sum = 0.0;
        }
        self.far.copy_within(0..FAR - 1, 1);
        self.far[0] = e;
        self.own.copy_within(0..OWN - 1, 1);
        self.own[0] = s;
    }

    /// Writes the error, or reads it.
    fn error(&mut self, c: &mut Coder, steps: &[f64; 66], e: i64) -> i64 {
        let u = if e < 0 { (-e * 2 - 1) as u64 } else { (e * 2) as u64 };
        let bits = 64 - u.leading_zeros() as usize;
        let base = (step(steps, self.slow + 1.0) * 40 + power(self.quick + 1.0).min(39)) * 40;
        let mut n = 0;
        while n < 39 && c.bit(&mut self.odds[base + n], (n == bits).into()) == 0 {
            n += 1;
        }
        let mut v = u64::from(n > 0);
        let mut node = 1;
        for j in (0..n.saturating_sub(1)).rev() {
            let bit = (u >> j & 1) as u32;
            // Only the highest three say anything about each other.
            let b = if n - 2 - j < 3 {
                let b = c.bit(&mut self.fine[n * 16 + node], bit);
                node = node * 2 + b as usize;
                b
            } else {
                c.bit(&mut 32768, bit)
            };
            v = v << 1 | u64::from(b);
        }
        let size = v as f64;
        self.slow += (size - self.slow) / 128.0;
        self.quick += (size - self.quick) / 12.0;
        if v & 1 == 1 { -(v.div_ceil(2) as i64) } else { (v / 2) as i64 }
    }
}

/// `sides` samples of `wide` bytes each make a step. What doesn't fill one goes along as it is.
fn run(
    data: Option<&[u8]>,
    packed: Option<&[u8]>,
    len: usize,
    (sides, wide): (usize, usize),
    tick: &dyn Fn() -> Result<()>,
) -> Result<Vec<u8>> {
    let size = sides * wide;
    let count = len / size;
    let rest = len % size;
    let shift = 64 - 8 * wide as u32;
    let steps = steps();
    let packed = match packed {
        Some(p) if p.len() < rest + 4 => return Err(Error::corrupt(tr("too short"))),
        p => p.map(|p| p.split_at(rest)),
    };
    let mut c = Coder::new(packed.map(|p| p.1));
    let mut out = Vec::with_capacity(if packed.is_some() { len } else { 0 });
    let mut s: Vec<Side> = (0..sides).map(|_| Side::new()).collect();
    for i in 0..count {
        if i % 8192 == 0 {
            tick()?;
        }
        for k in 0..sides {
            let mut other = [0.0; OTHER];
            if sides > 1 {
                other.copy_from_slice(&s[if k == 0 { sides - 1 } else { k - 1 }].own[..OTHER]);
            }
            let guess = s[k].guess(&other);
            let truth = data.map_or(0, |d| {
                let bytes = &d[i * size + k * wide..][..wide];
                bytes.iter().rev().fold(0i64, |v, &b| v << 8 | i64::from(b)) << shift >> shift
            });
            let v = guess + s[k].error(&mut c, steps, truth - guess);
            s[k].learn(v);
            if packed.is_some() {
                out.extend_from_slice(&v.to_le_bytes()[..wide]);
            }
        }
    }
    if let Some(d) = data {
        c.out.extend_from_slice(&c.hi.to_be_bytes());
        out.extend_from_slice(&d[count * size..]);
        out.append(&mut c.out);
    } else if let Some((rest, _)) = packed {
        out.extend_from_slice(rest);
    }
    Ok(out)
}

pub(crate) fn pack(data: &[u8], shape: (usize, usize), tick: &dyn Fn() -> Result<()>) -> Result<Vec<u8>> {
    run(Some(data), None, data.len(), shape, tick)
}

pub(crate) fn unpack(
    packed: &[u8],
    len: usize,
    shape: (usize, usize),
    tick: &dyn Fn() -> Result<()>,
) -> Result<Vec<u8>> {
    run(None, Some(packed), len, shape, tick)
}
