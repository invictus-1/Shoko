// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Cleaning up after a Shoko that was stopped halfway, and taking turns at changing an archive.
//! Both use locks on small files in the temporary folder. Windows lifts them when a program ends,
//! however it ends.

use crate::output::create_numbered;
use crate::{Control, Result};
use std::fs::{self, File, TryLockError};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Archives take turns in this many rows. Two that share one only wait a little longer.
const ROWS: u64 = 64;

fn folder(name: &str) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join("Shoko-work").join(name);
    fs::create_dir_all(&dir).ok()?;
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

/// A note that a file or folder is only there while Shoko works.
pub(crate) struct Unfinished(Option<(PathBuf, File)>);

impl Unfinished {
    pub fn new(path: &Path) -> Unfinished {
        Unfinished(folder("unfinished").and_then(|dir| note(&dir, path)))
    }
}

fn note(dir: &Path, path: &Path) -> Option<(PathBuf, File)> {
    let path = std::path::absolute(path).ok()?;
    let (note, mut file) = create_numbered(dir, &format!("{}.txt", std::process::id())).ok()?;
    let written = file.try_lock().is_ok() && file.write_all(path.to_str()?.as_bytes()).is_ok();
    written.then_some((note, file))
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some((note, file)) = self.0.take() {
            drop(file);
            let _ = fs::remove_file(note);
        }
    }
}

/// Deletes what a crash or a power cut left half done.
pub fn tidy_up() {
    if let Some(dir) = folder("unfinished") {
        tidy(&dir);
    }
}

fn tidy(dir: &Path) {
    for note in fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()) {
        let Ok(mut file) = File::options().read(true).write(true).open(&note) else { continue };
        // Locked: that one is still working.
        if file.try_lock().is_err() {
            continue;
        }
        let mut text = String::new();
        let _ = file.read_to_string(&mut text);
        let path = Path::new(&text);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let ours = [".unpacking-", ".changing-", ".converting-"].iter().any(|s| name.starts_with(s));
        if path.is_absolute() && (ours || name.contains(".partial")) {
            // On a drive that is not here right now. It may come back.
            if path.parent().is_some_and(|p| !p.exists()) {
                continue;
            }
            let _ = match fs::symlink_metadata(path) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(path),
                Ok(m) if m.is_file() => fs::remove_file(path),
                _ => Ok(()),
            };
            if fs::symlink_metadata(path).is_ok() {
                continue;
            }
        }
        drop(file);
        let _ = fs::remove_file(&note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers_go_and_the_rest_stays() {
        let dir = std::env::temp_dir().join(format!("shoko-tidy-{}", std::process::id()));
        let (notes, files) = (dir.join("notes"), dir.join("files"));
        fs::create_dir_all(&notes).unwrap();
        for name in [".changing-1/deep", ".changing-2/deep", "my photos/deep"] {
            fs::create_dir_all(files.join(name)).unwrap();
        }
        fs::write(files.join("a.zip.partial"), "half").unwrap();
        let working = note(&notes, &files.join(".changing-2")).unwrap();
        for left in [".changing-1", "my photos", "a.zip.partial"] {
            drop(note(&notes, &files.join(left)).unwrap());
        }
        tidy(&notes);
        let mut left: Vec<_> = fs::read_dir(&files).unwrap().flatten().map(|e| e.file_name()).collect();
        left.sort();
        assert_eq!(left, [".changing-2", "my photos"], "only ours, and not while someone works on it");
        assert_eq!(fs::read_dir(&notes).unwrap().count(), 1);
        drop(working);
        let _ = fs::remove_dir_all(&dir);
    }
}
