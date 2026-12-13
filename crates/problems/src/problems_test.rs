//! Tests of `problems.rs`, the same in every app. Most of them try to get something private in.

use super::*;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

/// What must never turn up in the log, whatever happens.
const SECRETS: [&str; 6] = ["hunter2-Passw0rd", "recovery-7F3K-22QP", r"C:\Users\Someone\Documents\diary.txt", "Nocturne for Mia.mid", "someone@example.com", "秘密のフォルダ"];

fn folder() -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!("problems-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
    let _ = fs::remove_dir_all(&d);
    d
}
fn at(d: u16, h: u16) -> When {
    When { date: (2026, 12, d), time: (h, 5) }
}
fn entry(problem: Problem, detail: Detail, when: When) -> Entry {
    Entry { when, version: "1.2.3".into(), problem, detail, spot: spot(FILES[0], 12), times: 1, run: 0 }
}
fn empty(dir: &Path) -> Log {
    Log { dir: dir.into(), on: true, list: Vec::new(), added: 0, day: 0, unsaved: false, unread: false }
}

#[test]
fn every_entry_survives_being_written_and_read() {
    for &p in Problem::ALL {
        for d in [Detail::None, Detail::System(-2147024891), Detail::System(5), Detail::Http(503), Detail::Files(12), Detail::Page(1, 48211)] {
            let e = Entry { times: 7, ..entry(p, d, at(12, 16)) };
            assert_eq!(Entry::read(&e.line()), Some(e));
        }
    }
}

#[test]
fn the_list_itself_is_sound() {
    let mut codes: Vec<u16> = Problem::ALL.iter().map(|p| *p as u16).collect();
    codes.sort();
    codes.dedup();
    assert_eq!(codes.len(), Problem::ALL.len());
    for p in Problem::ALL {
        let (place, what, fix) = p.words();
        for w in [place, what, fix] {
            assert!(!w.is_empty() && !w.contains('|') && !w.contains(['\n', '\r', '{', '}']), "{w}");
        }
    }
}

/// Someone (or something) else wrote into the file: none of it reaches the page or a report.
#[test]
fn nothing_foreign_is_read_back() {
    let good = entry(Problem::Crash, Detail::System(5), at(12, 16)).line();
    let (_, what, _) = Problem::Crash.words();
    for s in SECRETS {
        assert_eq!(Entry::read(s), None);
        for part in ["2026-12-12 16:05", "1.2.3", "code 1", &format!("{SYSTEM} 5"), &format!("{} 12", FILES[0]), "1x"] {
            assert!(good.contains(part), "{good}");
            assert_eq!(Entry::read(&good.replacen(part, s, 1)), None, "{part}");
            assert_eq!(Entry::read(&good.replacen(part, &format!("{part} {s}"), 1)), None, "{part}");
        }
        // The words are the one part that may differ (an older version's): they are read past, not kept.
        let e = Entry::read(&good.replacen(what, s, 1)).expect("an older wording");
        assert_eq!(e.line(), good);
        // A place that is no source file of ours (or not any more) loses its name, not the entry.
        let place = format!("{} 12", FILES[0]);
        let e = Entry::read(&good.replacen(&place, "hunter2-Passw0rd.rs 19870512", 1)).expect("an older file name");
        assert_eq!(e.spot, "other-code 0");
        assert_eq!(Entry::read(&good.replacen(&place, &format!("{} 012", FILES[0]), 1)), None);
        let dir = folder();
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("problems.txt"), format!("{HEAD}\r\n{s}\r\n{good} | {s}\r\n{s} | {good}\r\n{}", good.replacen(what, s, 1))).unwrap();
        let mut l = Log::load(&dir);
        l.list.iter_mut().for_each(|e| e.when = now());
        l.save();
        let text = fs::read_to_string(dir.join("problems.txt")).unwrap();
        assert!(!text.contains(s), "{text}");
        fs::remove_dir_all(&dir).unwrap();
    }
}

/// Numbers are written one way only, so they can't carry anything in how they're written.
#[test]
fn odd_numbers_are_refused() {
    for d in ["Windows error +5", "Windows error 05", "system error 05", "web answer 99999", "files: -1", "page 1", "page 1:2:3", "page 1: 2", "", "5", "Windows error", "Windows error 5 "] {
        assert_eq!(Detail::read(d), None, "{d}");
    }
    for w in ["2026-12-12", "2026-13-01 10:00", "2026-12-12 24:00", "2026-1-2 1:2", "2026-12-12 10:00 ", "99999-01-01 00:00", "0000-00-00 00:00", "2026-12-12-1 10:00"] {
        assert_eq!(When::read(w), None, "{w}");
    }
}

/// Someone who changes the file can't hide a long number in it (a phone number, a date) where a
/// line, a count or a version goes.
#[test]
fn long_numbers_are_refused() {
    let good = entry(Problem::Crash, Detail::System(5), at(12, 16)).line();
    let with = |part: &str, new: &str| {
        assert!(good.contains(part), "{good}");
        Entry::read(&good.replacen(part, new, 1))
    };
    let (detail, place) = (format!("{SYSTEM} 5"), format!("{} 12", FILES[0]));
    for n in ["100000x", "5551234567x"] {
        assert_eq!(with("1x", n), None, "{n}");
    }
    for v in ["1.2.345", "198.705.12", "1.02.3", "555.123.456"] {
        assert_eq!(with("1.2.3", v), None, "{v}");
    }
    for d in ["files: 100000", "files: 4155551234", "page 100000:1", "page 1:10000000", "page 4155551234:1", "web answer 99", "web answer 1000", "web answer 60614"] {
        assert_eq!(with(&detail, d), None, "{d}");
    }
    for n in [65_536, 19_870_512, 2_025_550_123, -1, -5_551_234, -1_987_051_234] {
        assert_eq!(with(&detail, &format!("{SYSTEM} {n}")), None, "{n}");
    }
    // A place loses its number, not the entry.
    for n in [100_000, 4_155_551_234u32] {
        assert_eq!(with(&place, &format!("{} {n}", FILES[0])).unwrap().spot, "other-code 0");
    }
    // Everything at its limit is read.
    for (part, new) in [("1x", "99999x"), ("1.2.3", "99.99.99"), (place.as_str(), &format!("{} 99999", FILES[0])), (&detail, "files: 99999"), (&detail, "page 99999:9999999"), (&detail, "web answer 100"), (&detail, "web answer 999")] {
        assert_eq!(with(part, new).expect(new).line(), good.replacen(part, new, 1));
    }
    // Windows' own: 65535, "not allowed" as a COM error, the sound system's, and a crash's number.
    for n in [0, 65_535, 0x8007_0005u32 as i32, 0x8889_0004u32 as i32, 0xC000_0005u32 as i32] {
        assert_eq!(with(&detail, &format!("{SYSTEM} {n}")).expect("a real one").detail, Detail::System(n));
    }
    assert!(is_version(VERSION), "this app's own version must be one it reads back");
}

/// What is noted is always something that can be read back: too large is cut down or left out.
#[test]
fn what_is_noted_stays_within_the_limits() {
    let dir = folder();
    let mut l = empty(&dir);
    for (given, kept) in [(Detail::Files(u32::MAX), Detail::Files(99_999)), (Detail::Page(u32::MAX, 1), Detail::None), (Detail::System(i32::MAX), Detail::None), (Detail::Http(7), Detail::None)] {
        l.add(Problem::Page, given, spot(FILES[0], u32::MAX), now());
        let last = l.list.last().unwrap();
        assert_eq!((last.detail, last.spot.as_str()), (kept, "other-code 0"), "{given:?}");
    }
    for _ in 0..100_100 {
        l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    }
    l.closed();
    assert_eq!(l.list.last().unwrap().times, 99_999);
    assert_eq!(Log::load(&dir).list, l.list.iter().map(|e| Entry { run: 0, ..e.clone() }).collect::<Vec<_>>());
    fs::remove_dir_all(&dir).unwrap();
}

/// An error's text can hold a path. Only its number is taken.
#[test]
fn an_error_gives_its_number_and_nothing_else() {
    for s in SECRETS {
        assert_eq!(Detail::from(&io::Error::new(io::ErrorKind::Other, s)), Detail::None);
    }
    assert_eq!(Detail::from(&io::Error::from_raw_os_error(5)), Detail::System(5));
}

#[test]
fn places_in_the_code_lose_their_folder() {
    for f in FILES {
        assert_eq!(spot(&format!(r"C:\Users\Someone\app\src\{f}"), 88), format!("{f} 88"));
        assert_eq!(spot(&format!("src/a/{f}"), 1), format!("{f} 1"));
    }
    for of_others in [r"C:\Users\Someone\.cargo\registry\src\index\gif-0.13\src\", "cargo/registry/src/index/gif-0.13/src/", "/rustc/abc/library/core/src/", r"C:\x\git\checkouts\gif\", r"/rust/deps\hashbrown-0.17.1\src\", "/rust/deps/gif-0.13/src/"] {
        assert_eq!(spot(&format!("{of_others}{}", FILES[0]), 77), "other-code 0", "{of_others}");
    }
    // Only the two together are Rust's own.
    for our_own in ["rust/src/", "app/deps/", "deps/rust/"] {
        assert_eq!(spot(&format!("{our_own}{}", FILES[0]), 77), format!("{} 77", FILES[0]));
    }
    for odd in ["", "src/", r"C:\Users\Someone", "Someone", "秘密.rs", "a b.rs", "hunter2-Passw0rd.rs", "gif.rs", &format!("{}.rs", "x".repeat(60))] {
        assert_eq!(spot(odd, 3), "other-code 0", "{odd}");
    }
}

#[test]
fn days_are_counted_right() {
    let day = |y, m, d| When { date: (y, m, d), time: (0, 0) }.day();
    assert_eq!(day(2027, 1, 1) - day(2026, 12, 31), 1);
    assert_eq!(day(2028, 3, 1) - day(2028, 2, 28), 2);
    assert_eq!(day(2026, 3, 1) - day(2026, 2, 28), 1);
    assert_eq!(day(2030, 1, 1) - day(2026, 1, 1), 1461);
}

#[test]
fn it_stays_small_and_forgets() {
    let dir = folder();
    let mut l = empty(&dir);
    // The same problem over and over is one entry, and is rarely written.
    for _ in 0..1000 {
        l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), at(10, 10));
    }
    assert_eq!((l.list.len(), l.list[0].times), (1, 1000));
    // A problem that is different every time can't push everything else out.
    for n in 0..1000 {
        l.add(Problem::Page, Detail::Page(1, n), spot(FILES[0], 2), at(10, 11));
    }
    assert_eq!(l.list.len(), NEW_PER_DAY);
    assert_eq!(l.list[0].problem, Problem::Crash);
    // Over many runs: never more than 200.
    for run in 0..10 {
        l.added = 0;
        for n in 0..1000 {
            l.add(Problem::Page, Detail::Page(2 + run, n), spot(FILES[0], 2), at(10, 12));
        }
    }
    assert_eq!(l.list.len(), KEEP);
    assert!(fs::metadata(l.file()).unwrap().len() < 64 << 10);
    // 30 days later it's gone, and so is what a wrong clock dated far ahead.
    l.tidy(When { date: (2027, 1, 9), time: (0, 0) });
    assert_eq!(l.list.len(), KEEP);
    l.tidy(When { date: (2027, 1, 10), time: (0, 0) });
    assert!(l.list.is_empty());
    l.list.push(entry(Problem::Crash, Detail::None, at(20, 1)));
    l.tidy(at(12, 1));
    assert!(l.list.is_empty());
    fs::remove_dir_all(&dir).unwrap();
}

#[cfg(windows)]
#[test]
fn a_crash_is_noticed_once_and_a_restart_is_not_one() {
    let dir = folder();
    assert!(!empty(&dir).opened(), "the first start");
    assert!(empty(&dir).opened(), "the last run left its sign");
    assert!(empty(&dir).opened());
    fs::remove_file(dir.join("open.txt")).unwrap();
    assert!(!empty(&dir).opened(), "closed as it should");
    fs::write(dir.join("open.txt"), boot().saturating_sub(5000).to_string()).unwrap();
    assert!(!empty(&dir).opened(), "the PC was restarted since");
    for odd in ["", "x", SECRETS[0], &"9".repeat(500)] {
        fs::write(dir.join("open.txt"), odd).unwrap();
        assert!(!empty(&dir).opened());
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// Only its own files: the rest of the folder, and whatever a link points to, stays as it was.
#[test]
fn no_other_file_is_touched() {
    let (dir, outside) = (folder(), folder());
    fs::create_dir_all(&dir).unwrap();
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("song.mid"), SECRETS[0]).unwrap();
    fs::write(dir.join("mine.txt"), SECRETS[1]).unwrap();
    #[cfg(windows)]
    let linked = ["problems.txt", "problems.tmp", "open.txt"].iter().all(|n| std::os::windows::fs::symlink_file(outside.join("song.mid"), dir.join(n)).is_ok());
    #[cfg(not(windows))]
    let linked = false;
    let mut l = Log::load(&dir);
    assert!(l.list.is_empty() && !l.opened());
    // A link is no list of ours: nothing is kept until someone turns it on, which replaces the link.
    assert_eq!(l.on, !linked);
    if !l.on {
        assert!(l.turn(true));
    }
    l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    assert_eq!(Log::load(&dir).list.len(), 1);
    assert_eq!(fs::read_to_string(outside.join("song.mid")).unwrap(), SECRETS[0], "links made: {linked}");
    assert_eq!(fs::read_to_string(dir.join("mine.txt")).unwrap(), SECRETS[1]);
    let mut names: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    assert_eq!(names.iter().filter(|n| *n != "open.txt").collect::<Vec<_>>(), ["mine.txt", "problems.txt"]);
    // A folder that can't be written: nothing happens, and nothing is lost.
    let mut l = empty(&outside.join("song.mid"));
    l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    assert_eq!(fs::read_to_string(outside.join("song.mid")).unwrap(), SECRETS[0]);
    println!("links made: {linked}");
    fs::remove_dir_all(&dir).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

/// The whole thing, the way an app uses it. One test, as there is one log per program.
#[test]
fn from_start_to_finish() {
    let dir = folder();
    assert!(!start(&dir));
    for s in SECRETS {
        // Crashes whose messages quote what they tripped over, the way Rust's own do.
        let _ = std::thread::spawn(move || panic!("couldn't open {s}")).join();
        let _ = std::thread::spawn(move || s.parse::<u32>().expect(s)).join();
        let _ = std::thread::spawn(move || Err::<(), _>(io::Error::new(io::ErrorKind::Other, s)).unwrap()).join();
        let _ = std::thread::spawn(move || s[..s.len() + 9].len()).join();
        note(Problem::Page, &io::Error::new(io::ErrorKind::Other, s));
    }
    // A crash while the log itself is in use doesn't hang.
    let since = Instant::now();
    let _ = std::thread::spawn(|| {
        let _busy = log();
        panic!("{}", SECRETS[0]);
    })
    .join();
    assert!(since.elapsed() < Duration::from_millis(1500), "it waited for itself: {:?}", since.elapsed());
    note(Problem::Page, Detail::Http(404));
    // While another thread has it, on a slow disk for example, the crash waits its turn.
    let crashes = || list().iter().filter(|e| e.code == Problem::Crash as u16).map(|e| e.times).sum::<u32>();
    let before = crashes();
    let (tell, busy) = std::sync::mpsc::channel();
    let slow = std::thread::spawn(move || {
        let _busy = log();
        tell.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(1200));
    });
    busy.recv().unwrap();
    let _ = std::thread::spawn(|| panic!("{}", SECRETS[0])).join();
    slow.join().unwrap();
    assert_eq!(crashes(), before + 1, "a crash got lost");
    // A thread that has used the log and is done with it: its crash counts like any other.
    let _ = std::thread::spawn(|| {
        note(Problem::Page, Detail::Http(404));
        panic!("{}", SECRETS[0]);
    })
    .join();
    assert_eq!(crashes(), before + 2, "a crash got lost");
    let (file, seen) = (fs::read_to_string(dir.join("problems.txt")).unwrap(), list());
    assert!(seen.iter().any(|e| e.code == Problem::Crash as u16 && e.spot.starts_with("problems_test.rs ")), "{file}");
    assert!(seen.iter().any(|e| e.detail == "web answer 404"));
    let everything = format!("{file}{}", report());
    let me = std::env::var("USERNAME").or_else(|_| std::env::var("USER")).unwrap_or_default();
    for s in SECRETS.into_iter().chain([me.as_str(), "Users", "Someone", "example", "hunter2", "Mia", "diary"]) {
        assert!(s.is_empty() || !everything.contains(s), "{s} in:\n{everything}");
    }
    // Cleared, switched off, and on again.
    assert!(clear());
    assert!(list().is_empty() && !dir.join("problems.txt").exists());
    note(Problem::Crash, Detail::None);
    assert!(set_on(false));
    note(Problem::Crash, Detail::None);
    assert!(list().is_empty() && !is_on() && !dir.join("open.txt").exists());
    assert!(!Log::load(&dir).on);
    assert!(set_on(true));
    note(Problem::Crash, Detail::None);
    assert!(list().len() == 1 && Log::load(&dir).on && dir.join("open.txt").exists() == cfg!(windows));
    finish();
    assert!(!dir.join("open.txt").exists());
    // So that a crash in another test doesn't bring the folder back.
    *log() = None;
    fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn the_source_files_are_all_named() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    let mut dirs: Vec<PathBuf> = crate::problem_list::SOURCES.iter().map(|d| root.join(d)).collect();
    while let Some(d) = dirs.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let (name, kind) = (e.file_name().into_string().unwrap(), e.file_type().unwrap());
            if kind.is_dir() && name != "bin" {
                dirs.push(e.path());
            } else if name.ends_with(".rs") {
                found.push(name);
            }
        }
    }
    found.sort();
    found.dedup();
    let mut named = FILES.to_vec();
    named.sort();
    assert_eq!(named, found, "FILES in problem_list.rs");
}

/// A file with one entry of each kind of age, and a line that isn't ours.
fn planted(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    let old = entry(Problem::Crash, Detail::None, When { date: (2024, 1, 2), time: (3, 4) }).line();
    let new = entry(Problem::Crash, Detail::None, now()).line();
    fs::write(dir.join("problems.txt"), format!("{HEAD}\r\n\r\n{old}\r\n{}\r\n{new}\r\n", SECRETS[2])).unwrap();
}

/// Too old, or not ours: gone from the disk as well as from the page.
#[test]
fn what_goes_leaves_the_disk() {
    let dir = folder();
    planted(&dir);
    assert_eq!(Log::load(&dir).list.len(), 1);
    let text = fs::read_to_string(dir.join("problems.txt")).unwrap();
    assert!(!text.contains("2024-") && !text.contains(SECRETS[2]), "{text}");
    fs::remove_dir_all(&dir).unwrap();
}

/// An app that stays open for months: every day counts anew, and a crash always gets in.
#[test]
fn it_never_stops_listening() {
    let dir = folder();
    let mut l = empty(&dir);
    for n in 0..120 {
        // 120 days from 2 January 2026.
        let (mut m, mut d) = (1, 2 + n);
        for len in [31, 28, 31, 30, 31] {
            if d > len {
                (m, d) = (m + 1, d - len);
            } else {
                break;
            }
        }
        let day = When { date: (2026, m, d), time: (9, 0) };
        l.add(Problem::ALL[2], Detail::None, spot(FILES[0], 1), day);
        l.add(Problem::ALL[2], Detail::None, spot(FILES[0], 2), day);
        assert!(l.list.iter().filter(|e| e.when == day).count() == 2, "day {n}");
    }
    let day = When { date: (2026, 5, 2), time: (9, 0) };
    for n in 0..500 {
        l.add(Problem::ALL[2], Detail::None, spot(FILES[0], 10 + n), day);
    }
    assert_eq!(l.added, NEW_PER_DAY);
    for p in [Problem::Crash, Problem::ClosedUnexpectedly] {
        l.add(p, Detail::None, spot(FILES[0], 5), day);
        assert_eq!(l.list.last().unwrap().problem, p);
    }
    fs::remove_dir_all(&dir).unwrap();
}

/// Another program holds `open.txt` just as the app closes: that is no crash.
#[cfg(windows)]
#[test]
fn a_held_sign_is_no_crash() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = folder();
    assert!(!empty(&dir).opened());
    let busy = fs::OpenOptions::new().read(true).share_mode(1 | 2).open(dir.join("open.txt")).unwrap();
    empty(&dir).closed();
    assert!(dir.join("open.txt").exists(), "it was really held");
    drop(busy);
    assert!(!empty(&dir).opened());
    assert!(empty(&dir).opened(), "and the next one is noticed again");
    fs::remove_dir_all(&dir).unwrap();
}

/// The same, held so that it can't even be written over: the app waits a moment for the other
/// program, but never long.
#[cfg(windows)]
#[test]
fn a_tightly_held_sign_is_no_crash() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = folder();
    for share in [0, 1] {
        assert!(!empty(&dir).opened());
        let hold = || fs::OpenOptions::new().read(true).share_mode(share).open(dir.join("open.txt")).unwrap();
        let busy = hold();
        let other = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(busy);
        });
        empty(&dir).closed();
        other.join().unwrap();
        assert!(!empty(&dir).opened(), "share {share}");
        // Never let go of: closing goes on without it.
        let (busy, since) = (hold(), Instant::now());
        empty(&dir).closed();
        assert!((800..2500).contains(&since.elapsed().as_millis()), "{:?}", since.elapsed());
        drop(busy);
        fs::remove_file(dir.join("open.txt")).unwrap();
    }
    // Something else under that name isn't waited for, and stays.
    fs::create_dir(dir.join("open.txt")).unwrap();
    let since = Instant::now();
    empty(&dir).closed();
    assert!(since.elapsed() < Duration::from_millis(500) && dir.join("open.txt").is_dir());
    fs::remove_dir_all(&dir).unwrap();
}

/// Many runs that each end in the same crash, and repeats still unwritten at closing.
#[test]
fn crashes_are_all_counted() {
    let dir = folder();
    for _ in 0..12 {
        Log::load(&dir).add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    }
    assert_eq!(Log::load(&dir).list[0].times, 12);
    let mut l = Log::load(&dir);
    for _ in 0..100 {
        l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    }
    l.closed();
    assert_eq!(Log::load(&dir).list[0].times, 112);
    fs::remove_dir_all(&dir).unwrap();
}

/// Not readable, or not ours: it may have said "off", so nothing is recorded and nothing is written.
#[test]
fn an_unreadable_file_means_off() {
    let dir = folder();
    fs::create_dir_all(&dir).unwrap();
    for odd in [String::new(), SECRETS[0].into(), format!("{HEAD}\r\n{}", "x".repeat(MAX_FILE as usize))] {
        fs::write(dir.join("problems.txt"), &odd).unwrap();
        let mut l = Log::load(&dir);
        l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
        assert!(!l.on && l.list.is_empty());
        assert_eq!(fs::read_to_string(dir.join("problems.txt")).unwrap(), odd);
    }
    assert!(Log::load(&dir).turn(true) && Log::load(&dir).on);
    fs::remove_dir_all(&dir).unwrap();
}

/// Another program has the file open in an unfriendly way, as backup tools and antivirus do.
#[cfg(windows)]
#[test]
fn a_busy_file_is_emptied_or_we_say_so() {
    use std::os::windows::fs::OpenOptionsExt;
    let (dir, read, write) = (folder(), 1, 2);
    let file = dir.join("problems.txt");
    let hold = |share: u32| fs::OpenOptions::new().read(true).share_mode(share).open(&file).unwrap();
    for off in [true, false] {
        planted(&dir);
        let mut l = Log::load(&dir);
        let busy = hold(read | write);
        assert!(if off { l.turn(false) } else { l.clear() }, "it can't be replaced, but it can be written over");
        drop(busy);
        assert!(!fs::read_to_string(&file).unwrap().contains(" | "));
        assert_eq!(Log::load(&dir).on, !off);
        // Nothing helps: that is said, and it works once the other program is done.
        planted(&dir);
        let mut l = Log::load(&dir);
        let busy = hold(read);
        assert!(!if off { l.turn(false) } else { l.clear() });
        assert!(l.on && l.list.len() == 1, "as it was");
        drop(busy);
        assert!(if off { l.turn(false) } else { l.clear() });
        assert!(Log::load(&dir).list.is_empty());
    }
    // Unreadable at the start only: the page finds out, and "off" really empties it.
    for look in [true, false] {
        planted(&dir);
        let busy = hold(0);
        let mut l = Log::load(&dir);
        assert!(!l.on && l.list.is_empty() && !l.turn(false), "not while it's busy");
        drop(busy);
        if look {
            l.look();
            assert!(l.on && l.list.len() == 1);
        }
        assert!(l.turn(false) && !Log::load(&dir).on);
        assert!(!fs::read_to_string(&file).unwrap().contains(" | "));
    }
    // Marked read-only.
    planted(&dir);
    let mut l = Log::load(&dir);
    let mut p = fs::metadata(&file).unwrap().permissions();
    p.set_readonly(true);
    fs::set_permissions(&file, p).unwrap();
    assert!(l.turn(false) && !Log::load(&dir).on);
    // The second file can't go: nothing at all has changed.
    assert!(l.turn(true));
    l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    fs::create_dir(dir.join("problems.tmp")).unwrap();
    assert!(!l.clear() && !l.turn(false) && l.on && l.list.len() == 1 && Log::load(&dir).list.len() == 1);
    fs::remove_dir(dir.join("problems.tmp")).unwrap();
    // Someone's own file under our name (a hard link): never written over, only let go of.
    let diary = folder();
    fs::write(&diary, SECRETS[0]).unwrap();
    assert!(l.clear());
    fs::hard_link(&diary, &file).unwrap();
    let mut l = Log::load(&dir);
    let busy = hold(read | write);
    assert!(!l.on && !l.turn(true));
    drop(busy);
    assert!(l.turn(true) && l.turn(false));
    assert_eq!(fs::read_to_string(&diary).unwrap(), SECRETS[0]);
    fs::remove_file(&diary).unwrap();
    // Off, and not even readable at the start: still off.
    assert!(Log::load(&dir).turn(false));
    let busy = hold(0);
    assert!(!Log::load(&dir).on);
    drop(busy);
    assert!(!Log::load(&dir).on);
    fs::remove_dir_all(&dir).unwrap();
}

/// The folder itself leads somewhere else: nothing there is written, replaced or deleted.
#[cfg(windows)]
#[test]
fn a_linked_folder_is_left_alone() {
    let (dir, outside) = (folder(), folder());
    fs::create_dir_all(&outside).unwrap();
    for n in ["problems.txt", "problems.tmp", "open.txt"] {
        fs::write(outside.join(n), SECRETS[0]).unwrap();
    }
    assert!(std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dir).arg(&outside).output().unwrap().status.success());
    let mut l = Log::load(&dir);
    assert!(!l.opened() && !l.on);
    assert!(!l.turn(true) && !l.clear());
    l.add(Problem::Crash, Detail::None, spot(FILES[0], 1), now());
    l.closed();
    for n in ["problems.txt", "problems.tmp", "open.txt"] {
        assert_eq!(fs::read_to_string(outside.join(n)).unwrap(), SECRETS[0]);
    }
    fs::remove_dir(&dir).unwrap();
    fs::remove_dir_all(&outside).unwrap();
}

/// A save cut short by a crash leaves a second file, which must not outlive "Delete all".
#[test]
fn no_half_saved_file_stays() {
    let dir = folder();
    planted(&dir);
    fs::write(dir.join("problems.tmp"), SECRETS[0]).unwrap();
    Log::load(&dir);
    assert!(!dir.join("problems.tmp").exists());
    // Nothing is left to save this time, which would take it away too.
    fs::write(dir.join("problems.tmp"), SECRETS[0]).unwrap();
    let mut l = Log::load(&dir);
    assert!(!dir.join("problems.tmp").exists());
    fs::write(dir.join("problems.tmp"), SECRETS[0]).unwrap();
    assert!(l.clear() && fs::read_dir(&dir).unwrap().count() == 0);
    fs::remove_dir_all(&dir).unwrap();
}
