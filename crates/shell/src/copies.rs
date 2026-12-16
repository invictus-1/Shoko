// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Temporary copies shared with Explorer. Never infer ownership from age or from
//! the parent folder. Keep a receipt beside the job, outside the files being handed over.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn receipt(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?.to_str()?;
    let stamp = name.strip_prefix("take-").or_else(|| name.strip_prefix("update-")).unwrap_or(name);
    if !(12..=32).contains(&stamp.len()) || !stamp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(dir.with_file_name(format!(".shoko-{name}.receipt")))
}

fn plain(dir: &Path) -> bool {
    dir.is_absolute() && dir.ancestors().all(|d| d.symlink_metadata().is_ok_and(|m| m.is_dir() && !crate::is_link(&m)))
}

#[derive(PartialEq, Hash)]
struct Recorded {
    path: PathBuf,
    created: u64,
    changed: u64,
    bytes: u64,
    directory: bool,
}

impl Recorded {
    fn read(path: &Path) -> Option<Self> {
        let m = path.symlink_metadata().ok()?;
        if crate::is_link(&m) || !(m.is_file() || m.is_dir()) {
            return None;
        }
        Some(Self {
            path: path.to_owned(),
            created: m.creation_time(),
            changed: m.last_write_time(),
            bytes: m.file_size(),
            directory: m.is_dir(),
        })
    }

    fn unchanged(&self) -> bool {
        Self::read(&self.path)
            .is_some_and(|m| if self.directory { m.directory && m.created == self.created } else { &m == self })
    }
}

// No file names or archive contents in the receipt. A missing, changed, linked or unreadable
// item, even deep in a folder, invalidates the whole job. Cap the work on very large trees.
fn fingerprint(dir: &Path) -> Option<(String, Vec<Recorded>)> {
    if !plain(dir) {
        return None;
    }
    let mut hash = DefaultHasher::new();
    let mut paths = Vec::new();
    let mut pending = vec![dir.to_owned()];
    let mut budget = 20_000usize;
    while let Some(path) = pending.pop() {
        let entry = Recorded::read(&path)?;
        entry.hash(&mut hash);
        let folder = entry.directory;
        paths.push(entry);
        if folder {
            let mut entries = Vec::new();
            for item in path.read_dir().ok()? {
                budget = budget.checked_sub(1)?;
                entries.push(item.ok()?.path());
            }
            entries.sort();
            pending.extend(entries);
        }
    }
    Some((format!("Shoko copies 1\n{:016x}", hash.finish()), paths))
}

/// Call once, before another program receives the completed copies.
pub fn finished(dir: &Path, created: &std::collections::HashSet<PathBuf>) {
    if let Some(note) = receipt(dir)
        && let Some((value, paths)) = fingerprint(dir)
        && paths.len() == created.len() + 1
        && paths.iter().skip(1).all(|p| p.path.strip_prefix(dir).is_ok_and(|name| created.contains(name)))
        && let Ok(mut file) = File::create_new(note)
    {
        let _ = file.write_all(value.as_bytes());
    }
}

/// The text of a receipt, if it can be one.
fn text(note: &Path) -> Option<String> {
    let m = note.symlink_metadata().ok()?;
    if !m.is_file() || crate::is_link(&m) || m.len() > 128 {
        return None;
    }
    fs::read_to_string(note).ok()
}

fn verified(dir: &Path) -> Option<(Recorded, Vec<Recorded>)> {
    let note = receipt(dir)?;
    let written = text(&note)?;
    let (value, paths) = fingerprint(dir)?;
    let record = Recorded::read(&note)?;
    (value == written).then_some((record, paths))
}

/// Explorer moves a drop's files out of the job folder, and a cancelled drop never gets any. `remove_dir` only ever
/// takes an empty folder, so nobody's file can go with it.
fn emptied(dir: &Path) {
    let Some(note) = receipt(dir) else { return };
    if fs::remove_dir(dir).is_ok() && text(&note).is_some_and(|t| t.starts_with("Shoko copies 1\n")) {
        let _ = fs::remove_file(note);
    }
}

/// Skip all unrecorded jobs, except empty ones. A broken or busy folder may need manual attention.
pub fn sweep(root: &Path, expired_only: bool) {
    if !plain(root) {
        return;
    }
    for item in fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = item.path();
        if !item.file_type().is_ok_and(|t| t.is_dir()) || receipt(&dir).is_none() {
            continue;
        }
        if expired_only {
            let days = if item.file_name().to_string_lossy().contains('-') { 1 } else { 7 };
            let limit = Duration::from_secs(days * 86400);
            if !item.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > limit)) {
                continue;
            }
        }
        discard(&dir);
    }
}

pub fn discard(dir: &Path) {
    if !plain(dir) {
        return;
    }
    let Some((note, paths)) = verified(dir) else { return emptied(dir) };
    for item in paths.into_iter().rev() {
        if !item.path.parent().is_some_and(plain) || !item.unchanged() {
            return;
        }
        let done = if item.directory { fs::remove_dir(&item.path) } else { fs::remove_file(&item.path) };
        if done.is_err() {
            return;
        }
    }
    if note.path.parent().is_some_and(plain) && note.unchanged() {
        let _ = fs::remove_file(note.path);
    }
}

#[test]
fn changed_copies_are_never_approved() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-inventory-{id}"));
    let dir = root.join("take-123456789abc");
    fs::create_dir(&root).unwrap();
    fs::create_dir(&dir).unwrap();
    File::create_new(dir.join("first")).unwrap();
    assert!(verified(&dir).is_none());
    finished(&dir, &["unexpected".into()].into());
    assert!(verified(&dir).is_none());
    finished(&dir, &["first".into()].into());
    assert!(verified(&dir).is_some());
    File::create_new(dir.join("later")).unwrap();
    assert!(verified(&dir).is_none());
    assert!(receipt(&root.join("family")).is_none());
    assert!(receipt(&root.join("take-weekend")).is_none());
}

#[test]
fn emptied_jobs_go_and_nothing_else_does() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("shoko-emptied-{id}"));
    fs::create_dir(&root).unwrap();
    let job = |name: &str| {
        let dir = root.join(name);
        fs::create_dir(&dir).unwrap();
        dir
    };
    // Dropped: recorded, then Explorer moved the file away.
    let dropped = job("take-123456789abc");
    File::create_new(dropped.join("first")).unwrap();
    finished(&dropped, &["first".into()].into());
    fs::remove_file(dropped.join("first")).unwrap();
    // Cancelled: no receipt.
    let cancelled = job("take-123456789abd");
    // Someone added a file after the drop.
    let added = job("take-123456789abe");
    File::create_new(added.join("first")).unwrap();
    finished(&added, &["first".into()].into());
    fs::remove_file(added.join("first")).unwrap();
    fs::write(added.join("theirs"), "theirs").unwrap();
    // An empty folder of another name, and a note that isn't ours beside an empty job.
    let other = job("take-weekend");
    let noted = job("take-123456789abf");
    fs::write(receipt(&noted).unwrap(), "theirs").unwrap();

    sweep(&root, true);
    assert!(dropped.exists() && cancelled.exists(), "a job from today may still be in use");
    sweep(&root, false);
    assert!(!dropped.exists() && !receipt(&dropped).unwrap().exists());
    assert!(!cancelled.exists() && !noted.exists());
    assert_eq!(fs::read_to_string(added.join("theirs")).unwrap(), "theirs");
    assert!(other.exists() && receipt(&noted).unwrap().exists());
    fs::remove_dir_all(&root).unwrap();
}
