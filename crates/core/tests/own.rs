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
    b[8] = 2;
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
