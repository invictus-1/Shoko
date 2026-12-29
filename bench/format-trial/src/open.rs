//! Opens what is packed already inside a file (photos, PNG pictures, zips and documents made of them, PDFs), so it can be packed better, and
//! closes it again exactly as it was. What can't be closed exactly stays shut.
use crate::{Kind, Seg}; use rayon::prelude::*; use std::io::Cursor;

/// How a file is put together again out of its opened bytes, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Step { Raw(usize), Deflate { inside: Vec<Step>, plain: usize, fix: usize }, Photo(usize), /** `cuts`: how long the pieces are that the picture is stored in. */ Png { cuts: Vec<usize>, glue: usize, rows: usize, wide: usize, dot: usize, fix: usize } }
pub struct Opened { pub data: Vec<u8>, pub segs: Vec<Seg>, pub steps: Vec<Step> }
enum What { Deflate, Photo, Png }

fn le(b: &[u8], at: usize, n: usize) -> usize { b.get(at..at + n).map_or(0, |s| s.iter().rev().fold(0, |a, &x| a << 8 | x as usize)) }
fn be(b: &[u8], at: usize, n: usize) -> usize { b.get(at..at + n).map_or(0, |s| s.iter().fold(0, |a, &x| a << 8 | x as usize)) }
fn find(b: &[u8], from: usize, what: &[u8]) -> Option<usize> { b.get(from..)?.windows(what.len()).position(|w| w == what).map(|p| p + from) }

/// Where something packed begins, and where it ends at the latest.
fn spots(b: &[u8]) -> Vec<(usize, usize, What)> {
    let n = b.len(); if b.starts_with(&[0xff, 0xd8, 0xff]) { return vec![(0, n, What::Photo)]; }
    let mut v = vec![]; let mut p = 0; let pdf = b.starts_with(b"%PDF"); if b.starts_with(&[0x1f, 0x8b, 8, 0]) { return vec![(10, n, What::Deflate)]; }
    while p + 30 < n { match b[p] {
        b'P' if b[p..].starts_with(b"PK\x03\x04") => { let (flag, how, len) = (le(b, p + 6, 2), le(b, p + 8, 2), le(b, p + 18, 4)); let from = p + 30 + le(b, p + 26, 2) + le(b, p + 28, 2);
            let to = if len > 0 && len < 0xffff_ffff { from + len } else if flag & 8 != 0 { find(b, from, b"PK\x03\x04").or_else(|| find(b, from, b"PK\x01\x02")).unwrap_or(n) } else { from }; if from >= n || to > n { p += 4; continue; }
            if how == 8 && to - from > 40 { v.push((from, to, What::Deflate)); } else if how == 0 && b[from..].starts_with(&[0xff, 0xd8, 0xff]) { v.push((from, to, What::Photo)); } else if how == 0 { p = from; continue; } p = to; }
        0x89 if b[p..].starts_with(b"\x89PNG\r\n\x1a\n") => { let mut q = p + 8; while q + 12 <= n && &b[q + 4..q + 8] != b"IEND" { q += 12 + be(b, q, 4); } if q + 12 <= n { v.push((p, q + 12, What::Png)); p = q + 12; } else { p += 8; } }
        b's' if pdf && b[p..].starts_with(b"stream") && !(p > 2 && &b[p - 3..p] == b"end") => { let from = p + 6 + if b[p + 6] == 13 { 2 } else { 1 }; let to = find(b, from, b"endstream").unwrap_or(n); if to < from + 40 { p += 6; continue; }
            if b[from] & 15 == 8 && be(b, from, 2) % 31 == 0 { v.push((from + 2, to, What::Deflate)); } else if b[from..].starts_with(&[0xff, 0xd8, 0xff]) { v.push((from, to, What::Photo)); } p = to; }
        _ => p += 1,
    } }
    v
}

fn photo(b: &[u8]) -> Option<Vec<u8>> {
    let f = lepton_jpeg::EnabledFeatures::compat_lepton_vector_write(); let one = lepton_jpeg::SingleThreadPool::default(); let mut out = Cursor::new(vec![]); lepton_jpeg::encode_lepton(&mut Cursor::new(b), &mut out, &f, &one).ok()?; let o = out.into_inner();
    (o.len() < b.len() && photo_back(&o).as_deref() == Some(b)).then_some(o)
}
fn photo_back(b: &[u8]) -> Option<Vec<u8>> { let mut out = vec![]; lepton_jpeg::decode_lepton(&mut Cursor::new(b), &mut out, &lepton_jpeg::EnabledFeatures::compat_lepton_vector_read(), &lepton_jpeg::SingleThreadPool::default()).ok()?; Some(out) }

/// What was packed, what it takes to pack it the same way again, and how many bytes that was.
fn inflate(b: &[u8]) -> Option<(Vec<u8>, Vec<u8>, usize)> {
    let c = preflate_rs::PreflateConfig::default(); let (r, plain) = preflate_rs::preflate_whole_deflate_stream(b, &c).ok()?; let plain = plain.text().to_vec(); let len = r.compressed_size;
    if len < 40 || r.corrections.len() * 6 > len { return None; } (preflate_rs::recreate_whole_deflate_stream(&plain, &r.corrections).ok()? == b[..len]).then_some((plain, r.corrections, len))
}

/// PNG writes each row as what differs from its neighbours. This takes that apart: the way of each row, and the colours themselves.
fn unfilter(b: &[u8], wide: usize, dot: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let (mut ways, mut o) = (vec![], Vec::with_capacity(b.len())); for (y, r) in b.chunks(wide + 1).enumerate() { ways.push(r[0]); if r[0] > 4 { return None; } for x in 0..wide { let g = near(&o, y, x, wide, dot, r[0]); o.push(r[x + 1].wrapping_add(g)); } } Some((ways, o))
}
fn filter(ways: &[u8], o: &[u8], wide: usize, dot: usize) -> Vec<u8> { let mut b = Vec::with_capacity(o.len() + ways.len()); for (y, w) in ways.iter().enumerate() { b.push(*w); for x in 0..wide { b.push(o[y * wide + x].wrapping_sub(near(o, y, x, wide, dot, *w))); } } b }
#[inline(always)] fn near(o: &[u8], y: usize, x: usize, wide: usize, dot: usize, way: u8) -> u8 {
    let i = y * wide + x; let a = if x >= dot { o[i - dot] } else { 0 }; let u = if y > 0 { o[i - wide] } else { 0 };
    match way { 0 => 0, 1 => a, 2 => u, 3 => ((a as u16 + u as u16) / 2) as u8, _ => { let c = if x >= dot && y > 0 { o[i - wide - dot] } else { 0 }; let (a_, u_, c_) = (a as i32, u as i32, c as i32); let p = a_ + u_ - c_; let (pa, pb, pc) = ((p - a_).abs(), (p - u_).abs(), (p - c_).abs()); if pa <= pb && pa <= pc { a } else if pb <= pc { u } else { c } } }
}

/// The opened bytes and the steps for one spot, and how many of the file's bytes it stands for.
fn one(b: &[u8], what: &What) -> Option<(Vec<u8>, Vec<Seg>, Vec<Step>, usize)> {
    let seg = |at, len, kind, row| Seg { at, len, kind, row };
    match what {
        What::Photo => { let o = photo(b)?; let n = o.len(); Some((o, vec![seg(0, n, Kind::Packed, 0)], vec![Step::Photo(n)], b.len())) }
        What::Deflate => { let (plain, fix, len) = inflate(b)?; let i = open(plain); let (n, f) = (i.data.len(), fix.len()); let (mut d, mut s) = (i.data, i.segs); d.extend_from_slice(&fix); s.push(seg(n, f, Kind::Packed, 0)); Some((d, s, vec![Step::Deflate { inside: i.steps, plain: n, fix: f }], len)) }
        What::Png => {
            // Everything but the picture itself stays as it is, the pieces it is stored in as well.
            let (w, h, deep, sort, laced) = (be(b, 16, 4), be(b, 20, 4), b[24], b[25], b[28]); let dot = match sort { 0 | 3 => 1, 2 => 3, 4 => 2, 6 => 4, _ => return None }; if deep != 8 || laced != 0 { return None; }
            let (mut q, mut first, mut last, mut cuts, mut glue, mut z) = (8, 0, 0, vec![], vec![], vec![]);
            while q + 12 <= b.len() { let l = be(b, q, 4); if &b[q + 4..q + 8] == b"IDAT" { if first == 0 { first = q; } else if last != q { return None; } cuts.push(l); glue.extend_from_slice(&b[q + 8 + l..q + 12 + l]); z.extend_from_slice(&b[q + 8..q + 8 + l]); last = q + 12 + l; } q += 12 + l; }
            if z.len() < 48 { return None; } let (plain, fix, len) = inflate(&z[2..])?; if len + 6 != z.len() || plain.len() != h * (w * dot + 1) { return None; } let (ways, dots) = unfilter(&plain, w * dot, dot)?; glue.extend_from_slice(&z[..2]); glue.extend_from_slice(&z[z.len() - 4..]);
            let mut d = b[..first].to_vec(); let mut s = vec![seg(0, first, Kind::Other, 0)]; let mut add = |x: &[u8], k, row, d: &mut Vec<u8>| { if !x.is_empty() { s.push(seg(d.len(), x.len(), k, row)); d.extend_from_slice(x); } };
            add(&glue, Kind::Packed, 0, &mut d); add(&fix, Kind::Packed, 0, &mut d); add(&ways, Kind::Other, 0, &mut d); add(&dots, Kind::Picture(dot as u8), w * dot, &mut d); add(&b[last..], Kind::Other, 0, &mut d);
            Some((d, s, vec![Step::Raw(first), Step::Png { cuts, glue: glue.len(), rows: h, wide: w * dot, dot, fix: fix.len() }, Step::Raw(b.len() - last)], b.len()))
        }
    }
}

pub fn open(b: Vec<u8>) -> Opened {
    let at = spots(&b); let all: Vec<_> = at.par_iter().map(|(f, t, w)| std::panic::catch_unwind(|| one(&b[*f..*t], w)).ok().flatten()).collect(); let raw = |b: &[u8]| { let mut v = vec![]; crate::look(b, 0, &mut v); v };
    if all.iter().all(|x| x.is_none()) { let segs = raw(&b); return Opened { steps: vec![Step::Raw(b.len())], segs, data: b }; }
    let mut o = Opened { data: vec![], segs: vec![], steps: vec![] }; let mut done = 0; let put = |d: &[u8], s: Vec<Seg>, t: Vec<Step>, o: &mut Opened| { if !d.is_empty() { let base = o.data.len(); o.data.extend_from_slice(d); o.segs.extend(s.into_iter().filter(|s| s.len > 0).map(|s| Seg { at: s.at + base, ..s })); o.steps.extend(t); } };
    for ((f, _, _), x) in at.iter().zip(all) { let Some((d, s, t, len)) = x else { continue }; if *f > done { let r = &b[done..*f]; put(r, raw(r), vec![Step::Raw(r.len())], &mut o); } put(&d, s, t, &mut o); done = f + len; }
    if b.len() > done { let r = &b[done..]; put(r, raw(r), vec![Step::Raw(r.len())], &mut o); } o
}

/// The file as it was.
pub fn close(b: &[u8], steps: &[Step]) -> Vec<u8> {
    let mut at = 0; let each: Vec<(&[u8], &Step)> = steps.iter().map(|s| { let n = match s { Step::Raw(n) | Step::Photo(n) => *n, Step::Deflate { plain, fix, .. } => plain + fix, Step::Png { glue, rows, wide, fix, .. } => glue + fix + rows * (wide + 1) }; at += n; (&b[at - n..at], s) }).collect();
    let v: Vec<Vec<u8>> = each.par_iter().map(|(b, s)| match s {
        Step::Raw(_) => b.to_vec(), Step::Photo(_) => photo_back(b).unwrap(), Step::Deflate { inside, plain, .. } => preflate_rs::recreate_whole_deflate_stream(&close(&b[..*plain], inside), &b[*plain..]).unwrap(),
        Step::Png { cuts, glue, rows, wide, dot, fix } => { let (g, r) = b.split_at(*glue); let (f, r) = r.split_at(*fix); let (ways, dots) = r.split_at(*rows); let d = preflate_rs::recreate_whole_deflate_stream(&filter(ways, dots, *wide, *dot), f).unwrap(); let k = cuts.len() * 4; let mut z = g[k..k + 2].to_vec(); z.extend_from_slice(&d); z.extend_from_slice(&g[k + 2..k + 6]);
            let mut o = vec![]; let mut p = 0; for (i, c) in cuts.iter().enumerate() { o.extend_from_slice(&(*c as u32).to_be_bytes()); o.extend_from_slice(b"IDAT"); o.extend_from_slice(&z[p..p + c]); o.extend_from_slice(&g[i * 4..i * 4 + 4]); p += c; } o }
    }).collect(); v.concat()
}

pub fn write(o: &mut Vec<u8>, s: &[Step]) { let num = crate::num; num(o, s.len()); for s in s { match s { Step::Raw(n) => { o.push(0); num(o, *n); } Step::Deflate { inside, plain, fix } => { o.push(1); num(o, *plain); num(o, *fix); write(o, inside); } Step::Photo(n) => { o.push(2); num(o, *n); }
    Step::Png { cuts, glue, rows, wide, dot, fix } => { o.push(3); for n in [glue, rows, wide, dot, fix] { num(o, *n); } num(o, cuts.len()); for c in cuts { num(o, *c); } } } } }
pub fn read(h: &mut crate::Take) -> Vec<Step> { (0..h.num()).map(|_| match h.bytes(1)[0] { 0 => Step::Raw(h.num()), 1 => { let (plain, fix) = (h.num(), h.num()); Step::Deflate { plain, fix, inside: read(h) } } 2 => Step::Photo(h.num()), _ => { let (glue, rows, wide, dot, fix) = (h.num(), h.num(), h.num(), h.num(), h.num()); Step::Png { glue, rows, wide, dot, fix, cuts: (0..h.num()).map(|_| h.num()).collect() } } }).collect() }
