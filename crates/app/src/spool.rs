// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Right-clicking ten files makes Explorer start Shoko ten times. They leave their file names in
//! a shared folder, and the first one waits briefly, then takes all of them.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

const QUIET: Duration = Duration::from_millis(150);
const STALE: Duration = Duration::from_secs(10);

pub fn data_dir(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute()).map(|p| p.join("Shoko"))
}

/// The files this process should handle. Empty if another one is taking care of them.
pub fn gather(verb: &str, files: Vec<PathBuf>) -> Vec<PathBuf> {
    if shoko_shell::raised() {
        return files;
    }
    match data_dir("LOCALAPPDATA") {
        Some(dir) => gather_in(&dir.join("spool").join(verb), files),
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

fn gather_in(dir: &Path, files: Vec<PathBuf>) -> Vec<PathBuf> {
    let text: Option<Vec<&str>> = files.iter().map(|f| f.to_str()).collect();
    use std::io::Write;
    use std::os::windows::fs::MetadataExt;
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
            if f.metadata()?.file_attributes() & 0x400 == 0 {
                Ok(f)
            } else {
                Err(std::io::ErrorKind::InvalidInput.into())
            }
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
    let (mut count, mut since) = (0, Instant::now());
    while since.elapsed() < QUIET {
        let now = notes().len();
        if now != count {
            (count, since) = (now, Instant::now());
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    // Step down before reading: anyone arriving later either is still read here, or leads themselves.
    drop(lock);
    let mut found = notes();
    found.sort();
    let (mut all, mut seen) = (Vec::new(), HashSet::new());
    for path in found {
        // Gathering can take a while, so only what was there long before it is a leftover.
        let Ok(meta) = path.symlink_metadata() else { continue };
        if !meta.is_file() || meta.file_attributes() & 0x400 != 0 {
            continue;
        }
        let written = meta.modified();
        let stale = written.is_ok_and(|t| start.duration_since(t).is_ok_and(|e| e > STALE));
        let Ok(text) = fs::read_to_string(&path) else { continue };
        let Some(inputs) = batch(&path, &text) else { continue };
        // Whoever deletes a note owns it. Leftovers from a crash are only cleaned up.
        if fs::remove_file(&path).is_ok() && !stale {
            all.extend(inputs.into_iter().filter(|f| seen.insert(f.clone())));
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
        assert_eq!(got.iter().map(Vec::len).sum::<usize>(), 20, "nothing lost or repeated");
        assert_eq!(got.iter().filter(|g| !g.is_empty()).count(), 1);

        // What a crash left behind long ago is not packed today.
        let note = dir.join("0.txt");
        fs::write(&note, "C:/old").unwrap();
        fs::File::options().write(true).open(&note).unwrap().set_modified(SystemTime::now() - STALE * 2).unwrap();
        assert_eq!(gather_in(&dir, vec!["C:/new".into()]), [PathBuf::from("C:/new")]);
        assert_eq!(fs::read_to_string(note).unwrap(), "C:/old");
        let _ = fs::remove_dir_all(&dir);
    }
}
