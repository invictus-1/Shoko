// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Right-clicking ten files makes Explorer start Shoko ten times. They leave their file names in
//! a shared folder, and the first one waits briefly, then takes all of them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// How long nothing new has to come before the first one takes all. On a busy PC it's longer: see [`quiet`].
const QUIET: Duration = Duration::from_millis(150);
const LONGEST_QUIET: Duration = Duration::from_secs(5);
const STALE: Duration = Duration::from_secs(10);

pub fn data_dir(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join("Shoko"))
}

/// The files this process should handle. Empty if another one is taking care of them. `missing` gets the ones that
/// were selected too, but that Windows did not hand over.
pub fn gather(verb: &str, files: Vec<PathBuf>, missing: &mut Vec<String>) -> Vec<PathBuf> {
    if shoko_shell::raised() {
        return files;
    }
    match data_dir("LOCALAPPDATA") {
        Some(dir) => gather_in(&dir.join("spool").join(verb), files, shoko_shell::running_for(), missing),
        None => files,
    }
}

fn batch(path: &Path, text: &str) -> Option<Vec<PathBuf>> {
    let name = path.file_name()?.to_str()?.strip_suffix(".batch")?;
    let (stamp, pid) = name.split_once('-')?;
    if stamp.len() != 32 || !stamp.bytes().all(|b| b.is_ascii_digit()) || pid.parse::<u32>().ok()?.to_string() != pid {
        return None;
    }
    let (header, body) = text.split_once('\n')?;
    let files: Vec<_> = body.lines().map(PathBuf::from).collect();
    (header == format!("Shoko 1 {name}") && !files.is_empty() && files.iter().all(|p| p.is_absolute())).then_some(files)
}

/// If this Shoko took long to start, so do the others, and the next one may still be on its way. Taking the files
/// without it would make two archives out of what someone selected together. `took`: the longest that one of them
/// needed to get here. `gap`: the longest wait for the next one so far.
fn quiet(took: Duration, gap: Duration) -> Duration {
    (took * 3).max(gap * 3).clamp(QUIET, LONGEST_QUIET)
}

/// How long ago a Shoko began to write this note, which is in its name.
fn on_its_way(note: &Path) -> Option<Duration> {
    let began = note.file_name()?.to_str()?.split_once('-')?.0.parse().ok()?;
    SystemTime::now().duration_since(std::time::UNIX_EPOCH + Duration::from_nanos(began)).ok()
}

/// `took`: how long ago this process was started.
fn gather_in(dir: &Path, files: Vec<PathBuf>, took: Duration, missing: &mut Vec<String>) -> Vec<PathBuf> {
    let here = Instant::now();
    let text: Option<Vec<&str>> = files.iter().map(|f| f.to_str()).collect();
    use std::io::Write;
    let Ok(_held) = shoko_core::hold_folders(dir, true) else { return files };
    let Some(text) = text.filter(|list| list.iter().all(|p| !p.contains(['\r', '\n']) && Path::new(p).is_absolute()))
    else {
        return files;
    };
    let unique = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let id = format!("{unique:032}-{}", std::process::id());
    // Renamed into place so a half-written note is never read.
    let (temp, note) = (dir.join(format!("{id}.tmp")), dir.join(format!("{id}.batch")));
    let content = format!("Shoko 1 {id}\n{}", text.join("\n"));
    if !matches!(note.try_exists(), Ok(false))
        || fs::File::create_new(&temp)
            .and_then(|mut out| out.write_all(content.as_bytes()))
            .and_then(|()| fs::rename(&temp, &note))
            .is_err()
    {
        return files;
    }
    // Windows lifts the lock if the leader crashes.
    let start = SystemTime::now();
    use std::os::windows::fs::OpenOptionsExt;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .custom_flags(0x00200000)
        .open(dir.join("leader"))
        .and_then(|f| {
            if !shoko_core::is_link(&f.metadata()?) { Ok(f) } else { Err(std::io::ErrorKind::InvalidInput.into()) }
        });
    let lock = match lock.map(|l| (l.try_lock(), l)) {
        Ok((Ok(()), lock)) => lock,
        Ok((Err(fs::TryLockError::WouldBlock), _)) => return Vec::new(),
        _ => {
            return if fs::read_to_string(&note).is_ok_and(|s| s == content) && fs::remove_file(&note).is_ok() {
                files
            } else {
                Vec::new()
            };
        }
    };
    let notes = || -> Vec<PathBuf> {
        let all = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        all.filter(|p| p.extension().is_some_and(|e| e == "batch")).collect()
    };
    let mut took = took + here.elapsed();
    let (mut seen, mut since, mut gap) = (HashSet::<PathBuf>::from_iter(notes()), Instant::now(), Duration::ZERO);
    while since.elapsed() < quiet(took, gap) {
        let new: Vec<_> = notes().into_iter().filter(|p| !seen.contains(p)).collect();
        if !new.is_empty() {
            took = new.iter().filter_map(|p| on_its_way(p)).fold(took, Duration::max);
            gap = gap.max(since.elapsed());
            seen.extend(new);
            since = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    // Step down before reading: anyone arriving later either is still read here, or leads themselves.
    drop(lock);
    let mut found = notes();
    found.sort();
    let (mut all, mut seen) = (Vec::new(), HashSet::new());
    // A virus scanner may have the newest ones open for a moment.
    let busy = Instant::now() + Duration::from_secs(1);
    let patiently = |stale: bool, act: &dyn Fn() -> std::io::Result<String>| loop {
        match act() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && !stale && Instant::now() < busy => {
                std::thread::sleep(Duration::from_millis(25));
            }
            done => return done,
        }
    };
    let gone = |e: &std::io::Error| e.kind() == std::io::ErrorKind::NotFound;
    for path in found {
        // Gathering can take a while, so only what was there long before it is a leftover.
        let Ok(meta) = path.symlink_metadata() else { continue };
        if !meta.is_file() || shoko_core::is_link(&meta) {
            continue;
        }
        let written = meta.modified();
        let stale = written.is_ok_and(|t| start.duration_since(t).is_ok_and(|e| e > STALE));
        let text = match patiently(stale, &|| fs::read_to_string(&path)) {
            Ok(text) => text,
            Err(e) => {
                missing.extend((!stale && !gone(&e)).then(|| "a file whose name could not be read".to_owned()));
                continue;
            }
        };
        let Some(inputs) = batch(&path, &text) else { continue };
        // Whoever deletes a note owns it. Leftovers from a crash are only cleaned up.
        match patiently(stale, &|| fs::remove_file(&path).map(|()| String::new())) {
            _ if stale => {}
            Ok(_) => all.extend(inputs.into_iter().filter(|f| seen.insert(f.clone()))),
            Err(e) if gone(&e) => {}
            Err(_) => missing.extend(inputs.iter().map(|f| f.display().to_string())),
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_matched_batches_are_work() {
        let name = "00000000000000000000000000000012-4";
        let path = PathBuf::from(format!("{name}.batch"));
        let valid = format!("Shoko 1 {name}\nC:/example");
        assert_eq!(batch(&path, &valid).unwrap(), [PathBuf::from("C:/example")]);
        assert!(batch(Path::new("family.txt"), &valid).is_none());
        assert!(batch(&path, "C:/example").is_none());
        assert!(batch(&path, &valid.replace("-4", "-5")).is_none());
        assert!(batch(&path, &valid.replace("C:/", "")).is_none());
    }

    /// How many of them got files, of the best of three tries. How long a busy PC holds one of them up has no limit,
    /// so now and then one comes after the others have left, and there are two. Files lost or handed out twice are
    /// never right, not even once. `get`: how many files each one got.
    fn fewest(files: usize, get: impl Fn() -> Vec<usize>) -> usize {
        let mut fewest = usize::MAX;
        for _ in 0..3 {
            let got = get();
            assert_eq!(got.iter().sum::<usize>(), files, "nothing lost or repeated");
            fewest = fewest.min(got.iter().filter(|n| **n > 0).count());
            if fewest == 1 {
                break;
            }
        }
        fewest
    }

    /// A virus scanner reads everything new, and nobody else may meanwhile.
    #[test]
    fn a_note_in_use_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("shoko-spool-busy-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let get = |busy: u64| {
            let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let (name, other) = (format!("{now:032}-4"), format!("C:/other {busy}"));
            let note = dir.join(format!("{name}.batch"));
            fs::write(&note, format!("Shoko 1 {name}\n{other}")).unwrap();
            let open = fs::File::options().read(true).share_mode(0).open(&note).unwrap();
            let scan = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(busy));
                drop(open);
            });
            let mut missing = Vec::new();
            let mut got = gather_in(&dir, vec!["C:/mine".into()], Duration::ZERO, &mut missing);
            got.sort();
            scan.join().unwrap();
            (got, missing.len())
        };
        assert_eq!(get(600), (vec!["C:/mine".into(), "C:/other 600".into()], 0));
        // Then the person has to know.
        assert_eq!(get(2500), (vec!["C:/mine".into()], 1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_process_gets_everything() {
        let dir = std::env::temp_dir().join(format!("shoko-spool-{}", std::process::id()));
        let get = || {
            std::thread::scope(|s| {
                let start = |i: u64| {
                    let dir = &dir;
                    let due = Instant::now() + Duration::from_millis(i * 8);
                    s.spawn(move || {
                        std::thread::sleep(Duration::from_millis(i * 8));
                        gather_in(dir, vec![format!("C:/file {i}").into()], due.elapsed(), &mut Vec::new())
                    })
                };
                let all: Vec<_> = (0..20).map(start).collect();
                let got: Vec<Vec<PathBuf>> = all.into_iter().map(|t| t.join().unwrap()).collect();
                assert_eq!(got.iter().flatten().collect::<HashSet<_>>().len(), 20, "each file once");
                got.iter().map(Vec::len).collect()
            })
        };
        assert_eq!(fewest(20, get), 1);

        // What a crash left behind long ago is not packed today.
        let note = dir.join("0.txt");
        fs::write(&note, "C:/old").unwrap();
        fs::File::options().write(true).open(&note).unwrap().set_modified(SystemTime::now() - STALE * 2).unwrap();
        assert_eq!(gather_in(&dir, vec!["C:/new".into()], Duration::ZERO, &mut Vec::new()), [PathBuf::from("C:/new")]);
        assert_eq!(fs::read_to_string(note).unwrap(), "C:/old");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Not a test of its own: the Shokos that the next one starts.
    #[test]
    #[ignore = "started by many_starts_are_one_batch"]
    fn one_of_many_starts() {
        let Some(dir) = std::env::var_os("SHOKO_TEST_SPOOL").map(PathBuf::from) else { return };
        let file = std::env::var_os("SHOKO_TEST_FILE").unwrap().into();
        std::thread::sleep(Duration::from_millis(100));
        let got = gather_in(&dir, vec![file], shoko_shell::running_for(), &mut Vec::new()).len().to_string();
        fs::write(dir.join(format!("{}.got", std::process::id())), got).unwrap();
    }

    #[test]
    fn a_slow_start_waits_longer() {
        let ms = Duration::from_millis;
        assert_eq!(quiet(ms(20), ms(30)), ms(150), "nothing changes on a PC that isn't busy");
        assert_eq!((quiet(ms(200), ms(0)), quiet(ms(20), ms(140))), (ms(600), ms(420)));
        assert_eq!(quiet(ms(60_000), ms(0)), ms(5000), "and it ends");
    }

    #[test]
    fn many_starts_are_one_batch() {
        assert_eq!(fewest(16, sixteen_starts), 1, "one of them gets all the files");
    }

    fn sixteen_starts() -> Vec<usize> {
        let now = SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("shoko-starts-{}-{now}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        // One after the other, as Explorer does it. And as on a busy PC: each takes 100 ms longer to start, and twice
        // the next one only comes after 200 ms, which is more than the usual wait.
        let start = |i: u64| {
            std::thread::sleep(Duration::from_millis(if i == 4 || i == 9 { 200 } else { 0 }));
            let mut one = std::process::Command::new(std::env::current_exe().unwrap());
            one.args(["--ignored", "--exact", "spool::tests::one_of_many_starts"]).stdout(std::process::Stdio::null());
            one.env("SHOKO_TEST_SPOOL", &dir).env("SHOKO_TEST_FILE", format!("C:/file {i}")).spawn().unwrap()
        };
        let all: Vec<_> = (0..16).map(start).collect();
        assert!(all.into_iter().all(|mut c| c.wait().unwrap().success()));
        let got = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        let got = got.filter(|p| p.extension().is_some_and(|e| e == "got"));
        let got = got.map(|p| fs::read_to_string(p).unwrap().parse().unwrap()).collect();
        fs::remove_dir_all(&dir).unwrap();
        got
    }
}
