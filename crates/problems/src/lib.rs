// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The problem log, and how several Shokos share it.
//!
//! `problems.rs` wants only one program at a time in its folder, but Shoko can be open many times: more
//! windows, and one for each job from the right-click menu. The first keeps the log. The others hand it
//! a problem's code and one number of a known kind, through a small file. Nothing else fits in there.
//! When the first one closes, the next that has something to say takes over.

// Unchanged in every app of the suite, so it keeps its own layout.
#[macro_use]
#[allow(clippy::all)]
#[rustfmt::skip]
mod problems;
mod problem_list;

pub use problem_list::Problem;
pub use problems::{clear, is_on, report, set_on, Detail, Shown};

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU8, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

/// The log's own folder, and the one where the others leave their notes.
static PLACES: OnceLock<(PathBuf, PathBuf)> = OnceLock::new();
/// Windows lifts the lock when a program ends, however it ends.
static LOCK: Mutex<Option<File>> = Mutex::new(None);
static ROLE: AtomicU8 = AtomicU8::new(OFF);
/// Not started, or finished.
const OFF: u8 = 0;
const KEEPER: u8 = 1;
const GUEST: u8 = 2;

const LOOK: Duration = Duration::from_secs(15);
/// An entry says when it was noted. A note that waited longer would make that wrong.
const STALE: Duration = Duration::from_secs(600);
/// Most notes one program hands over, in case something fails without end.
const MOST: u32 = 60;

/// Call once, with Shoko's folder under `%LOCALAPPDATA%`. True if the last run ended without closing.
pub fn start(dir: &Path) -> bool {
    if PLACES.set((dir.join("Problems"), dir.join("spool").join("problems"))).is_err() {
        return false;
    }
    ROLE.store(GUEST, SeqCst);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The keeper's own part notes it better, with its place.
        if ROLE.load(SeqCst) == GUEST {
            hand_over(Problem::OtherCrash, Detail::None);
        }
        before(info);
    }));
    keep().unwrap_or(false)
}

/// Tries to become the one that keeps the log. Says what `problems::start` says if that worked.
fn keep() -> Option<bool> {
    let (folder, desk) = PLACES.get()?;
    fs::create_dir_all(desk).ok()?;
    let lock = File::options().write(true).create(true).truncate(false).open(desk.join("leader")).ok()?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => return None,
    }
    *LOCK.lock().unwrap_or_else(PoisonError::into_inner) = Some(lock);
    let crashed = problems::start(folder);
    ROLE.store(KEEPER, SeqCst);
    collect();
    std::thread::spawn(|| loop {
        std::thread::sleep(LOOK);
        if ROLE.load(SeqCst) != KEEPER {
            return;
        }
        collect();
    });
    Some(crashed)
}

/// Whether this Shoko has the list, and not another one that is open.
pub fn is_here() -> bool {
    ROLE.load(SeqCst) == KEEPER || (ROLE.load(SeqCst) == GUEST && keep().is_some())
}

/// The newest first, also what others just handed over.
pub fn list() -> Vec<Shown> {
    collect();
    problems::list()
}

/// Call on the way out, and when Windows signs out or shuts down.
pub fn finish() {
    if ROLE.load(SeqCst) == KEEPER {
        collect();
        problems::finish();
    }
    ROLE.store(OFF, SeqCst);
    LOCK.lock().unwrap_or_else(PoisonError::into_inner).take();
}

/// Notes a problem, with the place in the code that called this.
#[track_caller]
pub fn note(problem: Problem, detail: impl Into<Detail>) {
    let detail = detail.into();
    match ROLE.load(SeqCst) {
        OFF => {}
        _ if is_here() => problems::note(problem, detail),
        _ => hand_over(problem, detail),
    }
}

/// For what can fail once per file or archive. Noting each would tell how many there are.
#[track_caller]
pub fn note_rarely(problem: Problem, detail: impl Into<Detail>) {
    static LAST: Mutex<Vec<(Problem, Instant)>> = Mutex::new(Vec::new());
    let mut last = LAST.lock().unwrap_or_else(PoisonError::into_inner);
    last.retain(|l| l.1.elapsed() < STALE);
    if !last.iter().any(|l| l.0 == problem) {
        last.push((problem, Instant::now()));
        drop(last);
        note(problem, detail);
    }
}

/// Also runs in a crash, so it waits for nothing.
fn hand_over(problem: Problem, detail: Detail) {
    static SENT: AtomicU32 = AtomicU32::new(0);
    let Some((_, desk)) = PLACES.get() else { return };
    let n = SENT.fetch_add(1, SeqCst);
    if n >= MOST {
        return;
    }
    // Renamed into place, so a half-written note is never read.
    let name = format!("{}-{n}", std::process::id());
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
        let text = fs::read_to_string(&path).ok().filter(|_| small && !stale);
        // Whoever deletes a note owns it.
        if fs::remove_file(&path).is_ok() {
            if let Some((problem, detail)) = text.as_deref().and_then(read) {
                problems::note(problem, detail);
            }
        }
    }
}

#[cfg(test)]
mod handed_over {
    use super::*;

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
