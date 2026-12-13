// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The problem log, and how several Shokos share it.
//!
//! `problems.rs` wants only one program at a time in its folder, but Shoko can be open many times: more
//! windows, and one for each job from the right-click menu. The first keeps the log. The others hand it
//! a problem's code and one number of a known kind, through a small file. Nothing else fits in there.
//! When the first one closes, another that is still open takes over.

// Unchanged in every app of the suite, so it keeps its own layout.
#[macro_use]
#[allow(clippy::all)]
#[rustfmt::skip]
mod problems;
mod problem_list;

pub use problem_list::Problem;
pub use problems::{is_on, report, Detail, Shown};

use problem_list::RARE;
use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock, PoisonError, TryLockError as Busy};
use std::time::{Duration, Instant, SystemTime};

/// The log's own folder, and the one where the others leave their notes.
static PLACES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
/// Whether a crash on this thread is caught, and expected.
static EXPECTED: OnceLock<fn() -> bool> = OnceLock::new();
/// Windows lifts the file's lock when a program ends, however it ends. Also held while taking over and
/// closing, so one can't undo the other. Never asked for in a crash.
static LOCK: Mutex<Option<File>> = Mutex::new(None);
static ROLE: AtomicU8 = AtomicU8::new(OFF);
/// Not started, or finished.
const OFF: u8 = 0;
const KEEPER: u8 = 1;
const GUEST: u8 = 2;

const LOOK: Duration = Duration::from_secs(15);
/// An entry says when it was noted. A note that waited longer would make that wrong.
const STALE: Duration = Duration::from_secs(600);
/// How long one of the `RARE` problems isn't noted again.
const QUIET: Duration = Duration::from_secs(600);
/// Most notes one program hands over, in case something fails without end. Crashes count for themselves.
const MOST: u32 = 60;
const MOST_CRASHES: u32 = 10;

/// Who has the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Keeper {
    /// This Shoko.
    Here,
    /// Another one that is open.
    Another,
    /// None: this one runs as administrator, or can't write to its folder.
    Nobody,
}

/// Call once, with Shoko's folder under `%LOCALAPPDATA%`. True if the last run ended without closing.
/// `expected` says whether a crash on this thread is caught and no news to anyone.
pub fn start(dir: &Path, expected: fn() -> bool) -> bool {
    if PLACES.set((dir.join("Problems"), dir.join("spool").join("problems"))).is_err() {
        return false;
    }
    let _ = EXPECTED.set(expected);
    ROLE.store(GUEST, SeqCst);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The keeper's own part notes it better, with its place.
        if ROLE.load(SeqCst) == GUEST && is_news(info) {
            hand_over(Problem::OtherCrash, Detail::None);
        }
        before(info);
    }));
    let crashed = keep().unwrap_or(false);
    std::thread::spawn(|| loop {
        std::thread::sleep(LOOK);
        match ROLE.load(SeqCst) {
            OFF => return,
            KEEPER => collect(),
            _ => drop(keep()),
        }
    });
    crashed
}

/// Tries to become the one that keeps the log. Says what `problems::start` says if that worked.
fn keep() -> Result<bool, Keeper> {
    let (folder, desk) = PLACES.get().ok_or(Keeper::Nobody)?;
    let mut held = LOCK.lock().unwrap_or_else(PoisonError::into_inner);
    match ROLE.load(SeqCst) {
        OFF => return Err(Keeper::Nobody),
        KEEPER => return Ok(false),
        _ => {}
    }
    fs::create_dir_all(desk).map_err(|_| Keeper::Nobody)?;
    let lock = File::options().write(true).create(true).truncate(false).open(desk.join("leader"));
    let lock = lock.map_err(|_| Keeper::Nobody)?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Err(Keeper::Another),
        Err(TryLockError::Error(_)) => return Err(Keeper::Nobody),
    }
    *held = Some(lock);
    let crashed = problems::start(folder);
    let crash = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if is_news(info) {
            crash(info);
        }
    }));
    ROLE.store(KEEPER, SeqCst);
    collect();
    Ok(crashed)
}

/// Whether a crash belongs in the list. A damaged archive can crash the decoder of someone else. That is
/// caught, and noted as a damaged archive. A crash in Shoko's own code is always a mistake of ours.
/// Either way once in a while is enough, as it could happen once per archive.
fn is_news(info: &std::panic::PanicHookInfo) -> bool {
    static LAST: Mutex<Vec<(String, u32, Instant)>> = Mutex::new(Vec::new());
    let at =
        info.location().filter(|at| is_ours(at.file())).map_or((String::new(), 0), |at| (at.file().into(), at.line()));
    if at.1 == 0 && EXPECTED.get().is_some_and(|expected| expected()) {
        return false;
    }
    // Waits for nobody in a crash.
    let Ok(mut last) = LAST.try_lock() else { return true };
    last.retain(|l| l.2.elapsed() < QUIET);
    let new = !last.iter().any(|l| (&l.0, l.1) == (&at.0, at.1));
    if new {
        last.push((at.0, at.1, Instant::now()));
    }
    new
}

/// Cargo names the files of this project from its top folder, and those of others by their full path.
fn is_ours(file: &str) -> bool {
    let parts: Vec<&str> = file.split(['/', '\\']).collect();
    matches!(parts[..], ["crates", _, "src", ..])
}

pub fn keeper() -> Keeper {
    match ROLE.load(SeqCst) {
        OFF => Keeper::Nobody,
        KEEPER => Keeper::Here,
        _ => keep().map_or_else(|who| who, |_| Keeper::Here),
    }
}

/// The newest first, also what others just handed over.
pub fn list() -> Vec<Shown> {
    collect();
    problems::list()
}

/// Forgets everything. False if the file couldn't be emptied: say so.
pub fn clear() -> bool {
    collect();
    problems::clear()
}

/// Off also forgets everything. False if the file couldn't be changed, and then nothing is: say so.
pub fn set_on(on: bool) -> bool {
    collect();
    problems::set_on(on)
}

/// Call on the way out, and when Windows signs out or shuts down.
pub fn finish() {
    // Another thread may be taking over right now. It's done in a moment.
    let since = Instant::now();
    let mut held = loop {
        match LOCK.try_lock() {
            Ok(held) => break Some(held),
            Err(Busy::Poisoned(held)) => break Some(held.into_inner()),
            Err(Busy::WouldBlock) if since.elapsed() > Duration::from_secs(2) => break None,
            Err(Busy::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if held.is_some() && ROLE.load(SeqCst) == KEEPER {
        collect();
        problems::finish();
    }
    ROLE.store(OFF, SeqCst);
    if let Some(held) = &mut held {
        held.take();
    }
}

/// Notes a problem, with the place in the code that called this.
#[track_caller]
pub fn note(problem: Problem, detail: impl Into<Detail>) {
    let detail = detail.into();
    match keeper() {
        Keeper::Here => record(problem, detail),
        Keeper::Another => {
            static LAST: Mutex<Vec<(Problem, Instant)>> = Mutex::new(Vec::new());
            let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
            last.retain(|l| l.1.elapsed() < QUIET);
            if !last.iter().any(|l| l.0 == problem) {
                if RARE.contains(&problem) {
                    last.push((problem, Instant::now()));
                }
                hand_over(problem, detail);
            }
        }
        Keeper::Nobody => {}
    }
}

/// What can fail once per archive is noted only now and then. Otherwise the list would tell how many
/// there were.
#[track_caller]
fn record(problem: Problem, detail: Detail) {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    if RARE.contains(&problem) {
        // As entries say it: the local time, to the minute.
        let text = |t: SystemTime| {
            let local = jiff::tz::TimeZone::system().to_datetime(t.try_into().unwrap_or_default());
            local.strftime("%Y-%m-%d %H:%M").to_string()
        };
        let now = SystemTime::now();
        let lately = text(now - QUIET)..=text(now);
        if problems::list().iter().any(|e| e.code == problem as u16 && lately.contains(&e.when)) {
            return;
        }
    }
    problems::note(problem, detail);
}

/// Also runs in a crash, so it waits for nothing.
fn hand_over(problem: Problem, detail: Detail) {
    static SENT: AtomicU32 = AtomicU32::new(0);
    static CRASHES: AtomicU32 = AtomicU32::new(0);
    let Some((_, desk)) = PLACES.get() else { return };
    let (sent, most) = match problem {
        Problem::OtherCrash => (&CRASHES, MOST_CRASHES),
        _ => (&SENT, MOST),
    };
    let n = sent.fetch_add(1, SeqCst);
    if n >= most {
        return;
    }
    // Renamed into place, so a half-written note is never read.
    let name = format!("{}-{}-{n}", std::process::id(), problem as u16);
    let temp = desk.join(format!("{name}.tmp"));
    if fs::write(&temp, write(problem, detail)).is_ok() {
        let _ = fs::rename(&temp, desk.join(format!("{name}.txt")));
    }
}

/// Four numbers: the problem, the kind of detail, and what it says.
fn write(problem: Problem, detail: Detail) -> String {
    let (kind, a, b) = match detail {
        Detail::None => (0, 0i64, 0i64),
        Detail::System(n) => (1, i64::from(n), 0),
        Detail::Http(n) => (2, n.into(), 0),
        Detail::Files(n) => (3, n.into(), 0),
        Detail::Page(l, c) => (4, l.into(), i64::from(c)),
    };
    format!("{} {kind} {a} {b}", problem as u16)
}

/// `problems::note` then checks the numbers themselves.
fn read(text: &str) -> Option<(Problem, Detail)> {
    let numbers: Option<Vec<i64>> = text.split(' ').map(|n| n.parse().ok()).collect();
    let [code, kind, a, b] = numbers?[..] else { return None };
    let problem = *Problem::ALL.iter().find(|p| i64::from(**p as u16) == code)?;
    let detail = match (kind, a, b) {
        (0, 0, 0) => Detail::None,
        (1, n, 0) => Detail::System(n.try_into().ok()?),
        (2, n, 0) => Detail::Http(n.try_into().ok()?),
        (3, n, 0) => Detail::Files(n.try_into().ok()?),
        (4, l, c) => Detail::Page(l.try_into().ok()?, c.try_into().ok()?),
        _ => return None,
    };
    Some((problem, detail))
}

/// Takes in what the others left.
fn collect() {
    let Some((_, desk)) = PLACES.get().filter(|_| ROLE.load(SeqCst) == KEEPER) else { return };
    for note in fs::read_dir(desk).into_iter().flatten().flatten() {
        let (path, about) = (note.path(), note.metadata());
        let age =
            about.as_ref().ok().and_then(|m| m.modified().ok()).and_then(|t| SystemTime::now().duration_since(t).ok());
        let stale = age.is_some_and(|a| a > STALE);
        let kind = path.extension().and_then(|e| e.to_str()).unwrap_or_default();
        if !(kind == "txt" || (kind == "tmp" && stale)) {
            continue;
        }
        let small = about.is_ok_and(|m| m.is_file() && m.len() < 64);
        let text = if small { fs::read_to_string(&path).ok() } else { None };
        // Whoever deletes a note owns it.
        if fs::remove_file(&path).is_ok() {
            match text.as_deref().and_then(read) {
                // Better late than never. Its words say so.
                Some((problem, detail)) if !stale || problem == Problem::OtherCrash => record(problem, detail),
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod handed_over {
    use super::*;

    #[test]
    fn our_own_crashes_are_told_apart() {
        assert!(is_ours(file!()) && is_ours("crates\\core\\src\\create\\sevenz.rs"));
        for other in ["~\\.cargo\\registry\\src\\x\\rars-1.0.0\\src\\lib.rs", "/rustc/1/library/core/src/option.rs", ""]
        {
            assert!(!is_ours(other), "{other}");
        }
    }

    #[test]
    fn only_numbers_of_ours_get_through() {
        let details = [
            Detail::None,
            Detail::System(-5),
            Detail::System(112),
            Detail::Http(404),
            Detail::Files(3),
            Detail::Page(1, 2),
        ];
        for &problem in Problem::ALL {
            for detail in details {
                assert_eq!(read(&write(problem, detail)), Some((problem, detail)));
            }
        }
        for bad in [
            "",
            "1",
            "1 0 0",
            "1 0 0 0 0",
            "9999 0 0 0",
            "1 9 0 0",
            "1 0 5 0",
            "1 2 70000 0",
            "1 2 404 1",
            "diary.txt",
            "1 0 0 0 diary.txt",
            "1 0 0 diary.txt",
            "1 0 0 0\r\nhunter2",
        ] {
            assert_eq!(read(bad), None, "{bad}");
        }
    }
}
