//! A trial of an archive format that knows what it packs. Not for real archives: it reads everything into memory at once.
//!     format-trial a <2 quick | 3 strong> <archive> <folder>        format-trial x <archive> <folder>
mod model; mod open; mod sound; mod x86;
use model::{Part, Tables}; use rayon::prelude::*; use std::{collections::{BTreeMap, HashMap}, fs, io::{Read, Write}, path::{Path, PathBuf}, time::Instant};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Kind { Text, Exe, Dxt(u8), Picture(u8), Rows(u8), Sound(u8, u8), Other, Packed }
impl Kind {
    pub fn stride(self) -> usize { match self { Kind::Dxt(s) | Kind::Picture(s) | Kind::Rows(s) => s as usize, Kind::Sound(a, b) => a as usize * b as usize, _ => 1 } }
    fn code(self) -> (u8, u8, u8) { match self { Kind::Text => (0, 0, 0), Kind::Exe => (1, 0, 0), Kind::Dxt(s) => (2, s, 0), Kind::Picture(s) => (3, s, 0), Kind::Rows(s) => (4, s, 0), Kind::Sound(a, b) => (5, a, b), Kind::Other => (6, 0, 0), Kind::Packed => (7, 0, 0) } }
    fn from(a: u8, b: u8, c: u8) -> Kind { match a { 0 => Kind::Text, 1 => Kind::Exe, 2 => Kind::Dxt(b), 3 => Kind::Picture(b), 4 => Kind::Rows(b), 5 => Kind::Sound(b, c), 6 => Kind::Other, _ => Kind::Packed } }
}
#[derive(Clone, Copy, Debug)]
pub struct Seg { at: usize, len: usize, kind: Kind, row: usize }

fn le(b: &[u8], at: usize, n: usize) -> usize { b.get(at..at + n).map_or(0, |s| s.iter().rev().fold(0, |a, &x| a << 8 | x as usize)) }
fn entropy(b: &[u8]) -> f64 { let mut n = [0u32; 256]; for &x in b { n[x as usize] += 1; } n.iter().filter(|&&x| x > 0).map(|&x| { let p = x as f64 / b.len() as f64; -p * p.log2() }).sum() }
fn is_text(b: &[u8]) -> bool { !b.is_empty() && !b.contains(&0) && b.iter().filter(|&&c| c >= 32 && c != 127 || matches!(c, 9 | 10 | 13)).count() * 100 >= b.len() * 99 && b.iter().filter(|&&c| c >= 128).count() * 4 < b.len() }

/// What a piece is that says nothing about itself: words, rows of numbers with a fixed length, packed already, or something else.
fn feel(b: &[u8]) -> Kind {
    if is_text(b) { return Kind::Text; }
    if b.len() < 2048 { return Kind::Other; }
    let mut same = [0usize; 97]; let d = &b[..b.len().min(1 << 16)];
    for (s, n) in same.iter_mut().enumerate().skip(1) { *n = d[s..].iter().zip(d).filter(|(a, b)| a == b).count(); }
    let best = *same.iter().max().unwrap(); let first = (1..97).find(|&s| same[s] * 100 >= best * 94).unwrap(); let mut usual = same[1..].to_vec(); usual.sort_unstable(); let usual = usual[48];
    if first > 1 && best * 8 > d.len() && best * 2 > usual * 3 { return Kind::Rows(first as u8); }
    if entropy(d) > 7.95 { Kind::Packed } else { Kind::Other }
}

fn look(b: &[u8], at: usize, out: &mut Vec<Seg>) {
    let n = b.len(); let mut put = |from: usize, to: usize, kind, row| if to > from { out.push(Seg { at: at + from, len: to - from, kind, row }) };
    if b.starts_with(b"DDS ") && n > 128 && (&b[84..88] == b"DXT1" || &b[84..88] == b"DXT5") {
        let s = if b[87] == b'1' { 8 } else { 16 }; let (mut h, mut w, mut p) = (le(b, 12, 4), le(b, 16, 4), 128); put(0, 128, Kind::Other, 0);
        while p < n && w > 0 && h > 0 { let row = w.div_ceil(4) * s; let l = (row * h.div_ceil(4)).min(n - p); put(p, p + l, Kind::Dxt(s as u8), row); p += l; w /= 2; h /= 2; } put(p, n, Kind::Other, 0); return;
    }
    if b.starts_with(b"RIFF") && n > 44 && &b[8..12] == b"WAVE" {
        let mut p = 12; let (mut sides, mut bits, mut plain) = (0, 0, false);
        while p + 8 <= n { let l = le(b, p + 4, 4); if &b[p..p + 4] == b"fmt " { plain = matches!(le(b, p + 8, 2), 1 | 0xfffe); sides = le(b, p + 10, 2); bits = le(b, p + 22, 2); }
            if &b[p..p + 4] == b"data" && plain && (1..=2).contains(&sides) && matches!(bits, 16 | 24) { let e = (p + 8 + l).min(n); put(0, p + 8, Kind::Other, 0); put(p + 8, e, Kind::Sound(sides as u8, bits as u8 / 8), 0); put(e, n, Kind::Other, 0); return; } p += 8 + l + (l & 1); }
    }
    if n > 18 && b[1] == 0 && b[2] == 2 && matches!(b[16], 24 | 32) { let (w, h, s) = (le(b, 12, 2), le(b, 14, 2), b[16] as usize / 8); let l = w * h * s; if l > 0 && 18 + b[0] as usize + l <= n && n < 18 + b[0] as usize + l + 100 { let p = 18 + b[0] as usize; put(0, p, Kind::Other, 0); put(p, p + l, Kind::Picture(s as u8), w * s); put(p + l, n, Kind::Other, 0); return; } }
    if b.starts_with(&[0xff, 0xd8, 0xff]) || b.starts_with(b"\x89PNG") { put(0, n, Kind::Packed, 0); return; }
    if b.starts_with(b"MZ") && let Some(v) = x86::sections(b) {
        // What runs, and everything else, each by what it is.
        let mut done = 0; for (from, len, va, runs) in v { if from > done { guess(&b[done..from], at + done, out); } if runs { out.push(Seg { at: at + from, len, kind: Kind::Exe, row: va }); } else { guess(&b[from..from + len], at + from, out); } done = from + len; }
        if n > done { guess(&b[done..], at + done, out); } return;
    }
    guess(b, at, out);
}
fn guess(b: &[u8], at: usize, out: &mut Vec<Seg>) {
    let n = b.len(); let mut put = |from: usize, to: usize, kind, row| if to > from { out.push(Seg { at: at + from, len: to - from, kind, row }) };
    let mut p = 0; let mut last: Option<(usize, Kind)> = None;
    while p < n { let e = if n - p < 1 << 17 { n } else { p + (1 << 16) }; let k = feel(&b[p..e]); if let Some((f, l)) = last { if l != k { put(f, p, l, 0); last = Some((p, k)); } } else { last = Some((p, k)); } p = e; }
    if let Some((f, l)) = last { put(f, n, l, 0); }
}

/// Numbers of four bytes with the largest byte first.
fn turn(b: &mut [u8]) { for w in b.chunks_exact_mut(4) { w.reverse(); } }
/// `from`: where in its stretch this piece begins, `row`: that of the stretch.
fn shape(b: &mut [u8], k: Kind, from: usize, row: usize, back: bool) { match k { Kind::Exe => x86::places(b, row + from, back), Kind::Rows(s) if s % 4 == 0 => { let skip = ((4 - from % 4) % 4).min(b.len()); turn(&mut b[skip..]) } _ => {} } }

/// What repeats anywhere in the whole archive: (where, from where, how long), in order.
fn repeats(g: &[u8], segs: &[Seg]) -> Vec<(usize, usize, usize)> {
    const GEAR: u64 = 0x9E37_79B9_7F4A_7C15;
    let cuts: Vec<Vec<(usize, u32, u64)>> = segs.par_iter().map(|s| { let b = &g[s.at..s.at + s.len]; let mut v = vec![]; if matches!(s.kind, Kind::Sound(..)) { v.push((s.at, s.len as u32, xxhash_rust::xxh3::xxh3_64(b))); return v; }
        let (mut from, mut h) = (0, 0u64); for i in 0..b.len() { h = (h << 1).wrapping_add((b[i] as u64 + 1).wrapping_mul(GEAR)); if (i - from >= 256 && h >> 54 == 0) || i - from >= 8192 || i + 1 == b.len() { v.push((s.at + from, (i + 1 - from) as u32, xxhash_rust::xxh3::xxh3_64(&b[from..=i]))); from = i + 1; } } v }).collect();
    let mut seen: HashMap<u64, usize> = HashMap::new(); let mut out: Vec<(usize, usize, usize)> = vec![];
    for (s, c) in segs.iter().zip(&cuts) { let mut done = s.at; let whole = matches!(s.kind, Kind::Sound(..)); for &(at, len, h) in c { let len = len as usize; if at + len <= done { continue; }
        if let Some(&from) = seen.get(&h) { if from + len <= at && g[from..from + len] == g[at..at + len] {
            if at < done { continue; } let (mut a, mut f, mut l) = (at, from, len); while a > done && f > 0 && g[a - 1] == g[f - 1] { a -= 1; f -= 1; l += 1; } while a + l < s.at + s.len && g[a + l] == g[f + l] { l += 1; }
            if l >= 700 && (!whole || l == s.len) { out.push((a, f, l)); done = a + l; } continue; } }
        seen.insert(h, at); } }
    out
}

/// Shapes everything that isn't a repeat, or gives it back its own shape.
fn each_piece(g: &mut [u8], segs: &[Seg], again: &[(usize, usize, usize)], back: bool) {
    let mut each = vec![]; let (mut rest, mut at, mut r) = (g, 0, 0);
    for s in segs { let (mut p, e) = (s.at, s.at + s.len); while p < e { while r < again.len() && again[r].0 + again[r].2 <= p { r += 1; } let (stop, skip) = if r < again.len() && again[r].0 < e { (again[r].0, again[r].0 + again[r].2) } else { (e, e) };
        if stop > p && matches!(s.kind, Kind::Exe | Kind::Rows(_)) { let (_, b) = rest.split_at_mut(p - at); let (a, b) = b.split_at_mut(stop - p); each.push((a, s.kind, p - s.at, s.row)); rest = b; at = stop; } p = skip.max(stop); } }
    each.into_par_iter().for_each(|(b, k, f, row)| shape(b, k, f, row, back));
}

struct Block { kind: Kind, parts: Vec<Part>, len: usize, how: u8, data: Vec<u8> }

fn column(b: &[u8], s: usize, less: usize, back: bool) -> Vec<u8> {
    // All first bytes of the rows, then all second ones and so on, each less the one `less` back (0: as it is).
    let n = b.len(); let mut o = vec![0; n];
    if !back { let mut k = 0; for c in 0..s { for i in (c..n).step_by(s) { o[k] = b[i].wrapping_sub(if less > 0 && i >= less { b[i - less] } else { 0 }); k += 1; } } }
    else { let mut at = vec![0; s]; let mut k = 0; for (c, a) in at.iter_mut().enumerate() { *a = k; k += (n + s - 1 - c) / s; } for i in 0..n { let c = i % s; o[i] = b[at[c] + i / s].wrapping_add(if less > 0 && i >= less { o[i - less] } else { 0 }); } }
    o
}
/// Each dot less what its three neighbours say it is, and red and blue less green.
fn dots(b: &[u8], parts: &[Part], s: usize, back: bool) -> Vec<u8> {
    let mut o = b.to_vec(); let mut from = 0;
    for p in parts { let (n, row, col) = (p.0 as usize, p.1 as usize, p.2 as usize); let e = from + n;
        let near = |x: &[u8], i: usize| { let k = i - from; let a = if k >= s { x[i - s] as i32 } else { 0 }; if row == 0 || k < row { return a as u8; } let u = x[i - row] as i32; let c = if k >= row + s { x[i - row - s] as i32 } else { u }; if c >= a.max(u) { a.min(u) as u8 } else if c <= a.min(u) { a.max(u) as u8 } else { (a + u - c) as u8 } };
        let first = from + (s - col % s) % s; let green = |x: &mut [u8], back: bool| if s >= 3 && first < e { for d in x[first..e].chunks_exact_mut(s) { let g = d[1]; for i in [0, 2] { d[i] = if back { d[i].wrapping_add(g) } else { d[i].wrapping_sub(g) }; } } };
        if !back { for i in from..e { o[i] = b[i].wrapping_sub(near(b, i)); } green(&mut o, false); } else { green(&mut o, true); for i in from..e { o[i] = o[i].wrapping_add(near(&o, i)); } } from = e; }
    o
}
fn lzma(b: &[u8], lc: u32, pb: u32) -> Vec<u8> { let mut o = lzma_rust2::LzmaOptions::with_preset(6); o.dict_size = (b.len() as u32).max(4096); o.lc = lc; o.pb = pb; o.nice_len = 128; let mut w = lzma_rust2::LzmaWriter::new_use_header(Vec::new(), &o, Some(b.len() as u64)).unwrap(); w.write_all(b).unwrap(); w.finish().unwrap() }
fn unlzma(b: &[u8], n: usize) -> Vec<u8> { let mut o = Vec::with_capacity(n); lzma_rust2::LzmaReader::new_mem_limit(b, u32::MAX, None).unwrap().read_to_end(&mut o).unwrap(); o }
fn ppmd(b: &[u8]) -> Vec<u8> { let mut w = ppmd_rust::Ppmd7Encoder::new(Vec::new(), 8, 192 << 20).unwrap(); w.write_all(b).unwrap(); w.finish(false).unwrap() }
fn unppmd(b: &[u8], n: usize) -> Vec<u8> { let mut o = vec![0; n]; ppmd_rust::Ppmd7Decoder::new(b, 8, 192 << 20).unwrap().read_exact(&mut o).unwrap(); o }
fn zs(b: &[u8], l: i32) -> Vec<u8> { zstd::bulk::compress(b, l).unwrap() }

fn parts_of(p: &[Part], n: usize) -> Vec<Part> { let mut left = n as u32; p.iter().map_while(|p| { let l = p.0.min(left); left -= l; (l > 0).then_some((l, p.1, p.2)) }).collect() }
fn pack(t: &Tables, k: Kind, parts: &[Part], b: &[u8], strong: bool) -> (u8, Vec<u8>) {
    let mut all: Vec<(u8, Vec<u8>)> = vec![(0, b.to_vec())];
    match k {
        Kind::Packed => all.push((1, zs(b, 3))),
        Kind::Sound(a, w) => all.push((2, sound::run(Some(b), None, b.len(), a as usize, w as usize))),
        _ if strong => all.push((3, model::pack(t, k, parts, b))),
        Kind::Text => all.push((4, ppmd(b))),
        Kind::Exe => all.push((5, lzma(b, 3, 0))),
        Kind::Dxt(_) | Kind::Rows(_) | Kind::Picture(_) => {
            // Which way of laying out the columns is best shows on a sample.
            let s = k.stride(); let row = parts[0].1 as usize; let some = &b[..b.len().min(1 << 18)]; let ways = [(5, 0, 0), (6, s, 0), (7, s, s), (8, s, row), (9, s, 0)]; let try_ = |b: &[u8], w: (u8, usize, usize)| if w.0 == 9 { column(&dots(b, parts_of(parts, b.len()).as_slice(), s, false), s, 0, false) } else if w.1 == 0 { b.to_vec() } else { column(b, w.1, w.2, false) };
            let best = *ways.iter().filter(|w| (w.0 != 8 || row > 0) && (w.0 != 9 || matches!(k, Kind::Picture(_)))).min_by_key(|w| zs(&try_(some, **w), 6).len()).unwrap(); let d = try_(b, best); let (x, y) = rayon::join(|| lzma(&d, 3, 0), || ppmd(&d)); all.push((best.0, x)); all.push((best.0 + 10, y)); }
        _ => { let (x, y) = rayon::join(|| lzma(b, 3, 2), || ppmd(b)); all.push((5, x)); all.push((4, y)); }
    }
    all.into_iter().min_by_key(|x| x.1.len()).unwrap()
}
fn unpack(t: &Tables, b: &Block) -> Vec<u8> {
    let (d, n, s) = (&b.data[..], b.len, b.kind.stride()); let row = b.parts[0].1 as usize;
    match b.how { 0 => d.to_vec(), 1 => zstd::bulk::decompress(d, n).unwrap(), 2 => { let Kind::Sound(a, w) = b.kind else { panic!() }; sound::run(None, Some(d), n, a as usize, w as usize) }
        3 => model::unpack(t, b.kind, &b.parts, d, n), 4 => unppmd(d, n), 5 => unlzma(d, n), h => { let raw = if h >= 15 { unppmd(d, n) } else { unlzma(d, n) }; match h % 10 { 6 => column(&raw, s, 0, true), 7 => column(&raw, s, s, true), 8 => column(&raw, s, row, true), 9 => dots(&column(&raw, s, 0, true), &b.parts, s, true), _ => raw } } }
}

fn num(o: &mut Vec<u8>, mut v: usize) { while v > 127 { o.push(v as u8 | 128); v >>= 7; } o.push(v as u8); }
pub struct Take<'a>(&'a [u8]);
impl<'a> Take<'a> { fn num(&mut self) -> usize { let (mut v, mut s) = (0, 0); loop { let b = self.0[0]; self.0 = &self.0[1..]; v |= (b as usize & 127) << s; s += 7; if b < 128 { return v; } } } fn bytes(&mut self, n: usize) -> &'a [u8] { let (a, b) = self.0.split_at(n); self.0 = b; a } }

fn walk(d: &Path, out: &mut Vec<PathBuf>) { for e in fs::read_dir(d).unwrap() { let p = e.unwrap().path(); if p.is_dir() { walk(&p, out) } else { out.push(p) } } }

fn create(strong: bool, to: &str, from: &Path) {
    let clock = Instant::now(); let mut files = vec![]; walk(from, &mut files); files.sort_by_cached_key(|p| (p.extension().map(|e| e.to_ascii_lowercase()), p.clone()));
    let read: Vec<open::Opened> = files.par_iter().map(|p| open::open(fs::read(p).unwrap())).collect(); let mut starts = vec![0]; for r in &read { starts.push(starts.last().unwrap() + r.data.len()); } let mut g = Vec::with_capacity(*starts.last().unwrap()); for r in &read { g.extend_from_slice(&r.data); }
    let segs: Vec<Seg> = read.iter().enumerate().flat_map(|(i, r)| { let base = starts[i]; r.segs.iter().map(move |s| Seg { at: s.at + base, ..*s }) }).collect(); let steps: Vec<Vec<open::Step>> = read.into_iter().map(|r| r.steps).collect();
    let t1 = clock.elapsed(); let again = repeats(&g, &segs); let t2 = clock.elapsed();
    // What is left, by kind, cut into blocks that are packed side by side.
    let mut kinds: BTreeMap<Kind, Vec<(usize, usize, Part)>> = BTreeMap::new(); let mut r = 0;
    for s in &segs { let (mut p, e) = (s.at, s.at + s.len); while p < e { while r < again.len() && again[r].0 + again[r].2 <= p { r += 1; } let (stop, skip) = if r < again.len() && again[r].0 < e { (again[r].0, again[r].0 + again[r].2) } else { (e, e) };
        if stop > p { kinds.entry(s.kind).or_default().push((p, stop - p, ((stop - p) as u32, s.row as u32, ((p - s.at) % s.kind.stride()) as u32))); } p = skip.max(stop); } }
    // Only what is left gets its shape: a copy is found by its bytes, wherever it has moved to.
    each_piece(&mut g, &segs, &again, false); let mut jobs: Vec<(Kind, Vec<Part>, Vec<u8>)> = vec![];
    for (k, list) in &kinds { let whole: usize = list.iter().map(|x| x.1).sum(); let most = (whole / rayon::current_num_threads()).clamp(if strong { 4 << 20 } else { 8 << 20 }, 16 << 20).max(std::env::var("BLOCK").map_or(0, |b| b.parse::<usize>().unwrap() << 20)); let (mut parts, mut data): (Vec<Part>, Vec<u8>) = (vec![], vec![]);
        for &(at, len, p) in list { let mut done = 0; while done < len { let n = if matches!(k, Kind::Sound(..)) { len } else { (len - done).min(most - data.len()) }; let col = (p.2 as usize + done) % k.stride(); parts.push((n as u32, p.1, col as u32)); data.extend_from_slice(&g[at + done..at + done + n]); done += n; if data.len() >= most || matches!(k, Kind::Sound(..)) { jobs.push((*k, std::mem::take(&mut parts), std::mem::take(&mut data))); } } }
        if !data.is_empty() { jobs.push((*k, parts, data)); } }
    let t = Tables::new(); let blocks: Vec<Block> = jobs.par_iter().with_max_len(1).map(|(k, p, d)| { let (how, data) = pack(&t, *k, p, d, strong); Block { kind: *k, parts: p.clone(), len: d.len(), how, data } }).collect();
    let mut h = vec![]; num(&mut h, files.len()); for (i, f) in files.iter().enumerate() { let n = f.strip_prefix(from).unwrap().to_str().unwrap().as_bytes(); num(&mut h, n.len()); h.extend_from_slice(n); num(&mut h, starts[i + 1] - starts[i]); open::write(&mut h, &steps[i]); }
    num(&mut h, segs.len()); for s in &segs { let c = s.kind.code(); h.extend_from_slice(&[c.0, c.1, c.2]); num(&mut h, s.len); num(&mut h, s.row); }
    num(&mut h, again.len()); let mut last = 0; for a in &again { num(&mut h, a.0 - last); num(&mut h, a.0 - a.1); num(&mut h, a.2); last = a.0; }
    num(&mut h, blocks.len()); for b in &blocks { let c = b.kind.code(); h.extend_from_slice(&[c.0, c.1, c.2, b.how]); num(&mut h, b.len); num(&mut h, b.data.len()); num(&mut h, b.parts.len()); for p in &b.parts { num(&mut h, p.0 as usize); num(&mut h, p.1 as usize); num(&mut h, p.2 as usize); } }
    let head = zs(&h, 19); let mut o = fs::File::create(to).unwrap(); o.write_all(&(h.len() as u64).to_le_bytes()).unwrap(); o.write_all(&(head.len() as u64).to_le_bytes()).unwrap(); o.write_all(&head).unwrap(); for b in &blocks { o.write_all(&b.data).unwrap(); }
    let mut sums: BTreeMap<String, (usize, usize)> = BTreeMap::new(); for b in &blocks { let e = sums.entry(format!("{:?}", b.kind)).or_default(); e.0 += b.len; e.1 += b.data.len(); }
    eprintln!("read and looked {:.2}, repeats {:.2} ({} MB again), packed {:.2} s, list {} KB, {:?}", t1.as_secs_f32(), t2.as_secs_f32(), again.iter().map(|a| a.2).sum::<usize>() / 1_000_000, clock.elapsed().as_secs_f32(), head.len() / 1000, sums);
}

fn extract(from: &str, to: &Path) {
    let all = fs::read(from).unwrap(); let (n, m) = (le(&all, 0, 8), le(&all, 8, 8)); let h = zstd::bulk::decompress(&all[16..16 + m], n).unwrap(); let mut h = Take(&h); let mut at = 16 + m;
    let files: Vec<(PathBuf, usize, Vec<open::Step>)> = (0..h.num()).map(|_| { let n = h.num(); let p = to.join(std::str::from_utf8(h.bytes(n)).unwrap()); (p, h.num(), open::read(&mut h)) }).collect(); let mut pos = 0;
    let segs: Vec<Seg> = (0..h.num()).map(|_| { let c = h.bytes(3); let len = h.num(); let row = h.num(); pos += len; Seg { at: pos - len, len, kind: Kind::from(c[0], c[1], c[2]), row } }).collect(); let mut last = 0;
    let again: Vec<(usize, usize, usize)> = (0..h.num()).map(|_| { last += h.num(); let f = last - h.num(); (last, f, h.num()) }).collect();
    let blocks: Vec<Block> = (0..h.num()).map(|_| { let c = h.bytes(4); let len = h.num(); let d = h.num(); let parts = (0..h.num()).map(|_| (h.num() as u32, h.num() as u32, h.num() as u32)).collect(); at += d; Block { kind: Kind::from(c[0], c[1], c[2]), how: c[3], len, parts, data: all[at - d..at].to_vec() } }).collect();
    let t = Tables::new(); let raw: Vec<Vec<u8>> = blocks.par_iter().with_max_len(1).map(|b| unpack(&t, b)).collect(); let mut kinds: HashMap<Kind, (Vec<&[u8]>, usize, usize)> = HashMap::new(); for (b, r) in blocks.iter().zip(&raw) { kinds.entry(b.kind).or_insert((vec![], 0, 0)).0.push(r); }
    let mut g = vec![0u8; pos]; let mut r = 0;
    for s in &segs { let (mut p, e) = (s.at, s.at + s.len); while p < e { while r < again.len() && again[r].0 + again[r].2 <= p { r += 1; } let (stop, skip) = if r < again.len() && again[r].0 < e { (again[r].0, again[r].0 + again[r].2) } else { (e, e) };
        while p < stop { let q = kinds.get_mut(&s.kind).unwrap(); if q.2 == q.0[q.1].len() { q.1 += 1; q.2 = 0; } let n = (stop - p).min(q.0[q.1].len() - q.2); g[p..p + n].copy_from_slice(&q.0[q.1][q.2..q.2 + n]); q.2 += n; p += n; } p = skip.max(stop); } }
    each_piece(&mut g, &segs, &again, true);
    // Where a repeat runs into itself, its beginning has to be there before its end can be copied.
    for &(a, f, l) in &again { if f + l <= a { g.copy_within(f..f + l, a); } else { for i in 0..l { g[a + i] = g[f + i]; } } }
    let mut p = 0; let jobs: Vec<(&PathBuf, &[u8], &[open::Step])> = files.iter().map(|(f, n, s)| { p += n; (f, &g[p - n..p], &s[..]) }).collect(); jobs.par_iter().for_each(|(f, d, s)| { fs::create_dir_all(f.parent().unwrap()).unwrap(); if let [open::Step::Raw(_)] = s { fs::write(f, d).unwrap() } else { fs::write(f, open::close(d, s)).unwrap() } });
}

fn main() { let a: Vec<String> = std::env::args().collect(); match a[1].as_str() { "a" => create(a[2] == "3", &a[3], Path::new(&a[4])), _ => extract(&a[2], Path::new(&a[3])) } }
