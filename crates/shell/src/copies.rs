// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Temporary copies shared with Explorer. Never infer ownership from age or from
//! the parent folder. Keep a receipt beside the job, outside the files being handed over.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What follows `take-` or `update-` in a job's name, or the whole name of a viewed copy.
fn stamp(dir: &Path) -> Option<&str> {
    let name = dir.file_name()?.to_str()?;
    let stamp = name.strip_prefix("take-").or_else(|| name.strip_prefix("update-")).unwrap_or(name);
    ((12..=32).contains(&stamp.len()) && stamp.bytes().all(|b| b.is_ascii_hexdigit())).then_some(stamp)
}

fn receipt(dir: &Path) -> Option<PathBuf> {
    stamp(dir)?;
    Some(dir.with_file_name(format!(".shoko-{}.receipt", dir.file_name()?.to_str()?)))
}

fn plain(dir: &Path) -> bool {
    dir.is_absolute() && dir.ancestors().all(|d| d.symlink_metadata().is_ok_and(|m| m.is_dir() && !crate::is_link(&m)))
}

#[derive(PartialEq, Hash)]
struct Recorded {
    path: PathBuf,
    created: u64,
    changed: u64,
    bytes: u64,
    directory: bool,
}

impl Recorded {
    fn read(path: &Path) -> Option<Self> {
        let m = path.symlink_metadata().ok()?;
        if crate::is_link(&m) || !(m.is_file() || m.is_dir()) {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            created: m.creation_time(),
            changed: m.last_write_time(),
            bytes: m.file_size(),
            directory: m.is_dir(),
        })
    }

    fn unchanged(&self) -> bool {
        Self::read(&self.path)
            .is_some_and(|m| if self.directory { m.directory && m.created == self.created } else { &m == self })
    }
}

// No file names or archive contents in the receipt. A missing, changed, linked or unreadable
// item, even deep in a folder, invalidates the whole job. Cap the work on very large trees.
fn fingerprint(dir: &Path) -> Option<(Prints, Vec<Recorded>)> {
    if !plain(dir) {
        return None;
    }
    let (mut sum, mut hash) = (Sum::default(), DefaultHasher::new());
    let mut paths = Vec::new();
    let mut pending = vec![dir.to_owned()];
    let mut budget = 20_000usize;
    while let Some(path) = pending.pop() {
        let entry = Recorded::read(&path)?;
        sum.add(&entry);
        entry.hash(&mut hash);
        let folder = entry.directory;
        paths.push(entry);
        if folder {
            let mut entries = Vec::new();
            for item in path.read_dir().ok()? {
                budget = budget.checked_sub(1)?;
                entries.push(item.ok()?.path());
            }
            entries.sort();
            pending.extend(entries);
        }
    }
    let old = format!("Shoko copies 1\n{:016x}", hash.finish());
    Some((Prints { new: format!("Shoko copies 2\n{:032x}", sum.0), old }, paths))
}

/// What a receipt says about a job.
struct Prints {
    new: String,
    /// As in Shoko 0.11.2 and older. Rust may change this sum at any time. Then those receipts fit nothing, and
    /// their jobs stay.
    old: String,
}

/// FNV-1a with 128 bits. It has to come out the same in every later Shoko.
struct Sum(u128);

impl Default for Sum {
    fn default() -> Sum {
        Sum(0x6c62272e07bb014262b821756295c58d)
    }
}

impl Sum {
    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u128::from(b)).wrapping_mul(0x0000000001000000000000000000013b);
        }
    }

    fn add(&mut self, r: &Recorded) {
        use std::os::windows::ffi::OsStrExt;
        let path: Vec<u8> = r.path.as_os_str().encode_wide().flat_map(u16::to_le_bytes).collect();
        self.bytes(&(path.len() as u64 / 2).to_le_bytes());
        self.bytes(&path);
        for number in [r.created, r.changed, r.bytes] {
            self.bytes(&number.to_le_bytes());
        }
        self.bytes(&[u8::from(r.directory)]);
    }
}

#[test]
fn the_sum_never_changes() {
    let mut sum = Sum::default();
    sum.add(&Recorded { path: "C:\\made up\\ä.txt".into(), created: 1, changed: 2, bytes: 3, directory: false });
    assert_eq!(format!("{:032x}", sum.0), "4381e9b0e8ecbc605c3f87d134b14002");
}

#[test]
fn receipts_of_older_versions_still_count() {
    let id = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-receipts-{id}"));
    fs::create_dir(&root).unwrap();
    let job = |name: &str, change: &dyn Fn(String) -> String| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("page"), "page").unwrap();
        let old = fingerprint(&dir).unwrap().0.old;
        fs::write(receipt(&dir).unwrap(), change(old)).unwrap();
        dir
    };
    let good = job("take-123456789abc", &|t| t);
    let other = job("take-123456789abd", &|_| "Shoko copies 1\n0123456789abcdef".into());
    let mixed = job("take-123456789abe", &|t| t.replace("copies 1", "copies 2"));
    sweep(&root, false);
    assert!(!good.exists() && !receipt(&good).unwrap().exists());
    assert!(other.join("page").exists() && mixed.join("page").exists());
    fs::remove_dir_all(&root).unwrap();
}

/// Call once, before another program receives the completed copies.
pub fn finished(dir: &Path, created: &std::collections::HashSet<PathBuf>) {
    if let Some(note) = receipt(dir)
        && let Some((value, paths)) = fingerprint(dir)
        && paths.len() == created.len() + 1
        && paths.iter().skip(1).all(|p| p.path.strip_prefix(dir).is_ok_and(|name| created.contains(name)))
        && let Ok(mut file) = File::create_new(note)
    {
        let _ = file.write_all(value.new.as_bytes());
    }
}

/// The text of a receipt, if it can be one.
fn text(note: &Path) -> Option<String> {
    let m = note.symlink_metadata().ok()?;
    if !m.is_file() || crate::is_link(&m) || m.len() > 128 {
        return None;
    }
    fs::read_to_string(note).ok()
}

fn verified(dir: &Path) -> Option<(Recorded, Vec<Recorded>)> {
    let note = receipt(dir)?;
    let written = text(&note)?;
    let (value, paths) = fingerprint(dir)?;
    let record = Recorded::read(&note)?;
    (written == value.new || written == value.old).then_some((record, paths))
}

/// Explorer moves a drop's files out of the job folder, and a cancelled drop never gets any. `remove_dir` only ever
/// takes an empty folder, so nobody's file can go with it.
fn emptied(dir: &Path) {
    let Some(note) = receipt(dir) else { return };
    if fs::remove_dir(dir).is_ok() && text(&note).is_some_and(|t| RECEIPTS.iter().any(|r| t.starts_with(r))) {
        let _ = fs::remove_file(note);
    }
}

const RECEIPTS: [&str; 2] = ["Shoko copies 1\n", "Shoko copies 2\n"];

const SECOND: u64 = 10_000_000;

/// Shoko 0.10.2 and older wrote no receipts, so their jobs are known by two clocks instead: the name is the moment
/// Shoko made the folder, in nanoseconds, and Windows noted the same moment. Everything in it must come from that job
/// too, and a copy must not have been changed afterwards. Anything else, and the whole job stays.
fn unrecorded(dir: &Path) -> Option<Vec<Recorded>> {
    if receipt(dir)?.symlink_metadata().is_ok() {
        return None;
    }
    // Windows counts tenths of microseconds since 1601.
    let made =
        u64::try_from(u128::from_str_radix(stamp(dir)?, 16).ok()? / 100).ok()?.checked_add(116_444_736_000_000_000)?;
    let then = made - 2 * SECOND..=made.saturating_add(600 * SECOND);
    let (_, paths) = fingerprint(dir)?;
    let update = dir.file_name()?.to_str()?.starts_with("update-");
    let ours = if update {
        // A download can take long, but there is only ever the one file.
        matches!(&paths[1..], [file] if !file.directory && file.path == dir.join("Shoko-Setup.exe"))
    } else {
        // Files get the older date they had in the archive. A later one means that someone saved over the copy.
        paths.iter().all(|p| p.directory || p.changed <= p.created + 60 * SECOND)
    };
    (ours && paths.iter().all(|p| then.contains(&p.created))).then_some(paths)
}

/// Skip all jobs that Shoko can't tell are its own, except empty ones. A broken or busy folder may need manual attention.
pub fn sweep(root: &Path, expired_only: bool) {
    if !plain(root) {
        return;
    }
    for item in fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = item.path();
        if !item.file_type().is_ok_and(|t| t.is_dir()) || receipt(&dir).is_none() {
            continue;
        }
        if expired_only {
            let days = if item.file_name().to_string_lossy().contains('-') { 1 } else { 7 };
            let limit = Duration::from_secs(days * 86400);
            if !item.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > limit)) {
                continue;
            }
        }
        discard(&dir);
        if let Some(paths) = unrecorded(&dir) {
            remove(paths);
        }
    }
}

/// The job's items, the deepest first. Stops at the first one that changed or doesn't go.
fn remove(paths: Vec<Recorded>) -> bool {
    paths.into_iter().rev().all(|item| {
        item.path.parent().is_some_and(plain)
            && item.unchanged()
            && if item.directory { fs::remove_dir(&item.path) } else { fs::remove_file(&item.path) }.is_ok()
    })
}

pub fn discard(dir: &Path) {
    if !plain(dir) {
        return;
    }
    let Some((note, paths)) = verified(dir) else { return emptied(dir) };
    if !remove(paths) {
        return;
    }
    if note.path.parent().is_some_and(plain) && note.unchanged() {
        let _ = fs::remove_file(note.path);
    }
}

#[test]
fn changed_copies_are_never_approved() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-inventory-{id}"));
    let dir = root.join("take-123456789abc");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&dir).unwrap();
    File::create_new(dir.join("first")).unwrap();
    assert!(verified(&dir).is_none());
    finished(&dir, &["unexpected".into()].into());
    assert!(verified(&dir).is_none());
    finished(&dir, &["first".into()].into());
    assert!(verified(&dir).is_some());
    File::create_new(dir.join("later")).unwrap();
    assert!(verified(&dir).is_none());
    assert!(receipt(&root.join("family")).is_none());
    assert!(receipt(&root.join("take-weekend")).is_none());
}

#[test]
fn emptied_jobs_go_and_nothing_else_does() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-emptied-{id}"));
    fs::create_dir(&root).unwrap();
    let job = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        dir
    };
    // Dropped: recorded, then Explorer moved the file away.
    let dropped = job("take-123456789abc");
    File::create_new(dropped.join("first")).unwrap();
    finished(&dropped, &["first".into()].into());
    fs::remove_file(dropped.join("first")).unwrap();
    // Cancelled: no receipt.
    let cancelled = job("take-123456789abd");
    // Someone added a file after the drop.
    let added = job("take-123456789abe");
    File::create_new(added.join("first")).unwrap();
    finished(&added, &["first".into()].into());
    fs::remove_file(added.join("first")).unwrap();
    fs::write(added.join("theirs"), "theirs").unwrap();
    // An empty folder of another name, and a note that isn't ours beside an empty job.
    let other = job("take-weekend");
    let noted = job("take-123456789abf");
    fs::write(receipt(&noted).unwrap(), "theirs").unwrap();

    sweep(&root, true);
    assert!(dropped.exists() && cancelled.exists(), "a job from today may still be in use");
    sweep(&root, false);
    assert!(!dropped.exists() && !receipt(&dropped).unwrap().exists());
    assert!(!cancelled.exists() && !noted.exists());
    assert_eq!(fs::read_to_string(added.join("theirs")).unwrap(), "theirs");
    assert!(other.exists() && receipt(&noted).unwrap().exists());
    fs::remove_dir_all(&root).unwrap();
}

#[test]
fn copies_from_before_receipts_go_when_untouched() {
    let now = || std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-unrecorded-{}", now()));
    fs::create_dir(&root).unwrap();
    let old = std::time::SystemTime::now() - Duration::from_secs(86400 * 400);
    let later = std::time::SystemTime::now() + Duration::from_secs(3600);
    let dated = |path: &Path, when| File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    // As 0.10.2 made them: a folder named by the clock, and a file with its date from the archive.
    let job = |prefix: &str, file: &str| {
        let dir = root.join(format!("{prefix}{:x}", now()));
        fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
        fs::write(dir.join(file), "made up").unwrap();
        dated(&dir.join(file), old);
        dir
    };
    let viewed = job("", "letter.txt");
    let copied = job("take-", "album/one.txt");
    let update = job("update-", "Shoko-Setup.exe");
    dated(&update.join("Shoko-Setup.exe"), later);
    let gone = [&viewed, &copied, &update];

    // Saved over, another file in an update's folder, and a name whose time isn't the folder's.
    let saved = job("", "letter.txt");
    dated(&saved.join("letter.txt"), later);
    let more = job("update-", "Shoko-Setup.exe");
    fs::write(more.join("theirs.txt"), "theirs").unwrap();
    let renamed = root.join(format!("take-{:x}", now() - 86400 * 1_000_000_000));
    fs::create_dir(&renamed).unwrap();
    fs::write(renamed.join("theirs.txt"), "theirs").unwrap();
    // Recorded, and changed since: the receipt decides.
    let recorded = job("take-", "one.txt");
    finished(&recorded, &["one.txt".into()].into());
    fs::write(recorded.join("theirs.txt"), "theirs").unwrap();
    let stay = [&saved, &more, &renamed, &recorded];

    sweep(&root, true);
    assert!(gone.iter().chain(&stay).all(|d| d.exists()), "a job from today may still be in use");
    sweep(&root, false);
    assert!(gone.iter().all(|d| !d.exists()));
    assert!(stay.iter().all(|d| d.exists()));
    assert!(saved.join("letter.txt").exists() && more.join("Shoko-Setup.exe").exists());
    assert!(renamed.join("theirs.txt").exists() && recorded.join("one.txt").exists());
    fs::remove_dir_all(&root).unwrap();
}
