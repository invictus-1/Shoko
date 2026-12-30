// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The only code that creates files during extraction.

use crate::error::CAN_REPAIR;
use crate::platform::write_web_mark;
use crate::sanitize::{PathProblem, SafePath, sanitize};
use crate::tidy::Unfinished;
use crate::{Control, Error, ExtractOptions, Limits, Result};
use shoko_words::{self as words, tr};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::SystemTime;

pub(crate) const BUFFER: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Conflict {
    /// Keep both: the new file becomes "name (2).ext".
    #[default]
    Rename,
    Skip,
    Overwrite,
    /// Unpack everything first, then ask about each file that is already there (`Control::question`).
    /// Only for a program that answers.
    Ask,
}

/// Part of an archive. Names are cleaned paths with forward slashes; a folder includes its contents.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    pub names: HashSet<String>,
    /// How many leading folders to leave out of the result.
    pub skip: usize,
}

impl Selection {
    fn place(&self, path: SafePath) -> Option<SafePath> {
        let mut at = String::new();
        let chosen = path.components().iter().any(|c| {
            if !at.is_empty() {
                at.push('/');
            }
            at.push_str(c);
            self.names.contains(&at)
        });
        if chosen { path.skip(self.skip) } else { None }
    }
}

/// What happened, including everything that was blocked or changed. Nothing is silent.
#[derive(Debug, Default)]
pub struct Report {
    pub files: u64,
    pub bytes: u64,
    /// Where the result ended up.
    pub output: PathBuf,
    /// Entries that failed or were refused for safety.
    pub problems: Vec<String>,
    /// Harmless changes, such as a name Windows does not allow being adjusted.
    pub notes: Vec<String>,
    /// Something in the archive is damaged, and it has repair data. See `repair`.
    pub repairable: bool,
    /// Someone chose to leave some files in the archive.
    pub skipped: bool,
    /// Windows won't warn about these files: the archive has its marker for files from the internet, but the drive
    /// could not store it.
    pub unmarked: bool,
    /// Relative paths made during a selection, for short-lived Explorer copies.
    pub created: HashSet<PathBuf>,
}

/// Keeps one file in memory instead of writing it.
pub(crate) struct Capture {
    data: Mutex<Vec<u8>>,
    most: usize,
    complete: AtomicBool,
}

/// What came out: paths in the folder, and how big each file is.
#[derive(Default)]
pub(crate) struct Made {
    /// Files that could not keep their name because another entry has it, and that name. Full paths.
    pub numbered: HashMap<PathBuf, String>,
    /// Everything, with forward slashes. Folders have no size. Only if somebody asked for it.
    pub all: HashMap<String, Option<u64>>,
}

pub(crate) struct Output<'a> {
    /// `None` when only testing.
    root: Option<PathBuf>,
    capture: Option<Capture>,
    web_mark: Option<Vec<u8>>,
    write_mark: fn(&Path, &[u8]) -> io::Result<()>,
    unmarked: AtomicBool,
    repairable: AtomicBool,
    selection: Option<&'a Selection>,
    limits: &'a Limits,
    pub control: &'a Control,
    archive_size: u64,
    produced: AtomicU64,
    skipped: AtomicU64,
    /// Bytes that already show as done, although their files are only being made.
    ahead: AtomicU64,
    files: AtomicU64,
    folders: AtomicU64,
    dirs: Mutex<HashMap<PathBuf, crate::HeldDirectory>>,
    created: Mutex<HashSet<PathBuf>>,
    /// Lowercased paths taken by this archive, with the last number handed out for each.
    claimed: Mutex<HashMap<String, u32>>,
    /// Where each file went, for formats that store equal files only once.
    places: Mutex<Option<HashMap<String, PathBuf>>>,
    made: Mutex<Made>,
    /// Whether to remember everything that is made, and where to write that down for the next start.
    all: bool,
    note: Option<&'a Unfinished>,
    problems: Mutex<Vec<String>>,
    notes: Mutex<Vec<String>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<'a> Output<'a> {
    pub fn new(
        root: Option<&Path>,
        web_mark: Option<Vec<u8>>,
        options: &'a ExtractOptions,
        control: &'a Control,
        archive_size: u64,
    ) -> Result<Self> {
        // Canonical paths are `\\?\` paths on Windows: no length limit, no name rewriting.
        let root = match root {
            Some(r) => Some(fs::canonicalize(r).map_err(|e| Error::io(r, e))?),
            None => None,
        };
        Ok(Output {
            root,
            capture: None,
            web_mark,
            write_mark: write_web_mark,
            unmarked: AtomicBool::new(false),
            repairable: AtomicBool::new(false),
            selection: options.selection.as_ref(),
            limits: &options.limits,
            control,
            archive_size,
            produced: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            ahead: AtomicU64::new(0),
            files: AtomicU64::new(0),
            folders: AtomicU64::new(0),
            dirs: Mutex::default(),
            created: Mutex::default(),
            claimed: Mutex::default(),
            places: Mutex::default(),
            made: Mutex::default(),
            all: false,
            note: None,
            problems: Mutex::default(),
            notes: Mutex::default(),
        })
    }

    /// Writes everything that is made in this note. With `all`, `into_report` has that list as well.
    pub fn keep_list(&mut self, note: &'a Unfinished, all: bool) {
        (self.note, self.all) = (Some(note), all);
    }

    /// Keeps up to `most` bytes of what is selected, then stops the job.
    pub fn capture(&mut self, most: usize) {
        self.capture = Some(Capture { data: Mutex::default(), most, complete: AtomicBool::new(false) });
    }

    /// What was captured, if that worked, and whether it is the whole file.
    pub fn captured(self) -> Option<(Vec<u8>, bool)> {
        let c = self.capture?;
        let (data, complete) = (c.data.into_inner().unwrap_or_else(PoisonError::into_inner), c.complete.into_inner());
        (complete || data.len() >= c.most).then_some((data, complete))
    }

    pub fn problem(&self, name: &str, why: impl std::fmt::Display) {
        lock(&self.problems).push(format!("{}: {why}", printable(name)));
    }

    /// Said once, after everything that is damaged.
    pub fn repairable(&self) {
        self.repairable.store(true, Relaxed);
        lock(&self.problems).push(tr(CAN_REPAIR).into());
    }

    pub fn first_problem(&self) -> Option<String> {
        lock(&self.problems).first().cloned()
    }

    fn note(&self, text: String) {
        lock(&self.notes).push(text);
    }

    /// Ends one entry: ordinary failures are recorded, job-wide ones are passed up.
    pub fn settle(&self, name: &str, result: Result<()>) -> Result<()> {
        match result {
            Err(e) if e.is_fatal() => Err(e),
            Err(e) => {
                self.problem(name, e);
                Ok(())
            }
            Ok(()) => Ok(()),
        }
    }

    /// Validates a name from the archive. `None` means it was refused (and reported).
    pub fn accept(&self, name: &str, is_dir: bool) -> Option<SafePath> {
        match sanitize(name) {
            Ok(path) => {
                let path = match self.selection {
                    Some(s) => s.place(path)?,
                    None => path,
                };
                if path.altered {
                    self.note(words::fill(
                        "{name} was saved as {saved}",
                        &[("name", &printable(name)), ("saved", &path)],
                    ));
                }
                Some(path)
            }
            Err(_) if self.selection.is_some() => None,
            Err(PathProblem::Empty) if is_dir => None,
            Err(why) => {
                self.problem(name, why.blocked());
                None
            }
        }
    }

    pub fn wants(&self, name: &str) -> bool {
        self.selection.is_none_or(|s| sanitize(name).is_ok_and(|p| s.place(p).is_some()))
    }

    /// Wanted, or refused, which `accept` has to report.
    pub fn concerns(&self, name: &str) -> bool {
        self.selection.is_none_or(|s| sanitize(name).map_or(true, |p| s.place(p).is_some()))
    }

    /// No file came out right so far.
    pub fn empty(&self) -> bool {
        self.files.load(Relaxed) == 0
    }

    pub fn takes_all(&self) -> bool {
        self.selection.is_none()
    }

    /// Unpacked size of everything that will be written, for progress.
    pub fn expect<'n>(&self, entries: impl Iterator<Item = (&'n str, u64)>) {
        let total = entries.filter(|(name, _)| self.wants(name)).fold(0u64, |sum, (_, size)| sum.saturating_add(size));
        self.control.bytes_total.store(total, Relaxed);
    }

    pub fn make_dir(&self, path: &SafePath) -> Result<()> {
        self.ensure_dirs(path.components()).map(drop)
    }

    /// Creates each level itself and refuses to pass through links or junctions.
    fn ensure_dirs(&self, components: &[String]) -> Result<PathBuf> {
        let Some(root) = &self.root else { return Ok(PathBuf::new()) };
        let mut dir = root.clone();
        dir.extend(components);
        if components.is_empty() || lock(&self.dirs).contains_key(&dir) {
            return Ok(dir);
        }
        let mut at = root.clone();
        for c in components {
            at.push(c);
            if lock(&self.dirs).contains_key(&at) {
                continue;
            }
            match fs::create_dir(&at) {
                Ok(()) => {
                    if let Some(note) = self.note {
                        note.made(&at);
                    }
                    self.remember_copy(&at, None);
                    // One entry can ask for two hundred of them, and each takes about 1 KB on the disk.
                    self.limits.check_entries(self.folders.fetch_add(1, Relaxed) + 1)?;
                    self.skip(1024)?;
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    let meta = fs::symlink_metadata(&at).map_err(|e| Error::io(&at, e))?;
                    if meta.file_type().is_symlink() {
                        return Err(Error::Unsupported(tr("blocked, the path goes through a link").into()));
                    }
                    if !meta.is_dir() {
                        return Err(Error::io(&at, e));
                    }
                }
                Err(e) => return Err(Error::io(&at, e)),
            }
            let held = crate::platform::hold(&at).map_err(|e| Error::io(&at, e))?;
            lock(&self.dirs).insert(at.clone(), held);
        }
        Ok(dir)
    }

    /// Reserves a name no other entry of this archive has, ignoring case like Windows does.
    /// Two entries can then never write to the same file, whichever thread is faster.
    fn claim(&self, dir: &Path, name: &str) -> PathBuf {
        let key = |p: &Path| p.to_string_lossy().to_lowercase();
        let plain = dir.join(name);
        let mut claimed = lock(&self.claimed);
        // Remembers the last number used, so thousands of equal names stay cheap.
        let mut n = claimed.get(&key(&plain)).map_or(1, |n| n + 1);
        loop {
            let path = dir.join(numbered(name, n));
            if n == 1 || !claimed.contains_key(&key(&path)) {
                claimed.insert(key(&path), 1);
                claimed.insert(key(&plain), n);
                return path;
            }
            n += 1;
        }
    }

    /// Opens a new file for an entry. Never replaces anything.
    pub fn create(&self, path: &SafePath) -> Result<OutFile<'_>> {
        self.control.check()?;
        if let Some(name) = path.components().last() {
            self.control.set_current(name);
        }
        let wrap = |file, path| OutFile { out: self, file, path, written: 0, done: false };
        if self.root.is_none() {
            return Ok(wrap(None, PathBuf::new()));
        }
        let (name, parents) = path.components().split_last().ok_or_else(|| Error::corrupt(tr("empty path")))?;
        let dir = self.ensure_dirs(parents)?;
        let out = loop {
            let target = self.claim(&dir, name);
            match create_new(&target) {
                Ok(file) => {
                    if let Some(note) = self.note {
                        note.made(&target);
                    }
                    break wrap(Some(file), target);
                }
                // A folder has the name, or a file has it as its short one.
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::io(&target, e)),
            }
        };
        if let Some(places) = &mut *lock(&self.places) {
            places.entry(path.to_string()).or_insert_with(|| out.path.clone());
        }
        let saved = out.path.file_name().unwrap_or_default().to_string_lossy();
        if saved != name.as_str() {
            self.note(words::fill(
                "{name} already exists, saved as {saved}",
                &[("name", &printable(name)), ("saved", &saved)],
            ));
            lock(&self.made).numbered.insert(out.path.clone(), name.clone());
        }
        // Marked before any content is written, so no unmarked file can be left behind.
        if let Some(mark) = &self.web_mark
            && (self.write_mark)(&out.path, mark).is_err()
            && !self.unmarked.swap(true, Relaxed)
        {
            self.note(tr("some files could not get Windows' \"downloaded from the internet\" marker").into());
        }
        Ok(out)
    }

    /// Keeps track of where files go, so `duplicate` can find them.
    pub fn remember(&self) {
        *lock(&self.places) = Some(HashMap::new());
    }

    /// Writes `name` as a copy of `of`, another file from this archive that is already unpacked.
    pub fn duplicate(&self, name: &str, of: &str, modified: Option<SystemTime>) -> Result<()> {
        let Some(path) = self.accept(name, false) else { return Ok(()) };
        if self.capture.is_some() {
            return Err(Error::Unsupported(words::fill(
                "it is a copy of {name}, look at that one",
                &[("name", &printable(of))],
            )));
        }
        if self.root.is_none() {
            return Ok(());
        }
        let source = sanitize(of).ok().and_then(|p| self.selection.map_or(Some(p.clone()), |s| s.place(p)));
        let source = source.and_then(|p| lock(&self.places).as_ref()?.get(&p.to_string()).cloned());
        let same = || {
            Error::Unsupported(words::fill(
                "it is a copy of {name}, which was not unpacked",
                &[("name", &printable(of))],
            ))
        };
        let mut source = File::open(source.ok_or_else(same)?).map_err(|_| same())?;
        let mut file = self.create(&path)?;
        file.copy(&mut source, &mut vec![0; BUFFER], u64::MAX, |_| {})?;
        file.finish(modified)
    }

    /// Shows `n` bytes as done before they are written, for formats that take much longer to unpack than to write.
    pub fn early(&self, n: u64) {
        self.ahead.fetch_add(n, Relaxed);
        self.control.bytes_done.fetch_add(n, Relaxed);
    }

    /// Counts real output against the zip-bomb limits.
    fn count(&self, n: usize) -> Result<()> {
        self.control.check()?;
        if let Some(note) = self.note {
            note.alive();
        }
        let ahead = self.ahead.try_update(Relaxed, Relaxed, |a| Some(a.saturating_sub(n as u64))).unwrap_or(0);
        self.control.bytes_done.fetch_add((n as u64).saturating_sub(ahead), Relaxed);
        let total = self.produced.fetch_add(n as u64, Relaxed) + n as u64;
        self.check_total(total + self.skipped.load(Relaxed))
    }

    fn check_total(&self, total: u64) -> Result<()> {
        match self.root {
            Some(_) => self.limits.check_ratio(total, self.archive_size),
            None => self.limits.check_bytes(total),
        }
    }

    /// Counts what isn't in the report: folders, and data that had to be unpacked only to reach what comes after it.
    pub fn skip(&self, n: usize) -> Result<()> {
        self.control.check()?;
        let total = self.skipped.fetch_add(n as u64, Relaxed) + n as u64;
        self.check_total(total + self.produced.load(Relaxed))
    }

    fn remember_copy(&self, path: &Path, size: Option<u64>) {
        if self.all
            && let Some(root) = &self.root
        {
            lock(&self.made).all.insert(inside(root, path), size);
        }
        if self.selection.is_some()
            && let Some(root) = &self.root
            && let Ok(relative) = path.strip_prefix(root)
        {
            let mut paths = lock(&self.created);
            if paths.len() < 20_001 {
                paths.insert(relative.to_owned());
            }
        }
    }

    pub fn into_report(self) -> (Report, Made) {
        let report = Report {
            files: self.files.into_inner(),
            bytes: self.produced.into_inner(),
            output: PathBuf::new(),
            problems: self.problems.into_inner().unwrap_or_else(PoisonError::into_inner),
            notes: self.notes.into_inner().unwrap_or_else(PoisonError::into_inner),
            skipped: false,
            unmarked: self.unmarked.into_inner(),
            repairable: self.repairable.into_inner(),
            created: self.created.into_inner().unwrap_or_else(PoisonError::into_inner),
        };
        (report, self.made.into_inner().unwrap_or_else(PoisonError::into_inner))
    }
}

/// A file being extracted. Deleted on drop unless `finish` succeeded.
pub(crate) struct OutFile<'a> {
    out: &'a Output<'a>,
    file: Option<File>,
    path: PathBuf,
    pub written: u64,
    done: bool,
}

impl OutFile<'_> {
    pub fn write(&mut self, data: &[u8]) -> Result<()> {
        self.out.count(data.len())?;
        self.written += data.len() as u64;
        if let Some(c) = &self.out.capture {
            let mut kept = lock(&c.data);
            let room = c.most - kept.len();
            kept.extend(&data[..data.len().min(room)]);
            if data.len() >= room {
                self.out.control.cancel();
            }
        }
        match &mut self.file {
            Some(f) => f.write_all(data).map_err(|e| Error::io(&self.path, e)),
            None => Ok(()),
        }
    }

    /// Copies until the end of `from`, failing as soon as it exceeds `limit`.
    pub fn copy(
        &mut self,
        from: &mut impl Read,
        buf: &mut [u8],
        limit: u64,
        mut seen: impl FnMut(&[u8]),
    ) -> Result<()> {
        loop {
            let n = fill(from, buf).map_err(Error::corrupt)?;
            if n == 0 {
                return Ok(());
            }
            if self.written + n as u64 > limit {
                return Err(Error::Corrupt(tr("contains more data than it declares").into()));
            }
            seen(&buf[..n]);
            self.write(&buf[..n])?;
        }
    }

    pub fn finish(mut self, modified: Option<SystemTime>) -> Result<()> {
        if let Some(file) = self.file.take() {
            if let Some(t) = modified {
                let _ = file.set_modified(t);
            }
            drop(file);
            if let Some(note) = self.out.note {
                note.finished(&self.path);
            }
            self.out.remember_copy(&self.path, Some(self.written));
        }
        self.done = true;
        if let Some(c) = &self.out.capture {
            // Everything fit, unless writing stopped exactly at the limit.
            c.complete.store(self.written == lock(&c.data).len() as u64, Relaxed);
            self.out.control.cancel();
        }
        self.out.files.fetch_add(1, Relaxed);
        self.out.control.files_done.fetch_add(1, Relaxed);
        Ok(())
    }
}

impl Drop for OutFile<'_> {
    fn drop(&mut self) {
        self.file = None;
        if !self.done && !self.path.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Reads until `buf` is full or the input ends.
pub(crate) fn fill(from: &mut (impl Read + ?Sized), buf: &mut [u8]) -> io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match from.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(n)
}

/// `create_new` never follows a link and never truncates an existing file.
fn create_new(path: &Path) -> io::Result<File> {
    // Reading as well: repair data is made from the archive that was just written.
    OpenOptions::new().read(true).write(true).create_new(true).open(path)
}

/// `numbered("a.txt", 2)` is `a (2).txt`; 1 leaves the name alone.
pub(crate) fn numbered(name: &str, n: u32) -> String {
    match name.rfind('.') {
        _ if n < 2 => name.to_owned(),
        Some(dot) if dot > 0 => format!("{} ({n}){}", &name[..dot], &name[dot..]),
        _ => format!("{name} ({n})"),
    }
}

pub(crate) fn create_numbered(dir: &Path, name: &str) -> Result<(PathBuf, File)> {
    for n in 1..100_000 {
        let path = dir.join(numbered(name, n));
        match create_new(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&path, e)),
        }
    }
    Err(Error::Unsupported(words::fill("too many files named {name}", &[("name", &name)])))
}

/// Where something is in a folder, as archives write it.
pub(crate) fn inside(folder: &Path, path: &Path) -> String {
    let names = path.strip_prefix(folder).into_iter().flat_map(|p| p.components());
    names.map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// Archive-supplied text must not carry control characters into a terminal or the UI.
pub(crate) fn printable(name: &str) -> String {
    name.chars().take(300).map(|c| if c.is_control() { '\u{FFFD}' } else { c }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_that_does_not_stick_is_told() {
        let dir = std::env::temp_dir().join(format!("shoko-mark-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (options, control) = (ExtractOptions::default(), Control::default());
        // A drive like FAT32 can't store it. The archive may also have none.
        for (n, mark) in [Some(b"[ZoneTransfer]\r\nZoneId=3".to_vec()), None].into_iter().enumerate() {
            let marked = mark.is_some();
            let mut out = Output::new(Some(&dir), mark, &options, &control, 0).unwrap();
            out.write_mark = |_, _| Err(ErrorKind::Unsupported.into());
            for i in 0..2 {
                out.create(&sanitize(&format!("{n}{i}.txt")).unwrap()).unwrap().finish(None).unwrap();
            }
            let report = out.into_report().0;
            assert_eq!((report.unmarked, report.notes.len()), (marked, usize::from(marked)));
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
