// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Shoko's own format, `.shoko`: it looks at what each file is and packs it accordingly. docs/FORMAT.md describes it.
//! An archive from today has to open for ever, so whatever unpacking relies on never changes. A new way to pack gets
//! a new number beside the old ones, and `VERSION` goes up.

use crate::extract::EntryInfo;
use crate::output::{OutFile, Output};
use crate::parts::Parts;
use crate::sanitize::SafePath;
use crate::secret::Password;
use crate::sevenz::unpack_budget;
use crate::{Error, Limits, Result, pipeline};
use group::{Head, Piece, Unpacked};
use seal::{Lock, SALT, TAG};
use sha2::{Digest, Sha256};
use shoko_words::tr;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, SystemTime};
use team::Team;

mod blocks;
pub(crate) mod group;
pub(crate) mod look;
mod maths;
mod model;
pub(crate) mod open;
pub(crate) mod repair;
pub(crate) mod seal;
mod sound;
pub(crate) mod team;
mod x86;

pub(crate) const MAGIC: &[u8; 8] = b"\x93SHOKO\r\n";
/// Archives with repair data say 2, so that an older Shoko doesn't change them. Everything else in them is the same.
const VERSIONS: [u8; 2] = [1, 2];
pub(crate) const START: usize = 64;
/// Big files are cut into pieces of this size, each packed for itself.
pub(crate) const PIECE: usize = 64 << 20;
/// No list and no head of a group is bigger.
const MOST_LIST: u64 = 1 << 30;
/// Nor takes more memory than this once it is read.
const MOST_ROOM: usize = 2 << 30;

/// Checksums don't matter while the archives are damaged on purpose (see `fuzz`), or nothing behind them would be tried.
const STRICT: bool = !cfg!(fuzzing);

/// The first bytes of a SHA-256.
pub(crate) type Sum = [u8; 8];

pub(crate) fn short(hash: &[u8]) -> Sum {
    std::array::from_fn(|i| hash[i])
}

/// Seven bits to a byte, the lowest first. All but the last have the highest bit.
pub(crate) fn num(o: &mut Vec<u8>, v: usize) {
    long(o, v as u64);
}

fn long(o: &mut Vec<u8>, mut v: u64) {
    while v > 127 {
        o.push(v as u8 | 128);
        v >>= 7;
    }
    o.push(v as u8);
}

/// Reads what `num` and its friends wrote, and never more than there is. The second one is how much memory all of it may
/// still take: a few bytes that say zero over and over must not fill the PC.
pub(crate) struct Take<'a>(&'a [u8], usize);

impl<'a> Take<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Take(b, MOST_ROOM)
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let (now, rest) = self.0.split_at_checked(n).ok_or_else(broken)?;
        self.0 = rest;
        Ok(now)
    }
    fn byte(&mut self) -> Result<u8> {
        self.bytes(1).map(|b| b[0])
    }
    fn long(&mut self) -> Result<u64> {
        let mut v = 0;
        for shift in (0..63).step_by(7) {
            let b = self.byte()?;
            v |= u64::from(b & 127) << shift;
            if b < 128 {
                return Ok(v);
            }
        }
        Err(broken())
    }
    fn most(&mut self, most: usize) -> Result<usize> {
        self.long()?.try_into().ok().filter(|n| *n <= most).ok_or_else(broken)
    }
    /// How many of something follow. Each takes a byte at least, and `each` bytes of memory.
    fn count(&mut self, each: usize) -> Result<usize> {
        let n = self.most(self.0.len())?;
        let room = n.checked_mul(each).and_then(|all| self.1.checked_sub(all));
        self.1 = room.ok_or_else(|| Error::Limit(tr("the file list is too big").into()))?;
        Ok(n)
    }
}

fn broken_text() -> String {
    tr("the file list is damaged").into()
}

fn broken() -> Error {
    Error::Corrupt(broken_text())
}

fn wrong_sum() -> Error {
    Error::corrupt(tr("checksum does not match"))
}

/// The first 64 bytes: the mark, the version, `flags`, two empty bytes, the salt, where the list is, its length packed
/// and unpacked, its checksum if there is no password, and a checksum of all that.
#[derive(Default)]
pub(crate) struct Start {
    pub locked: bool,
    pub strong: bool,
    /// There is repair data behind the list, see `repair.rs`.
    pub repair: bool,
    pub salt: [u8; SALT],
    pub list_at: u64,
    pub list_packed: u64,
    pub list_plain: u64,
    pub sum: Sum,
}

impl Start {
    pub fn write(&self) -> [u8; START] {
        let mut b = Vec::with_capacity(START);
        b.extend(MAGIC);
        b.extend([VERSIONS[usize::from(self.repair)], u8::from(self.locked) | u8::from(self.strong) << 1, 0, 0]);
        b.extend(self.salt);
        [self.list_at, self.list_packed, self.list_plain].into_iter().for_each(|n| b.extend(n.to_le_bytes()));
        b.extend(self.sum);
        b.extend(crc32fast::hash(&b).to_le_bytes());
        std::array::from_fn(|i| b[i])
    }

    pub fn read(b: &[u8; START]) -> Result<Start> {
        let long = |at: usize| u64::from_le_bytes(std::array::from_fn(|i| b[at + i]));
        if b[..8] != *MAGIC {
            return Err(broken());
        }
        // Comes first: a later version may have anything behind it.
        if !VERSIONS.contains(&b[8]) {
            return Err(Error::Unsupported(tr("this archive needs a newer Shoko").into()));
        }
        if STRICT && crc32fast::hash(&b[..60]).to_le_bytes() != b[60..] || b[9] > 3 || b[10..12] != [0; 2] {
            return Err(broken());
        }
        Ok(Start {
            locked: b[9] & 1 != 0,
            strong: b[9] & 2 != 0,
            repair: b[8] == VERSIONS[1],
            salt: std::array::from_fn(|i| b[12 + i]),
            list_at: long(28),
            list_packed: long(36),
            list_plain: long(44),
            sum: short(&b[52..60]),
        })
    }

    /// What nobody may change in a locked archive.
    pub fn signed(&self) -> Vec<u8> {
        let mut b = vec![VERSIONS[usize::from(self.repair)], self.strong.into()];
        b.extend(self.list_plain.to_le_bytes());
        b
    }
}

/// Where a group is. Its blocks follow its head.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Group {
    pub at: u64,
    pub packed: u64,
    pub plain: u64,
    pub contents: usize,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Content {
    pub len: usize,
    pub sum: Sum,
}

#[derive(Debug)]
pub(crate) struct Entry {
    pub name: String,
    pub is_dir: bool,
    /// Seconds since 1970.
    pub mtime: u64,
    /// Its pieces, never backwards. Equal files share them.
    pub contents: Vec<u32>,
}

#[derive(Default)]
pub(crate) struct List {
    pub groups: Vec<Group>,
    pub contents: Vec<Content>,
    pub entries: Vec<Entry>,
}

impl List {
    pub fn write(&self) -> Vec<u8> {
        let mut o = Vec::new();
        num(&mut o, self.groups.len());
        for g in &self.groups {
            [g.at, g.packed, g.plain, g.contents as u64].into_iter().for_each(|n| long(&mut o, n));
        }
        num(&mut o, self.contents.len());
        self.contents.iter().for_each(|c| num(&mut o, c.len));
        self.contents.iter().for_each(|c| o.extend(c.sum));
        num(&mut o, self.entries.len());
        for e in &self.entries {
            o.push(e.is_dir.into());
            num(&mut o, e.name.len());
            o.extend(e.name.as_bytes());
            long(&mut o, e.mtime);
            num(&mut o, e.contents.len());
            let mut last = 0;
            for &c in &e.contents {
                num(&mut o, (c - last) as usize);
                last = c;
            }
        }
        o
    }

    fn read(b: &[u8], limits: &Limits) -> Result<List> {
        let mut from = Take::new(b);
        let mut list = List::default();
        let mut contents = 0;
        for _ in 0..from.count(size_of::<Group>())? {
            let g = Group {
                at: from.long()?,
                packed: from.long()?,
                plain: from.long()?,
                contents: from.count(size_of::<Content>())?,
            };
            contents += g.contents;
            list.groups.push(g);
        }
        if from.count(0)? != contents {
            return Err(broken());
        }
        for _ in 0..contents {
            list.contents.push(Content { len: from.most(PIECE)?, sum: Sum::default() });
        }
        for c in &mut list.contents {
            c.sum = short(from.bytes(8)?);
        }
        let count = from.count(0)?;
        limits.check_entries(count as u64)?;
        let mut memory = 0;
        for _ in 0..count {
            let is_dir = match from.byte()? {
                0 => false,
                1 => true,
                _ => return Err(broken()),
            };
            let len = from.count(1)?;
            let name = std::str::from_utf8(from.bytes(len)?).map_err(|_| broken())?.to_owned();
            let mtime = from.long()?;
            let mut last = 0;
            let mut own = Vec::new();
            for _ in 0..from.count(4)? {
                last += from.most(contents)?;
                if last >= contents || is_dir {
                    return Err(broken());
                }
                own.push(u32::try_from(last).map_err(|_| broken())?);
            }
            memory += (size_of::<Entry>() + name.len() + own.len() * 4) as u64;
            limits.check_list(memory)?;
            list.entries.push(Entry { name, is_dir, mtime, contents: own });
        }
        if from.0.is_empty() { Ok(list) } else { Err(broken()) }
    }

    /// Whether it can be read again.
    pub fn check(&self, limits: &Limits) -> Result<()> {
        limits.check_entries(self.entries.len() as u64)?;
        let memory = |e: &Entry| (size_of::<Entry>() + e.name.len() + e.contents.len() * 4) as u64;
        limits.check_list(self.entries.iter().map(memory).sum())
    }

    fn size(&self, e: &Entry) -> u64 {
        e.contents.iter().map(|&c| self.contents[c as usize].len as u64).sum()
    }
}

pub(crate) struct Own {
    path: PathBuf,
    file: Parts,
    lock: Option<Lock>,
    /// Made as small as possible, so a changed one should be as well.
    pub strong: bool,
    /// Has repair data.
    pub repair: bool,
    list: List,
}

/// Unpacked, but never more than `plain`, whatever the data says.
fn unzstd(b: &[u8], plain: u64) -> Result<Vec<u8>> {
    if !STRICT && !b.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        return Ok(b.to_vec());
    }
    let mut out = Vec::new();
    zstd::stream::read::Decoder::with_buffer(b)
        .and_then(|d| d.take(plain + 1).read_to_end(&mut out))
        .map_err(Error::corrupt)?;
    if out.len() as u64 == plain { Ok(out) } else { Err(broken()) }
}

impl Own {
    pub fn open(path: &Path, password: Option<&Password>, limits: &Limits) -> Result<Own> {
        Own::read(path, password, limits).map_err(|e| {
            let what = match &e {
                Error::Corrupt(what) => what.clone(),
                Error::Password { wrong: true } | Error::Unsupported(_) => broken_text(),
                _ => return e,
            };
            // A wrong password and a newer Shoko's archive look like damage.
            if repair::is_the_reason(path) { Error::Repairable(what) } else { e }
        })
    }

    fn read(path: &Path, password: Option<&Password>, limits: &Limits) -> Result<Own> {
        let file = Parts::open(path)?;
        let mut start = [0; START];
        file.read_exact_at(&mut start, 0).map_err(Error::corrupt)?;
        let start = Start::read(&start)?;
        let lock = match (start.locked, password) {
            (true, Some(p)) => Some(Lock::new(p, &start.salt)?),
            (true, None) => return Err(Error::Password { wrong: false }),
            (false, _) => None,
        };
        let (strong, repair) = (start.strong, start.repair);
        let mut own = Own { path: path.to_owned(), file, lock, strong, repair, list: List::default() };
        if start.list_plain > MOST_LIST {
            return Err(Error::Limit(tr("the file list is too big").into()));
        }
        let packed = own.load(start.list_at, start.list_packed)?;
        if STRICT && own.lock.is_none() && short(&Sha256::digest(&packed)) != start.sum {
            return Err(broken());
        }
        let packed = own.open_up(start.list_at, &start.signed(), packed)?.ok_or(Error::Password { wrong: true })?;
        own.list = List::read(&unzstd(&packed, start.list_plain)?, limits)?;
        Ok(own)
    }

    fn load(&self, at: u64, len: u64) -> Result<Vec<u8>> {
        // Never allocate more than the file actually holds.
        if at.checked_add(len).is_none_or(|end| end > self.file.len()) {
            return Err(Error::corrupt(tr("the data ends too early")));
        }
        let mut b = vec![0; len as usize];
        self.file.read_exact_at(&mut b, at).map_err(Error::corrupt)?;
        Ok(b)
    }

    fn open_up(&self, at: u64, with: &[u8], b: Vec<u8>) -> Result<Option<Vec<u8>>> {
        match &self.lock {
            Some(lock) => lock.open(at, with, b),
            None => Ok(Some(b)),
        }
    }

    /// A piece of `len` bytes, which takes a little more room in a locked archive.
    fn piece(&self, at: u64, len: u64) -> Result<Vec<u8>> {
        let b = self.load(at, len + self.extra())?;
        self.open_up(at, &[], b)?.ok_or_else(|| Error::corrupt(tr("the encrypted data was changed or damaged")))
    }

    fn extra(&self) -> u64 {
        if self.lock.is_some() { TAG as u64 } else { 0 }
    }

    pub fn list(&self) -> Vec<EntryInfo> {
        let info = |e: &Entry| EntryInfo {
            name: e.name.clone(),
            size: self.list.size(e),
            // Files packed together have no packed size of their own.
            packed: None,
            modified: modified(e),
            is_dir: e.is_dir,
            encrypted: self.lock.is_some(),
        };
        self.list.entries.iter().map(info).collect()
    }

    pub fn extract(&self, out: &Output) -> Result<()> {
        let list = &self.list;
        out.expect(list.entries.iter().map(|e| (e.name.as_str(), list.size(e))));
        let mut paths = Vec::with_capacity(list.entries.len());
        // Which files each piece belongs to.
        let mut users: Vec<(u32, u32)> = Vec::new();
        for (i, e) in list.entries.iter().enumerate() {
            let mut path = out.accept(&e.name, e.is_dir);
            if let Some(p) = path.take_if(|_| e.is_dir) {
                out.settle(&e.name, out.make_dir(&p))?;
            }
            if let Some(p) = path.take_if(|_| e.contents.is_empty()) {
                out.settle(&e.name, out.create(&p).and_then(|f| f.finish(modified(e))))?;
            }
            if path.is_some() {
                users.extend(e.contents.iter().map(|&c| (c, i as u32)));
            }
            paths.push(path);
        }
        users.sort_unstable();

        let team = Team::new(out.control, unpack_budget());
        let mut first = 0;
        let mut jobs = Vec::new();
        for g in &list.groups {
            let mine = first..first + g.contents;
            let from = users.partition_point(|u| (u.0 as usize) < mine.start);
            let to = users.partition_point(|u| (u.0 as usize) < mine.end);
            if from < to {
                jobs.push((*g, mine.clone(), &users[from..to]));
            }
            first = mine.end;
        }
        let damaged = AtomicBool::new(false);
        let mut writer =
            Writer { list, paths: &paths, out, open: HashMap::new(), bad: HashSet::new(), damaged: &damaged };
        pipeline::run(
            1,
            true,
            |send| jobs.into_iter().try_for_each(send),
            || (),
            |(), (g, mine, users)| {
                let mut want = vec![false; mine.len()];
                users.iter().for_each(|u| want[u.0 as usize - mine.start] = true);
                let bytes: u64 = users.iter().map(|u| list.contents[u.0 as usize].len as u64).sum();
                let done = |share: f64| out.early((bytes as f64 * share * 0.95) as u64);
                match self.unpack(&g, &list.contents[mine.clone()], &want, &team, done) {
                    Err(e) if e.is_fatal() => Err(e),
                    got => Ok((mine, users, got)),
                }
            },
            |next| {
                while let Some((mine, users, got)) = next()? {
                    writer.write(mine.start, users, got, &team)?;
                }
                Ok(())
            },
        )?;
        if self.repair && damaged.load(Relaxed) && repair::has_data(&self.path) {
            out.repairable();
        }
        Ok(())
    }

    fn unpack(
        &self,
        g: &Group,
        contents: &[Content],
        want: &[bool],
        team: &Team,
        done: impl Fn(f64) + Sync,
    ) -> Result<Unpacked> {
        if g.plain > MOST_LIST {
            return Err(broken());
        }
        let head = Head::read(&unzstd(&self.piece(g.at, g.packed)?, g.plain)?, contents.len())?;
        // Before any work: what it says about its files has to fit the list, and all of them are in memory at once.
        if contents.iter().map(|c| c.len).sum::<usize>() > 2 * group::FULL
            || !head.closed().eq(contents.iter().map(|c| c.len))
        {
            return Err(broken());
        }
        let start = g.at + g.packed + self.extra();
        head.unpack(want, self.extra(), |from, len| self.piece(start.saturating_add(from), len as u64), team, done)
    }
}

fn modified(e: &Entry) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(e.mtime))
}

/// Puts the pieces where they belong.
struct Writer<'a> {
    list: &'a List,
    paths: &'a [Option<SafePath>],
    out: &'a Output<'a>,
    /// Big files that are not complete yet, and how many of their pieces are.
    open: HashMap<u32, (OutFile<'a>, usize)>,
    bad: HashSet<u32>,
    /// Something in the archive wasn't what it should be.
    damaged: &'a AtomicBool,
}

impl Writer<'_> {
    /// `first`: the number of the group's first piece.
    fn write(&mut self, first: usize, users: &[(u32, u32)], got: Result<Unpacked>, team: &Team) -> Result<()> {
        let (list, out, paths) = (self.list, self.out, self.paths);
        let got = match got {
            Ok(got) => got,
            Err(e) => {
                self.damaged.store(true, Relaxed);
                let why = e.to_string();
                for &(_, i) in users {
                    self.fail(i, &why);
                }
                return Ok(());
            }
        };
        // Files of one piece go side by side, because creating files is the slowest part on Windows.
        let later = team.each(
            got.files.iter().collect(),
            |_| 0,
            |(i, pieces)| {
                let content = (first + i) as u32;
                let from = users.partition_point(|u| u.0 < content);
                let mine = users[from..].iter().take_while(|u| u.0 == content).map(|u| u.1);
                let Content { len, sum } = list.contents[content as usize];
                let whole = pieces.as_ref().filter(|p| {
                    let mut hash = Sha256::new();
                    p.iter().for_each(|p| hash.update(got.bytes(p)));
                    p.iter().map(|p| got.bytes(p).len()).sum::<usize>() == len && short(&hash.finalize()) == sum
                });
                if whole.is_none() {
                    self.damaged.store(true, Relaxed);
                }
                let mut later = Vec::new();
                for entry in mine {
                    let e = &list.entries[entry as usize];
                    let (Some(path), [_]) = (&paths[entry as usize], &e.contents[..]) else {
                        later.push((entry, whole));
                        continue;
                    };
                    let write = || {
                        let whole = whole.ok_or_else(wrong_sum)?;
                        let mut file = out.create(path)?;
                        whole.iter().try_for_each(|p| file.write(got.bytes(p)))?;
                        file.finish(modified(e))
                    };
                    out.settle(&e.name, write())?;
                }
                Ok(later)
            },
        )?;
        for (entry, whole) in later.into_iter().flatten() {
            if self.bad.contains(&entry) {
                continue;
            }
            let done = self.add(entry, whole, &got);
            if let Err(e) = done {
                if e.is_fatal() {
                    return Err(e);
                }
                self.fail(entry, &e.to_string());
            }
        }
        Ok(())
    }

    /// The next piece of a big file.
    fn add(&mut self, entry: u32, whole: Option<&Vec<Piece>>, got: &Unpacked) -> Result<()> {
        let whole = whole.ok_or_else(wrong_sum)?;
        let e = &self.list.entries[entry as usize];
        let Some(path) = &self.paths[entry as usize] else { return Ok(()) };
        let (mut file, done) = match self.open.remove(&entry) {
            Some(open) => open,
            None => (self.out.create(path)?, 0),
        };
        whole.iter().try_for_each(|p| file.write(got.bytes(p)))?;
        if done + 1 == e.contents.len() {
            return file.finish(modified(e));
        }
        self.open.insert(entry, (file, done + 1));
        Ok(())
    }

    fn fail(&mut self, entry: u32, why: &str) {
        self.open.remove(&entry);
        if self.bad.insert(entry) {
            self.out.problem(&self.list.entries[entry as usize].name, why);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_find_their_way_back() {
        let all = [0, 1, 127, 128, 300, 1 << 40, (1 << 62) - 1];
        let mut b = Vec::new();
        all.into_iter().for_each(|n| long(&mut b, n));
        let mut from = Take::new(&b);
        assert!(all.into_iter().all(|n| from.long().unwrap() == n) && from.0.is_empty());
        assert!(from.byte().is_err() && Take::new(&[255; 20]).long().is_err() && Take::new(&[5]).count(1).is_err());
        assert!(Take(&[2, 0, 0], 100).count(50).is_ok() && Take(&[2, 0, 0], 100).count(51).is_err());
    }

    /// Makes the examples that are damaged on purpose: small archives whose list and heads aren't packed, so that damage
    /// gets somewhere. `SHOKO_BARE` is a folder with a few small files.
    #[test]
    #[ignore]
    fn make_bare_ones() {
        let from = std::path::PathBuf::from(std::env::var_os("SHOKO_BARE").unwrap());
        for strong in [false, true] {
            let name = if strong { "bare-strong.shoko" } else { "bare-quick.shoko" };
            let to = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/shoko").join(name);
            let how = crate::CreateOptions { strong, ..Default::default() };
            crate::create_shoko(&to, std::slice::from_ref(&from), &how, &crate::Control::default()).unwrap();
            let own = Own::open(&to, None, &Limits::default()).unwrap();
            let b = std::fs::read(&to).unwrap();
            let mut start = Start::read(b.first_chunk().unwrap()).unwrap();
            let (mut out, mut list) = (vec![0; START], own.list);
            for g in &mut list.groups {
                let head = g.at as usize..(g.at + g.packed) as usize;
                let next = start.list_at as usize;
                let plain = unzstd(&b[head.clone()], g.plain).unwrap();
                (g.at, g.packed) = (out.len() as u64, g.plain);
                out.extend(plain);
                out.extend(&b[head.end..next]);
            }
            let plain = list.write();
            (start.list_at, start.list_packed) = (out.len() as u64, plain.len() as u64);
            start.list_plain = start.list_packed;
            out.extend(plain);
            out[..START].copy_from_slice(&start.write());
            assert_eq!(list.groups.len(), 1);
            std::fs::write(&to, out).unwrap();
        }
    }

    #[test]
    fn a_list_finds_its_way_back() {
        let entry = |name: &str, contents: &[u32]| Entry {
            name: name.into(),
            is_dir: contents.is_empty(),
            mtime: 1_700_000_000,
            contents: contents.to_vec(),
        };
        let content = |len| Content { len, sum: [9; 8] };
        let list = List {
            groups: vec![Group { at: 64, packed: 5, plain: 9, contents: 2 }],
            contents: vec![content(PIECE), content(3)],
            entries: vec![entry("日本", &[]), entry("日本/a", &[0, 0, 1])],
        };
        let b = list.write();
        let back = List::read(&b, &Limits::default()).unwrap();
        assert_eq!(format!("{:?}{:?}", back.entries, back.contents), format!("{:?}{:?}", list.entries, list.contents));
        assert_eq!(back.size(&back.entries[1]), 2 * PIECE as u64 + 3);
        for cut in 0..b.len() {
            assert!(List::read(&b[..cut], &Limits::default()).is_err(), "{cut}");
        }
    }
}
