// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Shoko's own format, `.shoko`. What it shares with the others is in archives.rs.

use shoko_core::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::SystemTime;

type Files = Vec<(String, Vec<u8>)>;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("shoko-own-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stored(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files/shoko").join(name)
}

struct Dice(u64);

impl Dice {
    fn roll(&mut self, sides: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) % sides
    }
    fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.roll(256) as u8).collect()
    }
}

/// One file of every kind the format knows. Only whole numbers, so they are the same everywhere. `size`: roughly how
/// many thousand bytes each has. The golden archives hold what this makes, so it must not change.
fn every_kind(size: usize) -> Files {
    let mut d = Dice(0x5EED);
    let mut all = Files::new();
    let words = ["river", "lamp", "seven", "bridge", "under", "train", "every", "日本", "leaves", "the", "is", "lit"];
    let mut text = |n: usize| {
        let mut t = String::new();
        while t.len() < n {
            t += words[d.roll(12) as usize];
            t.push(if d.roll(11) == 0 { '\n' } else { ' ' });
        }
        t.into_bytes()
    };
    let story = text(size * 1000);
    all.push(("story.txt".into(), story.clone()));
    // An older state of it, so there is something that repeats.
    let mut older = story[..story.len() / 2].to_vec();
    older.extend_from_slice(b"\nchanged here\n");
    older.extend_from_slice(&story[story.len() / 2 + 40..]);
    all.push(("old/story.txt".into(), older));
    all.push(("same.txt".into(), story));
    all.push(("tiny.txt".into(), b"x".to_vec()));
    all.push(("nothing.txt".into(), Vec::new()));
    all.push(("noise.bin".into(), d.bytes(size * 300)));

    // The start of a 64-bit program with one part that runs: a few instructions, again and again, with calls.
    let mut code = Vec::new();
    while code.len() < size * 1000 {
        match d.roll(5) {
            0 => {
                code.push(0xe8);
                code.extend((d.roll(size as u64 * 40) as i32 * 16 - code.len() as i32).to_le_bytes());
            }
            1 => code.extend([0x48, 0x8b, 0x05, d.roll(200) as u8, 1, 0, 0]),
            2 => code.extend([0x48, 0x89, 0x44, 0x24, d.roll(16) as u8 * 8]),
            3 => code.extend([0x85, 0xc0, 0x0f, 0x84, d.roll(99) as u8, 0, 0, 0]),
            _ => code.extend([0x41, 0xff, 0xc0, 0xc3]),
        }
    }
    let mut exe = vec![0; 1024];
    exe[..2].copy_from_slice(b"MZ");
    exe[60] = 128;
    let part = |exe: &mut Vec<u8>, at: usize, n: u32| exe[at..at + 4].copy_from_slice(&n.to_le_bytes());
    exe[128..132].copy_from_slice(b"PE\0\0");
    exe[132..136].copy_from_slice(&[0x64, 0x86, 1, 0]);
    exe[148] = 240;
    exe[152..154].copy_from_slice(&[0x0b, 2]);
    exe[392..397].copy_from_slice(b".text");
    for (at, n) in [(400, code.len() as u32), (404, 0x1000), (408, code.len() as u32), (412, 1024), (428, 0x6000_0020)]
    {
        part(&mut exe, at, n);
    }
    exe.extend(code);
    all.push(("tool.exe".into(), exe));

    // Two kinds of texture with their smaller copies.
    for (name, block) in [("DXT1", 8usize), ("DXT5", 16)] {
        let side = 256;
        let mut t = vec![0; 128];
        t[..4].copy_from_slice(b"DDS ");
        t[12..14].copy_from_slice(&[0, 1]);
        t[16..18].copy_from_slice(&[0, 1]);
        t[28] = 9;
        t[84..88].copy_from_slice(name.as_bytes());
        let mut s = side;
        while s > 0 {
            let across = usize::div_ceil(s, 4);
            for i in 0..across * across {
                let (x, y) = (i % across, i / across);
                let c = ((x / 3 + y / 5) * 37 % 2048) as u16;
                if block == 16 {
                    t.extend([255, (y % 9) as u8, 0, 0, d.roll(4) as u8, 0, 0, 0]);
                }
                t.extend(c.to_le_bytes());
                t.extend((c / 2).to_le_bytes());
                t.extend([0xaa, (x % 7) as u8, d.roll(3) as u8, 0x55]);
            }
            s /= 2;
        }
        all.push((format!("{name}.dds"), t));
    }

    for dot in [3usize, 4] {
        let (wide, high) = (200usize, size * 2);
        let mut t = vec![0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        t.extend((wide as u16).to_le_bytes());
        t.extend((high as u16).to_le_bytes());
        t.extend([dot as u8 * 8, 0]);
        for i in 0..wide * high {
            let (x, y) = (i % wide, i / wide);
            let v = x + y * 2 + d.roll(3) as usize;
            t.extend_from_slice(&[v as u8, (v / 2) as u8, (x * y / 90) as u8, 255][..dot]);
        }
        all.push((format!("picture{dot}.tga"), t));
    }

    // Sound: a few swinging weights, one or two sides, 16 and 24 bits.
    for (sides, bits) in [(1usize, 16usize), (2, 16), (1, 24), (2, 24)] {
        let count = size * 400 / sides;
        let len = count * sides * bits / 8;
        let mut t = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0".to_vec();
        t.extend([sides as u8, 0]);
        t.extend(44_100u32.to_le_bytes());
        t.extend((44_100 * sides * bits / 8).to_le_bytes().first_chunk::<4>().unwrap());
        t.extend([(sides * bits / 8) as u8, 0, bits as u8, 0]);
        t.extend(b"data");
        t.extend((len as u32).to_le_bytes());
        let mut swing = [(1i64 << 20, 0i64), (1 << 19, 0)];
        for _ in 0..count {
            for (k, s) in swing.iter_mut().enumerate() {
                s.1 -= s.0 / (300 + k as i64 * 900);
                s.0 += s.1;
            }
            let v = (swing[0].0 + swing[1].0) / if bits == 16 { 128 } else { 1 };
            for side in 0..sides as i64 {
                let v = v / (side + 1) + d.roll(20) as i64;
                t.extend_from_slice(&v.to_le_bytes()[..bits / 8]);
            }
        }
        t.extend(b"LIST\x04\0\0\0made");
        all.push((format!("song{sides}-{bits}.wav"), t));
    }

    // Rows of numbers, four bytes each and odd ones.
    let mut rows = Vec::new();
    for i in 0..size as u32 * 60 {
        rows.extend([i, i * 3 + d.roll(4) as u32, 1000 - i % 100].into_iter().flat_map(u32::to_le_bytes));
    }
    all.push(("rows12.bin".into(), rows));
    let rows = (0..size * 100).flat_map(|i| [7, (i / 50) as u8, d.roll(9) as u8, 0, 1, (i % 5) as u8, 0]).collect();
    all.push(("rows7.bin".into(), rows));

    for name in ["photo.jpg", "round.png", "colours.png", "papers.docx", "page.pdf", "log.txt.gz"] {
        all.push((name.into(), fs::read(stored(name)).unwrap()));
    }
    // These look like something, but aren't.
    let photo = fs::read(stored("photo.jpg")).unwrap();
    all.push(("half.jpg".into(), photo[..photo.len() / 2].to_vec()));
    all.push(("wrong.docx".into(), fs::read(stored("papers.docx")).unwrap()[9000..].to_vec()));
    all.push(("only a name.dds".into(), b"DDS ".to_vec()));
    all.push(("only a name.wav".into(), b"RIFF\xff\xff\xff\xffWAVEdata\xff\xff\xff\xff".to_vec()));
    all.push(("only a name.exe".into(), b"MZ".repeat(40)));
    all.sort();
    all
}

fn write(files: &Files, to: &Path) -> PathBuf {
    let root = to.join("files");
    for (name, data) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    root
}

fn check(archive: &Path, files: &Files, options: &ExtractOptions, t: &Temp) {
    let to = t.0.join("out").join(archive.file_name().unwrap());
    let report = extract(archive, &to, options, &Control::default()).unwrap();
    assert!(report.problems.is_empty() && report.notes.is_empty(), "{report:?}");
    assert_eq!(report.files as usize, files.len());
    for (name, data) in files {
        assert!(fs::read(report.output.join(name)).unwrap() == *data, "{name} in {}", archive.display());
    }
}

fn round_trip(size: usize, strong: bool) {
    let t = Temp::new();
    let files = every_kind(size);
    let root = write(&files, &t.0);
    let password = Password::new("made up");
    for (name, password) in [("open.shoko", None), ("locked.shoko", password)] {
        let how = CreateOptions { strong, password: password.clone(), ..Default::default() };
        let archive = t.0.join(name);
        let made = create_shoko(&archive, std::slice::from_ref(&root), &how, &Control::default()).unwrap();
        assert!(made.problems.is_empty(), "{made:?}");
        check(&archive, &files, &ExtractOptions { password, ..Default::default() }, &t);
        let whole: usize = files.iter().map(|f| f.1.len()).sum();
        assert!(made.bytes_out * 10 < whole as u64 * 4, "{} of {whole}", made.bytes_out);
        // Nothing is ever written over.
        assert!(create_shoko(&archive, std::slice::from_ref(&root), &how, &Control::default()).is_err());
    }
}

#[test]
fn every_kind_comes_back() {
    round_trip(40, false);
}

#[test]
fn every_kind_comes_back_from_a_strong_one() {
    round_trip(40, true);
}

#[test]
fn bigger_ones_come_back() {
    round_trip(700, false);
}

/// Archives from the day this format was new. If one of them ever fails, whoever has a .shoko loses their files:
/// repair the code, never the archive.
#[test]
fn old_archives_open_for_ever() {
    let t = Temp::new();
    let files = every_kind(20);
    for name in ["first-quick.shoko", "first-strong.shoko", "first-locked.shoko"] {
        check(&stored(name), &files, &ExtractOptions { password: Password::new("password"), ..Default::default() }, &t);
    }
    // Version 2, with repair data. A damaged one is repaired for ever as well, to the same bytes.
    for name in ["second-quick.shoko", "second-locked.shoko"] {
        check(&stored(name), &files, &ExtractOptions { password: Password::new("password"), ..Default::default() }, &t);
        let whole = fs::read(stored(name)).unwrap();
        assert_eq!(whole[8], 2);
        let damaged = t.0.join(name);
        for at in [0, whole.len() / 2, whole.len() - 1000] {
            let mut b = whole.clone();
            b[at..at + 1000].fill(0xee);
            fs::write(&damaged, b).unwrap();
            let new = repair(&damaged, &Control::default()).unwrap().output.unwrap();
            assert!(fs::read(&new).unwrap() == whole, "{name} at {at}");
            fs::remove_file(new).unwrap();
        }
    }
}

/// Makes those archives. Only for a new version of the format, and then with a new name.
#[test]
#[ignore]
fn make_the_first_archives() {
    let t = Temp::new();
    let root = write(&every_kind(20), &t.0);
    for (name, strong, locked) in [("quick", false, false), ("strong", true, false), ("locked", false, true)] {
        let how =
            CreateOptions { strong, password: Password::new("password").filter(|_| locked), ..Default::default() };
        let to = stored(&format!("first-{name}.shoko"));
        create_shoko(&to, std::slice::from_ref(&root), &how, &Control::default()).unwrap();
    }
}

/// The same for version 2.
#[test]
#[ignore]
fn make_the_second_archives() {
    let t = Temp::new();
    let root = write(&every_kind(20), &t.0);
    for (name, locked) in [("quick", false), ("locked", true)] {
        let password = Password::new("password").filter(|_| locked);
        let how = CreateOptions { repair: true, password, ..Default::default() };
        let to = stored(&format!("second-{name}.shoko"));
        create_shoko(&to, std::slice::from_ref(&root), &how, &Control::default()).unwrap();
    }
}

#[test]
fn what_is_inside_other_files_gets_smaller() {
    let t = Temp::new();
    for (name, most) in [("photo.jpg", 85), ("round.png", 90), ("papers.docx", 85), ("page.pdf", 85)] {
        let archive = t.0.join(format!("{name}.shoko"));
        let how = CreateOptions { strong: true, ..Default::default() };
        let made = create_shoko(&archive, &[stored(name)], &how, &Control::default()).unwrap();
        assert!(made.bytes_out * 100 < made.bytes_in * most, "{name}: {} of {}", made.bytes_out, made.bytes_in);
    }
}

#[test]
fn equal_files_are_packed_once() {
    let t = Temp::new();
    let noise = Dice(3).bytes(400_000);
    let files: Files = (0..20).map(|i| (format!("{i:02}.bin"), noise.clone())).collect();
    let root = write(&files, &t.0);
    let archive = t.0.join("a.shoko");
    let made = create_shoko(&archive, &[root], &Default::default(), &Control::default()).unwrap();
    assert!(made.bytes_out < 402_000, "{}", made.bytes_out);
    check(&archive, &files, &Default::default(), &t);
}

/// Longer than the pieces big files are cut into, with an end that is a copy of the beginning.
#[test]
fn big_files_come_back() {
    const PIECE: usize = 64 << 20;
    let t = Temp::new();
    let start = Dice(9).bytes(PIECE);
    let mut big: Vec<u8> = (0..PIECE + 5_000_000).map(|i| (i / 1000) as u8 ^ (i % 13) as u8).collect();
    big.splice(0..0, start.iter().copied());
    big.extend_from_slice(&start);
    let files: Files = vec![
        ("big.bin".into(), big),
        ("exact.bin".into(), start.clone()),
        ("one more.bin".into(), [&start[..], b"x"].concat()),
        ("small.txt".into(), b"small".to_vec()),
    ];
    let root = write(&files, &t.0);
    let archive = t.0.join("a.shoko");
    let control = Control::default();
    let made = create_shoko(&archive, std::slice::from_ref(&root), &Default::default(), &control).unwrap();
    assert_eq!(control.bytes_done.load(Relaxed), made.bytes_in, "all of it shows as done");
    check(&archive, &files, &Default::default(), &t);
    let control = Control::default();
    test(&archive, &Default::default(), &control).unwrap();
    let (done, total) = (control.bytes_done.load(Relaxed), control.bytes_total.load(Relaxed));
    assert!(done.abs_diff(total) < 1000, "{done} of {total}");
}

/// Sizes no picture has, a song with one side silent for longer than its numbers would grow for ever, and an old date.
#[test]
fn odd_ones_come_back() {
    let t = Temp::new();
    let mut dice = Dice(5);
    let mut picture = vec![0; 128];
    picture[..4].copy_from_slice(b"DDS ");
    picture[12..16].copy_from_slice(&[0xff; 4]);
    picture[16..20].copy_from_slice(&[0xff; 4]);
    picture[84..88].copy_from_slice(b"DXT5");
    picture.extend(dice.bytes(9000));
    const STEPS: usize = 1_600_000;
    let mut song = Vec::with_capacity(44 + STEPS * 4);
    song.extend_from_slice(b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data");
    song.extend_from_slice(&(STEPS as u32 * 4).to_le_bytes());
    for i in 0..STEPS {
        let v = ((i as f64 * 0.05).sin() * 9000.0) as i16 + dice.roll(16) as i16;
        song.extend_from_slice(&v.to_le_bytes());
        song.extend_from_slice(&[0; 2]);
    }
    let whole = song.len() as u64;
    let files: Files = vec![("odd.dds".into(), picture), ("song.wav".into(), song), ("z.txt".into(), b"old".to_vec())];
    let root = write(&files, &t.0);
    let old = fs::File::options().write(true).open(root.join("z.txt")).unwrap();
    old.set_modified(SystemTime::UNIX_EPOCH).unwrap();
    drop(old);
    let archive = t.0.join("a.shoko");
    let made = create_shoko(&archive, &[root], &Default::default(), &Control::default()).unwrap();
    assert!(made.bytes_out * 7 < whole, "{} of {whole}", made.bytes_out);
    check(&archive, &files, &Default::default(), &t);
    let list = list(&archive, &Default::default(), &Control::default()).unwrap();
    let old = list.entries.iter().find(|e| e.name.ends_with("z.txt")).unwrap();
    assert_eq!(old.modified, Some(SystemTime::UNIX_EPOCH));
}

#[test]
fn one_file_comes_out_alone() {
    let t = Temp::new();
    let files = every_kind(40);
    let root = write(&files, &t.0);
    let archive = t.0.join("a.shoko");
    create_shoko(&archive, &[root], &Default::default(), &Control::default()).unwrap();
    for (name, data) in &files {
        let names = [format!("files/{name}")].into();
        let options = ExtractOptions { selection: Some(Selection { names, skip: 0 }), ..Default::default() };
        let (got, whole) = peek(&archive, 100 << 20, &options, &Control::default()).unwrap();
        assert!(whole && got == *data, "{name}");
    }
}

#[test]
fn a_newer_one_says_so() {
    let t = Temp::new();
    let mut b = fs::read(stored("first-quick.shoko")).unwrap();
    b[8] = 3;
    let archive = t.0.join("new.shoko");
    fs::write(&archive, b).unwrap();
    let e = list(&archive, &Default::default(), &Control::default()).unwrap_err();
    assert!(e.to_string().contains("newer Shoko"), "{e}");
}

#[test]
fn stopping_leaves_nothing() {
    let t = Temp::new();
    let root = write(&every_kind(300), &t.0);
    let archive = t.0.join("a.shoko");
    let control = Control::default();
    std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(std::time::Duration::from_millis(150));
            control.cancel();
        });
        let how = CreateOptions { strong: true, ..Default::default() };
        assert!(matches!(create_shoko(&archive, &[root], &how, &control), Err(Error::Cancelled)));
    });
    let left: Vec<_> = fs::read_dir(&t.0).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["files"]);
}

// ---------------------------------------------------------------- repair data

/// What the record at the end says, read as docs/FORMAT.md describes it.
struct Record {
    body: usize,
    shard: usize,
    sets: usize,
    spare: usize,
}

impl Record {
    fn read(b: &[u8]) -> Record {
        let r = &b[b.len() - 64..];
        assert_eq!(r[..8], *b"\x93SHOKR\r\n");
        let body = u64::from_le_bytes(r[16..24].try_into().unwrap()) as usize;
        let sets = u32::from_le_bytes(r[12..16].try_into().unwrap()) as usize;
        Record { body, shard: 1 << r[8], sets, spare: r[9].into() }
    }
    fn shards(&self) -> usize {
        self.body.div_ceil(self.shard)
    }
    fn all(&self) -> usize {
        self.shards() + self.sets * self.spare
    }
    /// The longest stretch that can always be repaired.
    fn allowance(&self) -> usize {
        (self.sets * self.spare - 1) * self.shard
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut all: Vec<String> =
        fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    all.sort();
    all
}

/// An archive with repair data in a folder of its own.
struct Guarded {
    t: Temp,
    files: Files,
    root: PathBuf,
    archive: PathBuf,
    whole: Vec<u8>,
    options: ExtractOptions,
}

impl Guarded {
    fn new(files: Files, password: Option<&str>) -> Guarded {
        let t = Temp::new();
        let root = write(&files, &t.0);
        fs::create_dir_all(&root).unwrap();
        fs::create_dir(t.0.join("a")).unwrap();
        let archive = t.0.join("a/holiday.shoko");
        let password = password.and_then(Password::new);
        let how = CreateOptions { repair: true, password: password.clone(), ..Default::default() };
        let control = Control::default();
        create_shoko(&archive, std::slice::from_ref(&root), &how, &control).unwrap();
        assert_eq!(control.bytes_done.load(Relaxed), control.bytes_total.load(Relaxed), "all of it shows as done");
        let whole = fs::read(&archive).unwrap();
        Guarded { t, files, root, archive, whole, options: ExtractOptions { password, ..Default::default() } }
    }

    fn damage(&self, how: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
        let mut b = self.whole.clone();
        how(&mut b);
        assert!(b != self.whole);
        fs::write(&self.archive, &b).unwrap();
        b
    }

    /// It comes out as it was, beside the damaged one, which stays as it is.
    fn comes_back(&self, what: &str, how: impl FnOnce(&mut Vec<u8>)) {
        let damaged = self.damage(how);
        let control = Control::default();
        let done = repair(&self.archive, &control).unwrap_or_else(|e| panic!("{what}: {e}"));
        let new = done.output.unwrap();
        assert_eq!(new.file_name().unwrap(), "holiday (repaired).shoko");
        assert!(fs::read(&new).unwrap() == self.whole, "{what}");
        assert!(fs::read(&self.archive).unwrap() == damaged, "{what}");
        assert_eq!(control.bytes_done.load(Relaxed), control.bytes_total.load(Relaxed));
        fs::remove_file(new).unwrap();
        assert_eq!(names(&self.t.0.join("a")), ["holiday.shoko"], "{what}");
    }

    /// It says why, and leaves nothing.
    fn is_lost(&self, what: &str, how: impl FnOnce(&mut Vec<u8>)) -> String {
        let damaged = self.damage(how);
        let e = repair(&self.archive, &Control::default()).map(|r| r.output).expect_err(what).to_string();
        assert!(fs::read(&self.archive).unwrap() == damaged, "{what}");
        assert_eq!(names(&self.t.0.join("a")), ["holiday.shoko"], "{what}");
        e
    }
}

fn noise(size: usize) -> Files {
    vec![("noise.bin".into(), Dice(11).bytes(size)), ("words.txt".into(), b"some words ".repeat(999))]
}

fn spoil(b: &mut [u8], seed: u64) {
    let mut d = Dice(seed);
    b.iter_mut().for_each(|b| *b ^= d.roll(255) as u8 + 1);
}

#[test]
fn damage_is_repaired_wherever_it_is() {
    let g = Guarded::new(noise(1_500_000), None);
    let r = Record::read(&g.whole);
    let extra = g.whole.len() - r.body;
    assert!(extra * 100 < r.body * 9 && r.allowance() * 100 > r.body * 4, "{extra} for {}", r.body);
    check(&g.archive, &g.files, &g.options, &g.t);

    let end = g.whole.len();
    let table = r.all() * 8;
    // One byte: in the mark, the version, where the list is, the middle, the list, and each part of the repair data.
    for at in [0, 8, 30, 63, r.body / 2, r.body - 5, r.body, r.body + 70, r.body + 64 + table + 9, end - 70, end - 1] {
        g.comes_back(&format!("byte {at}"), |b| b[at] ^= 1);
    }
    let long = r.allowance();
    for at in [0, 1, r.body / 3, r.body - long, r.body - long / 2, r.body - 1, r.body + 64, end - long] {
        g.comes_back(&format!("{long} from {at}"), |b| spoil(&mut b[at..at + long], at as u64 + 1));
        g.comes_back(&format!("64 KB from {at}"), |b| b[at..(at + 65536).min(end)].fill(0));
    }
    // A few places at once, and both the start and one of the records.
    g.comes_back("many places", |b| {
        let mut d = Dice(77);
        for _ in 0..12 {
            let at = d.roll(r.body as u64) as usize;
            b[at] ^= 0x40;
        }
    });
    g.comes_back("both starts", |b| {
        b[..64].fill(0);
        b[r.body..r.body + 64].fill(0);
    });
    // Something put behind it is left out.
    g.comes_back("longer", |b| b.extend([0; 5000]));

    let e = g.is_lost("too long", |b| spoil(&mut b[r.shard..][..long + 2 * r.shard], 5));
    assert!(e.contains("can't be saved"), "{e}");
    let e = g.is_lost("half of it", |b| b[r.body / 4..r.body / 4 * 3].fill(0));
    assert!(e.contains("can't be saved"), "{e}");
}

/// The bytes are what docs/FORMAT.md says, worked out here in the plainest way.
#[test]
fn repair_data_is_what_the_page_says() {
    use sha2::{Digest, Sha256};
    fn times(mut a: u8, mut b: u8) -> u8 {
        let mut sum = 0;
        while b > 0 {
            sum ^= if b & 1 == 1 { a } else { 0 };
            a = (a << 1) ^ if a > 127 { 0x1d } else { 0 };
            b >>= 1;
        }
        sum
    }
    let g = Guarded::new(noise(300_000), None);
    let (b, r) = (&g.whole, Record::read(&g.whole));
    assert!(r.sets > 1);
    let table = r.all() * 8;
    let from = r.body + 64 + table;
    assert_eq!(b.len(), from + r.sets * r.spare * r.shard + table + 64);
    assert_eq!(b[r.body..r.body + 64], b[b.len() - 64..]);
    assert_eq!(b[r.body + 64..from], b[b.len() - 64 - table..b.len() - 64]);
    assert_eq!(b[r.body + 24..r.body + 56], Sha256::digest(&b[r.body + 64..from])[..]);
    let shard = |n: usize| -> Vec<u8> {
        let mut s = match n.checked_sub(r.shards()) {
            None => b[n * r.shard..((n + 1) * r.shard).min(r.body)].to_vec(),
            Some(n) => b[from + n * r.shard..][..r.shard].to_vec(),
        };
        assert_eq!(b[r.body + 64 + n * 8..][..8], Sha256::digest(&s)[..8], "{n}");
        s.resize(r.shard, 0);
        s
    };
    for n in r.shards()..r.all() {
        let mut sum = vec![0; r.shard];
        for other in (n % r.sets..r.shards()).step_by(r.sets) {
            let by = (n / r.sets) as u8 ^ (other / r.sets) as u8;
            let by = (1..=255).find(|v| times(*v, by) == 1).unwrap();
            sum.iter_mut().zip(shard(other)).for_each(|(s, v)| *s ^= times(v, by));
        }
        assert!(sum == shard(n), "{n}");
    }
}

/// Without repair data nothing changes, and with it only the version and what comes behind.
#[test]
fn without_repair_data_it_stays_version_1() {
    let g = Guarded::new(every_kind(40), None);
    let plain = g.t.0.join("plain.shoko");
    create_shoko(&plain, std::slice::from_ref(&g.root), &Default::default(), &Control::default()).unwrap();
    let plain = fs::read(plain).unwrap();
    assert_eq!((plain[8], g.whole[8], Record::read(&g.whole).body), (1, 2, plain.len()));
    assert!(plain[..8] == g.whole[..8] && plain[9..60] == g.whole[9..60] && plain[64..] == g.whole[64..plain.len()]);
    // And there is nothing to repair it with.
    let g = Guarded { whole: plain, ..g };
    let e = g.is_lost("version 1", |b| b[100] ^= 1);
    assert!(e.contains("without repair data"), "{e}");
}

#[test]
fn a_cut_off_end_is_made_again() {
    let g = Guarded::new(noise(400_000), None);
    let r = Record::read(&g.whole);
    let sums = r.body + 64 + r.all() * 8;
    for left in [g.whole.len() - 1, g.whole.len() - 70, (r.body + g.whole.len()) / 2, sums] {
        g.comes_back(&format!("{left} left"), |b| b.truncate(left));
        // Until then it opens as always.
        check(&g.archive, &g.files, &g.options, &g.t);
        fs::remove_dir_all(g.t.0.join("out")).unwrap();
        let found = test(&g.archive, &g.options, &Control::default()).unwrap();
        assert!(found.repairable && found.problems.len() == 1, "{left}: {found:?}");
    }
    // Nothing says any more what is right. The files still come out.
    let e = g.is_lost("no sums", |b| b.truncate(r.body + 64));
    assert!(e.contains("the repair data with it"), "{e}");
    check(&g.archive, &g.files, &g.options, &g.t);
    for left in [r.body, r.body - 1, r.body / 2, 64, 10, 0] {
        g.is_lost(&format!("{left} left"), |b| b.truncate(left));
    }
}

#[test]
fn damage_says_that_it_can_be_repaired() {
    for password in [None, Some("made up")] {
        let g = Guarded::new(noise(400_000), password);
        let r = Record::read(&g.whole);
        assert!(test(&g.archive, &g.options, &Control::default()).unwrap().problems.is_empty());
        assert!(repair(&g.archive, &Control::default()).unwrap().output.is_none(), "nothing to do");
        assert_eq!(names(&g.t.0.join("a")), ["holiday.shoko"]);
        // The start, its version, and the list: it doesn't even open.
        for at in [3, 8, 20, 33, r.body - 9] {
            g.damage(|b| b[at] ^= 0x10);
            let e = list(&g.archive, &g.options, &Control::default()).unwrap_err();
            assert!(matches!(e, Error::Repairable(_)) && e.to_string().contains("repair data"), "{at}: {e}");
            assert!(matches!(test(&g.archive, &g.options, &Control::default()), Err(Error::Repairable(_))));
        }
        g.damage(|b| b[r.body / 2] ^= 1);
        let found = test(&g.archive, &g.options, &Control::default()).unwrap();
        assert!(found.repairable && found.problems.last().unwrap().contains("repair data"), "{found:?}");
        let out = extract(&g.archive, &g.t.0.join("some"), &g.options, &Control::default()).unwrap();
        assert!(out.repairable && out.files > 0, "{out:?}");
        // The repair data itself. Unpacking doesn't need it.
        g.damage(|b| b[r.body + 64 + r.all() * 8 + 5] ^= 1);
        let found = test(&g.archive, &g.options, &Control::default()).unwrap();
        assert!(found.repairable && found.problems.len() == 1, "{found:?}");
        assert!(!extract(&g.archive, &g.t.0.join("all"), &g.options, &Control::default()).unwrap().repairable);
    }
}

/// Repairing needs no password. A wrong one is still a wrong one.
#[test]
fn locked_ones_are_repaired_without_the_password() {
    let g = Guarded::new(noise(400_000), Some("made up"));
    let r = Record::read(&g.whole);
    let wrong = ExtractOptions { password: Password::new("other"), ..Default::default() };
    for options in [wrong, ExtractOptions::default()] {
        let e = list(&g.archive, &options, &Control::default()).unwrap_err();
        assert!(matches!(e, Error::Password { wrong } if wrong == options.password.is_some()), "{e}");
    }
    for at in [0, r.body / 2, r.body - 3000] {
        g.comes_back(&format!("locked, {at}"), |b| spoil(&mut b[at..at + 3000], 3));
    }
    fs::write(&g.archive, &g.whole).unwrap();
    check(&g.archive, &g.files, &g.options, &g.t);
}

#[test]
fn archives_in_parts_are_repaired_in_parts() {
    let t = Temp::new();
    let files = noise(700_000);
    let root = write(&files, &t.0);
    let dir = t.0.join("a");
    fs::create_dir(&dir).unwrap();
    let how = CreateOptions { repair: true, split: Some(100_000), ..Default::default() };
    let made = create_shoko(&dir.join("a.shoko"), &[root], &how, &Control::default()).unwrap();
    assert!(made.parts > 6);
    check(&made.output, &files, &Default::default(), &t);
    let part = |n: usize| dir.join(format!("a.shoko.{n:03}"));
    let whole: Vec<Vec<u8>> = (1..=made.parts).map(|n| fs::read(part(n)).unwrap()).collect();
    let comes_back = |what: &str| {
        // Any part will do.
        let new = repair(&part(2), &Control::default()).unwrap_or_else(|e| panic!("{what}: {e}")).output.unwrap();
        assert_eq!(new, dir.join("a (repaired).shoko.001"));
        for (i, whole) in whole.iter().enumerate() {
            let one = dir.join(format!("a (repaired).shoko.{:03}", i + 1));
            assert!(fs::read(&one).unwrap() == *whole, "{what}, part {}", i + 1);
            fs::remove_file(one).unwrap();
        }
        assert_eq!(names(&dir).len(), made.parts, "{what}");
        whole.iter().enumerate().for_each(|(i, b)| fs::write(part(i + 1), b).unwrap());
    };
    for n in [1, 3, made.parts] {
        let mut b = whole[n - 1].clone();
        let from = b.len() / 2;
        spoil(&mut b[from..(from + 9000).min(whole[n - 1].len())], 9);
        fs::write(part(n), b).unwrap();
        comes_back(&format!("damage in part {n}"));
    }
    // What is behind a part that is too short is still found.
    fs::write(part(2), &whole[1][..90_000]).unwrap();
    comes_back("a short part");
    // A whole one is too much.
    fs::rename(part(3), t.0.join("away")).unwrap();
    let e = repair(&part(1), &Control::default()).unwrap_err();
    assert!(matches!(&e, Error::Missing(name) if name == "a.shoko.003"), "{e}");
    assert_eq!(names(&dir).len(), made.parts - 1);
}

#[test]
fn tiny_ones_are_repaired() {
    for files in [vec![], vec![("one".into(), vec![7])], vec![("empty".into(), vec![])]] {
        let g = Guarded::new(files, None);
        let r = Record::read(&g.whole);
        assert!(g.whole.len() < 4000, "{}", g.whole.len());
        for at in 0..g.whole.len() {
            if at % 97 == 0 || at < 70 || at.abs_diff(r.body) < 3 {
                g.comes_back(&format!("tiny, {at}"), |b| b[at] ^= 0x81);
            }
        }
        g.comes_back("all of it but the repair data", |b| b[..r.body].fill(0));
        g.is_lost("nothing left", |b| b.fill(0));
    }
}

/// Changing an archive makes its repair data again.
#[test]
fn a_changed_archive_keeps_its_repair_data() {
    let g = Guarded::new(noise(200_000), None);
    let new = g.t.0.join("new.txt");
    fs::write(&new, "new").unwrap();
    let change = Change { add: vec![new], ..Default::default() };
    edit(&g.archive, &change, &g.options, &Control::default()).unwrap();
    let whole = fs::read(&g.archive).unwrap();
    assert!(whole[8] == 2 && whole != g.whole);
    let found = test(&g.archive, &g.options, &Control::default()).unwrap();
    assert!(found.problems.is_empty() && found.files as usize == g.files.len() + 1, "{found:?}");
    let g = Guarded { whole, ..g };
    g.comes_back("changed", |b| b[5000..9000].fill(1));
    // A damaged one can't be changed, and stays.
    let damaged = g.damage(|b| b[5000..9000].fill(1));
    let change = Change { remove: ["new.txt".into()].into(), ..Default::default() };
    assert!(edit(&g.archive, &change, &g.options, &Control::default()).is_err());
    assert!(fs::read(&g.archive).unwrap() == damaged);
}

/// Records that were made to do harm, with the right checksum.
#[test]
fn harmful_records_do_nothing() {
    let g = Guarded::new(noise(100_000), None);
    let r = Record::read(&g.whole);
    let end = g.whole.len();
    let with = |b: &mut Vec<u8>, change: &dyn Fn(&mut [u8])| {
        for at in [r.body, end - 64] {
            let record = &mut b[at..at + 64];
            change(record);
            let sum = crc32fast::hash(&record[..60]);
            record[60..].copy_from_slice(&sum.to_le_bytes());
        }
        b[r.body / 2] ^= 1;
    };
    let long = |at: usize, n: u64| move |b: &mut [u8]| b[at..at + 8].copy_from_slice(&n.to_le_bytes());
    type Change = Box<dyn Fn(&mut [u8])>;
    let changes: Vec<Change> = vec![
        Box::new(|b| b[8] = 20),
        Box::new(|b| b[8] = 64),
        Box::new(|b| b[9] = 0),
        Box::new(|b| b[9] = 255),
        Box::new(|b| b[12..16].fill(0)),
        Box::new(|b| b[12..16].fill(255)),
        Box::new(|b| b[12] = 50),
        Box::new(long(16, 0)),
        Box::new(long(16, u64::MAX)),
        Box::new(long(16, 1 << 43)),
        Box::new(long(16, r.body as u64 - 1)),
        Box::new(long(16, r.body as u64 + 1)),
        // The numbers fit, but the sum of the sums doesn't.
        Box::new(|b| b[30] ^= 1),
    ];
    for (i, change) in changes.iter().enumerate() {
        g.is_lost(&format!("change {i}"), |b| with(b, change));
        let _ = list(&g.archive, &g.options, &Control::default());
        let _ = test(&g.archive, &g.options, &Control::default());
    }
    // An archive in another one has records too, but not at the end of the file.
    let mut two = fs::read(stored("first-quick.shoko")).unwrap();
    two.extend(&g.whole);
    fs::write(&g.archive, two).unwrap();
    assert!(repair(&g.archive, &Control::default()).is_err());
}

#[test]
fn stopping_a_repair_leaves_nothing() {
    let g = Guarded::new(noise(3_000_000), None);
    g.damage(|b| b[1_000_000..1_050_000].fill(9));
    for after in [0, 20, 60, 120] {
        let control = Control::default();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(std::time::Duration::from_millis(after));
                control.cancel();
            });
            match repair(&g.archive, &control) {
                Err(Error::Cancelled) => {}
                Ok(done) => fs::remove_file(done.output.unwrap()).unwrap(),
                Err(e) => panic!("{e}"),
            }
        });
        assert_eq!(names(&g.t.0.join("a")), ["holiday.shoko"]);
    }
}

#[test]
fn a_new_one_never_replaces_another() {
    let g = Guarded::new(noise(50_000), None);
    g.damage(|b| b[99] ^= 1);
    fs::write(g.t.0.join("a/holiday (repaired).shoko"), "mine").unwrap();
    let new = repair(&g.archive, &Control::default()).unwrap().output.unwrap();
    assert_eq!(new.file_name().unwrap(), "holiday (repaired) (2).shoko");
    assert_eq!(fs::read(g.t.0.join("a/holiday (repaired).shoko")).unwrap(), b"mine");
    assert!(repair(&stored("photo.jpg"), &Control::default()).is_err());
}
