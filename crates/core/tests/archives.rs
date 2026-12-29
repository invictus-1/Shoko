// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! End-to-end tests: round trips, hostile archives, and random corruption.

use sevenz_rust2::{ArchiveEntry, ArchiveWriter, encoder_options::Lzma2Options};
use shoko_core::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

type Make = fn(&Path, &[PathBuf], &CreateOptions, &Control) -> Result<CreateReport>;

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("shoko-test-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
    fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Repeatable pseudo-random bytes.
fn noise(len: usize, mut seed: u64) -> Vec<u8> {
    let mut step = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    (0..len).map(|_| (step() >> 24) as u8).collect()
}

fn tree(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
    let mut all = Vec::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let name = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
            if path.is_dir() {
                all.push((name, None));
                stack.push(path);
            } else {
                all.push((name, Some(fs::read(path).unwrap())));
            }
        }
    }
    all.sort();
    all
}

fn sample(t: &Temp) -> PathBuf {
    let root = t.join("サンプル v1.2");
    fs::create_dir_all(root.join("empty")).unwrap();
    fs::create_dir_all(root.join("deep/er")).unwrap();
    fs::write(root.join("zero.bin"), b"").unwrap();
    fs::write(root.join("deep/er/ソフト.txt"), "こんにちは".repeat(1000)).unwrap();
    fs::write(root.join(format!("deep/{}.txt", "long".repeat(40))), b"long name").unwrap();
    fs::write(root.join("noise.bin"), noise(11_000_003, 7)).unwrap();
    fs::write(root.join("text.log"), "the same line again\n".repeat(700_000)).unwrap();
    // Exact multiples of both block sizes, where off-by-one mistakes live.
    fs::write(root.join("exact.bin"), noise(8 << 20, 9)).unwrap();
    fs::write(root.join("exact-one.bin"), noise(4 << 20, 10)).unwrap();
    for i in 0..700 {
        fs::write(root.join(format!("small-{i}.txt")), noise(i * 7, i as u64 + 1)).unwrap();
    }
    root
}

fn x(archive: &Path, to: &Path, options: &ExtractOptions) -> Result<Report> {
    extract(archive, to, options, &Control::default())
}

fn direct() -> ExtractOptions {
    ExtractOptions { destination: Destination::Direct, ..Default::default() }
}

#[test]
fn a_zip_round_trips() {
    round_trips("a.zip", create_zip);
}

#[test]
fn a_7z_round_trips() {
    round_trips("a.7z", create_7z);
}

#[test]
fn a_shoko_round_trips() {
    round_trips("a.shoko", create_shoko);
}

#[test]
fn a_tar_zst_round_trips() {
    let (t, root) = round_trips("a.tar.zst", create_fast);
    let want = tree(&root);
    // The indexed file must be an ordinary .tar.zst for everyone else.
    let plain = zstd::stream::decode_all(fs::File::open(t.join("a.tar.zst")).unwrap()).unwrap();
    fs::write(t.join("plain.tar"), &plain).unwrap();
    fs::write(t.join("plain.tar.zst"), zstd::bulk::compress(&plain, 1).unwrap()).unwrap();
    for name in ["plain.tar", "plain.tar.zst"] {
        assert!(!list(&t.join(name), &ExtractOptions::default(), &Control::default()).unwrap().instant);
        assert_eq!(tree(&x(&t.join(name), &t.join("s"), &ExtractOptions::default()).unwrap().output), want);
    }
}

/// Gives back its folder, and the one that was packed.
fn round_trips(name: &str, make: Make) -> (Temp, PathBuf) {
    let t = Temp::new();
    let root = sample(&t);
    let want = tree(&root);
    let archive = t.join(name);
    let made: CreateReport =
        make(&archive, std::slice::from_ref(&root), &CreateOptions::default(), &Control::default()).unwrap();
    assert!(made.problems.is_empty(), "{:?}", made.problems);
    assert_eq!(made.files, 707);

    let listing = list(&archive, &ExtractOptions::default(), &Control::default()).unwrap();
    assert!(listing.instant);
    assert_eq!(listing.entries.len(), want.len() + 1);
    assert_eq!(test(&archive, &ExtractOptions::default(), &Control::default()).unwrap().files, 707);

    let out = t.join(&format!("out-{name}"));
    let report = x(&archive, &out, &ExtractOptions::default()).unwrap();
    assert!(report.problems.is_empty() && report.notes.is_empty(), "{report:?}");
    assert_eq!(report.output.file_name(), root.file_name(), "single folder is used as is");
    assert_eq!(tree(&report.output), want);
    let time = |p: &Path| fs::metadata(p.join("text.log")).unwrap().modified().unwrap();
    assert!(time(&root).duration_since(time(&report.output)).unwrap().as_secs() < 2);

    // A second time must not touch the first result.
    assert!(x(&archive, &out, &ExtractOptions::default()).unwrap().output.ends_with("サンプル v1.2 (2)"));
    assert_eq!(fs::read_dir(&out).unwrap().count(), 2, "no leftovers");
    (t, root)
}

fn zip_with(path: &Path, entries: &[(&[u8], &[u8])]) {
    let mut zip = rawzip::ZipArchiveWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        let file = zip.new_file(rawzip::path::EntryPath::verbatim(*name));
        let (mut e, config) = file.start().unwrap();
        let mut w = config.wrap(&mut e);
        std::io::Write::write_all(&mut w, data).unwrap();
        let (_, d) = w.finish().unwrap();
        e.finish(d).unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn hostile_zip_stays_inside() {
    let t = Temp::new();
    let archive = t.join("evil.zip");
    zip_with(
        &archive,
        &[
            (b"../escape.txt", b"x"),
            (b"a/..\\..\\escape.txt", b"x"),
            (b"C:\\escape.txt", b"x"),
            (b"\\\\server\\share\\escape.txt", b"x"),
            (b"/escape.txt", b"x"),
            (b"ok.txt", b"fine"),
            (b"OK.txt", b"same name, other case"),
            (b"ok.txt:hidden", b"stream"),
            (b"NUL.txt", b"device"),
        ],
    );
    for conflict in [Conflict::Rename, Conflict::Overwrite, Conflict::Skip] {
        let out = t.join(&format!("out/{conflict:?}"));
        let report = x(&archive, &out, &ExtractOptions { conflict, ..direct() }).unwrap();
        assert_eq!(report.problems.len(), 5, "{:?}", report.problems);
        assert_eq!(report.files, 4);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 4, "{:?}", tree(&out));
        assert_eq!(
            fs::read_dir(t.join("out")).unwrap().count(),
            tree(&t.join("out")).iter().filter(|e| !e.0.contains('/')).count()
        );
    }
    assert!(!tree(&t.0).iter().any(|(n, _)| n.contains("escape")));
}

/// Entries that only differ by case are unpacked at the same moment by different threads.
#[test]
fn equal_names_never_overwrite_each_other() {
    let t = Temp::new();
    let archive = t.join("same.zip");
    let names: [&[u8]; 8] =
        [b"a.txt", b"A.txt", b"a.TXT", b"A.TXT", b"a (2).txt", b"a.txt.partial", b"A.txt.partial", b"a (3).txt"];
    let entries: Vec<_> = names.iter().enumerate().map(|(i, n)| (*n, &b"01234567"[i..i + 1])).collect();
    zip_with(&archive, &entries);
    for round in 0..60 {
        for conflict in [Conflict::Rename, Conflict::Overwrite, Conflict::Skip] {
            let out = t.join(&format!("{round}{conflict:?}"));
            x(&archive, &out, &ExtractOptions { conflict, ..direct() }).unwrap();
            let mut found: Vec<u8> = tree(&out).into_iter().flat_map(|(_, data)| data.unwrap()).collect();
            found.sort();
            assert_eq!(found, b"01234567", "{conflict:?} round {round}");
        }
    }
}

#[test]
fn only_the_selection_is_unpacked() {
    let t = Temp::new();
    zip_with(
        &t.join("s.zip"),
        &[(b"a/b/one.txt", b"1"), (b"a/b/c/two.txt", b"2"), (b"a/bb.txt", b"3"), (b"../x", b"4")],
    );
    let selection = Some(Selection { names: ["a/b".to_owned()].into(), skip: 1 });
    let report = x(&t.join("s.zip"), &t.join("o"), &ExtractOptions { selection, ..direct() }).unwrap();
    assert_eq!((report.files, report.problems.len()), (2, 0));
    assert!(t.join("o/b/one.txt").exists() && t.join("o/b/c/two.txt").exists());
}

#[test]
fn japanese_names_decode() {
    let t = Temp::new();
    // "ソフト/表示.txt" in Shift-JIS: both ソ and 表 contain a raw backslash byte.
    zip_with(&t.join("j.zip"), &[(b"\x83\x5c\x83\x74\x83\x67/\x95\x5c\x8e\xa6.txt", b"x")]);
    let report = x(&t.join("j.zip"), &t.join("o"), &ExtractOptions::default()).unwrap();
    assert!(report.output.join("表示.txt").exists() && report.output.ends_with("ソフト"), "{report:?}");
}

#[test]
fn loose_files_get_a_folder_and_conflicts_are_safe() {
    let t = Temp::new();
    zip_with(&t.join("v1.5.zip"), &[(b"a.txt", b"new"), (b"b.txt", b"new")]);
    let out = t.join("o");
    assert!(x(&t.join("v1.5.zip"), &out, &ExtractOptions::default()).unwrap().output.ends_with("v1.5"));
    fs::write(out.join("a.txt"), b"old").unwrap();
    let run = |conflict| x(&t.join("v1.5.zip"), &out, &ExtractOptions { conflict, ..direct() }).unwrap();
    run(Conflict::Skip);
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"old");
    run(Conflict::Rename);
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"old");
    assert_eq!(fs::read(out.join("a (2).txt")).unwrap(), b"new");
    run(Conflict::Overwrite);
    assert_eq!(fs::read(out.join("a.txt")).unwrap(), b"new");
}

#[test]
fn bombs_are_stopped() {
    let t = Temp::new();
    fs::write(t.join("zeros"), vec![0; 64 << 20]).unwrap();
    let limits = Limits { ratio_floor: 1 << 20, ..Default::default() };
    let options = ExtractOptions { limits, ..Default::default() };
    for (name, make) in
        [("b.zip", create_zip as fn(&_, &_, &_, &_) -> Result<_>), ("b.7z", create_7z), ("b.tar.zst", create_fast)]
    {
        make(&t.join(name), &[t.join("zeros")], &CreateOptions::default(), &Control::default()).unwrap();
        assert!(matches!(x(&t.join(name), &t.join("o"), &options), Err(Error::Bomb(_))), "{name}");
        // Looking and checking fill nothing, and whoever knows the archive can go on.
        list(&t.join(name), &options, &Control::default()).unwrap();
        assert_eq!(test(&t.join(name), &options, &Control::default()).unwrap().files, 1);
        let mut sure = options.clone();
        sure.limits.any_ratio();
        assert_eq!(x(&t.join(name), &t.join("sure"), &sure).unwrap().files, 1);
        assert_eq!(fs::read_dir(t.join("o")).unwrap().count(), 0, "nothing left behind");
    }
}

#[test]
fn wrong_contents_are_refused() {
    let t = Temp::new();
    zip_with(&t.join("real.zip"), &[(b"a", b"x")]);
    fs::copy(t.join("real.zip"), t.join("fake.tar.zst")).unwrap();
    fs::write(t.join("fake.zip"), b"NTFS image pretending").unwrap();
    for name in ["fake.tar.zst", "fake.zip"] {
        assert!(matches!(x(&t.join(name), &t.0, &direct()), Err(Error::Unsupported(_))));
    }
}

#[test]
fn links_in_tar_are_not_created() {
    let t = Temp::new();
    let mut b = tar::Builder::new(fs::File::create(t.join("l.tar")).unwrap());
    for kind in [tar::EntryType::Symlink, tar::EntryType::Link] {
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(kind);
        h.set_size(0);
        b.append_link(&mut h, "link", "C:/Windows").unwrap();
    }
    let mut h = tar::Header::new_gnu();
    h.set_size(2);
    b.append_data(&mut h, "link/file", &b"hi"[..]).unwrap();
    b.finish().unwrap();
    let report = x(&t.join("l.tar"), &t.join("o"), &direct()).unwrap();
    assert_eq!((report.problems.len(), report.files), (2, 1));
    assert_eq!(fs::read(t.join("o/link/file")).unwrap(), b"hi");
}

#[test]
fn hostile_7z_stays_inside() {
    let t = Temp::new();
    let mut z = ArchiveWriter::create(t.join("evil.7z")).unwrap();
    for name in ["../escape.txt", "C:\\escape.txt", "/escape.txt", "ok.txt", "OK.txt", "link"] {
        let mut entry = ArchiveEntry::new_file(name);
        entry.has_windows_attributes = name == "link";
        entry.windows_attributes = 0xA1FF_8000;
        // Dates far outside what Windows can hold must not matter.
        entry.has_last_modified_date = true;
        entry.last_modified_date = u64::MAX.into();
        z.push_archive_entry(entry, Some(&b"C:/Windows"[..])).unwrap();
    }
    z.push_archive_entry(ArchiveEntry::new_directory("../escape"), None::<&[u8]>).unwrap();
    z.finish().unwrap();
    let report = x(&t.join("evil.7z"), &t.join("o"), &direct()).unwrap();
    assert_eq!((report.problems.len(), report.files), (5, 2), "{report:?}");
    assert_eq!(fs::read_dir(t.join("o")).unwrap().count(), 2);
    assert!(!tree(&t.0).iter().any(|(n, _)| n.contains("escape")));
}

#[test]
fn big_files_in_a_quick_7z_are_complete() {
    big_files_in_7z_are_complete(1);
}

#[test]
fn big_files_in_a_small_7z_are_complete() {
    big_files_in_7z_are_complete(9);
}

/// Files bigger than a solid block take their own route into the archive.
fn big_files_in_7z_are_complete(lzma_level: u32) {
    let t = Temp::new();
    let root = t.join("big");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("noise.mp4"), noise(40_000_001, 5)).unwrap();
    fs::write(root.join("text.log"), (0..2_900_000).map(|i| format!("{i} ")).collect::<String>()).unwrap();
    fs::write(root.join("tool.exe"), noise(3_000, 6).repeat(500)).unwrap();
    fs::write(root.join("photo.jpg"), noise(900_000, 8)).unwrap();
    fs::write(root.join("self.dll"), fs::read(std::env::current_exe().unwrap()).unwrap()).unwrap();
    fs::write(root.join("notes.txt"), (0..9_000).map(|i| format!("note {} ", i * i)).collect::<String>()).unwrap();
    let options = CreateOptions { lzma_level, ..Default::default() };
    let archive = t.join(&format!("{lzma_level}.7z"));
    let made = create_7z(&archive, std::slice::from_ref(&root), &options, &Control::default()).unwrap();
    assert!(made.problems.is_empty(), "{made:?}");
    assert!(tree(&x(&archive, &t.join("o"), &ExtractOptions::default()).unwrap().output) == tree(&root));
}

#[test]
fn passwords() {
    let t = Temp::new();
    let root = t.join("secret");
    fs::create_dir_all(root.join("empty")).unwrap();
    let marker = b"PLAINTEXT-MARKER";
    fs::write(root.join("private-name.txt"), marker).unwrap();
    fs::write(root.join("none.txt"), b"").unwrap();
    // Stored, streamed and program data each take their own route and must all be locked.
    let spread = |len, seed| {
        let mut data = noise(len, seed);
        data.as_chunks_mut::<4096>().0.iter_mut().for_each(|c| c[..marker.len()].copy_from_slice(marker));
        data
    };
    fs::write(root.join("photo.jpg"), spread(300_000, 1)).unwrap();
    fs::write(root.join("tool.exe"), spread(300_000, 2)).unwrap();
    fs::write(root.join("video.mp4"), spread(17 << 20, 3)).unwrap();
    for i in 0..40 {
        fs::write(root.join(format!("{i}.txt")), format!("{i}").repeat(i * 10)).unwrap();
    }
    let want = tree(&root);
    let key = Password::new("パス word");
    let options = |password| ExtractOptions { password, ..Default::default() };
    let makers: [(&str, Make); 3] = [("p.zip", create_zip), ("p.7z", create_7z), ("p.shoko", create_shoko)];
    for (name, make) in makers {
        let archive = t.join(name);
        let how = CreateOptions { lzma_level: 1, password: key.clone(), ..Default::default() };
        make(&archive, std::slice::from_ref(&root), &how, &Control::default()).unwrap();
        let raw = fs::read(&archive).unwrap();
        let has = |text: &[u8]| raw.windows(text.len()).any(|w| w == text);
        assert!(!has(marker), "{name} contains readable data");
        if name != "p.zip" {
            let wide: Vec<u8> = "private-name".encode_utf16().flat_map(u16::to_le_bytes).collect();
            assert!(!has(b"private-name") && !has(&wide), "{name} hides names");
            let none = list(&archive, &options(None), &Control::default());
            assert!(matches!(none, Err(Error::Password { wrong: false })));
        }
        for (password, expect_wrong) in [(None, false), (Password::new("wrong"), true)] {
            let refused = x(&archive, &t.join("refused"), &options(password));
            assert!(matches!(refused, Err(Error::Password { wrong }) if wrong == expect_wrong), "{name}");
            assert_eq!(fs::read_dir(t.join("refused")).unwrap().count(), 0, "nothing left behind");
        }
        let report = x(&archive, &t.join("o"), &options(key.clone())).unwrap();
        assert!(report.problems.is_empty(), "{report:?}");
        assert!(tree(&report.output) == want, "{name}");

        // Tampering with encrypted data must not go unnoticed.
        let mut bad = raw.clone();
        let middle = bad.len() / 2;
        bad[middle] ^= 1;
        fs::write(&archive, bad).unwrap();
        assert_eq!(x(&archive, &t.join("bad"), &options(key.clone())).unwrap().problems.len(), 1, "{name}");
    }
    let how = CreateOptions { password: key.clone(), ..Default::default() };
    assert!(create_fast(&t.join("p.tar.zst"), &[root], &how, &Control::default()).is_err());
    assert!(!t.join("p.tar.zst").exists());
    assert!(!format!("{key:?}").contains("パス"));
}

/// Equal files must not look equal in a locked 7z, whether packed in groups or on their own.
#[test]
fn a_locked_7z_never_shows_equal_files() {
    let t = Temp::new();
    let root = t.join("twins");
    fs::create_dir(&root).unwrap();
    for (name, size, seed) in [("small", 5 << 20, 1), ("big", 17 << 20, 2)] {
        for twin in ["a", "b"] {
            fs::write(root.join(format!("{name}-{twin}.mp4")), noise(size, seed)).unwrap();
        }
    }
    let repeats = |password: Option<Password>| {
        let how = CreateOptions { lzma_level: 1, password, ..Default::default() };
        let archive = t.join("twins.7z");
        create_7z(&archive, std::slice::from_ref(&root), &how, &Control::default()).unwrap();
        let raw = fs::read(&archive).unwrap();
        let _ = fs::remove_file(&archive);
        // The start of a 7z is 32 bytes long, everything after it lies on steps of 16.
        let pieces = || raw[32..].as_chunks::<16>().0.iter();
        let some: std::collections::HashSet<_> = pieces().step_by(4096).collect();
        pieces().filter(|p| some.contains(p)).count() - some.len()
    };
    assert!(repeats(None) > 300, "without a password they do look equal, so this test can see it");
    assert_eq!(repeats(Password::new("made up")), 0);
}

/// Old zip encryption, with a Shift-JIS password.
#[test]
fn old_zip_passwords_open() {
    let t = Temp::new();
    let mut zip = rawzip::ZipArchiveWriter::new(fs::File::create(t.join("old.zip")).unwrap());
    for (n, name) in ["a.txt", "b.txt", "c.txt", "d.txt"].into_iter().enumerate() {
        let (mut e, config) = zip.new_file(name).encrypted(true).start().unwrap();
        let check = (e.last_modified_dos().packed_time() >> 8) as u8;
        let lock = rawzip::zipcrypto::Encryptor::new(&mut e, &[0x83, 0x70, 0x83, 0x58], [n as u8; 11], check).unwrap();
        let mut w = config.wrap(lock);
        std::io::Write::write_all(&mut w, name.as_bytes()).unwrap();
        let (_, d) = w.finish().unwrap();
        e.finish(d).unwrap();
    }
    zip.finish().unwrap();
    let open =
        |text| x(&t.join("old.zip"), &t.join("o"), &ExtractOptions { password: Password::new(text), ..direct() });
    assert!(matches!(open("nope"), Err(Error::Password { wrong: true })));
    // One wrong password in 256 looks right at first. It must still be called wrong.
    for n in 0..1500 {
        let options = ExtractOptions { password: Password::new(&n.to_string()), ..direct() };
        let result = test(&t.join("old.zip"), &options, &Control::default());
        assert!(matches!(result, Err(Error::Password { wrong: true })), "{n}: {result:?}");
    }
    let report = open("パス").unwrap();
    assert_eq!((report.files, report.problems.len()), (4, 0), "{report:?}");
    assert_eq!(fs::read(t.join("o/b.txt")).unwrap(), b"b.txt");

    // Only a damaged file is wanted. The others show that the password is right.
    let mut bytes = fs::read(t.join("old.zip")).unwrap();
    let data = bytes.windows(5).position(|w| w == b"a.txt").unwrap() + 5 + 12;
    bytes[data] ^= 1;
    fs::write(t.join("old.zip"), bytes).unwrap();
    let options = ExtractOptions {
        password: Password::new("パス"),
        selection: Some(Selection { names: ["a.txt".to_owned()].into(), skip: 0 }),
        ..direct()
    };
    let report = x(&t.join("old.zip"), &t.join("bad"), &options).unwrap();
    assert_eq!((report.files, report.problems.len()), (0, 1), "{report:?}");
}

/// One long LZMA2 stream made of many pieces, as 7-Zip writes them.
#[test]
fn long_7z_streams_are_split_correctly() {
    let t = Temp::new();
    let mut z = ArchiveWriter::create(t.join("s.7z")).unwrap();
    z.set_content_methods(vec![Lzma2Options::from_level_mt(1, 8, 5 << 20).into()]);
    let text = |i: usize| format!("file {i} says the same thing again\n").repeat(40_000 * i + 5);
    let want: Vec<_> = (0..12).map(|i| (format!("{i:02}.txt"), Some(text(i).into_bytes()))).collect();
    let entries = want.iter().map(|w| ArchiveEntry::new_file(&w.0)).collect();
    let readers = want.iter().map(|w| w.1.as_deref().unwrap().into()).collect();
    z.push_archive_entries::<&[u8]>(entries, readers).unwrap();
    z.finish().unwrap();
    let report = x(&t.join("s.7z"), &t.join("o"), &direct()).unwrap();
    assert!(report.problems.is_empty(), "{report:?}");
    assert!(tree(&t.join("o")) == want);

    for pick in ["03.txt", "11.txt"] {
        let selection = Some(Selection { names: [pick.to_owned()].into(), skip: 0 });
        let report = x(&t.join("s.7z"), &t.join(pick), &ExtractOptions { selection, ..direct() }).unwrap();
        assert_eq!((report.files, report.problems.len()), (1, 0), "{report:?}");
        assert!(tree(&t.join(pick))[0] == *want.iter().find(|w| w.0 == pick).unwrap());
    }

    // Damage in the middle: everything before it survives, everything lost is named.
    let mut bad = fs::read(t.join("s.7z")).unwrap();
    let middle = bad.len() / 2;
    bad[middle..middle + 50].fill(0x55);
    fs::write(t.join("bad.7z"), bad).unwrap();
    let report = x(&t.join("bad.7z"), &t.join("b"), &direct()).unwrap();
    assert!(report.files > 2 && !report.problems.is_empty(), "{report:?}");
    assert_eq!(report.files as usize + report.problems.len(), 12);
    assert!(tree(&t.join("b")).iter().all(|f| want.contains(f)));
}

#[cfg(windows)]
#[test]
fn junctions_are_not_followed_and_web_mark_is_kept() {
    let t = Temp::new();
    let (out, outside) = (t.join("o"), t.join("outside"));
    fs::create_dir_all(&out).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(out.join("j")).arg(&outside).output();
    assert!(made.unwrap().status.success());
    let archive = t.join("m.zip");
    zip_with(&archive, &[(b"j/evil.exe", b"x"), (b"good.exe", b"x")]);
    let mark = "[ZoneTransfer]\r\nZoneId=3\r\n";
    fs::write(format!("{}:Zone.Identifier", archive.display()), mark).unwrap();
    let report = x(&archive, &out, &direct()).unwrap();
    assert_eq!((report.problems.len(), report.files), (1, 1), "{report:?}");
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    let copied = fs::read_to_string(format!("{}:Zone.Identifier", out.join("good.exe").display())).unwrap();
    assert_eq!(copied, mark);
}

/// A small stand-in for the real fuzzers: damage archives at random and make sure the result is
/// always an error or a correct file, never a crash, a hang or a silently wrong file. In six pieces that run beside
/// each other: together the same 150 rounds for each kind.
fn random_damage_never_goes_unnoticed(name: &str, make: Make, rounds: std::ops::Range<u64>) {
    let t = Temp::new();
    let root = t.join("data");
    fs::create_dir_all(&root).unwrap();
    for i in 0..12 {
        fs::write(root.join(format!("f{i}.txt")), format!("line {i}\n").repeat(200 * i + 1)).unwrap();
    }
    fs::write(root.join("big.bin"), noise(5_000_000, 3)).unwrap();
    let want = tree(&t.join("data"));
    let quick = CreateOptions { zip_level: 1, zstd_level: 1, lzma_level: 1, ..Default::default() };
    let inputs = [root];
    make(&t.join(name), &inputs, &quick, &Control::default()).unwrap();
    let good = fs::read(t.join(name)).unwrap();
    for round in rounds {
        let mut bad = good.clone();
        let r = noise(16, round * 7919 + 1);
        let n = u64::from_le_bytes(r[..8].try_into().unwrap()) as usize;
        // Aim most of the damage at the headers and the index rather than the big file.
        let tail = bad.len().saturating_sub(1500);
        let at = if round % 4 == 0 { n % bad.len() } else { tail + n % (bad.len() - tail) };
        if round % 10 == 9 {
            bad.truncate(at)
        } else {
            bad[at] ^= r[9].max(1)
        }
        let dir = Temp::new();
        let file = dir.join(name);
        fs::write(&file, bad).unwrap();
        let _ = list(&file, &ExtractOptions::default(), &Control::default());
        if let Ok(report) = x(&file, &dir.join("o"), &direct())
            && report.problems.is_empty()
        {
            for (path, data) in tree(&dir.join("o/data")) {
                // A damaged name is fine; damaged contents are not.
                if let Some(w) = want.iter().find(|w| w.0 == path) {
                    assert!(w.1 == data, "{name} round {round}: {path} is silently wrong");
                }
            }
        }
    }
}

#[test]
fn random_damage_to_a_zip() {
    random_damage_never_goes_unnoticed("a.zip", create_zip, 0..75);
}

#[test]
fn more_random_damage_to_a_zip() {
    random_damage_never_goes_unnoticed("a.zip", create_zip, 75..150);
}

#[test]
fn random_damage_to_a_7z() {
    random_damage_never_goes_unnoticed("a.7z", create_7z, 0..75);
}

#[test]
fn more_random_damage_to_a_7z() {
    random_damage_never_goes_unnoticed("a.7z", create_7z, 75..150);
}

#[test]
fn random_damage_to_a_tar_zst() {
    random_damage_never_goes_unnoticed("a.tar.zst", create_fast, 0..75);
}

#[test]
fn more_random_damage_to_a_tar_zst() {
    random_damage_never_goes_unnoticed("a.tar.zst", create_fast, 75..150);
}

#[test]
fn random_damage_to_a_shoko() {
    random_damage_never_goes_unnoticed("a.shoko", create_shoko, 0..75);
}

#[test]
fn more_random_damage_to_a_shoko() {
    random_damage_never_goes_unnoticed("a.shoko", create_shoko, 75..150);
}

#[test]
fn archives_can_be_changed() {
    let t = Temp::new();
    let root = t.join("写真 v1");
    fs::create_dir_all(root.join("empty")).unwrap();
    for (name, len) in [("zero.bin", 0), ("a.bin", 5), ("b.bin", 70_000), ("big.bin", 5 << 20)] {
        fs::write(root.join(name), noise(len, 3)).unwrap();
    }
    let top = root.file_name().unwrap().to_str().unwrap().to_owned();
    fs::write(t.join("new.txt"), "new").unwrap();
    fs::create_dir_all(t.join("more/deep")).unwrap();
    fs::write(t.join("more/deep/x.bin"), noise(3 << 20, 5)).unwrap();
    let control = Control::default();
    let first = fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_file()).unwrap();
    let gone = format!("{top}/{}", first.file_name().unwrap().to_str().unwrap());
    let all: [(&str, Make, bool); 7] = [
        ("a.zip", create_zip, false),
        ("b.zip", create_zip, true),
        ("a.7z", create_7z, false),
        ("b.7z", create_7z, true),
        ("a.tar.zst", create_fast, false),
        ("a.shoko", create_shoko, false),
        ("b.shoko", create_shoko, true),
    ];
    for (name, make, locked) in all {
        let password = if locked { Password::new("pw") } else { None };
        let archive = t.join(name);
        let create = CreateOptions { password: password.clone(), ..Default::default() };
        make(&archive, &[root.clone(), t.join("new.txt")], &create, &control).unwrap();
        let options = ExtractOptions { password, ..direct() };
        let unpacked = || {
            let to = Temp::new();
            let report = x(&archive, &to.0, &options).unwrap();
            assert!(report.problems.is_empty() && report.notes.is_empty(), "{name}: {report:?}");
            tree(&to.0)
        };
        let before = unpacked();

        fs::write(t.join("new.txt"), "newer").unwrap();
        let add = vec![t.join("new.txt"), t.join("more")];
        let change = Change { remove: [gone.clone()].into(), add, ..Default::default() };
        if locked {
            let wrong = ExtractOptions { password: Password::new("no"), ..direct() };
            for o in [&direct(), &wrong] {
                assert!(matches!(edit(&archive, &change, o, &control), Err(Error::Password { .. })), "{name}");
            }
            assert_eq!(unpacked(), before);
        }
        let date = || {
            let all = list(&archive, &options, &control).unwrap().entries;
            all.iter().find(|e| e.is_dir && e.name.trim_end_matches('/') == top).unwrap().modified
        };
        let old_date = date();
        std::thread::sleep(std::time::Duration::from_millis(1100));
        edit(&archive, &change, &options, &control).unwrap();
        assert_eq!(date(), old_date, "{name}");
        let mut expected = before.clone();
        expected.retain(|(n, _)| *n != gone);
        expected.iter_mut().find(|(n, _)| n == "new.txt").unwrap().1 = Some(b"newer".to_vec());
        expected.extend([("more".into(), None), ("more/deep".into(), None)]);
        expected.push(("more/deep/x.bin".into(), Some(noise(3 << 20, 5))));
        expected.sort();
        assert!(unpacked() == expected, "{name}");
        if locked {
            // Empty files have nothing to encrypt.
            let entries = list(&archive, &options, &control).unwrap().entries;
            assert!(entries.iter().all(|e| e.size == 0 || e.encrypted), "{name}");
        }

        // Into a folder, then a whole folder away again.
        let change = Change { add: vec![t.join("new.txt")], folder: "more/deep".into(), ..Default::default() };
        edit(&archive, &change, &options, &control).unwrap();
        assert!(unpacked().iter().any(|(n, d)| n == "more/deep/new.txt" && d.as_deref() == Some(b"newer")), "{name}");
        let change = Change { remove: ["more".into()].into(), ..Default::default() };
        edit(&archive, &change, &options, &control).unwrap();
        expected.retain(|(n, _)| n != "more" && !n.starts_with("more/"));
        assert!(unpacked() == expected, "{name}");

        // Refused changes leave the archive alone: a file over a folder, everything gone, itself.
        let bytes = fs::read(&archive).unwrap();
        fs::create_dir_all(t.join("other")).unwrap();
        fs::write(t.join("other").join(&top), "a file").unwrap();
        let bad = [
            Change { add: vec![t.join("other").join(&top)], ..Default::default() },
            Change { remove: [top.clone(), "new.txt".into()].into(), ..Default::default() },
            Change { add: vec![t.0.clone()], ..Default::default() },
        ];
        for change in bad {
            assert!(edit(&archive, &change, &options, &control).is_err(), "{name}");
            assert!(fs::read(&archive).unwrap() == bytes, "{name}");
        }
        let left: Vec<_> = fs::read_dir(&t.0).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(!left.iter().any(|n| n.to_string_lossy().starts_with('.')), "{left:?}");
    }
}

/// Needs 14 GB of free space: `cargo test --release -- --ignored huge`
#[test]
#[ignore]
fn huge_zips_can_be_changed() {
    use std::io::Write;
    let t = Temp::new();
    let chunk = noise(64 << 20, 3);
    let mut big = fs::File::create(t.join("big.bin")).unwrap();
    (0..68).for_each(|_| big.write_all(&chunk).unwrap());
    drop(big);
    fs::write(t.join("z.txt"), "last").unwrap();
    let (archive, control) = (t.join("a.zip"), Control::default());
    create_zip(&archive, &[t.join("big.bin"), t.join("z.txt")], &CreateOptions::default(), &control).unwrap();
    fs::remove_file(t.join("big.bin")).unwrap();
    fs::write(t.join("new.txt"), "new").unwrap();
    // First with the new entry past 4 GB, then with everything back below it.
    let change = Change { add: vec![t.join("new.txt")], ..Default::default() };
    edit(&archive, &change, &direct(), &control).unwrap();
    let report = test(&archive, &direct(), &control).unwrap();
    assert!(report.files == 3 && report.problems.is_empty(), "{report:?}");
    if let Some(tool) = std::env::var_os("SHOKO_OTHER_TOOL") {
        assert!(std::process::Command::new(tool).arg("t").arg(&archive).status().unwrap().success());
    }
    let change = Change { remove: ["big.bin".into()].into(), ..Default::default() };
    edit(&archive, &change, &direct(), &control).unwrap();
    let report = test(&archive, &direct(), &control).unwrap();
    assert!(report.files == 2 && report.problems.is_empty(), "{report:?}");
    assert!(fs::metadata(&archive).unwrap().len() < 1000);
}

#[test]
fn zips_with_many_files_can_be_changed() {
    let t = Temp::new();
    let names: Vec<String> = (0..66_000).map(|i| format!("{i}")).collect();
    let entries: Vec<(&[u8], &[u8])> = names.iter().map(|n| (n.as_bytes(), b"x".as_slice())).collect();
    let (archive, control) = (t.join("a.zip"), Control::default());
    zip_with(&archive, &entries);
    for (gone, left) in [("7", 65_999), ("8", 65_998)] {
        let change = Change { remove: [gone.into()].into(), ..Default::default() };
        edit(&archive, &change, &direct(), &control).unwrap();
        let report = test(&archive, &direct(), &control).unwrap();
        assert!(report.files == left && report.problems.is_empty(), "{left}");
    }
}

#[test]
fn renames_and_new_folders() {
    let t = Temp::new();
    let files = t.join("写真 v1");
    fs::create_dir_all(files.join("deep/er")).unwrap();
    fs::write(files.join("zero.bin"), "").unwrap();
    fs::write(files.join("deep/er/ソフト.txt"), noise(5000, 2)).unwrap();
    fs::write(files.join("big.bin"), noise(3 << 20, 4)).unwrap();
    let options = ExtractOptions { password: Password::new("pw"), ..direct() };
    let makers: [(&str, Make, bool); 7] = [
        ("a.zip", create_zip, false),
        ("b.7z", create_7z, false),
        ("c.tar.zst", create_fast, false),
        ("d.zip", create_zip, true),
        ("e.7z", create_7z, true),
        ("f.shoko", create_shoko, false),
        ("g.shoko", create_shoko, true),
    ];
    for (name, make, locked) in makers {
        let archive = t.join(name);
        let password = options.password.clone().filter(|_| locked);
        let create = CreateOptions { password, ..Default::default() };
        make(&archive, std::slice::from_ref(&files), &create, &Control::default()).unwrap();
        let change = |c: Change| edit(&archive, &c, &options, &Control::default());
        let rename = |a: &str, b: &str| change(Change { rename: Some((a.into(), b.into())), ..Default::default() });
        let top = files.file_name().unwrap().to_str().unwrap();
        let before = tree(&files);

        rename(top, "新しい 名前").unwrap();
        change(Change { new_folder: Some("fresh".into()), folder: "新しい 名前".into(), ..Default::default() })
            .unwrap();
        let to = t.join(&format!("{name}-out"));
        let report = x(&archive, &to, &options).unwrap();
        assert!(report.problems.is_empty() && report.notes.is_empty(), "{:?} {:?}", report.problems, report.notes);
        let mut after = tree(&to.join("新しい 名前"));
        assert!(after.iter().any(|f| f.0.trim_matches('/') == "fresh"), "{name}");
        after.retain(|f| f.0.trim_matches('/') != "fresh");
        assert_eq!(before, after, "{name}");

        for bad in ["新しい 名前/fresh", "a/b", "con", "", "x.", "新しい 名前"] {
            assert!(rename("新しい 名前", bad).is_err(), "{name} {bad}");
        }
        // Only the case changes, and a name that is taken stays taken.
        rename("新しい 名前/fresh", "新しい 名前/Fresh").unwrap();
        change(Change { new_folder: Some("other".into()), folder: "新しい 名前".into(), ..Default::default() })
            .unwrap();
        assert!(rename("新しい 名前/other", "新しい 名前/FRESH").is_err(), "{name}");
    }
}

#[test]
fn archives_in_parts() {
    let t = Temp::new();
    let files = t.join("files");
    fs::create_dir(&files).unwrap();
    fs::write(files.join("noise.bin"), noise(700_000, 5)).unwrap();
    fs::write(files.join("small.txt"), "small").unwrap();
    let create = CreateOptions { split: Some(100_000), ..Default::default() };
    let makers: [(&str, Make); 4] =
        [("a.zip", create_zip), ("b.7z", create_7z), ("c.tar.zst", create_fast), ("d.shoko", create_shoko)];
    for (name, make) in makers {
        let report = make(&t.join(name), std::slice::from_ref(&files), &create, &Control::default()).unwrap();
        assert_eq!(report.output, t.join(&format!("{name}.001")));
        assert_eq!(report.parts, 8, "{name}");
        assert_eq!(fs::metadata(&report.output).unwrap().len(), 100_000);
        x(&report.output, &t.join(&format!("{name}-out")), &direct()).unwrap();
        assert_eq!(tree(&files), tree(&t.join(&format!("{name}-out")).join("files")), "{name}");
        // Neither mixed up with a set that is there, nor changed into a single file.
        assert!(make(&t.join(name), std::slice::from_ref(&files), &create, &Control::default()).is_err());
        let delete = Change { remove: ["files/small.txt".to_owned()].into(), ..Default::default() };
        assert!(edit(&report.output, &delete, &direct(), &Control::default()).is_err());
        // Small enough for one part: an ordinary archive.
        let one = make(&t.join(&format!("1{name}")), &[files.join("small.txt")], &create, &Control::default()).unwrap();
        assert_eq!((one.output, one.parts), (t.join(&format!("1{name}")), 1));
    }
    let left = fs::read_dir(&t.0).unwrap().flatten().filter(|f| f.file_name().to_string_lossy().contains("partial"));
    assert_eq!(left.count(), 0);
}

#[test]
fn converts_and_peeks() {
    let t = Temp::new();
    let files = sample(&t);
    let options = ExtractOptions { password: Password::new("pw"), ..direct() };
    let create = CreateOptions { password: options.password.clone(), ..Default::default() };
    create_zip(&t.join("a.zip"), std::slice::from_ref(&files), &create, &Control::default()).unwrap();
    let to = t.join("b.7z");
    let go = |o: &ExtractOptions| convert(&t.join("a.zip"), &to, create_7z, Default::default(), o, &Control::default());
    assert!(matches!(go(&direct()), Err(Error::Password { wrong: false })));
    go(&options).unwrap();
    // Still locked, and everything is there.
    assert!(matches!(list(&to, &direct(), &Control::default()), Err(Error::Password { .. })));
    x(&to, &t.join("out"), &options).unwrap();
    assert_eq!(tree(&files), tree(&t.join("out").join(files.file_name().unwrap())));
    assert!(go(&options).is_err(), "must not replace a file");

    fs::write(t.join("text.txt"), "0123456789").unwrap();
    let makers: [(&str, Make); 4] =
        [("p.zip", create_zip), ("p.7z", create_7z), ("p.tar.zst", create_fast), ("p.shoko", create_shoko)];
    for (name, make) in makers {
        let _: CreateReport =
            make(&t.join(name), &[t.join("text.txt")], &Default::default(), &Control::default()).unwrap();
        let names = ["text.txt".to_owned()].into();
        let one = ExtractOptions { selection: Some(Selection { names, skip: 0 }), ..Default::default() };
        let look = |most| peek(&t.join(name), most, &one, &Control::default()).unwrap();
        assert_eq!(look(100), (b"0123456789".to_vec(), true), "{name}");
        assert_eq!(look(4), (b"0123".to_vec(), false), "{name}");
    }
}

fn plain_tar(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, data) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.into_inner().unwrap()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

#[test]
fn the_checksum_behind_a_tar_counts() {
    let t = Temp::new();
    let plain = plain_tar(&[("photo.raw", &noise(300_000, 3)), ("b.txt", b"b")]);
    let good = gzip(&plain);
    // Nothing is compressed here, so a flipped bit only shows in the checksum.
    let mut bad = good.clone();
    let middle = bad.len() / 2;
    bad[middle] ^= 0x10;
    let cut = good.len() - 4;
    let padded = [&good[..], &[0; 70_000]].concat();
    let junk = [&good[..], b"junk"].concat();
    let (one, two) = plain.split_at(1000);
    let pieces = [gzip(one), gzip(two)].concat();
    let cases: [(&str, &[u8], bool); 6] = [
        ("good", &good, true),
        ("pieces", &pieces, true),
        ("padded", &padded, true),
        ("bad", &bad, false),
        ("cut", &good[..cut], false),
        ("junk", &junk, false),
    ];
    for (name, data, fine) in cases {
        let archive = t.join(&format!("{name}.tar.gz"));
        fs::write(&archive, data).unwrap();
        let report = test(&archive, &direct(), &Control::default()).unwrap();
        assert_eq!((report.files, report.problems.is_empty()), (2, fine), "{name}: {:?}", report.problems);
        // The files are kept: most of them are usually good.
        assert_eq!(x(&archive, &t.join(name), &direct()).unwrap().files, 2);
    }
}

#[test]
fn sparse_files_of_new_tars_are_not_mangled() {
    let t = Temp::new();
    let mut b = tar::Builder::new(Vec::new());
    b.append_pax_extensions([("GNU.sparse.major", &b"1"[..]), ("GNU.sparse.minor", b"0")]).unwrap();
    let mut h = tar::Header::new_ustar();
    h.set_size(3);
    b.append_data(&mut h, "GNUSparseFile.0/disk.img", &b"1\n0"[..]).unwrap();
    let mut h = tar::Header::new_ustar();
    h.set_size(2);
    b.append_data(&mut h, "ok.txt", &b"ok"[..]).unwrap();
    fs::write(t.join("s.tar"), b.into_inner().unwrap()).unwrap();
    let report = x(&t.join("s.tar"), &t.join("o"), &direct()).unwrap();
    assert_eq!((report.files, report.problems.len()), (1, 1), "{:?}", report.problems);
    assert_eq!(tree(&t.join("o")), [("ok.txt".to_owned(), Some(b"ok".to_vec()))]);
}

#[test]
fn endless_names_are_refused() {
    let t = Temp::new();
    let name = "a".repeat(3_900_000);
    let mut h = tar::Header::new_gnu();
    h.set_size(0);
    let mut b = tar::Builder::new(Vec::new());
    b.append_data(&mut h, &name, &b""[..]).unwrap();
    let one = b.into_inner().unwrap();
    let one = zstd::bulk::compress(&one[..one.len() - 1024], 1).unwrap();
    fs::write(t.join("n.tar.zst"), one.repeat(300)).unwrap();
    assert!(matches!(list(&t.join("n.tar.zst"), &direct(), &Control::default()), Err(Error::Limit(_))));
}

#[test]
fn one_file_of_many_blocks_comes_out() {
    let t = Temp::new();
    let files = t.join("files");
    fs::create_dir(&files).unwrap();
    // Big ones share their last block with the start of the next.
    for (i, name) in ["a.bin", "b.txt", "c.bin", "d.txt", "e.bin"].into_iter().enumerate() {
        fs::write(files.join(name), noise(if i % 2 == 0 { 9_500_000 } else { 100 }, i as u64 + 1)).unwrap();
    }
    create_fast(&t.join("a.tar.zst"), std::slice::from_ref(&files), &Default::default(), &Control::default()).unwrap();
    for name in ["a.bin", "b.txt", "c.bin", "d.txt", "e.bin"] {
        let selection = Some(Selection { names: [format!("files/{name}")].into(), skip: 1 });
        let report =
            x(&t.join("a.tar.zst"), &t.join(name), &ExtractOptions { selection, ..direct() }).expect("finishes");
        assert_eq!((report.files, report.problems.len()), (1, 0));
        assert_eq!(fs::read(t.join(name).join(name)).unwrap(), fs::read(files.join(name)).unwrap());
    }
}

#[test]
fn changes_at_once_all_count() {
    let t = Temp::new();
    fs::write(t.join("first.txt"), "first").unwrap();
    let makers: [(&str, Make); 4] =
        [("a.zip", create_zip), ("b.7z", create_7z), ("c.tar.zst", create_fast), ("d.shoko", create_shoko)];
    for (name, make) in makers {
        let archive = t.join(name);
        make(&archive, &[t.join("first.txt")], &Default::default(), &Control::default()).unwrap();
        std::thread::scope(|s| {
            for i in 0..6 {
                let file = t.join(&format!("{i}.txt"));
                fs::write(&file, "more").unwrap();
                let archive = &archive;
                s.spawn(move || {
                    let add = Change { add: vec![file], ..Default::default() };
                    edit(archive, &add, &direct(), &Control::default()).unwrap()
                });
            }
        });
        assert_eq!(list(&archive, &direct(), &Control::default()).unwrap().entries.len(), 7, "{name}");
    }
}

#[test]
fn locked_archives_without_contents_stay_locked() {
    let t = Temp::new();
    fs::create_dir_all(t.join("folder/inside")).unwrap();
    fs::write(t.join("folder/empty.txt"), "").unwrap();
    let options = ExtractOptions { password: Password::new("pw"), ..direct() };
    let create = CreateOptions { password: options.password.clone(), ..Default::default() };
    create_7z(&t.join("a.7z"), &[t.join("folder")], &create, &Control::default()).unwrap();
    let locked = |p: &str| matches!(list(&t.join(p), &direct(), &Control::default()), Err(Error::Password { .. }));
    assert!(locked("a.7z"));
    let change = Change { new_folder: Some("new".into()), ..Default::default() };
    edit(&t.join("a.7z"), &change, &options, &Control::default()).unwrap();
    assert!(locked("a.7z"));
    convert(&t.join("a.7z"), &t.join("b.7z"), create_7z, Default::default(), &options, &Control::default()).unwrap();
    assert!(locked("b.7z"));
}

#[test]
fn converts_to_parts_and_misses_nothing() {
    let t = Temp::new();
    fs::write(t.join("noise.bin"), noise(350_000, 4)).unwrap();
    create_zip(&t.join("a.zip"), &[t.join("noise.bin")], &Default::default(), &Control::default()).unwrap();
    let create = CreateOptions { split: Some(100_000), ..Default::default() };
    let go = || convert(&t.join("a.zip"), &t.join("b.7z"), create_7z, create.clone(), &direct(), &Control::default());
    let made = go().unwrap();
    assert_eq!((&made.output, made.parts), (&t.join("b.7z.001"), 4));
    x(&made.output, &t.join("out"), &direct()).unwrap();
    assert_eq!(fs::read(t.join("out/noise.bin")).unwrap(), fs::read(t.join("noise.bin")).unwrap());
    assert!(go().is_err(), "must not replace a part");

    // A name that is not there is a mistake, not a change.
    let remove = Change { remove: ["nose.bin".to_owned()].into(), ..Default::default() };
    assert!(edit(&t.join("a.zip"), &remove, &direct(), &Control::default()).is_err());
    let rename = Change { rename: Some(("nose.bin".into(), "x.bin".into())), ..Default::default() };
    assert!(edit(&t.join("a.zip"), &rename, &direct(), &Control::default()).is_err());
}

/// Unpacks with `Conflict::Ask` and answers for each file by name.
fn choose(
    archive: &Path,
    into: &Path,
    options: &ExtractOptions,
    pick: fn(&str) -> Conflict,
) -> (Result<Report>, usize) {
    let control = Control::default();
    let options = ExtractOptions { conflict: Conflict::Ask, ..options.clone() };
    std::thread::scope(|s| {
        let job = s.spawn(|| extract(archive, into, &options, &control));
        let mut asked = 0;
        while !job.is_finished() {
            if let Some(clashes) = control.question() {
                asked = clashes.len();
                control.answer(clashes.iter().map(|c| pick(&c.name)).collect());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        (job.join().unwrap(), asked)
    })
}

#[test]
fn each_file_can_be_chosen() {
    let t = Temp::new();
    fs::create_dir_all(t.join("in/docs/deep")).unwrap();
    for name in ["a.txt", "b.txt", "deep/c.txt", "new.txt"] {
        fs::write(t.join("in/docs").join(name), "new").unwrap();
    }
    create_zip(&t.join("docs.zip"), &[t.join("in/docs")], &Default::default(), &Control::default()).unwrap();
    for options in [ExtractOptions::default(), direct()] {
        let out = t.join(&format!("{:?}", options.destination));
        fs::create_dir_all(out.join("docs/deep")).unwrap();
        for name in ["a.txt", "b.txt", "deep/c.txt", "mine.txt"] {
            fs::write(out.join("docs").join(name), "old").unwrap();
        }
        let pick = |name: &str| match name {
            n if n.ends_with("a.txt") => Conflict::Skip,
            n if n.ends_with("b.txt") => Conflict::Rename,
            _ => Conflict::Overwrite,
        };
        let (report, asked) = choose(&t.join("docs.zip"), &out, &options, pick);
        let report = report.unwrap();
        assert_eq!((asked, report.files, report.skipped, report.problems.len()), (3, 3, true, 0));
        let read = |name: &str| fs::read_to_string(out.join("docs").join(name)).unwrap();
        assert_eq!(["a.txt", "b.txt", "b (2).txt", "deep/c.txt"].map(read), ["old", "old", "new", "new"]);
        assert_eq!(["mine.txt", "new.txt"].map(read), ["old", "new"]);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "no leftovers");
    }
    // Cancelled at the question: nothing changed, nothing left behind.
    let (out, control) = (t.join("Smart"), Control::default());
    let options = ExtractOptions { conflict: Conflict::Ask, ..Default::default() };
    std::thread::scope(|s| {
        let job = s.spawn(|| extract(&t.join("docs.zip"), &out, &options, &control));
        while control.question().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        control.cancel();
        assert!(matches!(job.join().unwrap(), Err(Error::Cancelled)));
    });
    assert_eq!(
        (fs::read_to_string(out.join("docs/a.txt")).unwrap().as_str(), fs::read_dir(&out).unwrap().count()),
        ("old", 1)
    );
    // Nothing in the way, nothing to ask.
    assert_eq!(choose(&t.join("docs.zip"), &t.join("fresh"), &direct(), |_| Conflict::Skip).1, 0);
}

#[test]
fn own_folders_follow_the_conflict_rule() {
    let t = Temp::new();
    fs::create_dir_all(t.join("in/docs/deep")).unwrap();
    for name in ["in/docs/a.txt", "in/docs/deep/b.txt", "in/docs/new.txt", "in/docs/a.zip"] {
        fs::write(t.join(name), "new").unwrap();
    }
    for (rule, kept) in [(Conflict::Skip, "old"), (Conflict::Overwrite, "new")] {
        let out = t.join(&format!("{rule:?}"));
        fs::create_dir_all(out.join("docs/deep")).unwrap();
        for name in ["docs/a.txt", "docs/deep/b.txt", "docs/mine.txt"] {
            fs::write(out.join(name), "old").unwrap();
        }
        // The archive itself is in the way of one of its files.
        let archive = out.join("docs/a.zip");
        create_zip(&archive, &[t.join("in/docs")], &Default::default(), &Control::default()).unwrap();
        let before = fs::read(&archive).unwrap();
        let report = x(&archive, &out, &ExtractOptions { conflict: rule, ..Default::default() }).unwrap();
        assert_eq!((report.output, report.problems.len()), (out.join("docs"), 0));
        assert_eq!(fs::read(&archive).unwrap(), before, "never replaces itself");
        let read = |name: &str| fs::read_to_string(out.join("docs").join(name)).unwrap();
        assert_eq!([read("a.txt"), read("deep/b.txt")], [kept, kept]);
        assert_eq!([read("mine.txt"), read("new.txt")], ["old", "new"]);
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1, "no leftovers");

        // The same without a folder of its own.
        let direct = ExtractOptions { conflict: rule, ..direct() };
        x(&archive, &out, &direct).unwrap();
        assert_eq!(fs::read(&archive).unwrap(), before, "never replaces itself");
    }
}

/// Also when there is one folder in it already, or a single file.
#[test]
fn a_folder_named_after_the_archive_every_time() {
    let t = Temp::new();
    zip_with(&t.join("one.zip"), &[(b"docs/a.txt", b"1"), (b"docs/b.txt", b"2")]);
    zip_with(&t.join("loose.zip"), &[(b"a.txt", b"1"), (b"b.txt", b"2")]);
    fs::write(t.join("note.txt.zst"), zstd::bulk::compress(b"3", 1).unwrap()).unwrap();
    let own = ExtractOptions { destination: Destination::Own, ..Default::default() };
    for (archive, folder, files) in [
        ("one.zip", "one", &["docs/a.txt", "docs/b.txt"][..]),
        ("loose.zip", "loose", &["a.txt", "b.txt"]),
        ("note.txt.zst", "note.txt", &["note.txt"]),
    ] {
        let out = t.join("out");
        let report = x(&t.join(archive), &out, &own).unwrap();
        assert_eq!(report.output, out.join(folder));
        assert!(files.iter().all(|f| out.join(folder).join(f).is_file()), "{archive}: {files:?}");
        // What is there already stays as it is.
        let again = x(&t.join(archive), &out, &own).unwrap().output;
        assert_eq!(again, out.join(format!("{folder} (2)")));
    }
    assert_eq!(fs::read_dir(t.join("out")).unwrap().count(), 6, "no leftovers");
}

#[test]
fn a_new_folder_never_takes_the_place_of_a_file() {
    let t = Temp::new();
    zip_with(&t.join("a.zip"), &[(b"LICENSE", b"kept"), (b"b/c", b"kept")]);
    fs::create_dir_all(t.join("in/LICENSE")).unwrap();
    let dropped = Change { add: vec![t.join("in/LICENSE")], ..Default::default() };
    let new = |name: &str, folder: &str| Change {
        new_folder: Some(name.into()),
        folder: folder.into(),
        ..Default::default()
    };
    for change in [dropped, new("LICENSE", ""), new("license", ""), new("c", "b"), new("x", "LICENSE")] {
        assert!(edit(&t.join("a.zip"), &change, &direct(), &Control::default()).is_err(), "{change:?}");
    }
    x(&t.join("a.zip"), &t.join("o"), &direct()).unwrap();
    for name in ["o/LICENSE", "o/b/c"] {
        assert_eq!(fs::read(t.join(name)).unwrap(), b"kept");
    }
}

/// The second file of a name gets a number, and that name can be somebody else's file.
#[test]
fn a_number_never_replaces_a_file_that_is_there() {
    let t = Temp::new();
    zip_with(&t.join("twice.zip"), &[(b"d/a.txt", b"1"), (b"d/a.txt", b"2"), (b"d/a (3).txt", b"3")]);
    for (n, destination) in [Destination::Direct, Destination::Smart].into_iter().enumerate() {
        let out = t.join(&n.to_string());
        fs::create_dir_all(out.join("d")).unwrap();
        fs::write(out.join("d/a.txt"), "old").unwrap();
        fs::write(out.join("d/a (2).txt"), "mine").unwrap();
        let options = ExtractOptions { destination, conflict: Conflict::Overwrite, ..Default::default() };
        let report = x(&t.join("twice.zip"), &out, &options).unwrap();
        assert_eq!((report.files, report.problems.len()), (3, 0), "{report:?}");
        assert_eq!(fs::read(out.join("d/a (2).txt")).unwrap(), b"mine", "{destination:?}");
        let mut all: Vec<_> = tree(&out).into_iter().filter_map(|f| f.1).collect();
        all.sort();
        assert_eq!(all, [b"1".to_vec(), b"2".to_vec(), b"3".to_vec(), b"mine".to_vec()], "{destination:?}");
    }
}

#[test]
fn a_stopped_job_leaves_the_folder_as_it_was() {
    let t = Temp::new();
    let names: Vec<String> = (0..60).map(|i| format!("{i}/a.txt")).collect();
    let text = "hello ".repeat(5000);
    fs::create_dir(t.join("in")).unwrap();
    for name in &names {
        fs::create_dir(t.join("in").join(name).parent().unwrap()).unwrap();
        fs::write(t.join("in").join(name), &text).unwrap();
    }
    let inputs: Vec<_> = fs::read_dir(t.join("in")).unwrap().map(|e| e.unwrap().path()).collect();
    create_zip(&t.join("a.zip"), &inputs, &Default::default(), &Control::default()).unwrap();
    fs::create_dir_all(t.join("o/1")).unwrap();
    fs::write(t.join("o/1/a.txt"), "mine").unwrap();
    let before = tree(&t.join("o"));
    let limits = Limits { max_ratio: 20, ratio_floor: 1000, ..Default::default() };
    for conflict in [Conflict::Rename, Conflict::Skip, Conflict::Overwrite] {
        let options = ExtractOptions { limits: limits.clone(), conflict, ..direct() };
        assert!(matches!(x(&t.join("a.zip"), &t.join("o"), &options), Err(Error::Bomb(_))));
        assert_eq!(tree(&t.join("o")), before, "{conflict:?}");
    }
}

/// Windows gives long names a second, short one. A file of that name must not take the archive's place.
#[cfg(windows)]
#[test]
fn a_short_name_never_replaces_the_file_behind_it() {
    let t = Temp::new();
    let short = |path: &Path| {
        let ask = format!("for %I in (\"{}\") do @echo %~nxsI", path.display());
        let mut run = std::process::Command::new("cmd");
        std::os::windows::process::CommandExt::raw_arg(run.arg("/d").arg("/c"), ask);
        String::from_utf8(run.output().unwrap().stdout).unwrap().trim().to_owned()
    };
    fs::write(t.join("a long archive name.zip"), "").unwrap();
    fs::write(t.join("somebody's long file name.txt"), "mine").unwrap();
    let names = [short(&t.join("a long archive name.zip")), short(&t.join("somebody's long file name.txt"))];
    if names.iter().any(|n| !n.contains('~')) {
        return;
    }
    let archive = t.join("a long archive name.zip");
    // Written into the same file, so it keeps its short name.
    zip_with(&archive, &[(names[0].as_bytes(), b"evil"), (names[1].as_bytes(), b"evil")]);
    assert_eq!(short(&archive), names[0]);
    let before = fs::read(&archive).unwrap();
    for conflict in [Conflict::Overwrite, Conflict::Skip, Conflict::Rename] {
        let report = x(&archive, &t.0, &ExtractOptions { conflict, ..direct() }).unwrap();
        assert_eq!((report.files, report.problems.len()), (2, 0), "{report:?}");
        assert!(fs::read(&archive).unwrap() == before, "{conflict:?}");
        assert_eq!(fs::read(t.join("somebody's long file name.txt")).unwrap(), b"mine", "{conflict:?}");
    }
    assert_eq!(choose(&archive, &t.0, &direct(), |_| Conflict::Overwrite).1, 0, "nothing to ask about");
    assert!(fs::read(&archive).unwrap() == before);
}

/// An antivirus can take a file away after it came out and before it is packed again.
#[test]
fn a_file_that_vanishes_halfway_stops_the_change() {
    use std::sync::atomic::AtomicBool;
    let t = Temp::new();
    fs::write(t.join("a.txt"), "small").unwrap();
    fs::write(t.join("big.bin"), noise(24 << 20, 3)).unwrap();
    fs::write(t.join("new.txt"), "new").unwrap();
    let quick = CreateOptions { lzma_level: 1, zstd_level: 1, ..Default::default() };
    for (name, make) in [("a.7z", create_7z as Make), ("a.tar.zst", create_fast)] {
        let (archive, other) = (t.join(name), t.join(&format!("{name}.zip")));
        make(&archive, &[t.join("a.txt"), t.join("big.bin")], &quick, &Control::default()).unwrap();
        let before = fs::read(&archive).unwrap();
        let (stop, taken) = (AtomicBool::new(false), AtomicU32::new(0));
        let (changed, converted) = std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Relaxed) {
                    for dir in fs::read_dir(&t.0).into_iter().flatten().flatten() {
                        let work = dir.file_name().to_string_lossy().starts_with(".shoko-");
                        if work && fs::remove_file(dir.path().join("contents").join("a.txt")).is_ok() {
                            taken.fetch_add(1, Relaxed);
                        }
                    }
                    std::thread::yield_now();
                }
            });
            let change = Change { add: vec![t.join("new.txt")], ..Default::default() };
            let changed = edit(&archive, &change, &direct(), &Control::default());
            let converted = convert(&archive, &other, create_zip, quick.clone(), &direct(), &Control::default());
            stop.store(true, Relaxed);
            (changed, converted)
        });
        assert_eq!(taken.into_inner(), 2, "{name}: the test took it away both times");
        assert!(changed.is_err() && converted.is_err(), "{name}: {changed:?} {converted:?}");
        assert!(fs::read(&archive).unwrap() == before && !other.exists(), "{name}");
    }
}

/// A made-up disc with so many names for one file, and so many blocks that only lead to the next one.
fn disc_with(names: u32, blocks: u32) -> Vec<u8> {
    const SECTOR: usize = 2048;
    let list = 3 + names.div_ceil(40);
    let mut disc = vec![0u8; SECTOR * (303 + names.div_ceil(40) + 1 + blocks) as usize];
    let mut put = |sector: u32, kind: u16, parts: &[(usize, &[u8])]| {
        let d = &mut disc[sector as usize * SECTOR..][..SECTOR];
        d[..2].copy_from_slice(&kind.to_le_bytes());
        d[4] = d[0].wrapping_add(d[1]);
        parts.iter().for_each(|(at, data)| d[*at..at + data.len()].copy_from_slice(data));
    };
    let two = |a: u32, b: u32| [a.to_le_bytes(), b.to_le_bytes()].concat();
    put(256, 2, &[(16, &two(8 * 2048, 20))]);
    put(20, 5, &[(188, &300u32.to_le_bytes())]);
    put(21, 6, &[(212, &2048u32.to_le_bytes()), (248, &two(2048, 0)), (268, &[1]), (440, &[1, 6])]);
    put(22, 8, &[]);
    put(300, 256, &[(400, &two(2048, 1))]);
    let size = names.div_ceil(40) * 2048;
    put(301, 261, &[(27, &[4]), (56, &size.to_le_bytes()), (172, &[8]), (176, &two(size, 3))]);
    put(302, 261, &[(27, &[5]), (172, &[8]), (176, &two(3 << 30 | 2048, list))]);
    for n in 0..blocks {
        let next = if n + 1 < blocks { two(3 << 30 | 2048, list + n + 1) } else { two(0, 0) };
        put(300 + list + n, 258, &[(20, &[8]), (24, &next)]);
    }
    // Forty names in each sector, of 51 bytes, and the last one takes the rest.
    for n in 0..names.next_multiple_of(40) {
        let at = 303 * SECTOR + (n / 40) as usize * SECTOR + (n % 40) as usize * 48;
        let rest = if n % 40 == 39 { 2048 - 39 * 48 - 38 - 8 } else { 0 };
        let d = &mut disc[at..];
        d[..2].copy_from_slice(&257u16.to_le_bytes());
        d[4] = 2;
        d[18] = if n < names { 0 } else { 4 };
        d[19] = 8;
        d[20..28].copy_from_slice(&two(2048, 2));
        d[36..38].copy_from_slice(&(rest as u16).to_le_bytes());
        d[38 + rest..46 + rest].copy_from_slice(format!("\x08{n:07}").as_bytes());
    }
    disc[0x8000..0x8006].copy_from_slice(b"\0BEA01");
    disc
}

#[test]
fn a_disc_that_only_leads_in_circles_is_refused() {
    let t = Temp::new();
    let look = |name: &str, disc: Vec<u8>, control: &Control| {
        fs::write(t.join(name), disc).unwrap();
        list(&t.join(name), &direct(), control)
    };
    let few = look("few.iso", disc_with(80, 20), &Control::default()).unwrap();
    assert_eq!((few.entries.len(), few.entries[79].name.as_str()), (80, "0000079"));
    let many = look("many.iso", disc_with(100, 8000), &Control::default());
    assert!(matches!(many, Err(Error::Limit(_))), "{:?}", many.map(|l| l.entries.len()));
    // And whoever has enough can stop it.
    let control = Control::default();
    control.cancel();
    assert!(matches!(look("stop.iso", disc_with(80, 20), &control), Err(Error::Cancelled)));
}

#[test]
fn endless_folders_are_stopped() {
    let t = Temp::new();
    let names: Vec<String> = (0..20).map(|i| format!("{i}/{}a.txt", "a/".repeat(99))).collect();
    let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"a"[..])).collect();
    fs::write(t.join("f.tar"), plain_tar(&files)).unwrap();
    let go = |limits| x(&t.join("f.tar"), &t.join("o"), &ExtractOptions { limits, ..direct() });
    assert!(matches!(go(Limits { max_entries: 500, ..Default::default() }), Err(Error::Limit(_))));
    // Each takes room on the disk too, so the question about a bomb comes in time.
    assert!(matches!(go(Limits { ratio_floor: 1 << 20, max_ratio: 2, ..Default::default() }), Err(Error::Bomb(_))));
    assert_eq!(fs::read_dir(t.join("o")).unwrap().count(), 0);
    assert_eq!(go(Limits::default()).unwrap().files, 20);
}

/// A virus scanner or a backup looks at the archive just when the new one takes its place.
#[cfg(windows)]
#[test]
fn a_moment_of_somebody_else_does_not_undo_the_work() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Temp::new();
    fs::write(t.join("new.txt"), "new").unwrap();
    for (name, make) in [("a.zip", create_zip as Make), ("a.7z", create_7z)] {
        let archive = t.join(name);
        make(&archive, &[t.join("new.txt")], &Default::default(), &Control::default()).unwrap();
        // Others may read it, but not replace it.
        let busy = fs::File::options().read(true).share_mode(1).open(&archive).unwrap();
        let moment = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            drop(busy);
        });
        let change = Change { new_folder: Some("more".into()), ..Default::default() };
        edit(&archive, &change, &direct(), &Control::default()).unwrap();
        moment.join().unwrap();
        assert_eq!(list(&archive, &direct(), &Control::default()).unwrap().entries.len(), 2, "{name}");
    }
}

/// Another program has one of the files open while Shoko cleans up. The next start does the rest.
#[cfg(windows)]
#[test]
fn work_that_could_not_be_removed_goes_at_the_next_start() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Temp::new();
    fs::write(t.join("a.txt"), "secret").unwrap();
    fs::write(t.join("big.bin"), noise(8 << 20, 3)).unwrap();
    let archive = t.join("a.7z");
    let quick = CreateOptions { lzma_level: 1, password: Password::new("pw"), ..Default::default() };
    create_7z(&archive, &[t.join("a.txt"), t.join("big.bin")], &quick, &Control::default()).unwrap();
    let work = || {
        let mut dirs = fs::read_dir(&t.0).unwrap().flatten().map(|d| d.path());
        dirs.find(|d| d.file_name().unwrap().to_string_lossy().starts_with(".shoko-"))
    };
    let control = Control::default();
    let (result, open) = std::thread::scope(|s| {
        let look = s.spawn(|| {
            let since = std::time::Instant::now();
            while since.elapsed().as_secs() < 20 {
                let file = work().map(|w| w.join("contents").join("a.txt"));
                let open = |f| fs::File::options().read(true).share_mode(3).open(f).ok();
                if let Some(file) = file.and_then(open) {
                    control.cancel();
                    return Some(file);
                }
                std::thread::yield_now();
            }
            None
        });
        let change = Change { new_folder: Some("new".into()), ..Default::default() };
        let options = ExtractOptions { password: Password::new("pw"), ..direct() };
        (edit(&archive, &change, &options, &control), look.join().unwrap())
    });
    assert!(open.is_some() && matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(work().is_some_and(|w| w.join("contents").join("a.txt").exists()));
    drop(open);
    shoko_core::tidy_up();
    assert_eq!(work(), None);
}

/// Everything is unpacked, but something keeps it from getting its name.
#[cfg(windows)]
#[test]
fn files_that_cannot_move_are_not_lost_without_a_word() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Temp::new();
    // Enough after the first one that a slow PC gets to open it before all are done.
    let more: Vec<_> = (0..300).map(|n| format!("more/{n}.txt")).collect();
    let more = more.iter().map(|n| (n.as_bytes(), &b"c"[..]));
    let files: Vec<_> = [(&b"a.txt"[..], &b"a"[..]), (b"b.txt", b"b")].into_iter().chain(more).collect();
    zip_with(&t.join("a.zip"), &files);
    let work = || {
        let mut dirs = fs::read_dir(t.join("o")).into_iter().flatten().flatten().map(|d| d.path());
        dirs.find(|d| d.file_name().unwrap().to_string_lossy().starts_with(".shoko-unpacking-"))
    };
    let done = std::sync::atomic::AtomicBool::new(false);
    let result = std::thread::scope(|s| {
        s.spawn(|| {
            let mut open = None;
            while !done.load(Relaxed) {
                let file = |w: PathBuf| fs::File::options().read(true).share_mode(3).open(w.join("a.txt")).ok();
                open = open.or_else(|| work().and_then(file));
                std::thread::yield_now();
            }
            assert!(open.is_some());
        });
        let result = x(&t.join("a.zip"), &t.join("o"), &ExtractOptions::default());
        done.store(true, Relaxed);
        result
    });
    let (why, work) = (result.unwrap_err().to_string(), work().unwrap());
    assert!(why.contains(work.file_name().unwrap().to_str().unwrap()), "{why}");
    assert_eq!(fs::read(work.join("b.txt")).unwrap(), b"b");
    // It has been told, and it's nobody's work any more.
    assert!(!tidy_up().iter().any(|l| l.folder.starts_with(&t.0)));
    assert!(work.join("b.txt").exists());
}

/// Nothing compressed, one block after another, without checksums.
fn cab_with(files: &[(&str, &[u8])]) -> Vec<u8> {
    let data = files.iter().map(|f| f.1).collect::<Vec<_>>().concat();
    let start = 44 + files.iter().map(|f| 17 + f.0.len()).sum::<usize>();
    let mut cab = b"MSCF\0\0\0\0\0\0\0\0\0\0\0\0\x2C\0\0\0\0\0\0\0\x03\x01\x01\0".to_vec();
    cab.extend((files.len() as u16).to_le_bytes());
    cab.extend([0; 6]);
    cab.extend((start as u32).to_le_bytes());
    cab.extend((data.len().div_ceil(32 << 10) as u16).to_le_bytes());
    cab.extend([0; 2]);
    let mut at = 0u32;
    for (name, data) in files {
        cab.extend((data.len() as u32).to_le_bytes());
        cab.extend(at.to_le_bytes());
        cab.extend([0; 8]);
        cab.extend(name.as_bytes());
        cab.push(0);
        at += data.len() as u32;
    }
    for block in data.chunks(32 << 10) {
        cab.extend([0; 4]);
        cab.extend([(block.len() as u16).to_le_bytes(); 2].concat());
        cab.extend(block);
    }
    cab
}

#[test]
fn a_cab_goes_on_right_after_a_file_that_could_not_be_written() {
    let t = Temp::new();
    // "b" is a file, so nothing can go into a folder of that name.
    let big = noise(2 << 20, 3);
    fs::write(t.join("a.cab"), cab_with(&[("b", &big), ("b/big", &big), ("c.txt", b"right")])).unwrap();
    let report = x(&t.join("a.cab"), &t.join("o"), &direct()).unwrap();
    assert_eq!((report.files, report.problems.len()), (2, 1), "{report:?}");
    assert!(fs::read(t.join("o/b")).unwrap() == big);
    assert_eq!(fs::read(t.join("o/c.txt")).unwrap(), b"right");
}

#[test]
fn files_of_the_same_name_get_a_number() {
    let t = Temp::new();
    for (name, text) in
        [("a/notes.txt", "a"), ("b/Notes.txt", "b"), ("c/notes (2).txt", "c"), ("a/v1.2/x", "ax"), ("b/v1.2/x", "bx")]
    {
        fs::create_dir_all(t.join(name).parent().unwrap()).unwrap();
        fs::write(t.join(name), text).unwrap();
    }
    let inputs = ["a/notes.txt", "b/Notes.txt", "c/notes (2).txt", "a/v1.2", "b/v1.2"].map(|n| t.join(n));
    let old = ["c/notes (2).txt"].map(|n| t.join(n));
    let text = |s: &str| Some(s.as_bytes().to_vec());
    let makers: [(&str, Make); 4] =
        [("a.zip", create_zip), ("b.7z", create_7z), ("c.tar.zst", create_fast), ("d.shoko", create_shoko)];
    for (name, make) in makers {
        let made = make(&t.join(name), &inputs, &Default::default(), &Control::default()).unwrap();
        assert_eq!((made.notes.len(), made.problems.len()), (2, 0), "{name}: {made:?}");
        let out = t.join(&format!("{name}-out"));
        let report = x(&t.join(name), &out, &direct()).unwrap();
        assert!(report.notes.is_empty(), "{name}: {report:?}");
        let want = [
            ("Notes (3).txt", text("b")),
            ("notes (2).txt", text("c")),
            ("notes.txt", text("a")),
            ("v1.2", None),
            ("v1.2 (2)", None),
            ("v1.2 (2)/x", text("bx")),
            ("v1.2/x", text("ax")),
        ];
        assert_eq!(tree(&out), want.clone().map(|(n, d)| (n.to_owned(), d)), "{name}");

        // The number doesn't take a name that the archive already has.
        let archive = t.join(&format!("old-{name}"));
        make(&archive, &old, &Default::default(), &Control::default()).unwrap();
        let change = Change { add: inputs[..2].to_vec(), ..Default::default() };
        assert_eq!(edit(&archive, &change, &direct(), &Control::default()).unwrap().notes.len(), 1, "{name}");
        let out = t.join(&format!("{name}-old"));
        x(&archive, &out, &direct()).unwrap();
        assert_eq!(tree(&out), want[..3].iter().map(|(n, d)| (n.to_string(), d.clone())).collect::<Vec<_>>(), "{name}");
    }
}

/// `git archive`, and so GitHub, puts a remark in front of the files.
#[test]
fn a_remark_for_the_whole_tar_is_no_file() {
    let t = Temp::new();
    let mut b = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_ustar();
    h.set_entry_type(tar::EntryType::XGlobalHeader);
    h.set_size(52);
    let remark = b"52 comment=0123456789abcdef0123456789abcdef01234567\n";
    b.append_data(&mut h, "pax_global_header", &remark[..]).unwrap();
    let mut h = tar::Header::new_ustar();
    h.set_size(2);
    b.append_data(&mut h, "code/main.rs", &b"ok"[..]).unwrap();
    let archive = t.join("code.tar.gz");
    fs::write(&archive, gzip(&b.into_inner().unwrap())).unwrap();
    let listing = list(&archive, &direct(), &Control::default()).unwrap();
    assert_eq!(listing.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["code/main.rs"]);
    let report = x(&archive, &t.join("o"), &direct()).unwrap();
    assert_eq!((report.files, report.problems.len()), (1, 0), "{report:?}");
    convert(&archive, &t.join("code.7z"), create_7z, Default::default(), &direct(), &Control::default()).unwrap();
}

/// Before 1988, only a slash at the end of its name made a folder.
#[test]
fn folders_of_very_old_tars_are_folders() {
    let t = Temp::new();
    let mut all = Vec::new();
    for (name, data) in [("dir/", ""), ("dir/a.txt", "a")] {
        let mut h = tar::Header::new_old();
        h.set_path(name).unwrap();
        h.set_entry_type(tar::EntryType::new(0));
        h.set_mode(0o644);
        h.set_size(data.len() as u64);
        h.set_cksum();
        all.extend(h.as_bytes());
        all.extend(data.as_bytes());
        all.resize(all.len().next_multiple_of(512), 0);
    }
    all.extend([0; 1024]);
    fs::write(t.join("old.tar"), all).unwrap();
    let report = x(&t.join("old.tar"), &t.join("o"), &direct()).unwrap();
    assert!(report.problems.is_empty() && report.notes.is_empty(), "{report:?}");
    assert_eq!(tree(&t.join("o")), [("dir".into(), None), ("dir/a.txt".into(), Some(b"a".to_vec()))]);
}
