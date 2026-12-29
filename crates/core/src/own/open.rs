// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Opens what is packed already inside a file (photos, PNG pictures, zips and documents made of them, PDFs), so it can
//! be packed better, and closes it again exactly as it was. What can't be closed exactly stays shut.

use super::look::{Kind, Seg, le, look};
use super::{Take, num};
use crate::{Error, Result, guard};
use lepton_jpeg::{EnabledFeatures, SingleThreadPool, decode_lepton, encode_lepton};
use preflate_rs::{PreflateConfig, preflate_whole_deflate_stream, recreate_whole_deflate_stream_within};
use shoko_words::tr;
use std::io::{self, Cursor, Write};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// Zips in zips in zips. There are some that contain themselves.
const DEEPEST: u32 = 4;
/// Less is not worth it.
const SMALLEST: usize = 40;
/// More than one opened piece ever has, and no more is put together from it.
pub(crate) const MOST: usize = 512 << 20;

/// How a file is put together again out of its opened bytes, in order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Step {
    Raw(usize),
    Photo {
        packed: usize,
        len: usize,
    },
    /// What was inside, itself in steps, and `fix` bytes that say how to pack it the same way again.
    Deflate {
        inside: Vec<Step>,
        plain: usize,
        fix: usize,
        len: usize,
    },
    Png(Png),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Png {
    /// How long the pieces are that the picture is stored in.
    cuts: Vec<usize>,
    rows: usize,
    /// Bytes in a row, and in a dot.
    wide: usize,
    dot: usize,
    fix: usize,
}

impl Png {
    /// The checksums of the pieces, two bytes from the start and four from the end.
    fn glue(&self) -> usize {
        self.cuts.len() * 4 + 6
    }
}

impl Step {
    /// Its bytes when opened.
    pub fn opened(&self) -> usize {
        match self {
            Step::Raw(n) => *n,
            Step::Photo { packed, .. } => *packed,
            Step::Deflate { plain, fix, .. } => plain + fix,
            Step::Png(p) => p.glue() + p.fix + p.rows * (p.wide + 1),
        }
    }

    /// Its bytes in the file.
    pub fn closed(&self) -> usize {
        match self {
            Step::Raw(n) => *n,
            Step::Photo { len, .. } | Step::Deflate { len, .. } => *len,
            Step::Png(p) => p.cuts.iter().map(|c| c + 12).sum(),
        }
    }

    /// Memory for closing it.
    pub fn need(&self) -> u64 {
        match self {
            Step::Raw(_) => 0,
            Step::Photo { len, .. } => photo_memory(*len),
            step => {
                let inside = if let Step::Deflate { inside, .. } = step { &inside[..] } else { &[] };
                let text: usize = inside.iter().map(Step::closed).sum();
                let deeper = inside.iter().map(Step::need).max().unwrap_or(0);
                (step.opened() + step.closed() + text) as u64 * 2 + (8 << 20) + deeper
            }
        }
    }

    pub fn write(&self, o: &mut Vec<u8>) {
        match self {
            Step::Raw(n) => {
                o.push(0);
                num(o, *n);
            }
            Step::Photo { packed, len } => {
                o.push(1);
                [packed, len].into_iter().for_each(|n| num(o, *n));
            }
            Step::Deflate { inside, plain, fix, len } => {
                o.push(2);
                [plain, fix, len].into_iter().for_each(|n| num(o, *n));
                num(o, inside.len());
                inside.iter().for_each(|s| s.write(o));
            }
            Step::Png(p) => {
                o.push(3);
                [&p.rows, &p.wide, &p.dot, &p.fix].into_iter().for_each(|n| num(o, *n));
                num(o, p.cuts.len());
                p.cuts.iter().for_each(|c| num(o, *c));
            }
        }
    }

    fn read(from: &mut Take, deep: u32) -> Result<Step> {
        let step = match from.byte()? {
            0 => Step::Raw(from.most(MOST)?),
            1 => Step::Photo { packed: from.most(MOST)?, len: from.most(MOST)? },
            2 if deep > 0 => {
                let (plain, fix, len) = (from.most(MOST)?, from.most(MOST)?, from.most(MOST)?);
                Step::Deflate { inside: Step::read_all(from, plain, deep - 1)?, plain, fix, len }
            }
            3 => {
                let (rows, wide) = (from.most(MOST)?, from.most(MOST)?);
                let (dot, fix) = (from.most(4)?, from.most(MOST)?);
                let mut cuts = Vec::with_capacity(from.count(size_of::<usize>())?);
                for _ in 0..cuts.capacity() {
                    cuts.push(from.most(MOST)?);
                }
                if rows.saturating_mul(wide + 1) > MOST || wide == 0 || dot == 0 {
                    return Err(damaged());
                }
                Step::Png(Png { cuts, rows, wide, dot, fix })
            }
            _ => return Err(damaged()),
        };
        if step.opened() > MOST || step.closed() > MOST { Err(damaged()) } else { Ok(step) }
    }

    /// The steps for exactly `opened` bytes.
    fn read_all(from: &mut Take, opened: usize, deep: u32) -> Result<Vec<Step>> {
        let count = from.count(size_of::<Step>())?;
        let (mut all, mut sum, mut closed) = (Vec::with_capacity(count), 0, 0);
        for _ in 0..count {
            let step = Step::read(from, deep)?;
            (sum, closed) = (sum + step.opened(), closed + step.closed());
            if sum > opened || closed > MOST {
                return Err(damaged());
            }
            all.push(step);
        }
        if sum == opened { Ok(all) } else { Err(damaged()) }
    }

    pub fn read_top(from: &mut Take, opened: usize) -> Result<Vec<Step>> {
        Step::read_all(from, opened, DEEPEST)
    }

    /// Its bytes in the file again. `b`: its opened ones. `go_on` can end it.
    pub fn close(&self, b: &[u8], go_on: &dyn Fn() -> bool) -> Result<Vec<u8>> {
        let made = match self {
            Step::Raw(_) => b.to_vec(),
            Step::Photo { len, .. } => photo_back(b, *len)?,
            Step::Deflate { inside, plain, len, .. } => {
                let (b, fix) = b.split_at(*plain);
                deflate_back(&close(inside, b, go_on)?, fix, *len, go_on)?
            }
            Step::Png(p) => png_back(p, b, go_on)?,
        };
        if made.len() == self.closed() { Ok(made) } else { Err(damaged()) }
    }
}

fn close(steps: &[Step], mut b: &[u8], go_on: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    for s in steps {
        let (now, rest) = b.split_at(s.opened());
        match s {
            Step::Raw(_) => out.extend_from_slice(now),
            _ => out.append(&mut s.close(now, go_on)?),
        }
        b = rest;
    }
    Ok(out)
}

fn damaged() -> Error {
    Error::corrupt(tr("the decoder failed on malformed data"))
}

fn be(b: &[u8], at: usize, n: usize) -> usize {
    b.get(at..at + n).map_or(0, |s| s.iter().fold(0, |sum, &x| sum << 8 | usize::from(x)))
}

fn find(b: &[u8], from: usize, what: &[u8]) -> Option<usize> {
    b.get(from..)?.windows(what.len()).position(|w| w == what).map(|p| p + from)
}

#[derive(Clone, Copy)]
enum What {
    Deflate,
    Photo,
    Png,
}

/// No packed stream becomes more than this, or it stays as it is.
const MOST_TEXT: usize = 128 << 20;

/// How much a file may still become, and all of them together.
pub(crate) struct Left<'a>(AtomicUsize, &'a AtomicUsize);

impl<'a> Left<'a> {
    pub fn new(mine: usize, all: &'a AtomicUsize) -> Self {
        Left(AtomicUsize::new(mine), all)
    }
    fn most(&self) -> usize {
        self.0.load(Relaxed).min(self.1.load(Relaxed))
    }
    fn take(&self, n: usize) -> Option<()> {
        let take = |from: &AtomicUsize| from.try_update(Relaxed, Relaxed, |l| l.checked_sub(n)).ok().map(drop);
        take(self.1)?;
        take(&self.0)
    }
}

/// Where something packed begins, and where it ends at the latest.
#[derive(Clone, Copy)]
pub(crate) struct Spot {
    from: usize,
    to: usize,
    what: What,
}

const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";

pub(crate) fn spots(b: &[u8]) -> Vec<Spot> {
    let n = b.len();
    if b.starts_with(JPEG) {
        return vec![Spot { from: 0, to: n, what: What::Photo }];
    }
    if b.starts_with(&[0x1f, 0x8b, 8, 0]) && n > 18 {
        return vec![Spot { from: 10, to: n, what: What::Deflate }];
    }
    let pdf = b.starts_with(b"%PDF");
    let mut all = Vec::new();
    let mut p = 0;
    while p + 30 < n {
        let here = &b[p..];
        p += match b[p] {
            b'P' if here.starts_with(b"PK\x03\x04") => zipped(b, p, &mut all),
            0x89 if here.starts_with(PNG) => {
                let mut q = p + 8;
                while q + 12 <= n && b.get(q + 4..q + 8) != Some(b"IEND") {
                    q += 12 + be(b, q, 4);
                }
                if q + 12 > n {
                    8
                } else {
                    all.push(Spot { from: p, to: q + 12, what: What::Png });
                    q + 12 - p
                }
            }
            b's' if pdf && here.starts_with(b"stream") && !b[..p].ends_with(b"end") => {
                let from = p + if here[6] == b'\r' { 8 } else { 7 };
                let to = find(b, from, b"endstream").unwrap_or(n);
                if to >= from + SMALLEST {
                    if b[from] & 15 == 8 && be(b, from, 2).is_multiple_of(31) {
                        all.push(Spot { from: from + 2, to, what: What::Deflate });
                    } else if b[from..].starts_with(JPEG) {
                        all.push(Spot { from, to, what: What::Photo });
                    }
                }
                (to - p).max(6)
            }
            _ => 1,
        };
    }
    all
}

/// One file in a zip. Returns how far to go on.
fn zipped(b: &[u8], p: usize, all: &mut Vec<Spot>) -> usize {
    let (flags, how, len) = (le(b, p + 6, 2), le(b, p + 8, 2), le(b, p + 18, 4));
    let from = p + 30 + le(b, p + 26, 2) + le(b, p + 28, 2);
    let to = match len {
        // The size only comes after the data.
        0 | 0xffff_ffff if flags & 8 != 0 => {
            find(b, from, b"PK\x03\x04").or_else(|| find(b, from, b"PK\x01\x02")).unwrap_or(b.len())
        }
        _ => from + len,
    };
    // Locked, or not all here.
    if from >= b.len() || to > b.len() || flags & 1 != 0 {
        return 4;
    }
    match how {
        8 if to - from >= SMALLEST => all.push(Spot { from, to, what: What::Deflate }),
        0 if b[from..].starts_with(JPEG) => all.push(Spot { from, to, what: What::Photo }),
        // Whatever is in there may be opened itself.
        0 => return from - p,
        _ => {}
    }
    (to - p).max(4)
}

pub(crate) struct Opened {
    pub data: Vec<u8>,
    pub segs: Vec<Seg>,
    pub steps: Vec<Step>,
}

/// One opened spot, and how many of the file's bytes it stands for.
pub(crate) struct One(Opened, usize);

impl Spot {
    /// Memory for opening it.
    pub fn need(&self) -> u64 {
        match self.what {
            What::Photo => photo_memory(self.to - self.from),
            // A byte becomes at most about a thousand, and there are two copies for a while.
            _ => {
                let len = self.to - self.from;
                (len * 12 + len.saturating_mul(1032).min(MOST_TEXT) * 2 + (16 << 20)) as u64
            }
        }
    }

    /// `left`: how much all spots of this file may still become.
    pub fn open(&self, b: &[u8], left: &Left) -> Option<One> {
        self.open_deep(b, left, DEEPEST)
    }

    fn open_deep(&self, b: &[u8], left: &Left, deep: u32) -> Option<One> {
        // The tools are made for good files, and only good ones get opened.
        guard(|| {
            let b = &b[self.from..self.to];
            match self.what {
                What::Photo => {
                    let data = photo(b)?;
                    left.take(data.len())?;
                    let segs = vec![Seg { at: 0, len: data.len(), kind: Kind::Packed, row: 0 }];
                    let steps = vec![Step::Photo { packed: data.len(), len: b.len() }];
                    Some(One(Opened { data, segs, steps }, b.len()))
                }
                What::Deflate if deep > 0 => {
                    let (plain, fix, len) = inflate(b, left)?;
                    let mut inner = open_all(plain, left, deep - 1);
                    let plain = inner.data.len();
                    inner.segs.push(Seg { at: plain, len: fix.len(), kind: Kind::Packed, row: 0 });
                    inner.data.extend_from_slice(&fix);
                    inner.steps = vec![Step::Deflate { inside: inner.steps, plain, fix: fix.len(), len }];
                    Some(One(inner, len))
                }
                What::Deflate => None,
                What::Png => png(b, left),
            }
        })
        .flatten()
    }
}

fn open_all(b: Vec<u8>, left: &Left, deep: u32) -> Opened {
    let spots = spots(&b);
    let ones = spots.iter().map(|s| s.open_deep(&b, left, deep)).collect();
    assemble(b, &spots, ones, look)
}

/// Everything between the opened spots stays as it is. `segs`: what the file is, if nothing in it was opened.
pub(crate) fn assemble(
    b: Vec<u8>,
    spots: &[Spot],
    ones: Vec<Option<One>>,
    segs: impl FnOnce(&[u8]) -> Vec<Seg>,
) -> Opened {
    if ones.iter().all(Option::is_none) {
        return Opened { segs: segs(&b), steps: vec![Step::Raw(b.len())], data: b };
    }
    let mut all = Opened { data: Vec::new(), segs: Vec::new(), steps: Vec::new() };
    let raw = |all: &mut Opened, b: &[u8]| {
        if !b.is_empty() {
            add(all, Opened { data: b.to_vec(), segs: look(b), steps: vec![Step::Raw(b.len())] });
        }
    };
    let mut done = 0;
    for (spot, one) in spots.iter().zip(ones) {
        let Some(One(one, len)) = one else { continue };
        raw(&mut all, &b[done..spot.from]);
        add(&mut all, one);
        done = spot.from + len;
    }
    raw(&mut all, &b[done..]);
    all
}

fn add(all: &mut Opened, mut more: Opened) {
    let base = all.data.len();
    all.data.append(&mut more.data);
    all.segs.extend(more.segs.into_iter().filter(|s| s.len > 0).map(|s| Seg { at: s.at + base, ..s }));
    all.steps.append(&mut more.steps);
}

// ---------------------------------------------------------------- photos

/// Bigger photos stay as they are.
const MOST_PHOTO: u64 = 256 << 20;

/// The numbers of a photo take about this much more than the photo.
fn photo_memory(len: usize) -> u64 {
    len as u64 * 16 + (8 << 20)
}

fn photo(b: &[u8]) -> Option<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    let settings =
        EnabledFeatures { max_jpeg_coefficient_bytes: MOST_PHOTO, ..EnabledFeatures::compat_lepton_vector_write() };
    encode_lepton(&mut Cursor::new(b), &mut out, &settings, &SingleThreadPool::default()).ok()?;
    let out = out.into_inner();
    (out.len() < b.len() && photo_back(&out, b.len()).ok()? == b).then_some(out)
}

/// Takes no more than it should become.
struct Bounded(Vec<u8>, usize);

impl Write for Bounded {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if self.0.len() + b.len() > self.1 {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn photo_back(b: &[u8], len: usize) -> Result<Vec<u8>> {
    let mut out = Bounded(Vec::new(), len);
    let settings =
        EnabledFeatures { max_jpeg_coefficient_bytes: MOST_PHOTO, ..EnabledFeatures::compat_lepton_vector_read() };
    decode_lepton(&mut Cursor::new(b), &mut out, &settings, &SingleThreadPool::default()).map_err(Error::corrupt)?;
    Ok(out.0)
}

// ---------------------------------------------------------------- deflate

/// What was packed, what it takes to pack it the same way again, and how many bytes that was.
fn inflate(b: &[u8], left: &Left) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    let most = left.most().min(MOST_TEXT);
    let config = PreflateConfig { plain_text_limit: most, verify_compression: false, ..Default::default() };
    let (r, plain) = preflate_whole_deflate_stream(b, &config).ok()?;
    let (len, plain) = (r.compressed_size, plain.text().to_vec());
    // A stranger packed it. Then the way back is as big as what is won.
    if len < SMALLEST || r.corrections.len() * 6 > len || plain.len() > most {
        return None;
    }
    if deflate_back(&plain, &r.corrections, len, &|| true).ok()? != b[..len] {
        return None;
    }
    left.take(plain.len() + r.corrections.len())?;
    Some((plain, r.corrections, len))
}

/// `len`: how long it is at most. `go_on` can end it.
fn deflate_back(plain: &[u8], fix: &[u8], len: usize, go_on: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    recreate_whole_deflate_stream_within(plain, fix, len, go_on).map_err(Error::corrupt)
}

// ---------------------------------------------------------------- PNG

fn png(b: &[u8], left: &Left) -> Option<One> {
    let dot = match b.get(24..29)? {
        [8, 0 | 3, _, _, 0] => 1,
        [8, 4, _, _, 0] => 2,
        [8, 2, _, _, 0] => 3,
        [8, 6, _, _, 0] => 4,
        _ => return None,
    };
    let (wide, rows) = (be(b, 16, 4) * dot, be(b, 20, 4));
    let (mut first, mut last) = (0, 0);
    let (mut cuts, mut glue, mut z) = (Vec::new(), Vec::new(), Vec::new());
    let mut q = 8;
    while q + 12 <= b.len() {
        let len = be(b, q, 4);
        if &b[q + 4..q + 8] == b"IDAT" {
            match first {
                0 => first = q,
                _ if last != q => return None,
                _ => {}
            }
            last = q + 12 + len;
            cuts.push(len);
            z.extend_from_slice(b.get(q + 8..q + 8 + len)?);
            glue.extend_from_slice(b.get(q + 8 + len..last)?);
        }
        q += 12 + len;
    }
    if z.len() < SMALLEST + 6 || wide == 0 {
        return None;
    }
    let (plain, fix, len) = inflate(&z[2..], left)?;
    if len + 6 != z.len() || plain.len() != rows * (wide + 1) {
        return None;
    }
    let (ways, dots) = unfilter(&plain, wide, dot)?;
    glue.extend_from_slice(&z[..2]);
    glue.extend_from_slice(&z[z.len() - 4..]);
    let step = Step::Png(Png { cuts, rows, wide, dot, fix: fix.len() });
    // Everything but the picture itself stays as it is.
    let steps = vec![Step::Raw(first), step, Step::Raw(b.len() - last)];
    let mut all = Opened { data: Vec::new(), segs: Vec::new(), steps };
    let pieces = [
        (&b[..first], Kind::Other),
        (&glue, Kind::Packed),
        (&fix, Kind::Packed),
        (&ways, Kind::Other),
        (&dots, Kind::Picture(dot as u8)),
        (&b[last..], Kind::Other),
    ];
    for (data, kind) in pieces.into_iter().filter(|p| !p.0.is_empty()) {
        all.segs.push(Seg { at: all.data.len(), len: data.len(), kind, row: wide });
        all.data.extend_from_slice(data);
    }
    Some(One(all, b.len()))
}

fn png_back(p: &Png, b: &[u8], go_on: &dyn Fn() -> bool) -> Result<Vec<u8>> {
    let (glue, b) = b.split_at(p.glue());
    let (fix, b) = b.split_at(p.fix);
    let (ways, dots) = b.split_at(p.rows);
    let (sums, ends) = glue.split_at(p.cuts.len() * 4);
    let mut z = ends[..2].to_vec();
    let len = p.cuts.iter().sum();
    z.append(&mut deflate_back(&filter(ways, dots, p.wide, p.dot), fix, len, go_on)?);
    z.extend_from_slice(&ends[2..]);
    let mut out = Vec::with_capacity(z.len() + p.cuts.len() * 12);
    let mut z = &z[..];
    for (&len, sum) in p.cuts.iter().zip(sums.chunks(4)) {
        let (now, rest) = z.split_at_checked(len).ok_or_else(damaged)?;
        out.extend_from_slice(&(len as u32).to_be_bytes());
        out.extend_from_slice(b"IDAT");
        out.extend_from_slice(now);
        out.extend_from_slice(sum);
        z = rest;
    }
    Ok(out)
}

/// PNG writes each row as what differs from its neighbours. This takes that apart: the way of each row, and the
/// colours themselves.
fn unfilter(b: &[u8], wide: usize, dot: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let (mut ways, mut dots) = (Vec::new(), Vec::with_capacity(b.len()));
    for (y, row) in b.chunks(wide + 1).enumerate() {
        ways.push(row[0]);
        if row[0] > 4 {
            return None;
        }
        for (x, &d) in row[1..].iter().enumerate() {
            let near = near(&dots, y, x, wide, dot, row[0]);
            dots.push(d.wrapping_add(near));
        }
    }
    Some((ways, dots))
}

fn filter(ways: &[u8], dots: &[u8], wide: usize, dot: usize) -> Vec<u8> {
    let mut b = Vec::with_capacity(dots.len() + ways.len());
    for (y, &way) in ways.iter().enumerate() {
        b.push(way);
        for x in 0..wide {
            b.push(dots[y * wide + x].wrapping_sub(near(dots, y, x, wide, dot, way)));
        }
    }
    b
}

#[inline(always)]
fn near(dots: &[u8], y: usize, x: usize, wide: usize, dot: usize, way: u8) -> u8 {
    let i = y * wide + x;
    let left = if x >= dot { dots[i - dot] } else { 0 };
    let up = if y > 0 { dots[i - wide] } else { 0 };
    match way {
        0 => 0,
        1 => left,
        2 => up,
        3 => ((u16::from(left) + u16::from(up)) / 2) as u8,
        _ => {
            let both = if x >= dot && y > 0 { dots[i - wide - dot] } else { 0 };
            let [a, b, c] = [left, up, both].map(i32::from);
            let p = a + b - c;
            let far = [(p - a).abs(), (p - b).abs(), (p - c).abs()];
            match far {
                _ if far[0] <= far[1] && far[0] <= far[2] => left,
                _ if far[1] <= far[2] => up,
                _ => both,
            }
        }
    }
}
