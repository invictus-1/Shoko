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
    dir.is_absolute()
        && dir.ancestors().all(|d| d.symlink_metadata().is_ok_and(|m| m.is_dir() && m.file_attributes() & 0x400 == 0))
}

// No file names or archive contents in the receipt. A missing, changed, linked or unreadable
// item, even deep in a folder, invalidates the whole job. Cap the work on very large trees.
fn fingerprint(dir: &Path) -> Option<(String, Vec<PathBuf>)> {
    if !plain(dir) {
        return None;
    }
    let mut hash = DefaultHasher::new();
    let mut paths = Vec::new();
    let mut pending = vec![dir.to_owned()];
    let mut budget = 20_000usize;
    while let Some(path) = pending.pop() {
        let m = path.symlink_metadata().ok()?;
        if m.file_attributes() & 0x400 != 0 || !(m.is_dir() || m.is_file()) {
            return None;
        }
        paths.push(path.clone());
        path.hash(&mut hash);
        (m.creation_time(), m.last_write_time(), m.file_size(), m.is_dir()).hash(&mut hash);
        if m.is_dir() {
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
pub fn finished(dir: &Path) {
    if let Some(note) = receipt(dir)
        && let Some((value, _)) = fingerprint(dir)
        && let Ok(mut file) = File::create_new(note)
    {
        let _ = file.write_all(value.as_bytes());
    }
}

fn verified(dir: &Path) -> Option<(PathBuf, Vec<PathBuf>)> {
    let note = receipt(dir)?;
    let m = note.symlink_metadata().ok()?;
    if !m.is_file() || m.file_attributes() & 0x400 != 0 || m.len() > 128 {
        return None;
    }
    let (value, paths) = fingerprint(dir)?;
    (value == fs::read_to_string(&note).ok()?).then_some((note, paths))
}

/// Skip all unrecorded jobs. A broken or busy folder may need manual attention.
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
        let Some((note, paths)) = verified(&dir) else { continue };
        // Only use the list we verified. New arrivals keep their folder.
        for path in paths.into_iter().rev() {
            let Ok(meta) = path.symlink_metadata() else { break };
            if meta.file_attributes() & 0x400 != 0 || !path.parent().is_some_and(plain) {
                break;
            }
            let done = if meta.is_dir() { fs::remove_dir(&path) } else { fs::remove_file(&path) };
            if done.is_err() {
                break;
            }
        }
        if matches!(dir.try_exists(), Ok(false)) {
            let _ = fs::remove_file(note);
        }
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
    finished(&dir);
    assert!(verified(&dir).is_some());
    File::create_new(dir.join("later")).unwrap();
    assert!(verified(&dir).is_none());
    assert!(receipt(&root.join("family")).is_none());
    assert!(receipt(&root.join("take-weekend")).is_none());
}
