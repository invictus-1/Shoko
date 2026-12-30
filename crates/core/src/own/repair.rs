// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Repair data: about 5 % more at the end of an archive, which bring back what bad sectors or a broken copy took.
//!
//! Everything in front of it is cut into shards of one size, and spare shards are worked out from them (Reed-Solomon).
//! Shards that stand side by side go into different sets, so one long damaged stretch takes only a little from each.
//! docs/FORMAT.md says what every byte means, and that never changes.

use super::team::Team;
use super::{START, STRICT, Start, Sum, short};
use crate::create::Sink;
use crate::extract::web_mark;
use crate::output::numbered;
use crate::parts::{self, Parts};
use crate::platform::write_web_mark;
use crate::{Control, Error, Format, Result, pipeline, sevenz};
use sha2::{Digest, Sha256};
use shoko_words::{fill, tr};
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

const MARK: &[u8; 8] = b"\x93SHOKR\r\n";
const RECORD: usize = 64;
/// More shards than any archive has: 16 TB of the biggest ones.
const MOST: u64 = 1 << 24;
/// Shards are read and copied in stretches of about this many bytes.
const STRETCH: usize = 4 << 20;
/// The sums are worked out in steps of this many bytes, which divides every size of shard.
const STEP: usize = 1024;

/// The repair record: how the archive is cut, and the sum of all sums. It stands at both ends of the repair data.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Plan {
    /// How long everything in front of the repair data is.
    body: u64,
    /// A shard has two to the power of this many bytes.
    power: u8,
    /// Spare shards in each set.
    spare: u8,
    sets: u32,
    /// Of the table of sums.
    whole: [u8; 32],
}

impl Plan {
    /// For a new archive. Another choice would be read just as well.
    fn new(body: u64) -> Plan {
        // Small shards lose less to a damaged spot, but each needs its sum twice.
        let mut power = 10;
        while power < 16 && body >> power > 2048 || power < 20 && body >> power > 1 << 20 {
            power += 1;
        }
        let shards = body.div_ceil(1 << power);
        let sets = shards.div_ceil(240);
        // Two at least: the smallest damage can lie across the border of two shards.
        let spare = shards.div_ceil(sets).div_ceil(20).max(2);
        Plan { body, power, spare: spare as u8, sets: sets as u32, whole: [0; 32] }
    }

    fn write(&self) -> [u8; RECORD] {
        let mut b = Vec::with_capacity(RECORD);
        b.extend(MARK);
        b.extend([self.power, self.spare, 0, 0]);
        b.extend(self.sets.to_le_bytes());
        b.extend(self.body.to_le_bytes());
        b.extend(self.whole);
        b.extend([0; 4]);
        b.extend(crc32fast::hash(&b).to_le_bytes());
        std::array::from_fn(|i| b[i])
    }

    /// Whatever passes here has numbers that can be worked with. Whether they fit the file is up to `find`.
    fn read(b: &[u8; RECORD]) -> Option<Plan> {
        let plan = Plan {
            power: b[8],
            spare: b[9],
            sets: u32::from_le_bytes(std::array::from_fn(|i| b[12 + i])),
            body: u64::from_le_bytes(std::array::from_fn(|i| b[16 + i])),
            whole: std::array::from_fn(|i| b[24 + i]),
        };
        let whole = !STRICT || crc32fast::hash(&b[..60]).to_le_bytes() == b[60..];
        if b[..8] != *MARK || b[10..12] != [0; 2] || b[56..60] != [0; 4] || !whole {
            return None;
        }
        if !(10..=20).contains(&plan.power) || plan.spare == 0 || plan.sets == 0 || plan.body < START as u64 {
            return None;
        }
        let shards = plan.body.div_ceil(1 << plan.power);
        let spares = u64::from(plan.sets) * u64::from(plan.spare);
        // A set has 256 shards at most, and there are never more spare ones than others.
        let good = u64::from(plan.sets) <= shards
            && spares <= shards.max(2)
            && shards + spares <= MOST
            && (shards + spares).div_ceil(plan.sets.into()) <= 256;
        good.then_some(plan)
    }

    fn shard(&self) -> usize {
        1 << self.power
    }
    fn sets(&self) -> usize {
        self.sets as usize
    }
    /// How many shards the archive itself has. The spare ones are counted on from there.
    fn shards(&self) -> usize {
        self.body.div_ceil(1 << self.power) as usize
    }
    fn all(&self) -> usize {
        self.shards() + self.sets() * self.spare as usize
    }
    /// The most shards in one set.
    fn members(&self) -> usize {
        self.all().div_ceil(self.sets())
    }
    /// How long the repair data is.
    fn len(&self) -> u64 {
        2 * (RECORD + self.all() * 8) as u64 + (((self.all() - self.shards()) as u64) << self.power)
    }
    fn end(&self) -> u64 {
        self.body + self.len()
    }
    /// Where the two tables of sums are.
    fn tables(&self) -> [u64; 2] {
        [self.body + RECORD as u64, self.end() - (RECORD + self.all() * 8) as u64]
    }

    /// Where a shard is, and how many bytes of it are in the file. Only the last one of the archive can be shorter.
    fn place(&self, n: usize) -> (u64, usize) {
        match n.checked_sub(self.shards()) {
            None => {
                let at = (n as u64) << self.power;
                (at, (self.body - at).min(1 << self.power) as usize)
            }
            Some(spare) => (self.tables()[0] + (self.all() * 8) as u64 + ((spare as u64) << self.power), self.shard()),
        }
    }

    /// The shards of a stretch that is in one piece in the file, and where that is.
    fn stretch(&self, shards: &Range<usize>) -> (u64, usize) {
        let (from, _) = self.place(shards.start);
        let (last, len) = self.place(shards.end - 1);
        (from, (last - from) as usize + len)
    }

    /// Cuts shards that follow each other into stretches.
    fn stretches(&self, shards: Range<usize>, most: usize) -> Vec<Range<usize>> {
        let mut all = Vec::new();
        let mut at = shards.start;
        while at < shards.end {
            let border = if at < self.shards() { self.shards() } else { self.all() };
            let next = (at + most.max(1)).min(border).min(shards.end);
            all.push(at..next);
            at = next;
        }
        all
    }

    /// How many sets are worked on at once. All of their shards are in memory.
    fn at_once(&self) -> usize {
        let room = (sevenz::pack_budget() / 4).clamp(64 << 20, 1 << 30);
        ((room / ((self.members() as u64) << self.power)) as usize).clamp(1, self.sets())
    }

    fn find(file: &Parts) -> Option<Plan> {
        let read = |at: u64| {
            let mut b = [0; RECORD];
            file.read_exact_at(&mut b, at).ok().and_then(|()| Plan::read(&b))
        };
        // The end first, because that one is found without the start. An archive can be in another one, so both have to
        // say the place they are at.
        let last = file.len().checked_sub(RECORD as u64).and_then(read).filter(|p| p.end() == file.len());
        last.or_else(|| {
            let mut start = [0; START];
            file.read_exact_at(&mut start, 0).ok()?;
            let start = Start::read(&start).ok()?;
            let body = start.list_at.checked_add(start.list_packed)?;
            read(body).filter(|p| p.body == body)
        })
    }
}

// ---------------------------------------------------------------- numbers of one byte

/// Powers of 2 and their logarithms, in the field of 256 numbers made with x^8 + x^4 + x^3 + x^2 + 1.
const FIELD: ([u8; 255], [u8; 256]) = {
    let (mut power, mut log) = ([0; 255], [0; 256]);
    let (mut i, mut v) = (0, 1u16);
    while i < 255 {
        power[i] = v as u8;
        log[v as usize] = i as u8;
        v <<= 1;
        if v > 255 {
            v ^= 0x11d;
        }
        i += 1;
    }
    (power, log)
};

fn times(a: u8, b: u8) -> u8 {
    if a == 0 || b == 0 {
        return 0;
    }
    FIELD.0[(FIELD.1[a as usize] as usize + FIELD.1[b as usize] as usize) % 255]
}

/// One divided by it. Never asked for zero.
fn under(a: u8) -> u8 {
    FIELD.0[(255 - FIELD.1[a as usize] as usize) % 255]
}

/// What a shard counts in a spare one of its set. Both are numbered through the set, so they are never the same.
fn share(spare: usize, member: usize) -> u8 {
    under(spare as u8 ^ member as u8)
}

/// The matrix that takes back what `m` does (Gauss and Jordan).
fn turned(mut m: Vec<Vec<u8>>) -> Option<Vec<Vec<u8>>> {
    let n = m.len();
    for (i, row) in m.iter_mut().enumerate() {
        row.extend((0..n).map(|j| u8::from(i == j)));
    }
    for i in 0..n {
        let found = (i..n).find(|&r| m[r][i] != 0)?;
        m.swap(i, found);
        let by = under(m[i][i]);
        m[i].iter_mut().for_each(|v| *v = times(*v, by));
        let row = m[i].clone();
        for (_, other) in m.iter_mut().enumerate().filter(|(r, _)| *r != i) {
            let by = other[i];
            if by != 0 {
                other.iter_mut().zip(&row).for_each(|(v, r)| *v ^= times(*r, by));
            }
        }
    }
    Some(m.into_iter().map(|row| row[n..].to_vec()).collect())
}

/// For each way: all shards, each times its number there, added up. Instead of looking up every byte, the shards are
/// added to one of eight sums for each bit of their number, and those are doubled into one. Compilers turn that into
/// work on many bytes at once, which is several times faster.
fn mix(shards: &[&[u8]], ways: &[Vec<u8>], size: usize) -> Vec<Vec<u8>> {
    let mut all = vec![vec![0; size]; ways.len()];
    for at in (0..size).step_by(STEP) {
        for (out, way) in all.iter_mut().zip(ways) {
            let mut bits = [[0u8; STEP]; 8];
            for (shard, by) in shards.iter().zip(way) {
                let shard = &shard[at..at + STEP];
                for (_, sum) in bits.iter_mut().enumerate().filter(|(bit, _)| (by >> bit) & 1 != 0) {
                    sum.iter_mut().zip(shard).for_each(|(a, b)| *a ^= b);
                }
            }
            let [rest @ .., mut sum] = bits;
            for next in rest.iter().rev() {
                sum.iter_mut().zip(next).for_each(|(a, b)| *a = (*a << 1) ^ ((*a as i8 >> 7) as u8 & 0x1d) ^ b);
            }
            out[at..at + STEP].copy_from_slice(&sum);
        }
    }
    all
}

// ---------------------------------------------------------------- making it

type Read<'a> = &'a (dyn Fn(&mut [u8], u64) -> Result<()> + Sync);
type Fail<'a> = &'a (dyn Fn(io::Error) -> Error + Sync);

/// The shards of the sets `sets`, by their number in the set. Short ones are filled up with zeroes. Those that `skip`
/// names stay empty.
fn load(plan: &Plan, sets: Range<usize>, last: usize, skip: &[bool], read: Read, team: &Team) -> Result<Vec<Vec<u8>>> {
    let bad = |n: usize| skip.get(n).is_some_and(|b| *b);
    let rows = (0..last.div_ceil(plan.sets())).collect();
    team.each(
        rows,
        |_| 0,
        |i| {
            let from = i * plan.sets() + sets.start;
            let mut row = vec![0; sets.len() << plan.power];
            for part in plan.stretches(from.min(last)..(from + sets.len()).min(last), usize::MAX / 2) {
                // One damaged shard must not stop the others from being read.
                let parts = if part.clone().any(bad) { plan.stretches(part, 1) } else { vec![part] };
                for part in parts.into_iter().filter(|p| !bad(p.start)) {
                    let (at, len) = plan.stretch(&part);
                    read(&mut row[(part.start - from) << plan.power..][..len], at)?;
                }
            }
            Ok(row)
        },
    )
}

/// Writes the repair data behind the archive, and returns the sum of its sums. The archive has to be complete.
fn add(mut plan: Plan, sink: &mut Sink, team: &Team, fail: Fail) -> Result<[u8; 32]> {
    let (size, sets, shards) = (plan.shard(), plan.sets(), plan.shards());
    let mut sums = vec![Sum::default(); plan.all()];
    for from in (0..sets).step_by(plan.at_once()) {
        let now = from..(from + plan.at_once()).min(sets);
        let there = &*sink;
        let rows = load(&plan, now.clone(), shards, &[], &|b, at| there.read_exact_at(b, at).map_err(fail), team)?;
        let made = team.each(
            now.clone().collect(),
            |_| 0,
            |set| {
                let mine: Vec<&[u8]> = (0..)
                    .take_while(|i| i * sets + set < shards)
                    .map(|i| &rows[i][(set - now.start) << plan.power..][..size])
                    .collect();
                let count = mine.len();
                let ways: Vec<Vec<u8>> = (count..count + plan.spare as usize)
                    .map(|spare| (0..count).map(|member| share(spare, member)).collect())
                    .collect();
                let spares = mix(&mine, &ways, size);
                let done: usize = mine.len() * size;
                team.control.bytes_done.fetch_add(done as u64, Relaxed);
                let sum = |n: usize, b: &[u8]| (n * sets + set, short(&Sha256::digest(b)));
                let own = mine.iter().enumerate().map(|(i, b)| sum(i, &b[..plan.place(i * sets + set).1]));
                let sums: Vec<_> = own.chain(spares.iter().enumerate().map(|(i, b)| sum(count + i, b))).collect();
                Ok((sums, spares))
            },
        )?;
        let mut spares = Vec::new();
        for (all, mut made) in made {
            all.iter().for_each(|(n, sum)| sums[*n] = *sum);
            let numbers = all[all.len() - made.len()..].iter().map(|s| s.0);
            spares.extend(numbers.zip(made.drain(..)));
        }
        spares.sort_unstable_by_key(|s| s.0);
        for (n, spare) in spares {
            team.control.check()?;
            sink.seek(SeekFrom::Start(plan.place(n).0)).and_then(|_| sink.write_all(&spare)).map_err(fail)?;
        }
    }
    let sums = sums.concat();
    plan.whole = Sha256::digest(&sums).into();
    let mut put = |at: u64, b: &[u8]| sink.seek(SeekFrom::Start(at)).and_then(|_| sink.write_all(b)).map_err(fail);
    let [first, second] = plan.tables();
    put(plan.body, &plan.write())?;
    put(first, &sums)?;
    put(second, &sums)?;
    put(plan.end() - RECORD as u64, &plan.write())?;
    Ok(plan.whole)
}

/// For a new archive, which is complete and `body` bytes long.
pub(crate) fn protect(sink: &mut Sink, body: u64, output: &Path, control: &Control) -> Result<()> {
    control.bytes_total.fetch_add(body, Relaxed);
    let team = Team::new(control, sevenz::pack_budget());
    let already = control.bytes_done.load(Relaxed);
    add(Plan::new(body), sink, &team, &|e| Error::io(output, e))?;
    // The last shard is short.
    control.bytes_done.store(already + body, Relaxed);
    Ok(())
}

// ---------------------------------------------------------------- looking and repairing

/// Reads what can be read. The rest stays zero.
fn read_some(file: &Parts, b: &mut [u8], at: u64) {
    if file.read_exact_at(b, at).is_err() {
        b.fill(0);
        for (i, b) in b.chunks_mut(4096).enumerate() {
            if file.read_exact_at(b, at + i as u64 * 4096).is_err() {
                b.fill(0);
            }
        }
    }
}

/// The sums of all shards, as each of the two tables has them.
fn tables(plan: &Plan, file: &Parts) -> [Vec<u8>; 2] {
    plan.tables().map(|at| {
        // Not longer than the file, whatever the record says.
        let there = file.len().saturating_sub(at).min(plan.all() as u64 * 8) as usize;
        let mut b = vec![0; there];
        read_some(file, &mut b, at);
        b.resize(plan.all() * 8, 0);
        b
    })
}

/// Which of these shards are damaged or gone.
fn look(plan: &Plan, file: &Parts, tables: &[Vec<u8>; 2], shards: Range<usize>, team: &Team) -> Result<Vec<usize>> {
    let good = |n: usize, b: &[u8]| {
        let sum = short(&Sha256::digest(b));
        // One of the tables may be damaged as well. A wrong sum fits nothing.
        tables.iter().any(|t| t[n * 8..][..8] == sum)
    };
    let found = team.each(
        plan.stretches(shards, STRETCH >> plan.power),
        |_| 0,
        |part| {
            let (at, len) = plan.stretch(&part);
            let mut b = vec![0; len];
            let read = file.read_exact_at(&mut b, at).is_ok();
            let mut bad = Vec::new();
            for (n, b) in part.zip(b.chunks_mut(plan.shard())) {
                // A bad sector spoils the whole stretch, so then each is read alone.
                if !(read || file.read_exact_at(b, plan.place(n).0).is_ok()) || !good(n, b) {
                    bad.push(n);
                }
            }
            team.control.bytes_done.fetch_add(len as u64, Relaxed);
            Ok(bad)
        },
    )?;
    Ok(found.concat())
}

/// Whether both records and both tables are as they were.
fn ends_are_whole(plan: &Plan, file: &Parts, tables: &[Vec<u8>; 2]) -> bool {
    let record = |at: u64| {
        let mut b = [0; RECORD];
        file.read_exact_at(&mut b, at).is_ok() && b == plan.write()
    };
    record(plan.body)
        && record(plan.end() - RECORD as u64)
        && file.len() == plan.end()
        && tables.iter().all(|t| <[u8; 32]>::from(Sha256::digest(t)) == plan.whole)
}

/// Whether the file has a record of repair data, wherever else it is damaged.
pub(crate) fn has_data(archive: &Path) -> bool {
    Parts::padded(archive).is_ok_and(|f| Plan::find(&f).is_some())
}

/// Whether the start of the archive or its list are damaged, going by the repair data. For errors that could also have
/// another reason.
pub(crate) fn is_the_reason(archive: &Path) -> bool {
    let Ok(file) = Parts::padded(archive) else { return false };
    let Some(plan) = Plan::find(&file) else { return false };
    let mut start = [0; START];
    let start = file.read_exact_at(&mut start, 0).ok().and_then(|()| Start::read(&start).ok());
    let list = start.map_or(0, |s| s.list_at).min(plan.body - 1);
    let (tables, control) = (tables(&plan, &file), Control::default());
    let team = Team::new(&control, sevenz::unpack_budget());
    let bad = |shards| look(&plan, &file, &tables, shards, &team).is_ok_and(|b| !b.is_empty());
    bad(0..1) || bad((list >> plan.power) as usize..plan.shards())
}

/// Whether the repair data itself is in order. `None` if there is none.
pub(crate) fn is_whole(archive: &Path, control: &Control) -> Result<Option<bool>> {
    let file = Parts::padded(archive)?;
    let Some(plan) = Plan::find(&file) else { return Ok(None) };
    let tables = tables(&plan, &file);
    let team = Team::new(control, sevenz::unpack_budget());
    let done = control.bytes_done.load(Relaxed);
    let bad = look(&plan, &file, &tables, plan.shards()..plan.all(), &team)?;
    control.bytes_done.store(done, Relaxed);
    Ok(Some(bad.is_empty() && ends_are_whole(&plan, &file, &tables)))
}

fn too_much() -> Error {
    Error::corrupt(tr("too much is gone, and the repair data with it"))
}

#[derive(Debug, Default)]
pub struct Repaired {
    /// The new archive, or its first part. `None` if nothing was damaged, so there is no new one.
    pub output: Option<PathBuf>,
    /// How big the archive is.
    pub bytes: u64,
    /// How much of it was damaged, counted in whole shards, and a whole table for one damaged sum.
    pub damaged: u64,
}

/// Writes a repaired copy of a `.shoko` with repair data beside it. The damaged one is never changed. There is only a
/// new one if every sum in it is right.
pub fn repair(archive: &Path, control: &Control) -> Result<Repaired> {
    let archive = &Format::first_part(archive);
    if Format::detect(archive)? != Format::Shoko {
        return Err(Error::Unsupported(tr("repairing anything but .shoko archives").into()));
    }
    let file = Parts::padded(archive)?;
    let Some(plan) = Plan::find(&file) else {
        let mut start = [0; START];
        let start = file.read_exact_at(&mut start, 0).ok().and_then(|()| Start::read(&start).ok());
        return Err(match start {
            Some(s) if !s.repair => Error::Unsupported(tr("repairing an archive without repair data").into()),
            _ => too_much(),
        });
    };
    let team = Team::new(control, sevenz::unpack_budget());
    // Looked at, copied, and checked again.
    control.bytes_total.store(plan.end() + 2 * plan.body, Relaxed);
    let sums = tables(&plan, &file);
    let damaged = look(&plan, &file, &sums, 0..plan.all(), &team)?;
    if damaged.is_empty() && ends_are_whole(&plan, &file, &sums) {
        control.bytes_done.store(control.bytes_total.load(Relaxed), Relaxed);
        return Ok(Repaired { output: None, bytes: plan.end(), damaged: 0 });
    }

    let mut bad = vec![false; plan.all()];
    let mut each = vec![0usize; plan.sets()];
    for &n in &damaged {
        bad[n] = true;
        each[n % plan.sets()] += 1;
    }
    let bytes = |all: &mut dyn Iterator<Item = &usize>| all.map(|&n| plan.place(n).1 as u64).sum::<u64>();
    let lost = |n: &&usize| **n < plan.shards() && each[**n % plan.sets()] > plan.spare as usize;
    let gone = bytes(&mut damaged.iter().filter(lost));
    if gone > 0 {
        // Without its sum a shard may be right all the same, but nobody can tell.
        if damaged.iter().any(|n| sums.iter().all(|t| t[n * 8..][..8] == [0; 8])) {
            return Err(too_much());
        }
        let kb = |n: u64| n.div_ceil(1024);
        return Err(Error::corrupt(fill(
            "the damage is too big for its repair data. {damaged} KB are damaged, and {lost} KB of them can't be saved",
            &[("damaged", &kb(bytes(&mut damaged.iter()))), ("lost", &kb(gone))],
        )));
    }

    let dir = archive.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let plain = format!("{}.shoko", fill("{name} (repaired)", &[("name", &Format::stem(archive))]));
    let free = |n: &String| !dir.join(n).exists() && !parts::taken(dir, n);
    let name = (1..100_000).map(|n| numbered(&plain, n)).find(free);
    let name = name.ok_or_else(|| Error::Unsupported(fill("too many files named {name}", &[("name", &plain)])))?;
    let output = dir.join(&name);
    let fail = |e| Error::io(&output, e);
    let mut sink = Sink::new(dir, &name, file.part())?;

    let stretch = (STRETCH >> plan.power).max(1);
    for some in plan.stretches(0..plan.shards(), stretch * pipeline::threads()) {
        let read = |part: Range<usize>| {
            let (from, len) = plan.stretch(&part);
            let mut b = vec![0; len];
            // Damaged ones are not even read: a bad sector can take seconds each time.
            let parts = if bad[part.clone()].contains(&true) { plan.stretches(part, 1) } else { vec![part] };
            for part in parts.iter().filter(|p| !bad[p.start]) {
                let (at, len) = plan.stretch(part);
                file.read_exact_at(&mut b[(at - from) as usize..][..len], at).map_err(Error::corrupt)?;
            }
            Ok(b)
        };
        for b in team.each(plan.stretches(some, stretch), |_| 0, read)? {
            sink.write_all(&b).map_err(fail)?;
            control.bytes_done.fetch_add(b.len() as u64, Relaxed);
        }
    }

    // Spare shards are made again below. What is missing from the archive itself comes from its sets.
    let mut sets: Vec<usize> = damaged.iter().filter(|n| **n < plan.shards()).map(|n| n % plan.sets()).collect();
    sets.sort_unstable();
    sets.dedup();
    let read = |b: &mut [u8], at| file.read_exact_at(b, at).map_err(Error::corrupt);
    let runs = sets.chunk_by(|a, b| a + 1 == *b).flat_map(|run| run.chunks(plan.at_once()));
    for run in runs {
        let first = run[0];
        let sets = first..first + run.len();
        let rows = load(&plan, sets.clone(), plan.all(), &bad, &read, &team)?;
        let back = team.each(sets.collect(), |_| 0, |set| rebuild(&plan, set, first, &rows, &bad))?;
        for (n, b) in back.into_iter().flatten() {
            control.check()?;
            let (at, len) = plan.place(n);
            sink.seek(SeekFrom::Start(at)).and_then(|_| sink.write_all(&b[..len])).map_err(fail)?;
        }
    }

    // This reads everything back from the disk and sums it up, and the repair data comes out as it was only if all of
    // the archive did.
    if add(plan, &mut sink, &team, &fail)? != plan.whole {
        return Err(Error::corrupt(tr("the repaired archive didn't come out right, so it wasn't kept")));
    }
    if let Some(mark) = web_mark(archive) {
        sink.paths().try_for_each(|p| write_web_mark(p, &mark)).map_err(fail)?;
    }
    control.check()?;
    let (output, _) = sink.finish()?;
    control.bytes_done.store(control.bytes_total.load(Relaxed), Relaxed);
    let ends = if ends_are_whole(&plan, &file, &sums) { 0 } else { (RECORD + plan.all() * 8) as u64 };
    Ok(Repaired { output: Some(output), bytes: plan.end(), damaged: ends + bytes(&mut damaged.iter()) })
}

/// The damaged shards of a set, from as many good spare ones. `first` is the set the rows begin with.
fn rebuild(plan: &Plan, set: usize, first: usize, rows: &[Vec<u8>], bad: &[bool]) -> Result<Vec<(usize, Vec<u8>)>> {
    let number = |i: usize| i * plan.sets() + set;
    let count = (0..).take_while(|&i| number(i) < plan.shards()).count();
    let (gone, there): (Vec<usize>, Vec<usize>) = (0..count).partition(|&i| bad[number(i)]);
    let spares = (count..count + plan.spare as usize).filter(|&i| !bad[number(i)]);
    let spares: Vec<usize> = spares.take(gone.len()).collect();
    let back = turned(spares.iter().map(|&s| gone.iter().map(|&g| share(s, g)).collect()).collect());
    let back =
        back.filter(|_| spares.len() == gone.len()).ok_or_else(|| Error::corrupt(tr("the data ends too early")))?;
    // Each missing one is a mix of the spare ones, less what the others gave to those.
    let ways: Vec<Vec<u8>> = back
        .iter()
        .map(|row| {
            let of = |&i: &usize| spares.iter().zip(row).fold(0, |sum, (&s, &by)| sum ^ times(by, share(s, i)));
            there.iter().map(of).chain(row.iter().copied()).collect()
        })
        .collect();
    let at = (set - first) << plan.power;
    let from: Vec<&[u8]> = there.iter().chain(&spares).map(|&i| &rows[i][at..][..plan.shard()]).collect();
    Ok(gone.iter().map(|&i| number(i)).zip(mix(&from, &ways, plan.shard())).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_divide_as_they_multiply() {
        assert_eq!((times(2, 128), times(3, 7), under(1)), (0x1d, 9, 1));
        for a in 1..=255 {
            assert_eq!(times(a, under(a)), 1);
            assert_eq!(times(times(a, 77), 200), times(a, times(77, 200)));
        }
        let m: Vec<Vec<u8>> = (100..110).map(|s| (0..10).map(|i| share(s, i * 9)).collect()).collect();
        assert_eq!(turned(turned(m.clone()).unwrap()).unwrap(), m);
        assert!(turned(vec![vec![1, 2], vec![1, 2]]).is_none());
    }

    #[test]
    fn mixing_is_adding_and_multiplying() {
        let shards: Vec<Vec<u8>> = (1..6).map(|k| (0..2 * STEP).map(|i| (i * k * 7 / 3) as u8).collect()).collect();
        let from: Vec<&[u8]> = shards.iter().map(|s| &s[..]).collect();
        let ways = vec![vec![1, 0, 255, 29, 128], vec![7, 2, 3, 90, 1]];
        for (out, way) in mix(&from, &ways, 2 * STEP).iter().zip(&ways) {
            for (i, b) in out.iter().enumerate() {
                assert_eq!(*b, from.iter().zip(way).fold(0, |sum, (s, by)| sum ^ times(s[i], *by)));
            }
        }
    }

    #[test]
    fn plans_fit_every_size() {
        for body in (64..3000).chain((0..34).map(|p| 1000 << p)).chain((0..44).map(|p| (1 << p) + 64)) {
            let plan = Plan::new(body);
            assert_eq!(Plan::read(&plan.write()), Some(plan), "{body}");
            assert_eq!(plan.place(plan.all() - 1).0 + plan.shard() as u64, plan.tables()[1], "{body}");
            if body > 1 << 20 {
                assert!(plan.len() * 13 < body && plan.len() * 21 > body, "{} for {body}", plan.len());
            }
        }
    }

    /// Records with a right sum and wrong numbers.
    #[test]
    fn harmful_records_are_refused() {
        let good = Plan::new(5_000_000);
        for bad in [
            Plan { power: 9, ..good },
            Plan { power: 21, ..good },
            Plan { power: 255, ..good },
            Plan { spare: 0, ..good },
            Plan { spare: 255, ..good },
            Plan { sets: 0, ..good },
            Plan { sets: 1, ..good },
            Plan { sets: u32::MAX, ..good },
            Plan { body: 0, ..good },
            Plan { body: 63, ..good },
            Plan { body: u64::MAX, ..good },
            Plan { body: 1 << 50, ..good },
        ] {
            assert_eq!(Plan::read(&bad.write()), None, "{bad:?}");
        }
        let mut b = good.write();
        b[10] = 1;
        let sum = crc32fast::hash(&b[..60]).to_le_bytes();
        b[60..].copy_from_slice(&sum);
        assert_eq!(Plan::read(&b), None);
    }

    /// How fast it is. Run it alone, with `--release`.
    #[test]
    #[ignore]
    fn speed() {
        let shards: Vec<Vec<u8>> = (0..240).map(|k| (0..65536).map(|i| (i * k * 7 / 3) as u8).collect()).collect();
        let from: Vec<&[u8]> = shards.iter().map(|s| &s[..]).collect();
        let ways: Vec<Vec<u8>> = (240..252).map(|s| (0..240).map(|i| share(s, i)).collect()).collect();
        let start = std::time::Instant::now();
        (0..20).for_each(|_| assert_eq!(std::hint::black_box(mix(&from, &ways, 65536)).len(), 12));
        println!("{:.0} MB/s on one core", 20.0 * 240.0 * 0.065536 / start.elapsed().as_secs_f64());
    }
}
