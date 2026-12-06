//! Right-clicking ten files makes Explorer start Shoko ten times. They leave their file names in
//! a shared folder, and the first one waits briefly, then takes all of them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const QUIET: Duration = Duration::from_millis(150);
const STALE: Duration = Duration::from_secs(10);

pub fn data_dir(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join("Shoko"))
}

/// The files this process should handle. Empty if another one is taking care of them.
pub fn gather(verb: &str, files: Vec<PathBuf>) -> Vec<PathBuf> {
    match data_dir("LOCALAPPDATA") {
        Some(dir) => gather_in(&dir.join("spool").join(verb), files),
        None => files,
    }
}

fn gather_in(dir: &Path, files: Vec<PathBuf>) -> Vec<PathBuf> {
    let text: Option<Vec<&str>> = files.iter().map(|f| f.to_str()).collect();
    let Some(text) = text.filter(|_| fs::create_dir_all(dir).is_ok()) else { return files };
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let id = format!("{unique:032}-{}", std::process::id());
    // Renamed into place so a half-written note is never read.
    let (temp, note) = (dir.join(format!("{id}.tmp")), dir.join(format!("{id}.txt")));
    if fs::write(&temp, text.join("\n")).and_then(|()| fs::rename(&temp, &note)).is_err() {
        return files;
    }
    let lock = dir.join("leader");
    let old = |p: &Path| fs::metadata(p).and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > STALE));
    if old(&lock) {
        let _ = fs::remove_file(&lock);
    }
    if fs::OpenOptions::new().write(true).create_new(true).open(&lock).is_err() {
        return Vec::new();
    }
    let notes = || -> Vec<PathBuf> {
        let all = fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path());
        all.filter(|p| p.extension().is_some_and(|e| e == "txt")).collect()
    };
    let (mut count, mut since) = (0, Instant::now());
    while since.elapsed() < QUIET {
        let now = notes().len();
        if now != count {
            (count, since) = (now, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    // Step down before reading: anyone arriving later either is still read here, or leads themselves.
    let _ = fs::remove_file(&lock);
    let mut found = notes();
    found.sort();
    let mut all = Vec::new();
    for path in found {
        let stale = old(&path);
        let Ok(text) = fs::read_to_string(&path) else { continue };
        // Whoever deletes a note owns it. Leftovers from a crash are only cleaned up.
        if fs::remove_file(&path).is_ok() && !stale {
            all.extend(text.lines().map(PathBuf::from).filter(|f| !all.contains(f)).collect::<Vec<_>>());
        }
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_process_gets_everything() {
        let dir = std::env::temp_dir().join(format!("shoko-spool-{}", std::process::id()));
        let got: Vec<Vec<PathBuf>> = std::thread::scope(|s| {
            let start = |i: u64| {
                let dir = &dir;
                s.spawn(move || {
                    std::thread::sleep(Duration::from_millis(i * 8));
                    gather_in(dir, vec![format!("C:/file {i}").into()])
                })
            };
            let all: Vec<_> = (0..20).map(start).collect();
            all.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(got.iter().map(Vec::len).sum::<usize>(), 20, "nothing lost or repeated");
        assert_eq!(got.iter().filter(|g| !g.is_empty()).count(), 1);
    }
}
