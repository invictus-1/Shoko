// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Formats Shoko only opens, tried on files made by other programs. See files/README.md.

use shoko_core::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

struct Temp(PathBuf);

impl Temp {
    fn new() -> Temp {
        static N: AtomicU32 = AtomicU32::new(0);
        let dir =
            std::env::temp_dir().join(format!("shoko-formats-{}-{}", std::process::id(), N.fetch_add(1, Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        Temp(dir)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn file(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/files").join(name)
}

fn options(password: &str) -> ExtractOptions {
    ExtractOptions { destination: Destination::Direct, password: Password::new(password), ..Default::default() }
}

/// Every file in a folder with its size and checksum.
fn contents(root: &Path) -> BTreeMap<String, (u64, u32)> {
    let mut all = BTreeMap::new();
    let mut stack = vec![root.to_owned()];
    while let Some(dir) = stack.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let data = fs::read(&path).unwrap();
                let name = path.strip_prefix(root).unwrap().to_str().unwrap().replace('\\', "/");
                all.insert(name, (data.len() as u64, crc32fast::hash(&data)));
            }
        }
    }
    all
}

fn unpack(archive: &Path, options: &ExtractOptions) -> (Report, BTreeMap<String, (u64, u32)>) {
    let t = Temp::new();
    let report = extract(archive, &t.0, options, &Control::default()).unwrap();
    (report, contents(&t.0))
}

fn names(files: &BTreeMap<String, (u64, u32)>) -> Vec<&str> {
    files.keys().map(String::as_str).collect()
}

fn only(names: &[&str]) -> Option<Selection> {
    Some(Selection { names: names.iter().map(|n| n.to_string()).collect(), skip: 0 })
}

#[test]
fn rar_copies_but_never_links() {
    let (report, files) = unpack(&file("links.rar"), &options(""));
    assert_eq!(names(&files), ["b/copy.txt", "b/hard.txt", "c/target.txt", "local.txt"]);
    assert_eq!(files["b/copy.txt"], files["c/target.txt"]);
    assert_eq!(files["b/hard.txt"], files["c/target.txt"]);
    assert_eq!(report.problems.len(), 3, "{:?}", report.problems);
    // A copy without its original says so.
    let (report, files) = unpack(&file("links.rar"), &ExtractOptions { selection: only(&["b"]), ..options("") });
    assert!(files.is_empty() && report.problems.len() == 2, "{:?}", report.problems);
}

/// A number as RAR 5 writes it: seven bits a byte, the lowest first.
fn vint(mut n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while n > 0x7f {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
    out
}

/// What a made-up archive holds: a stored file, or a link with its kind and where it leads.
enum Put<'a> {
    File(&'a [u8]),
    Link(usize, &'a str),
}

/// A RAR 5 archive made by hand.
fn rar5(entries: &[(&str, Put)]) -> Vec<u8> {
    let block = |fields: Vec<u8>| {
        let sized = [vint(fields.len()), fields].concat();
        [crc32fast::hash(&sized).to_le_bytes().to_vec(), sized].concat()
    };
    let text = |t: &str| [vint(t.len()), t.as_bytes().to_vec()].concat();
    let mut all = [b"Rar!\x1a\x07\x01\x00".to_vec(), block(vec![1, 0, 0])].concat();
    for (name, what) in entries {
        let (data, extra) = match what {
            Put::File(data) => (*data, Vec::new()),
            Put::Link(kind, target) => {
                let record = [vec![5], vint(*kind), vec![0], text(target)].concat();
                (&[][..], [vint(record.len()), record].concat())
            }
        };
        let flags = 2 | u8::from(!extra.is_empty());
        let extra_size = if extra.is_empty() { Vec::new() } else { vint(extra.len()) };
        let head = [vec![2, flags], extra_size, vint(data.len()), vec![4], vint(data.len()), vec![0x20]].concat();
        let sum = crc32fast::hash(data).to_le_bytes().to_vec();
        all.extend(block([head, sum, vec![0, 0], text(name), extra].concat()));
        all.extend_from_slice(data);
    }
    all.extend(block(vec![5, 0, 0]));
    all
}

/// The tricks of GHSA-xwq4-5cmw-jqfr: links to links that lead outside, and names with a drive in them.
#[test]
fn rar_links_never_lead_outside() {
    let t = Temp::new();
    let secret = t.0.join("secret.txt");
    fs::write(&secret, "not yours").unwrap();
    let full = secret.to_str().unwrap().replace('\\', "/");
    let on_drive = format!("./{full}");
    let (link, hard, copy) = (1, 4, 5);
    let archive = t.0.join("rigged.rar");
    let entries: Vec<(&str, Put)> = vec![
        ("good.txt", Put::File(b"good")),
        ("fine.txt", Put::Link(copy, "good.txt")),
        ("a/b/up", Put::Link(link, "../..")),
        ("up", Put::Link(hard, "a/b/up")),
        ("1.txt", Put::Link(copy, "up/secret.txt")),
        ("2.txt", Put::Link(copy, "up/../secret.txt")),
        ("3.txt", Put::Link(copy, "../secret.txt")),
        ("4.txt", Put::Link(copy, &full)),
        ("5.txt", Put::Link(hard, &on_drive)),
        ("6.txt", Put::Link(3, &on_drive)),
        ("up/new.txt", Put::File(b"rigged")),
        ("../new.txt", Put::File(b"rigged")),
    ];
    fs::write(&archive, rar5(&entries)).unwrap();
    for (n, selection) in [None, only(&["1.txt", "3.txt", "5.txt", "up"])].into_iter().enumerate() {
        let out = t.0.join(format!("out{n}"));
        let all = selection.is_none();
        let report =
            extract(&archive, &out, &ExtractOptions { selection, ..options("") }, &Control::default()).unwrap();
        for (name, sum) in contents(&out) {
            assert!(sum != (9, crc32fast::hash(b"not yours")), "{name} was read from outside");
        }
        if all {
            assert_eq!(names(&contents(&out)), ["fine.txt", "good.txt", "up/new.txt"]);
        }
        assert!(!report.problems.is_empty());
        assert_eq!(fs::read(&secret).unwrap(), b"not yours");
        assert!(!t.0.join("new.txt").exists());
    }
}

#[test]
fn rar_passwords_and_parts() {
    let wrong = |name: &str, password: &str| {
        let t = Temp::new();
        let result = extract(&file(name), &t.0, &options(password), &Control::default());
        assert!(contents(&t.0).is_empty());
        match result {
            Err(Error::Password { wrong }) => wrong,
            other => panic!("{other:?}"),
        }
    };
    for name in ["hidden.rar", "locked.part1.rar"] {
        assert!(!wrong(name, "") && wrong(name, "nonsense"), "{name}");
    }
    assert_eq!(names(&unpack(&file("hidden.rar"), &options("password")).1), ["hello.txt"]);

    // Any part will do, and one file can be taken out alone.
    let sums = [("m1.bin", 0x2d62b28b), ("m2.bin", 0x9ac9e626), ("m3.bin", 0xe8045ecc), ("m4.bin", 0x64c8dbc2)];
    let (report, files) = unpack(&file("locked.part3.rar"), &options("password"));
    assert!(report.problems.is_empty());
    assert_eq!(files, sums.iter().map(|(n, crc)| (n.to_string(), (1500, *crc))).collect());
    let one = ExtractOptions { selection: only(&["m3.bin"]), ..options("password") };
    let (_, files) = unpack(&file("locked.part1.rar"), &one);
    assert_eq!(files, BTreeMap::from([("m3.bin".into(), (1500, 0xe8045ecc))]));

    let (report, files) = unpack(&file("old.r01"), &options(""));
    assert!(report.problems.is_empty() && files["stored-volume.txt"].0 == 3360);

    // A missing part is named before anything is written.
    let t = Temp::new();
    for n in [1, 2, 4] {
        fs::copy(file(&format!("locked.part{n}.rar")), t.0.join(format!("a.part{n}.rar"))).unwrap();
    }
    match list(&t.0.join("a.part1.rar"), &options("password"), &Control::default()) {
        Err(Error::Missing(name)) => assert_eq!(name, "a.part3.rar"),
        other => panic!("{other:?}"),
    }
    assert_eq!(Format::all_parts(&file("locked.part1.rar")).len(), 4);
    assert_eq!(Format::all_parts(&file("old.rar")).len(), 4);
}

#[test]
fn solid_rar_gives_single_files() {
    let (report, all) = unpack(&file("solid.rar"), &options(""));
    assert!(report.problems.is_empty() && all.len() == 4);
    for name in names(&all) {
        let (report, files) = unpack(&file("solid.rar"), &ExtractOptions { selection: only(&[name]), ..options("") });
        assert!(report.problems.is_empty());
        assert_eq!(files, BTreeMap::from([(name.to_owned(), all[name])]));
    }
}

#[test]
fn lzh_and_cab() {
    let (report, files) = unpack(&file("links.lzh"), &options(""));
    assert_eq!((names(&files), report.problems.len()), (vec!["file1", "file2"], 2));
    let (same1, same2) = (files["file1"], files["file2"]);
    assert_eq!(names(&unpack(&file("japanese.lzh"), &options("")).1), ["漢字.txt", "表.txt"]);
    for name in ["stored.cab", "mszip.cab", "lzx.cab"] {
        let (report, files) = unpack(&file(name), &options(""));
        assert!(report.problems.is_empty(), "{name}: {:?}", report.problems);
        assert_eq!((files["dir1/file1"], files["dir2/file2"]), (same1, same2));
        let one = ExtractOptions { selection: only(&["dir2"]), ..options("") };
        assert_eq!(names(&unpack(&file(name), &one).1), ["dir2/file2"]);
    }
}

/// The images are mostly empty, so they are kept as .gz.
fn image(t: &Temp, name: &str) -> PathBuf {
    extract(&file(&format!("{name}.iso.gz")), &t.0, &options(""), &Control::default()).unwrap();
    t.0.join(format!("{name}.iso"))
}

#[test]
fn disc_images() {
    let t = Temp::new();
    for name in ["linux", "joliet", "udf"] {
        let (report, files) = unpack(&image(&t, name), &options(""));
        assert!(report.problems.is_empty(), "{name}: {:?}", report.problems);
        assert_eq!(names(&files), ["folder/ソフト long name with spaces.txt", "hello.txt"], "{name}");
        assert_eq!((files["hello.txt"].0, files["folder/ソフト long name with spaces.txt"].0), (6, 8893));
    }
}

#[test]
fn damage_is_harmless() {
    let t = Temp::new();
    let mut inputs: Vec<(String, Vec<u8>)> =
        ["links.rar", "hidden.rar", "solid.rar", "old.rar", "links.lzh", "stored.cab", "mszip.cab", "lzx.cab"]
            .map(|n| (n.to_owned(), fs::read(file(n)).unwrap()))
            .into();
    for name in ["linux", "joliet", "udf"] {
        inputs.push((format!("{name}.iso"), fs::read(image(&t, name)).unwrap()));
    }
    let mut seed = 99u64;
    let mut random = |below: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % below
    };
    for (name, data) in inputs {
        let path = t.0.join(format!("bad-{name}"));
        // Only places that hold something are worth changing.
        let used: Vec<usize> = (0..data.len()).filter(|&i| data[i] != 0).collect();
        for round in 0..150 {
            let mut bad = data.clone();
            for _ in 0..1 + round % 4 {
                bad[used[random(used.len())]] = random(256) as u8;
            }
            if round % 10 == 0 {
                bad.truncate(random(data.len()));
            }
            fs::write(&path, bad).unwrap();
            let options = ExtractOptions {
                limits: Limits { max_total_bytes: 64 << 20, ..Default::default() },
                ..options("password")
            };
            let _ = list(&path, &options, &Control::default());
            let _ = test(&path, &options, &Control::default());
        }
    }
}
