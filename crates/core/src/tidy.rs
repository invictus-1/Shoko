// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Cleaning up after a Shoko that was stopped halfway, and taking turns at changing an archive.
//! Both use locks on small files in the temporary folder. Windows lifts them when a program ends,
//! however it ends.

use crate::output::inside;
use crate::{Control, Format, Result};
use shoko_words::{fill, key, tr};
use std::collections::HashMap;
use std::fs::{self, File, TryLockError};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// Archives take turns in this many rows. Two that share one only wait a little longer.
const ROWS: u64 = 64;

fn folder(name: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("Shoko-work").join(name);
    let _held = crate::hold_folders(&dir, true).ok()?;
    Some(dir)
}

/// Waits until nobody else is changing this archive. The turn ends when the file is dropped.
pub(crate) fn turn(archive: &Path, control: &Control) -> Result<Option<File>> {
    let mut hash = DefaultHasher::new();
    archive.to_string_lossy().to_lowercase().hash(&mut hash);
    let row = folder("turns").map(|d| d.join((hash.finish() % ROWS).to_string()));
    let open = |p: PathBuf| File::options().write(true).create(true).truncate(false).open(p).ok();
    let Some(file) = row.and_then(open) else { return Ok(None) };
    loop {
        control.check()?;
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(50)),
            Err(TryLockError::Error(_)) => return Ok(None),
        }
    }
}

/// A note that a file or folder is only there while Shoko works. For a folder, it is also the list of what
/// Shoko made in it, so the next start can tell that from everything else.
pub(crate) struct Unfinished {
    path: PathBuf,
    /// The same without links, which is how files inside are written.
    full: PathBuf,
    note: Mutex<Option<(PathBuf, File)>>,
    since: Instant,
    /// The last sign of life, in milliseconds after `since`.
    alive: AtomicU64,
}

impl Unfinished {
    /// `archive` is where everything in the folder comes from.
    pub fn new(path: &Path, archive: Option<&Path>) -> Unfinished {
        Unfinished::noted(folder("unfinished"), path, archive)
    }

    fn noted(dir: Option<PathBuf>, path: &Path, archive: Option<&Path>) -> Unfinished {
        Unfinished {
            path: path.to_owned(),
            full: fs::canonicalize(path).unwrap_or_else(|_| path.to_owned()),
            note: Mutex::new(dir.and_then(|dir| note(&dir, path, archive))),
            since: Instant::now(),
            alive: AtomicU64::new(0),
        }
    }

    /// Something new in the folder. A file is not complete yet.
    pub fn made(&self, path: &Path) {
        let line = |m: fs::Metadata| Some(format!("{} {}", if m.is_dir() { "folder" } else { "new" }, created(&m)?));
        self.add(path, path.symlink_metadata().ok().and_then(line));
    }

    /// A file in the folder that nobody writes to any more.
    pub fn finished(&self, path: &Path) {
        let line = |m: fs::Metadata| Some(format!("file {} {} {}", created(&m)?, m.len(), ticks(m.modified().ok()?)?));
        self.add(path, path.symlink_metadata().ok().and_then(line));
    }

    pub fn renamed(&self, from: &Path, to: &Path) {
        self.add(to, self.name(from).map(|n| format!("renamed {n}\t")));
    }

    fn name(&self, path: &Path) -> Option<String> {
        let name = [&self.full, &self.path].map(|folder| inside(folder, path)).into_iter().find(|n| !n.is_empty())?;
        (!name.contains(char::is_control)).then_some(name)
    }

    /// Written at once, so it is there when Shoko suddenly isn't. What is missing here only stays longer.
    fn add(&self, path: &Path, line: Option<String>) {
        if let (Some(line), Some(name)) = (line, self.name(path))
            && let Some((_, file)) = &mut *lock(&self.note)
        {
            let gap = if line.ends_with('\t') { "" } else { " " };
            let _ = file.write_all(format!("{line}{gap}{name}\n").as_bytes());
        }
        self.alive();
    }

    /// Dates the note about once a second. A half-written file with a later date is somebody else's work.
    pub fn alive(&self) {
        let (now, last) = (self.since.elapsed().as_millis() as u64 + 1000, self.alive.load(Relaxed));
        if now - last.min(now) >= 1000
            && self.alive.compare_exchange(last, now, Relaxed, Relaxed).is_ok()
            && let Some((_, file)) = &*lock(&self.note)
        {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// From now on, what is there belongs to the person.
    pub fn give_up(self) {
        if let Some((note, file)) = lock(&self.note).take() {
            drop(file);
            forget(&note);
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn forget(note: &Path) {
    if let Some(parent) = note.parent()
        && let Ok(_held) = crate::hold_folders(parent, false)
    {
        let _ = fs::remove_file(note);
    }
}

/// Not there, although the folder around it is. On a drive that was taken out, nobody knows.
fn gone(path: &Path) -> bool {
    path.symlink_metadata().is_err_and(|e| e.kind() == ErrorKind::NotFound)
        && std::path::absolute(path).is_ok_and(|p| p.parent().is_some_and(|p| p.symlink_metadata().is_ok()))
}

/// New work has an unpredictable name, never a user's archive name.
pub(crate) fn work_name(kind: &str) -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| crate::Error::Unsupported(fill("no random numbers ({why})", &[("why", &e)])))?;
    Ok(format!(".shoko-{kind}-{:032x}", u128::from_le_bytes(bytes)))
}

fn identity(path: &Path, folder: bool) -> Option<&str> {
    let name = path.file_name()?.to_str()?.strip_prefix(".shoko-")?;
    let (kind, id) = name.split_once('-')?;
    let known = if folder { matches!(kind, "unpacking" | "changing" | "converting") } else { kind == "partial" };
    if !known {
        return None;
    }
    (id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())).then_some(id)
}

fn ticks(time: SystemTime) -> Option<u128> {
    Some(time.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos())
}

fn created(meta: &fs::Metadata) -> Option<u128> {
    ticks(meta.created().ok()?)
}

fn note(dir: &Path, path: &Path, archive: Option<&Path>) -> Option<(PathBuf, File)> {
    let path = std::path::absolute(path).ok()?;
    let meta = path.symlink_metadata().ok()?;
    let id = identity(&path, meta.is_dir())?;
    let note = dir.join(format!("{id}.work"));
    let mut text = format!("Shoko 3\n{}\n{}\n", created(&meta)?, path.to_str()?);
    for part in archive.map(Format::all_parts).into_iter().flatten() {
        let line = || {
            let part = fs::canonicalize(part).ok()?;
            let meta = part.symlink_metadata().ok()?;
            let name = part.to_str().filter(|n| !n.contains(char::is_control))?;
            Some(format!("archive {} {} {name}\n", meta.len(), ticks(meta.modified().ok()?)?))
        };
        // Without one of the parts, nothing can be compared later.
        text += &line().unwrap_or_else(|| "archive ?\n".into());
    }
    let mut file = File::create_new(&note).ok()?;
    // Another Shoko that is starting may look at it for a moment.
    file.lock().ok()?;
    file.write_all(text.as_bytes()).ok()?;
    Some((note, file))
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some((note, file)) = lock(&self.note).take() {
            drop(file);
            // Something can be in use and stay. The next start sees to it.
            if gone(&self.path) {
                forget(&note);
            }
        }
    }
}

/// Only an exact pair can qualify. Old notes are just paths, so leave them alone.
fn recorded<'a>(note: &Path, text: &'a str) -> Option<(&'a Path, u128, bool)> {
    let text = text.strip_prefix("Shoko 2\n").or_else(|| text.strip_prefix("Shoko 3\n"))?;
    let (stamp, raw) = text.split_once('\n')?;
    let path = Path::new(raw);
    if !path.is_absolute()
        || raw.contains(['\n', '\r', '\0'])
        || path.components().any(|c| c == std::path::Component::ParentDir)
    {
        return None;
    }
    #[cfg(windows)]
    if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)))
    {
        return None;
    }
    let folder = identity(path, true).is_some();
    let id = identity(path, folder)?;
    (note.file_name()?.to_str()? == format!("{id}.work")).then_some((path, stamp.parse().ok()?, folder))
}

/// One thing that Shoko made in a folder.
struct Thing {
    created: u128,
    folder: bool,
    /// Size and date of a complete file.
    done: Option<(u64, u128)>,
}

/// A note that was read back.
struct Record {
    path: PathBuf,
    created: u128,
    folder: bool,
    /// Every part of the archive with its size and date, or `None` if that isn't known.
    archive: Vec<Option<(PathBuf, u64, u128)>>,
    things: HashMap<String, Thing>,
    /// The last sign of life.
    alive: SystemTime,
}

impl Record {
    fn read(note: &Path, file: &File) -> Option<Record> {
        // Room for the longest list an archive can have. Anything longer isn't from here.
        let mut lines = BufReader::new(file.take(1 << 30));
        let mut line = || {
            let mut text = String::new();
            lines.read_line(&mut text).ok().filter(|&n| n > 0).map(|_| text)
        };
        let head = line()? + &line()? + &line()?;
        let (path, created, folder) = recorded(note, head.strip_suffix('\n').unwrap_or(&head))?;
        let path = path.to_owned();
        let alive = file.metadata().ok()?.modified().ok()?;
        let mut record = Record { path, created, folder, archive: Vec::new(), things: HashMap::new(), alive };
        while let Some(text) = line() {
            if !head.starts_with("Shoko 3") {
                return None;
            }
            // The last one may be cut off.
            let Some(text) = text.strip_suffix('\n') else { break };
            record.add(text)?;
        }
        Some(record)
    }

    fn add(&mut self, line: &str) -> Option<()> {
        let (what, rest) = line.split_once(' ')?;
        let number = |text: &mut &str| -> Option<u128> {
            let (number, rest) = text.split_once(' ')?;
            *text = rest;
            number.parse().ok()
        };
        let mut rest = rest;
        match what {
            "archive" => {
                let part = number(&mut rest).zip(number(&mut rest));
                self.archive.push(part.map(|(size, date)| (rest.into(), size as u64, date)));
            }
            "renamed" => {
                let (from, to) = rest.split_once('\t')?;
                let moved = |n: &str| {
                    let rest = n.strip_prefix(from).filter(|r| r.is_empty() || r.starts_with('/'))?;
                    Some(format!("{to}{rest}"))
                };
                let things = std::mem::take(&mut self.things).into_iter();
                self.things = things.map(|(n, thing)| (moved(&n).unwrap_or(n), thing)).collect();
            }
            "folder" | "new" | "file" => {
                let created = number(&mut rest)?;
                let done = if what == "file" { Some((number(&mut rest)? as u64, number(&mut rest)?)) } else { None };
                self.things.insert(rest.to_owned(), Thing { created, folder: what == "folder", done });
            }
            _ => return None,
        }
        Some(())
    }

    /// The archive is still what it was, and stays that way as long as these are open.
    fn archive(&self) -> Option<Vec<File>> {
        let same = |part: &Option<(PathBuf, u64, u128)>| {
            let (path, size, date) = part.as_ref()?;
            let file = crate::platform::hold_file(path).ok()?;
            let meta = file.metadata().ok()?;
            let same = meta.is_file() && meta.len() == *size && ticks(meta.modified().ok()?)? == *date;
            same.then_some(file)
        };
        if self.archive.is_empty() { None } else { self.archive.iter().map(same).collect() }
    }

    /// Removes what is on the list and unchanged, one by one. A folder only goes when nothing is left in it.
    fn clear(&self, folder: &Path, at: &str, stamp: u128) {
        let Ok(held) = crate::platform::hold(folder) else { return };
        if folder.symlink_metadata().ok().and_then(|m| created(&m)) != Some(stamp) {
            return;
        }
        let items: Vec<_> = fs::read_dir(folder).into_iter().flatten().flatten().collect();
        for item in items {
            let Ok(name) = item.file_name().into_string() else { continue };
            let (path, name) = (item.path(), if at.is_empty() { name } else { format!("{at}/{name}") });
            let Ok(meta) = path.symlink_metadata() else { continue };
            let Some(born) = created(&meta).filter(|_| !crate::is_link(&meta)) else { continue };
            let ours = match self.things.get(&name) {
                Some(thing) => born == thing.created && thing.folder == meta.is_dir(),
                None => self.last_moment(&meta),
            };
            if ours && meta.is_dir() {
                self.clear(&path, &name, born);
            } else if ours && meta.is_file() && self.things.get(&name).is_none_or(|t| self.unchanged(t, &meta)) {
                let _ = fs::remove_file(&path);
            }
        }
        held.release();
        let _ = fs::remove_dir(folder);
    }

    /// Each thread makes a file before that gets on the list, so nearly every interruption leaves some. They are empty.
    fn last_moment(&self, meta: &fs::Metadata) -> bool {
        let moment = Duration::from_secs(2);
        (meta.is_dir() || meta.len() == 0)
            && meta.created().is_ok_and(|t| t <= self.alive + moment && t + moment >= self.alive)
    }

    fn unchanged(&self, thing: &Thing, meta: &fs::Metadata) -> bool {
        let Ok(date) = meta.modified() else { return false };
        match thing.done {
            Some((size, then)) => meta.len() == size && ticks(date) == Some(then),
            // Half written, so nobody noted a date. Shoko's last one can't be later than its last sign of life.
            None => date <= self.alive + Duration::from_secs(2),
        }
    }
}

/// A folder from a Shoko that was stopped, with something in it that Shoko must not remove by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Left {
    pub folder: PathBuf,
    /// Where it comes from, if that is known.
    pub archive: Option<PathBuf>,
    /// `remove` can take it away, because the archive it comes from is still there unchanged.
    pub removable: bool,
    note: PathBuf,
}

impl Left {
    /// For tests of what is said about it.
    #[cfg(feature = "test")]
    pub fn made_up(folder: &Path, archive: &Path, removable: bool) -> Left {
        Left { folder: folder.to_owned(), archive: Some(archive.to_owned()), removable, note: PathBuf::new() }
    }

    /// What happened, in one sentence.
    pub fn what(&self) -> String {
        let name = self.folder.file_name().unwrap_or_default().to_string_lossy();
        let doing = name.trim_start_matches(".shoko-").split('-').next().unwrap_or_default();
        let archive = self.archive.as_ref().and_then(|a| a.file_name()).map(|n| n.to_string_lossy());
        let Some(archive) = archive else {
            return tr(match doing {
                "unpacking" => key("Shoko was interrupted while unpacking an archive."),
                "converting" => key("Shoko was interrupted while converting an archive."),
                _ => key("Shoko was interrupted while changing an archive."),
            })
            .into();
        };
        let text = match doing {
            "unpacking" => key("Shoko was interrupted while unpacking {archive}."),
            "converting" => key("Shoko was interrupted while converting {archive}."),
            _ => key("Shoko was interrupted while changing {archive}."),
        };
        fill(text, &[("archive", &archive)])
    }

    /// The person doesn't want it. Only what Shoko made and nobody changed goes, and only while the archive is still
    /// there unchanged. False if something stays.
    pub fn remove(&self) -> bool {
        let clear = || {
            let _held = crate::hold_folders(self.note.parent()?, false).ok()?;
            let file = File::options().read(true).write(true).open(&self.note).ok()?;
            file.try_lock().ok()?;
            let record = Record::read(&self.note, &file)?;
            finish_up(self.note.clone(), file, &record, true)
        };
        clear();
        gone(&self.folder)
    }

    /// The person knows. The folder stays, and nobody mentions it again.
    pub fn forget(&self) {
        forget(&self.note);
    }
}

/// Without the prefix that only Windows itself needs.
fn plain(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match (text.strip_prefix(r"\\?\UNC\"), text.strip_prefix(r"\\?\")) {
        (Some(rest), _) => format!(r"\\{rest}").into(),
        (_, Some(rest)) => rest.into(),
        _ => path.to_owned(),
    }
}

/// Removes the work of a Shoko that was stopped, as far as it is certain that nobody needs it. Returns the rest.
pub fn tidy_up() -> Vec<Left> {
    let Some(dir) = folder("unfinished") else { return Vec::new() };
    let Ok(_held) = crate::hold_folders(&dir, false) else { return Vec::new() };
    tidy(&dir)
}

fn tidy(dir: &Path) -> Vec<Left> {
    let mut records = Vec::new();
    for item in fs::read_dir(dir).into_iter().flatten().flatten() {
        let note = item.path();
        if note.extension().is_none_or(|e| e != "work") || !item.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(file) = File::options().read(true).write(true).open(&note) else { continue };
        if file.try_lock().is_ok()
            && let Some(record) = Record::read(&note, &file)
        {
            records.push((note, file, record));
        }
    }
    // Unfinished archives can lie in one of the folders.
    records.sort_by_key(|r| r.2.folder);
    records.into_iter().filter_map(|(note, file, record)| finish_up(note, file, &record, false)).collect()
}

/// `asked` if the person wants it gone.
fn finish_up(note: PathBuf, file: File, record: &Record, asked: bool) -> Option<Left> {
    let path = &record.path;
    let _parent = crate::hold_folders(path.parent()?, false).ok()?;
    let unpacked = path.file_name()?.to_str()?.starts_with(".shoko-unpacking-");
    if let Ok(meta) = path.symlink_metadata() {
        let kind_matches = if record.folder { meta.is_dir() } else { meta.is_file() };
        if created(&meta) != Some(record.created) || !kind_matches {
            return None;
        }
        if !record.folder {
            let _ = fs::remove_file(path);
        } else if fs::remove_dir(path).is_err()
            // The person asked for what was being unpacked, and may be using it.
            && (asked || !unpacked)
            && let Some(_archive) = record.archive()
        {
            // Without the prefix, Windows has a limit for long paths.
            record.clear(&fs::canonicalize(path).ok()?, "", record.created);
        }
    }
    if gone(path) {
        drop(file);
        forget(&note);
        return None;
    }
    let archive = record.archive.first().and_then(|a| a.as_ref()).map(|a| plain(&a.0));
    let removable = unpacked && !asked && !record.things.is_empty() && record.archive().is_some();
    record.folder.then(|| Left { folder: plain(path), archive, removable, note })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unverified_work_is_left_alone() {
        let dir = std::env::temp_dir();
        let id = "0123456789abcdef0123456789abcdef";
        let marker = dir.join(format!("{id}.work"));
        let partial = dir.join(format!(".shoko-partial-{id}"));
        let record = |path: &Path| format!("Shoko 2\n42\n{}", path.display());
        assert_eq!(recorded(&marker, &record(&partial)), Some((partial.as_path(), 42, false)));
        assert!(recorded(&marker, &partial.to_string_lossy()).is_none());
        assert!(recorded(&dir.join("other.work"), &record(&partial)).is_none());
        for name in ["family.partial.zip", ".changing-1", ".unpacking-2", ".shoko-partial-1", "partial"] {
            assert!(recorded(&marker, &record(&dir.join(name))).is_none());
        }
        let work = dir.join(format!(".shoko-unpacking-{id}"));
        assert_eq!(recorded(&marker, &record(&work)), Some((work.as_path(), 42, true)));
    }

    /// A folder for one test, with the notes in it, an archive, and work that was interrupted.
    struct Scene {
        dir: PathBuf,
        archive: PathBuf,
        work: PathBuf,
    }

    impl Scene {
        fn new(name: &str, kind: &str) -> (Scene, Unfinished) {
            let dir = std::env::temp_dir().join(format!("shoko-{name}-{}", work_name(kind).unwrap()));
            let (archive, work) = (dir.join("photos.7z"), dir.join(work_name(kind).unwrap()));
            fs::create_dir_all(dir.join("notes")).unwrap();
            fs::create_dir(&work).unwrap();
            fs::write(&archive, "archive").unwrap();
            let note = Unfinished::noted(Some(dir.join("notes")), &work, Some(&archive));
            let made = |name: &str| {
                fs::create_dir(work.join(name)).unwrap();
                note.made(&work.join(name));
            };
            ["contents", "contents/sub", "contents/sub/empty"].into_iter().for_each(made);
            for name in ["contents/a.txt", "contents/sub/b.txt", "contents/half.txt"] {
                let mut file = File::create_new(work.join(name)).unwrap();
                note.made(&work.join(name));
                file.write_all(b"secret").unwrap();
                if !name.contains("half") {
                    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000)).unwrap();
                    drop(file);
                    note.finished(&work.join(name));
                }
            }
            (Scene { dir, archive, work }, note)
        }

        fn tidy(&self) -> Vec<Left> {
            tidy(&self.dir.join("notes"))
        }

        fn notes(&self) -> usize {
            fs::read_dir(self.dir.join("notes")).unwrap().count()
        }

        /// Files that are still there.
        fn files(&self) -> Vec<String> {
            fn walk(dir: &Path, at: &Path, all: &mut Vec<String>) {
                for path in fs::read_dir(dir).into_iter().flatten().flatten().map(|i| i.path()) {
                    match path.symlink_metadata().unwrap().is_dir() {
                        true => walk(&path, at, all),
                        false => all.push(inside(at, &path)),
                    }
                }
            }
            let mut all = Vec::new();
            walk(&self.work, &self.work, &mut all);
            all.sort();
            all
        }

        fn told(&self, left: &[Left]) {
            let [left] = left else { panic!("{left:?}") };
            // The archive is told by its full name, also when the temp folder came in as a short one (RUNNER~1).
            // One test takes the archive away, so only its folder is looked up.
            let full = |p: &Path| fs::canonicalize(p.parent().unwrap()).unwrap().join(p.file_name().unwrap());
            assert_eq!(left.folder, self.work);
            assert_eq!(left.archive.as_deref().map(full), Some(full(&self.archive)));
            assert!(!left.removable || left.what().contains("unpacking"));
            assert_eq!(self.notes(), 1);
        }
    }

    impl Drop for Scene {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    const ALL: [&str; 3] = ["contents/a.txt", "contents/half.txt", "contents/sub/b.txt"];

    #[test]
    fn interrupted_work_goes_when_nothing_changed() {
        for kind in ["changing", "converting"] {
            let (scene, note) = Scene::new("goes", kind);
            fs::rename(scene.work.join("contents/sub"), scene.work.join("contents/other")).unwrap();
            note.renamed(&scene.work.join("contents/sub"), &scene.work.join("contents/other"));
            drop(note);
            assert_eq!((scene.files().len(), scene.notes()), (3, 1), "the note stays with the folder");
            assert_eq!(scene.tidy(), []);
            assert!(!scene.work.exists() && scene.archive.exists());
            assert_eq!(scene.notes(), 0);
        }
    }

    #[test]
    fn what_is_not_from_shoko_stays_and_is_told() {
        let (scene, note) = Scene::new("foreign", "changing");
        drop(note);
        fs::write(scene.work.join("contents/sub/mine.txt"), "mine").unwrap();
        fs::write(scene.work.join("contents/a.txt"), "edited").unwrap();
        let later = File::options().write(true).open(scene.work.join("contents/half.txt")).unwrap();
        later.set_modified(SystemTime::now() + Duration::from_secs(3)).unwrap();
        drop(later);
        // The same name and contents, but another file.
        let again = scene.work.join("contents/again.txt");
        fs::write(&again, "secret").unwrap();
        scene.told(&scene.tidy());
        let stay = ["contents/a.txt", "contents/again.txt", "contents/half.txt", "contents/sub/mine.txt"];
        assert_eq!(scene.files(), stay);
        // Until the person says that it's fine.
        let left = scene.tidy();
        scene.told(&left);
        assert!(left[0].what().contains("changing photos.7z"));
        left[0].forget();
        assert_eq!((scene.tidy(), scene.notes()), (vec![], 0));
        assert_eq!(scene.files(), stay);
    }

    #[test]
    fn nothing_goes_when_the_archive_is_not_the_same() {
        let date = |scene: &Scene| fs::metadata(&scene.archive).unwrap().modified().unwrap();
        let changes: [fn(&Scene, SystemTime); 3] = [
            |scene, _| fs::remove_file(&scene.archive).unwrap(),
            |scene, _| fs::write(&scene.archive, "another").unwrap(),
            |scene, then| {
                fs::write(&scene.archive, "longer than it was").unwrap();
                File::options().write(true).open(&scene.archive).unwrap().set_modified(then).unwrap();
            },
        ];
        for change in changes {
            let (scene, note) = Scene::new("archive", "changing");
            drop(note);
            let then = date(&scene);
            std::thread::sleep(Duration::from_millis(30));
            change(&scene, then);
            scene.told(&scene.tidy());
            assert_eq!(scene.files(), ALL);
        }
    }

    #[test]
    fn work_that_goes_on_is_left_alone() {
        let (scene, note) = Scene::new("busy", "changing");
        assert_eq!(scene.tidy(), []);
        assert_eq!((scene.files().len(), scene.notes()), (3, 1));
        drop(note);
    }

    /// The person asked for these files, and may be using them.
    #[test]
    fn unpacked_files_are_only_told() {
        let (scene, note) = Scene::new("unpacking", "unpacking");
        drop(note);
        scene.told(&scene.tidy());
        assert_eq!(scene.files(), ALL);
        fs::remove_dir_all(&scene.work).unwrap();
        assert_eq!((scene.tidy(), scene.notes()), (vec![], 0));
    }

    #[test]
    fn unpacked_files_go_when_the_person_says_so() {
        let (scene, note) = Scene::new("asked", "unpacking");
        drop(note);
        let left = scene.tidy();
        assert!(left[0].removable && left[0].remove());
        assert!(!scene.work.exists() && scene.archive.exists());
        assert_eq!(scene.notes(), 0);
    }

    /// Found with a real interruption: files that were made, but not yet on the list.
    #[test]
    fn empty_files_of_the_last_moment_go_too() {
        let last = |scene: &Scene| {
            fs::write(scene.work.join("contents/sub/just made.txt"), "").unwrap();
            fs::create_dir(scene.work.join("just made")).unwrap();
        };
        let (scene, note) = Scene::new("moment", "changing");
        last(&scene);
        drop(note);
        assert_eq!(scene.tidy(), []);
        assert!(!scene.work.exists());
        // Long after it, they are somebody else's.
        let (scene, note) = Scene::new("later", "changing");
        last(&scene);
        drop(note);
        let file = fs::read_dir(scene.dir.join("notes")).unwrap().next().unwrap().unwrap().path();
        let then = SystemTime::now() - Duration::from_secs(60);
        File::options().write(true).open(file).unwrap().set_modified(then).unwrap();
        scene.told(&scene.tidy());
        assert!(scene.work.join("just made").exists() && scene.work.join("contents/sub/just made.txt").exists());
    }

    #[test]
    fn what_somebody_changed_stays_even_then() {
        let (scene, note) = Scene::new("kept", "unpacking");
        drop(note);
        let left = scene.tidy();
        fs::write(scene.work.join("contents/a.txt"), "edited").unwrap();
        fs::write(scene.work.join("mine.txt"), "mine").unwrap();
        assert!(!left[0].remove());
        assert_eq!(scene.files(), ["contents/a.txt", "mine.txt"]);
        scene.told(&scene.tidy());
    }

    #[test]
    fn without_its_archive_nothing_is_offered_or_removed() {
        let (scene, note) = Scene::new("only", "unpacking");
        drop(note);
        let left = scene.tidy();
        // It changes after the question was on the screen.
        fs::write(&scene.archive, "another one").unwrap();
        assert!(!left[0].remove());
        assert!(!scene.tidy()[0].removable);
        assert_eq!(scene.files(), ALL);
    }

    #[test]
    fn notes_without_a_full_list_remove_nothing() {
        // From an older version.
        let (scene, note) = Scene::new("old", "changing");
        drop(note);
        let file = fs::read_dir(scene.dir.join("notes")).unwrap().next().unwrap().unwrap().path();
        let text = fs::read_to_string(&file).unwrap();
        let old: Vec<&str> = text.lines().skip(1).take(2).collect();
        fs::write(&file, format!("Shoko 2\n{}", old.join("\n"))).unwrap();
        let left = scene.tidy();
        assert_eq!((left.len(), &left[0].folder, &left[0].archive), (1, &scene.work, &None));
        assert_eq!(scene.files(), ALL);
        // Cut off in the middle, like after a power cut: the last file isn't certain.
        let cut = text.rfind("contents/half.txt").unwrap() + 5;
        fs::write(&file, &text[..cut]).unwrap();
        scene.told(&scene.tidy());
        assert_eq!(scene.files(), ["contents/half.txt"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_in_the_work_is_not_followed() {
        let (scene, note) = Scene::new("junction", "changing");
        drop(note);
        let (sub, away) = (scene.work.join("contents").join("sub"), scene.dir.join("away"));
        fs::rename(&sub, &away).unwrap();
        let made = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&sub).arg(&away).output();
        assert!(made.unwrap().status.success());
        scene.told(&scene.tidy());
        assert!(away.join("b.txt").exists() && away.join("empty").exists());
        assert!(!scene.work.join("contents/a.txt").exists());
        fs::remove_dir(&sub).unwrap();
    }
}
