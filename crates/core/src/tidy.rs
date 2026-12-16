// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Cleaning up after a Shoko that was stopped halfway, and taking turns at changing an archive.
//! Both use locks on small files in the temporary folder. Windows lifts them when a program ends,
//! however it ends.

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

/// A note that a file or folder is only there while Shoko works.
pub(crate) struct Unfinished(Option<(PathBuf, File)>);

impl Unfinished {
    pub fn new(path: &Path) -> Unfinished {
        Unfinished(folder("unfinished").and_then(|dir| note(&dir, path)))
    }
}

/// New work has an unpredictable name, never a user's archive name.
pub(crate) fn work_name(kind: &str) -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|e| crate::Error::Unsupported(format!("no random numbers ({e})")))?;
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

fn created(meta: &fs::Metadata) -> Option<u128> {
    Some(meta.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos())
}

fn note(dir: &Path, path: &Path) -> Option<(PathBuf, File)> {
    let path = std::path::absolute(path).ok()?;
    let meta = path.symlink_metadata().ok()?;
    let id = identity(&path, meta.is_dir())?;
    let note = dir.join(format!("{id}.work"));
    let text = format!("Shoko 2\n{}\n{}", created(&meta)?, path.to_str()?);
    let mut file = File::create_new(&note).ok()?;
    file.try_lock().ok()?;
    file.write_all(text.as_bytes()).ok()?;
    Some((note, file))
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        if let Some((note, file)) = self.0.take() {
            drop(file);
            if let Some(parent) = note.parent()
                && let Ok(_held) = crate::hold_folders(parent, false)
            {
                let _ = fs::remove_file(note);
            }
        }
    }
}

/// Only an exact pair can qualify. Old notes are just paths, so leave them alone.
fn recorded<'a>(note: &Path, text: &'a str) -> Option<(&'a Path, u128, bool)> {
    let (stamp, raw) = text.strip_prefix("Shoko 2\n")?.split_once('\n')?;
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

pub fn tidy_up() {
    if let Some(dir) = folder("unfinished")
        && let Ok(_held) = crate::hold_folders(&dir, false)
    {
        tidy(&dir);
    }
}

fn tidy(dir: &Path) {
    for item in fs::read_dir(dir).into_iter().flatten().flatten() {
        let note = item.path();
        if note.extension().is_none_or(|e| e != "work") || !item.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(mut file) = File::options().read(true).write(true).open(&note) else { continue };
        let mut text = String::new();
        if file.try_lock().is_err()
            || !file.metadata().is_ok_and(|m| m.len() <= 131072)
            || file.read_to_string(&mut text).is_err()
        {
            continue;
        }
        let Some((path, stamp, folder)) = recorded(&note, &text) else { continue };
        let Ok(_parent) = crate::hold_folders(path.parent().unwrap(), false) else { continue };
        let Ok(meta) = path.symlink_metadata() else { continue };
        let kind_matches = if folder { meta.is_dir() } else { meta.is_file() };
        if created(&meta) != Some(stamp) || !kind_matches {
            continue;
        }
        // A nonempty directory may contain somebody else's files. Never walk it.
        let done = if folder { fs::remove_dir(path) } else { fs::remove_file(path) };
        if done.is_ok() {
            drop(file);
            let _ = fs::remove_file(&note);
        }
    }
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
}
