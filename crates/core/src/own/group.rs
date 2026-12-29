// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! A group: some hundred megabytes of files, packed on their own. What repeats in it is only packed once, and the rest
//! is sorted by kind and cut into blocks, which all cores work on side by side.

use super::blocks::{self, Way, ways};
use super::look::{Kind, Seg};
use super::model::Part;
use super::open::{self, Step};
use super::team::Team;
use super::x86::places;
use super::{Take, num};
use crate::pipeline::threads;
use crate::{Error, Result};
use shoko_words::tr;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

/// A new group begins when the files in it, opened, reach this. More finds more repeats and takes more memory.
pub(crate) const FULL: usize = 256 << 20;
/// Shorter repeats are left to the packers.
const SHORTEST: usize = 700;

/// `len` bytes that were there before, at `from`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Repeat {
    at: usize,
    from: usize,
    len: usize,
}

/// A piece of the group that is either a repeat or not.
#[derive(Clone, Copy, Debug)]
struct Atom {
    at: usize,
    len: usize,
    /// Its place in `segs`.
    seg: usize,
    from: Option<usize>,
}

/// What one of them takes until everything is unpacked.
const ATOM: usize = size_of::<Atom>() + size_of::<Slice>() + 16;

impl Atom {
    fn end(&self) -> usize {
        self.at + self.len
    }
}

/// Where a part of a block goes in the group.
#[derive(Clone, Copy)]
struct Slice {
    at: usize,
    part: Part,
}

#[derive(Clone, Debug)]
struct Block {
    kind: Kind,
    how: u8,
    len: usize,
    packed: usize,
}

fn damaged() -> Error {
    Error::corrupt(tr("the decoder failed on malformed data"))
}

/// Cuts the segments where repeats begin and end. Fails if those are not in order or cross a border.
fn atoms(segs: &[Seg], repeats: &[Repeat]) -> Result<Vec<Atom>> {
    let mut all = Vec::with_capacity(segs.len() + repeats.len() * 2);
    let mut rest = repeats.iter().peekable();
    for (seg, s) in segs.iter().enumerate() {
        let (mut at, end) = (s.at, s.at + s.len);
        while let Some(r) = rest.next_if(|r| r.at < end) {
            if r.at < at || r.at + r.len > end || r.from >= r.at {
                return Err(damaged());
            }
            if r.at > at {
                all.push(Atom { at, len: r.at - at, seg, from: None });
            }
            all.push(Atom { at: r.at, len: r.len, seg, from: Some(r.from) });
            at = r.at + r.len;
        }
        if at < end {
            all.push(Atom { at, len: end - at, seg, from: None });
        }
    }
    if rest.next().is_some() { Err(damaged()) } else { Ok(all) }
}

/// The atoms that `ranges` are made of, also by way of repeats.
fn needed(atoms: &[Atom], ranges: &[Range<usize>]) -> Vec<bool> {
    let find = |at: usize| atoms.partition_point(|a| a.end() <= at);
    // How many stretches begin at each atom, and how many end.
    let (mut begin, mut end) = (vec![0u32; atoms.len()], vec![0u32; atoms.len()]);
    for r in ranges.iter().filter(|r| !r.is_empty()) {
        begin[find(r.start)] += 1;
        end[find(r.end - 1)] += 1;
    }
    let mut need = vec![false; atoms.len()];
    let mut open = 0u32;
    // Backwards, because a repeat is always of something before it.
    for i in (0..atoms.len()).rev() {
        open += end[i];
        need[i] = open > 0;
        if let (true, Some(from)) = (need[i], atoms[i].from) {
            let last = find(from + atoms[i].len - 1).min(i - 1);
            let first = find(from).min(last);
            begin[first] += 1;
            end[last] += 1;
        }
        open -= begin[i];
    }
    need
}

/// Which parts of the group each block holds. Blocks of one kind follow each other.
fn slices(atoms: &[Atom], segs: &[Seg], blocks: &[Block]) -> Result<Vec<Vec<Slice>>> {
    let mut all: Vec<Vec<Slice>> = blocks.iter().map(|_| Vec::new()).collect();
    let mut queues: HashMap<Kind, Vec<(usize, usize)>> = HashMap::new();
    for (i, b) in blocks.iter().enumerate().rev() {
        queues.entry(b.kind).or_default().push((i, b.len));
    }
    for a in atoms.iter().filter(|a| a.from.is_none()) {
        let seg = &segs[a.seg];
        let queue = queues.get_mut(&seg.kind).ok_or_else(damaged)?;
        let mut at = a.at;
        while at < a.end() {
            let (block, left) = queue.last_mut().ok_or_else(damaged)?;
            let len = (a.end() - at).min(*left);
            let part = Part { len, row: seg.row, col: (at - seg.at) % seg.kind.stride() };
            all[*block].push(Slice { at, part });
            (at, *left) = (at + len, *left - len);
            if *left == 0 {
                queue.pop();
            }
        }
    }
    if queues.values().all(Vec::is_empty) { Ok(all) } else { Err(damaged()) }
}

/// How to cut what isn't a repeat into blocks. Bigger ones pack better, more of them pack faster.
fn cut(atoms: &[Atom], segs: &[Seg], strong: bool) -> Vec<Block> {
    let mut kinds: BTreeMap<Kind, Vec<usize>> = BTreeMap::new();
    for a in atoms.iter().filter(|a| a.from.is_none()) {
        let lens = kinds.entry(segs[a.seg].kind).or_default();
        match lens.last_mut() {
            // Each piece of sound is a song of its own.
            Some(last) if !matches!(segs[a.seg].kind, Kind::Sound(..)) => *last += a.len,
            _ => lens.push(a.len),
        }
    }
    let mut all = Vec::new();
    for (kind, lens) in kinds {
        for mut left in lens {
            let most = match kind {
                // A whole number of samples of any size.
                Kind::Sound(..) => 12 << 20,
                _ => (left / threads()).clamp(if strong { 4 << 20 } else { 8 << 20 }, 16 << 20),
            };
            while left > 0 {
                let len = if left < most + most / 4 { left } else { most };
                all.push(Block { kind, how: 0, len, packed: 0 });
                left -= len;
            }
        }
    }
    all
}

/// What repeats anywhere in the group, in order.
fn find_repeats(g: &[u8], segs: &[Seg], team: &Team) -> Result<Vec<Repeat>> {
    const GEAR: u64 = 0x9E37_79B9_7F4A_7C15;
    let hash = |b: &[u8]| {
        // Whatever has the same is compared byte by byte, so this only has to be quick.
        let (words, rest) = b.as_chunks::<8>();
        let step = |h: u64, w: u64| (h ^ w).wrapping_mul(GEAR).rotate_left(29);
        let h = words.iter().fold(b.len() as u64, |h, w| step(h, u64::from_le_bytes(*w)));
        rest.iter().fold(h, |h, &w| step(h, w.into()))
    };
    // Cuts where the last few bytes say so. Then the same data is cut in the same places, wherever it is.
    let cuts = team.each(
        segs.iter().collect(),
        |s| s.len as u64 / 32,
        |s| {
            let b = &g[s.at..s.at + s.len];
            if matches!(s.kind, Kind::Sound(..)) {
                return Ok(vec![(s.at, s.len, hash(b))]);
            }
            let mut all = Vec::new();
            let (mut from, mut h) = (0, 0u64);
            for (i, &x) in b.iter().enumerate() {
                h = (h << 1).wrapping_add((u64::from(x) + 1).wrapping_mul(GEAR));
                let len = i + 1 - from;
                if (len > 256 && h >> 54 == 0) || len > 8192 || i + 1 == b.len() {
                    all.push((s.at + from, len, hash(&b[from..=i])));
                    from = i + 1;
                }
            }
            Ok(all)
        },
    )?;
    let mut seen: HashMap<u64, usize> = HashMap::new();
    let mut all: Vec<Repeat> = Vec::new();
    for (s, cuts) in segs.iter().zip(cuts) {
        let (mut done, end) = (s.at, s.at + s.len);
        let whole = matches!(s.kind, Kind::Sound(..));
        for (at, len, h) in cuts.into_iter().filter(|c| c.0 + c.1 > s.at) {
            if at + len <= done {
                continue;
            }
            let from = match seen.get(&h) {
                Some(&from) if from + len <= at && g[from..from + len] == g[at..at + len] => from,
                _ => {
                    seen.insert(h, at);
                    continue;
                }
            };
            if at < done {
                continue;
            }
            // As far as it goes in both directions.
            let back = (0..(at - done).min(from)).take_while(|i| g[at - 1 - i] == g[from - 1 - i]).count();
            let on = (0..end - at - len).take_while(|i| g[at + len + i] == g[from + len + i]).count();
            let r = Repeat { at: at - back, from: from - back, len: back + len + on };
            if r.len >= SHORTEST && (!whole || r.len == s.len) {
                done = r.at + r.len;
                all.push(r);
            }
        }
    }
    Ok(all)
}

/// Gives everything that isn't a repeat the shape it packs best in, or takes it back.
fn shape(g: &mut [u8], atoms: &[Atom], segs: &[Seg], back: bool, team: &Team) -> Result<()> {
    let mut jobs = Vec::new();
    let (mut rest, mut at) = (g, 0);
    for a in atoms.iter().filter(|a| a.from.is_none()) {
        let seg = &segs[a.seg];
        let turned = matches!(seg.kind, Kind::Rows(s) if s % 4 == 0);
        if seg.kind == Kind::Exe || turned {
            let (piece, more) = rest.split_at_mut(a.at - at).1.split_at_mut(a.len);
            jobs.push((piece, a.at - seg.at, seg));
            (rest, at) = (more, a.end());
        }
    }
    let one = |(b, from, seg): (&mut [u8], usize, &Seg)| {
        if seg.kind == Kind::Exe {
            places(b, seg.row + from, back);
        } else {
            // Numbers of four bytes with the largest byte first.
            let skip = ((4 - from % 4) % 4).min(b.len());
            b[skip..].as_chunks_mut::<4>().0.iter_mut().for_each(|w| w.reverse());
        }
        Ok(())
    };
    team.each(jobs, |_| 0, one).map(drop)
}

/// A file, or a piece of a big one, opened.
pub(crate) struct Content {
    pub opened: usize,
    pub steps: Vec<Step>,
}

/// What goes into a group, one after the other.
#[derive(Default)]
pub(crate) struct Group {
    pub data: Vec<u8>,
    pub segs: Vec<Seg>,
    pub contents: Vec<Content>,
}

/// The head says what is where, the blocks follow it.
pub(crate) struct Packed {
    pub head: Vec<u8>,
    pub blocks: Vec<Vec<u8>>,
}

impl Group {
    pub fn add(&mut self, opened: open::Opened) {
        let base = self.data.len();
        self.contents.push(Content { opened: opened.data.len(), steps: opened.steps });
        self.segs.extend(opened.segs.into_iter().map(|s| Seg { at: s.at + base, ..s }));
        self.data.extend_from_slice(&opened.data);
    }

    /// `done` hears how many bytes are through, out of all in the group.
    pub fn pack(mut self, strong: bool, team: &Team, done: impl Fn(usize) + Sync) -> Result<Packed> {
        let repeats = find_repeats(&self.data, &self.segs, team)?;
        let atoms = atoms(&self.segs, &repeats)?;
        self.only_real_programs(&atoms, team)?;
        let (g, segs) = (&mut self.data, &self.segs);
        shape(g, &atoms, segs, false, team)?;
        let mut blocks = cut(&atoms, segs, strong);
        let slices = slices(&atoms, segs, &blocks)?;
        let g = &*g;
        let raw = |i: usize| {
            let mut b = Vec::with_capacity(blocks[i].len);
            slices[i].iter().for_each(|s: &Slice| b.extend_from_slice(&g[s.at..s.at + s.part.len]));
            let parts: Vec<Part> = slices[i].iter().map(|s| s.part).collect();
            (b, parts)
        };
        let tick = || team.control.check();
        let tries: Vec<(usize, Way)> =
            blocks.iter().enumerate().flat_map(|(i, b)| ways(b.kind, strong).iter().map(move |&w| (i, w))).collect();
        let packed = team.each(
            tries,
            |&(i, way)| way.need(blocks[i].len),
            |(i, way)| {
                let (b, parts) = raw(i);
                let kind = blocks[i].kind;
                let (how, data) = way.pack(kind, &parts, &b, &tick)?;
                // Nothing counts as packed before it has been unpacked again.
                let back = || blocks::unpack(how, kind, &parts, &data, b.len(), &tick).is_ok_and(|back| back == b);
                let good = data.len() < b.len() && crate::guard(back) == Some(true);
                tick()?;
                done(b.len() / ways(kind, strong).len());
                Ok(good.then_some((i, how, data)))
            },
        )?;
        let mut best: Vec<Option<(u8, Vec<u8>)>> = blocks.iter().map(|_| None).collect();
        for (i, how, data) in packed.into_iter().flatten() {
            if best[i].as_ref().is_none_or(|b| data.len() < b.1.len()) {
                best[i] = Some((how, data));
            }
        }
        let checked: Vec<(u8, Vec<u8>)> =
            best.into_iter().enumerate().map(|(i, b)| b.unwrap_or_else(|| (0, raw(i).0))).collect();
        for (b, (how, data)) in blocks.iter_mut().zip(&checked) {
            (b.how, b.packed) = (*how, data.len());
        }
        let head = self.head(&repeats, &blocks);
        Head::read(&head, self.contents.len())?;
        Ok(Packed { head, blocks: checked.into_iter().map(|c| c.1).collect() })
    }

    /// What wouldn't come back as it was isn't treated as a program.
    fn only_real_programs(&mut self, atoms: &[Atom], team: &Team) -> Result<()> {
        let (g, segs) = (&self.data, &self.segs);
        let bad = team.each(
            atoms.iter().filter(|a| a.from.is_none() && segs[a.seg].kind == Kind::Exe).collect(),
            |a| a.len as u64,
            |a| {
                let (was, seg) = (&g[a.at..a.end()], &segs[a.seg]);
                let mut b = was.to_vec();
                places(&mut b, seg.row + a.at - seg.at, false);
                places(&mut b, seg.row + a.at - seg.at, true);
                Ok((b != was).then_some(a.seg))
            },
        )?;
        bad.into_iter().flatten().for_each(|i| self.segs[i].kind = Kind::Other);
        Ok(())
    }

    fn head(&self, repeats: &[Repeat], blocks: &[Block]) -> Vec<u8> {
        let mut o = Vec::new();
        num(&mut o, self.contents.len());
        for c in &self.contents {
            num(&mut o, c.opened);
            num(&mut o, c.steps.len());
            c.steps.iter().for_each(|s| s.write(&mut o));
        }
        num(&mut o, self.segs.len());
        for s in &self.segs {
            o.extend(s.kind.code());
            num(&mut o, s.len);
            num(&mut o, s.row);
        }
        num(&mut o, repeats.len());
        let mut last = 0;
        for r in repeats {
            [r.at - last, r.at - r.from, r.len].into_iter().for_each(|n| num(&mut o, n));
            last = r.at + r.len;
        }
        num(&mut o, blocks.len());
        for b in blocks {
            o.extend(b.kind.code());
            o.push(b.how);
            num(&mut o, b.len);
            num(&mut o, b.packed);
        }
        o
    }
}

/// The head of a packed group.
pub(crate) struct Head {
    contents: Vec<Content>,
    segs: Vec<Seg>,
    atoms: Vec<Atom>,
    blocks: Vec<Block>,
    size: usize,
}

/// A piece of a file: either there as it is, or closed again.
pub(crate) enum Piece {
    Raw(Range<usize>),
    Made(Vec<u8>),
}

/// The files of a group, by their place in it. `None` for the ones that are damaged.
pub(crate) struct Unpacked {
    data: Vec<u8>,
    pub files: Vec<(usize, Option<Vec<Piece>>)>,
}

impl Unpacked {
    pub fn bytes<'a>(&'a self, piece: &'a Piece) -> &'a [u8] {
        match piece {
            Piece::Raw(r) => &self.data[r.clone()],
            Piece::Made(b) => b,
        }
    }
}

impl Head {
    /// `count`: how many contents it should have.
    pub fn read(head: &[u8], count: usize) -> Result<Head> {
        let mut from = Take::new(head);
        let mut size = 0;
        if from.count(size_of::<Content>() + ATOM)? != count {
            return Err(damaged());
        }
        let mut contents = Vec::with_capacity(count);
        for _ in 0..count {
            let opened = from.most(open::MOST)?;
            contents.push(Content { opened, steps: Step::read_top(&mut from, opened)? });
            size += opened;
            if size > open::MOST {
                return Err(damaged());
            }
        }
        let (mut segs, mut at) = (Vec::new(), 0);
        for _ in 0..from.count(size_of::<Seg>() + ATOM)? {
            let kind = Kind::from_code([from.byte()?, from.byte()?, from.byte()?]).ok_or_else(damaged)?;
            let (len, row) = (from.most(size - at)?, from.most(1 << 33)?);
            segs.push(Seg { at, len, kind, row });
            at += len;
        }
        if at != size {
            return Err(damaged());
        }
        let (mut repeats, mut last) = (Vec::new(), 0);
        for _ in 0..from.count(size_of::<Repeat>() + 2 * ATOM)? {
            let at = last + from.most(size - last)?;
            let (back, len) = (from.most(at)?, from.most(size - at)?);
            if len == 0 || back == 0 {
                return Err(damaged());
            }
            repeats.push(Repeat { at, from: at - back, len });
            last = at + len;
        }
        let mut blocks = Vec::new();
        for _ in 0..from.count(size_of::<Block>() + ATOM)? {
            let kind = Kind::from_code([from.byte()?, from.byte()?, from.byte()?]).ok_or_else(damaged)?;
            let (how, len) = (from.byte()?, from.most(blocks::MOST)?);
            let packed = from.most(len)?;
            if len == 0 {
                return Err(damaged());
            }
            blocks.push(Block { kind, how, len, packed });
        }
        if !from.0.is_empty() {
            return Err(damaged());
        }
        Ok(Head { atoms: atoms(&segs, &repeats)?, contents, segs, blocks, size })
    }

    /// How long each content is in the end.
    pub fn closed(&self) -> impl Iterator<Item = usize> {
        self.contents.iter().map(|c| c.steps.iter().map(Step::closed).sum())
    }

    /// `want`: which files. `load` gets a block's packed bytes from their place after the head, where each block
    /// takes `extra` more bytes than its own.
    pub fn unpack(
        &self,
        want: &[bool],
        extra: u64,
        load: impl Fn(u64, usize) -> Result<Vec<u8>> + Sync,
        team: &Team,
        done: impl Fn(f64) + Sync,
    ) -> Result<Unpacked> {
        let mut at = 0;
        let places: Vec<Range<usize>> = self
            .contents
            .iter()
            .map(|c| {
                at += c.opened;
                at - c.opened..at
            })
            .collect();
        let wanted = |i: &usize| want.get(*i) == Some(&true);
        let ranges: Vec<Range<usize>> = (0..places.len()).filter(wanted).map(|i| places[i].clone()).collect();
        let need = needed(&self.atoms, &ranges);
        let slices = slices(&self.atoms, &self.segs, &self.blocks)?;

        // Only blocks with something in them that is wanted.
        let mut jobs = Vec::new();
        let mut from = 0;
        let place = |at: usize| self.atoms.partition_point(|a| a.end() <= at);
        for (b, slices) in self.blocks.iter().zip(slices) {
            if slices.iter().any(|s| need[place(s.at)]) {
                jobs.push((b, slices, from));
            }
            from += b.packed as u64 + extra;
        }
        let whole = jobs.iter().map(|j| j.0.len).sum::<usize>().max(1) as f64;
        let tick = || team.control.check();
        let raw = team.each(
            jobs,
            |(b, ..)| blocks::need(b.how, b.len),
            |(b, slices, from)| {
                let parts: Vec<Part> = slices.iter().map(|s| s.part).collect();
                // One damaged block only takes its own files with it: their checksums will tell.
                let raw = crate::guard(|| blocks::unpack(b.how, b.kind, &parts, &load(from, b.packed)?, b.len, &tick));
                tick()?;
                done(b.len as f64 / whole);
                Ok((slices, raw.and_then(Result::ok)))
            },
        )?;
        let mut g = vec![0; self.size];
        for (slices, raw) in raw {
            let mut raw = raw.as_deref();
            for s in slices {
                let Some((now, rest)) = raw.and_then(|r| r.split_at_checked(s.part.len)) else { break };
                g[s.at..s.at + s.part.len].copy_from_slice(now);
                raw = Some(rest);
            }
        }
        let mine: Vec<Atom> = self.atoms.iter().zip(&need).filter(|(_, n)| **n).map(|(a, _)| *a).collect();
        shape(&mut g, &mine, &self.segs, true, team)?;
        for a in &mine {
            match a.from {
                Some(from) if from + a.len <= a.at => g.copy_within(from..from + a.len, a.at),
                // It runs into itself, so its beginning has to be there before its end can be copied.
                Some(from) => (0..a.len).for_each(|i| g[a.at + i] = g[from + i]),
                None => {}
            }
        }

        let mut jobs = Vec::new();
        for i in (0..places.len()).filter(wanted) {
            let mut at = places[i].start;
            for step in &self.contents[i].steps {
                jobs.push((i, step, at..at + step.opened()));
                at += step.opened();
            }
        }
        let data = &g;
        let pieces = team.each(
            jobs,
            |(_, step, _)| step.need(),
            |(i, step, range)| {
                let piece = match step {
                    Step::Raw(_) => Some(Piece::Raw(range)),
                    _ => crate::guard(|| step.close(&data[range], &|| tick().is_ok()))
                        .and_then(Result::ok)
                        .map(Piece::Made),
                };
                tick()?;
                Ok((i, piece))
            },
        )?;
        let mut files: Vec<(usize, Option<Vec<Piece>>)> =
            (0..places.len()).filter(wanted).map(|i| (i, Some(Vec::new()))).collect();
        let mut file = 0;
        for (i, piece) in pieces {
            while files[file].0 != i {
                file += 1;
            }
            match (piece, &mut files[file].1) {
                (Some(p), Some(all)) => all.push(p),
                (_, all) => *all = None,
            }
        }
        Ok(Unpacked { data: g, files })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(at: usize, len: usize, from: Option<usize>) -> Atom {
        Atom { at, len, seg: 0, from }
    }

    #[test]
    fn a_repeat_needs_what_it_repeats() {
        let all = [
            atom(0, 10, None),
            atom(10, 10, None),
            atom(20, 5, Some(8)),
            atom(25, 5, None),
            atom(30, 4, Some(21)),
            // Runs into itself.
            atom(34, 9, Some(33)),
        ];
        let need = |r: Range<usize>| needed(&all, &[r]).iter().map(|n| u8::from(*n)).collect::<Vec<_>>();
        assert_eq!(need(0..1), [1, 0, 0, 0, 0, 0]);
        assert_eq!(need(25..30), [0, 0, 0, 1, 0, 0]);
        assert_eq!(need(22..23), [1, 1, 1, 0, 0, 0]);
        assert_eq!(need(31..32), [1, 1, 1, 0, 1, 0]);
        assert_eq!(need(42..43), [1, 1, 1, 0, 1, 1]);
        assert_eq!(need(5..5), [0; 6]);
    }
}
