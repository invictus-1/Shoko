//! The problem log of the 生活 Suite: what went wrong, where and when, without anything private.
//!
//! This file is the same in every app. What can go wrong in this one is in `problem_list.rs`.
//!
//! **It holds no text from outside the source code, and can't.** `note` takes a `Problem` (one of a
//! fixed list, its words written in the source) and a `Detail` (a number of a known kind). There is
//! no way to hand it a name, a path, an error message or anything typed, so none of that can be
//! logged by mistake. A crash keeps only the source file and line, never its message: Rust's crash
//! messages can quote the text they tripped over.
//!
//! - Everything is in one folder of its own: `problems.txt` (the list, plain text), `problems.tmp`
//!   (the same, for a moment, while it is saved) and, on Windows, `open.txt` (there while the app
//!   runs and records, so a crash is noticed at the next start). No other file is ever written or deleted.
//! - At most 200 entries. The same problem at the same place on the same day is one
//!   entry. Those older than 30 days go
//!   when the app starts or shows the list.
//! - Nothing is sent anywhere. Reading the file back accepts only our own words, file names and
//!   kinds of numbers, so someone who changes the file can't put words in the report.
//! - The log may never cause trouble itself: whatever fails in here is ignored. It holds an app up for
//!   a moment at most: about a second at closing, two and a half when it crashes.
//!
//! What to watch in a new app: a number can be private too. Never pass one that was typed (a PIN),
//! or that says something about what the person has. Where even the kind of problem would tell
//! (a wrong password, a hidden folder), don't note it at all.

use crate::problem_list::{Problem, APP, FILES};
use std::cell::Cell;
use std::fs;
use std::io;
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

const KEEP: usize = 200;
const DAYS: i64 = 30;
/// New entries one run may add in a day, so that a problem that keeps changing can't push out all the
/// others. Crashes always get in.
const NEW_PER_DAY: usize = 60;
/// Far more than 200 entries need. A bigger file isn't ours.
const MAX_FILE: u64 = 256 << 10;
/// The largest line, and the largest count, an entry can say. More than any real one, and too short to
/// hide a phone number or a date in by changing the file.
const MAX_NUMBER: u32 = 99_999;
/// The same for a column: a built page is a few very long lines.
const MAX_COLUMN: u32 = 9_999_999;
const VERSION: &str = env!("CARGO_PKG_VERSION");
const OFF: &str = "Recording is off.";
/// The file's first line, which tells it's ours. Don't change it: an "off" in an older file would be read past.
const HEAD: &str = "Problem log of the Seikatsu Suite";
/// How an error number of the system is written.
const SYSTEM: &str = if cfg!(windows) { "Windows error" } else { "system error" };

/// Declares an app's problems: a name for the code, a number that never changes, and three texts for
/// people: where it was, what happened, what to try. Only text written right here is accepted.
#[macro_export]
macro_rules! problems {
    ($($id:ident = $n:literal, $place:literal, $what:literal, $fix:literal;)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug)]
        #[repr(u16)]
        pub enum Problem { $($id = $n),* }
        impl Problem {
            pub const ALL: &'static [Problem] = &[$(Problem::$id),*];
            /// Where it was, what happened, what to try.
            pub fn words(self) -> (&'static str, &'static str, &'static str) {
                match self { $(Problem::$id => ($place, $what, $fix)),* }
            }
        }
    };
}

/// The one thing an entry can say besides its problem: a number of a known kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Detail {
    None,
    /// The system's own number for what went wrong (on Windows 5: not allowed, 112: the disk is full).
    System(i32),
    /// A website's answer (404, 503).
    Http(u16),
    /// How many files it was about. Not in an app where that number is nobody's business.
    Files(u32),
    /// Line and column in the app's own page.
    Page(u32, u32),
}

impl From<&io::Error> for Detail {
    /// The number only: an error's text can hold a file's name.
    fn from(e: &io::Error) -> Detail {
        e.raw_os_error().map_or(Detail::None, Detail::System)
    }
}

impl Detail {
    fn text(self) -> String {
        match self {
            Detail::None => "-".into(),
            Detail::System(n) => format!("{SYSTEM} {n}"),
            Detail::Http(n) => format!("web answer {n}"),
            Detail::Files(n) => format!("files: {n}"),
            Detail::Page(l, c) => format!("page {l}:{c}"),
        }
    }
    /// Only numbers that can be what they say. Both what is noted and what is read back go through here.
    fn limited(self) -> Detail {
        match self {
            // Plain error numbers, or the ones that start like COM's, graphics' and sound's, or a crash's.
            Detail::System(n) if !matches!(n as u32 >> 16, 0 | 0x8000..=0x80FF | 0x8870..=0x889F | 0xC000) => Detail::None,
            Detail::Http(n) if !(100..=999).contains(&n) => Detail::None,
            Detail::Files(n) => Detail::Files(n.min(MAX_NUMBER)),
            Detail::Page(l, c) if l > MAX_NUMBER || c > MAX_COLUMN => Detail::None,
            fine => fine,
        }
    }
    fn read(s: &str) -> Option<Detail> {
        let d = if s == "-" {
            Detail::None
        } else if let Some(n) = s.strip_prefix(SYSTEM).and_then(|s| s.strip_prefix(' ')) {
            Detail::System(n.parse().ok()?)
        } else if let Some(n) = s.strip_prefix("web answer ") {
            Detail::Http(n.parse().ok()?)
        } else if let Some(n) = s.strip_prefix("files: ") {
            Detail::Files(n.parse().ok()?)
        } else {
            let (l, c) = s.strip_prefix("page ")?.split_once(':')?;
            Detail::Page(l.parse().ok()?, c.parse().ok()?)
        };
        // Written the way we write it ("+5" and "05" are numbers too), and not a number of another kind.
        (d.text() == s && d.limited() == d).then_some(d)
    }
}

/// A local time, to the minute.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct When {
    date: (u16, u16, u16),
    time: (u16, u16),
}

impl When {
    fn text(self) -> String {
        let ((y, m, d), (h, min)) = (self.date, self.time);
        format!("{y:04}-{m:02}-{d:02} {h:02}:{min:02}")
    }
    fn read(s: &str) -> Option<When> {
        let (date, time) = s.split_once(' ')?;
        let mut d = date.split('-').map(|n| n.parse::<u16>().ok());
        let (h, min) = time.split_once(':')?;
        let w = When { date: (d.next()??, d.next()??, d.next()??), time: (h.parse().ok()?, min.parse().ok()?) };
        let real = (1..=12).contains(&w.date.1) && (1..=31).contains(&w.date.2) && w.time.0 < 24 && w.time.1 < 60;
        (real && w.text() == s).then_some(w)
    }
    /// Days since a fixed day long ago (Howard Hinnant's `days_from_civil`).
    fn day(self) -> i64 {
        let (y, m, d) = (self.date.0 as i64, self.date.1 as i64, self.date.2 as i64);
        let y = if m <= 2 { y - 1 } else { y };
        let era = y.div_euclid(400);
        let yoe = y.rem_euclid(400);
        let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
        era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy
    }
}

#[cfg(windows)]
fn now() -> When {
    #[repr(C)]
    #[derive(Default)]
    struct SystemTime {
        year: u16,
        month: u16,
        weekday: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        ms: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(t: *mut SystemTime);
    }
    let mut t = SystemTime::default();
    unsafe { GetLocalTime(&mut t) };
    When { date: (t.year, t.month, t.day), time: (t.hour, t.minute) }
}

/// Elsewhere (Android) the time is UTC: the standard library doesn't know the local one.
#[cfg(not(windows))]
fn now() -> When {
    let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let z = s.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    let t = s.rem_euclid(86_400);
    When { date: (y as u16, m as u16, (doy - (153 * mp + 2) / 5 + 1) as u16), time: ((t / 3600) as u16, (t / 60 % 60) as u16) }
}

/// When this PC was last started, in seconds since 1970 (a few seconds either way).
#[cfg(windows)]
fn boot() -> u64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetTickCount64() -> u64;
    }
    let up = unsafe { GetTickCount64() } / 1000;
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()).saturating_sub(up)
}
#[cfg(not(windows))]
fn boot() -> u64 {
    0
}

#[derive(Clone, PartialEq, Debug)]
struct Entry {
    when: When,
    version: String,
    problem: Problem,
    detail: Detail,
    /// Source file and line, without the folder.
    spot: String,
    times: u32,
    /// How many of them in this run.
    run: u32,
}

/// An app version as ours look: "1.0.2", each part 99 at most.
fn is_version(s: &str) -> bool {
    s.split('.').count() == 3 && s.split('.').all(|p| p == "0" || ((1..=2).contains(&p.len()) && !p.starts_with('0') && p.bytes().all(|b| b.is_ascii_digit())))
}

/// "player.rs 120", for the app's own source files. Anything else is "other-code 0": which part the app
/// is built from failed, even only its line, can tell what was being opened.
fn spot(file: &str, line: u32) -> String {
    let mut parts: Vec<&str> = file.split(['/', '\\']).collect();
    let name = parts.pop().unwrap_or_default();
    // Where Rust keeps the code of others. Their files are called `lib.rs` too. `rust/deps` are the parts
    // built into Rust's own library.
    let others = parts.iter().any(|p| [".cargo", "registry", "checkouts", "rustc", "rustlib"].contains(p)) || parts.windows(2).any(|p| p == ["rust", "deps"]);
    match FILES.iter().find(|f| **f == name && !others && line <= MAX_NUMBER) {
        Some(f) => format!("{f} {line}"),
        None => "other-code 0".into(),
    }
}

impl Entry {
    fn line(&self) -> String {
        let (place, what, _) = self.problem.words();
        format!("{} | {APP} {} | {place} | {what} | code {} | {} | {} | {}x", self.when.text(), self.version, self.problem as u16, self.detail.text(), self.spot, self.times)
    }
    /// Only a line as `line` writes it. Anything else in the file is dropped, so the words the page
    /// shows and copies are always ours, whoever changed the file.
    fn read(line: &str) -> Option<Entry> {
        let p: Vec<&str> = line.split(" | ").collect();
        let [when, app, _, _, code, detail, at, times] = p[..] else { return None };
        let code: u16 = code.strip_prefix("code ")?.parse().ok()?;
        let (file, line) = at.split_once(' ')?;
        let n: u32 = line.parse().ok()?;
        let e = Entry {
            when: When::read(when)?,
            version: app.strip_prefix(APP)?.strip_prefix(' ').filter(|v| is_version(v))?.to_string(),
            problem: *Problem::ALL.iter().find(|x| **x as u16 == code)?,
            detail: Detail::read(detail)?,
            // A source file renamed since then becomes "other-code", like anything that never was one.
            spot: spot(file, n),
            times: times.strip_suffix('x')?.parse().ok().filter(|n| (1..=MAX_NUMBER).contains(n))?,
            run: 0,
        };
        // An entry of an older version may be worded differently, so the words aren't compared;
        // they aren't kept either: what is shown comes from this version's list.
        (line == n.to_string() && times == format!("{}x", e.times)).then_some(e)
    }
}

struct Log {
    dir: PathBuf,
    on: bool,
    list: Vec<Entry>,
    /// New entries of this run on `day`.
    added: usize,
    day: i64,
    /// The list holds something the file doesn't yet.
    unsaved: bool,
    /// There is a file that couldn't be read, so `on` is a guess.
    unread: bool,
}

/// Gone, or never there.
fn gone(r: io::Result<()>) -> bool {
    r.map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |_| true)
}

impl Log {
    fn load(dir: &Path) -> Log {
        let mut log = Log { dir: dir.to_path_buf(), on: true, list: Vec::new(), added: 0, day: 0, unsaved: false, unread: false };
        if !log.ours() {
            log.on = false;
            return log;
        }
        let _ = fs::remove_file(log.tmp());
        let file = log.file();
        let text = match fs::symlink_metadata(&file) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return log,
            Ok(m) if m.is_file() && m.len() <= MAX_FILE => fs::read(&file).ok().map(|b| String::from_utf8_lossy(&b).into_owned()),
            _ => None,
        };
        // There's a file, but it can't be read or isn't ours. It may have said that recording is
        // off, so it is, until someone turns it on.
        let Some(text) = text.filter(|t| t.lines().next() == Some(HEAD)) else {
            log.on = false;
            log.unread = true;
            return log;
        };
        log.on = !text.lines().take(4).any(|l| l == OFF);
        if log.on {
            log.list = text.lines().filter_map(Entry::read).collect();
        }
        log.tidy(now());
        // What is too old, or isn't ours, leaves the disk too.
        if text != log.text() {
            log.save();
        }
        log
    }
    fn file(&self) -> PathBuf {
        self.dir.join("problems.txt")
    }
    fn tmp(&self) -> PathBuf {
        self.dir.join("problems.tmp")
    }
    fn marker(&self) -> PathBuf {
        self.dir.join("open.txt")
    }
    /// The folder is a real one (or not there yet), not a link to somewhere else.
    ///
    /// Only this last folder is looked at: a link higher up is followed, as some people move their
    /// folders that way, and with normal rights nobody gains anything by putting one there. **An app
    /// that runs as administrator must not start the log like this**: anyone could lead it to a
    /// folder only administrators may write to. Let its part without those rights keep the log.
    fn ours(&self) -> bool {
        fs::symlink_metadata(&self.dir).map_or_else(|e| e.kind() == io::ErrorKind::NotFound, |m| m.is_dir())
    }
    /// Forgets what is old (or from a future the clock has since left), and all but the newest 200.
    /// True if something went.
    fn tidy(&mut self, now: When) -> bool {
        let (today, before) = (now.day(), self.list.len());
        self.list.retain(|e| (-1..=DAYS).contains(&(today - e.when.day())));
        let extra = self.list.len().saturating_sub(KEEP);
        self.list.drain(..extra);
        self.list.len() != before
    }
    fn text(&self) -> String {
        let mut s = format!("{HEAD}\r\nNo names of your files or folders, and nothing you typed. {APP} never sends this anywhere.\r\n");
        if !self.on {
            s += OFF;
            s += "\r\n";
        }
        s += "\r\n";
        for e in &self.list {
            s += &e.line();
            s += "\r\n";
        }
        s
    }
    /// The whole file anew, beside the old one and then in its place. A link put there by someone
    /// is replaced, never followed.
    fn save(&mut self) -> bool {
        if !self.ours() {
            return false;
        }
        let (file, tmp) = (self.file(), self.tmp());
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::remove_file(&tmp);
        let written = fs::OpenOptions::new().write(true).create_new(true).open(&tmp).and_then(|mut f| {
            io::Write::write_all(&mut f, self.text().as_bytes())?;
            f.sync_all()
        });
        let done = written.and_then(|_| fs::rename(&tmp, &file)).is_ok();
        if !done {
            let _ = fs::remove_file(&tmp);
        }
        self.unsaved = !done;
        done
    }
    /// For when the old text has to go: another program may have the file open in a way that
    /// doesn't let it be replaced, only written over.
    fn overwrite(&mut self) -> bool {
        let file = self.file();
        let head = || fs::read(&file).is_ok_and(|b| b.starts_with(HEAD.as_bytes()));
        self.ours()
            && fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() <= MAX_FILE)
            && head()
            && fs::OpenOptions::new().write(true).truncate(true).open(&file).and_then(|mut f| io::Write::write_all(&mut f, self.text().as_bytes())).is_ok()
    }
    /// Forgets everything. False, with the list as it was, if the file couldn't be emptied.
    fn clear(&mut self) -> bool {
        if !self.ours() || !gone(fs::remove_file(self.tmp())) {
            return false;
        }
        let old = std::mem::take(&mut self.list);
        // A file marked read-only can't be replaced, but it can be deleted.
        let file = if self.on { gone(fs::remove_file(self.file())) } else { self.save() || (gone(fs::remove_file(self.file())) && self.save()) };
        let done = file || self.overwrite();
        if done {
            self.added = 0;
            self.unread = false;
        } else {
            self.list = old;
        }
        self.unsaved = !done;
        done
    }
    /// On or off. Either way it starts empty. False, with all as it was, if the file couldn't be changed.
    fn turn(&mut self, on: bool) -> bool {
        if self.on == on && !self.unread {
            return true;
        }
        let was = std::mem::replace(&mut self.on, on);
        if !self.clear() {
            self.on = was;
            return false;
        }
        self.opened();
        true
    }
    /// For the page: what is true now. The file may be readable by now, if it wasn't at the start.
    fn look(&mut self) {
        if self.unread {
            *self = Log::load(&self.dir);
            self.opened();
        }
        if self.tidy(now()) {
            self.save();
        }
    }
    fn add(&mut self, problem: Problem, detail: Detail, spot: String, now: When) {
        if !self.on {
            return;
        }
        let detail = detail.limited();
        let same = |e: &Entry| e.problem == problem && e.detail == detail && e.spot == spot && e.version == VERSION && e.when.date == now.date;
        if let Some(i) = self.list.iter().position(same) {
            let mut e = self.list.remove(i);
            e.times = (e.times + 1).min(MAX_NUMBER);
            e.run = e.run.saturating_add(1);
            e.when = now;
            // Something failing every second mustn't write every second. `finish` writes the rest.
            let write = e.run.is_power_of_two();
            self.list.push(e);
            self.unsaved = true;
            if write {
                self.save();
            }
            return;
        }
        if self.day != now.day() {
            (self.day, self.added) = (now.day(), 0);
        }
        if self.added >= NEW_PER_DAY && !matches!(problem, Problem::Crash | Problem::ClosedUnexpectedly) {
            return;
        }
        self.added += 1;
        self.list.push(Entry { when: now, version: VERSION.into(), problem, detail, spot, times: 1, run: 1 });
        self.tidy(now);
        self.save();
    }
    /// Leaves the sign that the app is open. Says whether the last run left its own behind: it ended
    /// without closing, and not because the PC was switched off or restarted. Windows only: Android
    /// ends apps all the time without telling them.
    ///
    /// The sign holds when the PC was started, worked out from the clock. If the clock was set right by
    /// more than a minute in between, a real crash looks like a restart and isn't mentioned here (its
    /// own entry is there all the same). That's the better mistake: it never makes up a crash.
    fn opened(&mut self) -> bool {
        if !cfg!(windows) || !self.ours() {
            return false;
        }
        let file = self.marker();
        let boot = boot();
        let ours = fs::symlink_metadata(&file).is_ok_and(|m| m.is_file() && m.len() < 32);
        let before = ours.then(|| fs::read_to_string(&file).ok()).flatten().and_then(|s| s.trim().parse::<u64>().ok());
        let _ = fs::remove_file(&file);
        if self.on {
            let _ = fs::create_dir_all(&self.dir);
            let _ = fs::OpenOptions::new().write(true).create_new(true).open(&file).and_then(|mut f| io::Write::write_all(&mut f, boot.to_string().as_bytes()));
        }
        self.on && before.is_some_and(|b| b.abs_diff(boot) < 60)
    }
    fn closed(&mut self) {
        if self.ours() {
            if self.on && self.unsaved {
                self.save();
            }
            // Another program may be reading the sign just now (a backup, an antivirus). It's done in a moment.
            let since = Instant::now();
            while !self.sign_gone() && since.elapsed() < Duration::from_secs(1) {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }
    /// Takes away the sign that the app is open. If it can't go, it says "closed" instead. False if
    /// neither worked.
    fn sign_gone(&self) -> bool {
        let marker = self.marker();
        if gone(fs::remove_file(&marker)) || !fs::symlink_metadata(&marker).is_ok_and(|m| m.is_file()) {
            return true;
        }
        match fs::read_to_string(&marker) {
            Ok(s) if s.trim().parse::<u64>().is_ok() => fs::write(&marker, "closed").is_ok(),
            // Not a sign of ours, or it says so already.
            Ok(_) => true,
            Err(_) => false,
        }
    }
}

static LOG: Mutex<Option<Log>> = Mutex::new(None);
thread_local! {
    /// This thread has the log right now.
    static MINE: Cell<bool> = const { Cell::new(false) };
}

/// The log, for this thread alone until it's dropped.
struct Held(MutexGuard<'static, Option<Log>>);

impl Held {
    fn new(l: MutexGuard<'static, Option<Log>>) -> Held {
        MINE.set(true);
        Held(l)
    }
}
impl Drop for Held {
    fn drop(&mut self) {
        MINE.set(false);
    }
}
impl Deref for Held {
    type Target = Option<Log>;
    fn deref(&self) -> &Option<Log> {
        &self.0
    }
}
impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Option<Log> {
        &mut self.0
    }
}

fn log() -> Held {
    Held::new(LOG.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Call once, as the app starts, with a folder of the app's own that nothing else uses. From here
/// on crashes are noted too. True if the last run ended without closing.
///
/// **Only one running copy of an app may use the folder**: two would undo each other's list, and one
/// would take the other for a crash. An app that can run twice calls this in its first copy only.
/// Not in a process that runs as administrator: see `Log::ours`.
#[track_caller]
pub fn start(dir: &Path) -> bool {
    let at = Location::caller();
    let mut l = Log::load(dir);
    let crashed = l.opened();
    if crashed {
        l.add(Problem::ClosedUnexpectedly, Detail::None, spot(at.file(), at.line()), now());
    }
    *log() = Some(l);
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // The place only, never the message.
        if let Some(at) = info.location() {
            crash(at.file(), at.line());
        }
        before(info);
    }));
    crashed
}

/// A crash may happen while the log is in use. If this very thread has it, the crash can't be noted: it
/// would wait for itself. Another thread is done soon, even on a slow disk, so that one is waited for.
fn crash(file: &str, line: u32) {
    if MINE.get() {
        return;
    }
    let since = Instant::now();
    let mut l = loop {
        match LOG.try_lock() {
            Ok(l) => break Held::new(l),
            Err(TryLockError::Poisoned(l)) => break Held::new(l.into_inner()),
            Err(TryLockError::WouldBlock) if since.elapsed() > Duration::from_millis(2500) => return,
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    };
    if let Some(l) = l.as_mut() {
        l.add(Problem::Crash, Detail::None, spot(file, line), now());
    }
}

/// Call as the app closes, and when Windows signs out or shuts down.
pub fn finish() {
    if let Some(l) = log().as_mut() {
        l.closed();
    }
}

/// Notes a problem, with the place in the code that called this.
#[track_caller]
pub fn note(problem: Problem, detail: impl Into<Detail>) {
    let at = Location::caller();
    let detail = detail.into();
    if let Some(l) = log().as_mut() {
        l.add(problem, detail, spot(at.file(), at.line()), now());
    }
}

/// An entry as the page shows it.
pub struct Shown {
    /// "2026-12-12 16:40": local on Windows, UTC elsewhere (there the page has to turn it into local).
    pub when: String,
    pub version: String,
    pub place: &'static str,
    pub what: &'static str,
    pub fix: &'static str,
    pub code: u16,
    /// Empty when there is none.
    pub detail: String,
    pub spot: String,
    pub times: u32,
}

/// The newest first.
pub fn list() -> Vec<Shown> {
    let mut l = log();
    let Some(l) = l.as_mut() else { return Vec::new() };
    l.look();
    l.list
        .iter()
        .rev()
        .map(|e| {
            let (place, what, fix) = e.problem.words();
            let detail = if e.detail == Detail::None { String::new() } else { e.detail.text() };
            Shown { when: e.when.text(), version: e.version.clone(), place, what, fix, code: e.problem as u16, detail, spot: e.spot.clone(), times: e.times }
        })
        .collect()
}

/// Exactly what "Copy report" copies.
pub fn report() -> String {
    let mut s = format!("{APP} {VERSION}, {}{}\n", system(), if cfg!(windows) { "" } else { ", times in UTC" });
    for e in list() {
        s += &format!("\n{}  {APP} {}\n{}: {}\ncode {}, {}{}{}\n", e.when, e.version, e.place, e.what, e.code, if e.detail.is_empty() { String::new() } else { format!("{}, ", e.detail) }, e.spot, if e.times > 1 { format!(", {} times", e.times) } else { String::new() });
    }
    s
}

/// Windows' version number, the same on millions of PCs.
#[cfg(windows)]
fn system() -> String {
    #[repr(C)]
    struct Version {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        pack: [u16; 128],
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(v: *mut Version) -> i32;
    }
    let mut v = Version { size: std::mem::size_of::<Version>() as u32, major: 0, minor: 0, build: 0, platform: 0, pack: [0; 128] };
    unsafe { RtlGetVersion(&mut v) };
    format!("Windows {}.{}.{}", v.major, v.minor, v.build)
}
#[cfg(not(windows))]
fn system() -> String {
    std::env::consts::OS.into()
}

/// Forgets everything. False if the file couldn't be emptied: say so.
pub fn clear() -> bool {
    log().as_mut().is_some_and(Log::clear)
}

pub fn is_on() -> bool {
    log().as_ref().is_some_and(|l| l.on)
}

/// Off also forgets everything, and keeps nothing from then on. False if the file couldn't be
/// changed, and then nothing is: say so.
pub fn set_on(on: bool) -> bool {
    log().as_mut().is_some_and(|l| l.turn(on))
}

#[cfg(test)]
#[path = "problems_test.rs"]
mod tests;
