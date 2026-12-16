// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Everything OS-specific stays in this module so a Linux build remains possible.

use std::{io, path::Path};

/// Keep each Windows directory in place while writing below it. Open the
/// directory itself, never a link target. Other systems check at each use.
pub struct HeldDirectory {
    #[cfg(windows)]
    _handle: std::fs::File,
}

#[cfg(any(windows, test))]
fn ordinary_directory(attributes: u32) -> bool {
    const DIRECTORY: u32 = 0x10;
    const REPARSE: u32 = 0x400;
    attributes & (DIRECTORY | REPARSE) == DIRECTORY
}

#[cfg(windows)]
pub(crate) fn hold(dir: &Path) -> io::Result<HeldDirectory> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const ATTRIBUTES: u32 = 0x80;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let file = std::fs::OpenOptions::new()
        .access_mode(ATTRIBUTES)
        .share_mode(3) // read and write, without sharing delete or rename
        .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
        .open(dir)?;
    if !ordinary_directory(file.metadata()?.file_attributes()) {
        return Err(io::Error::other("expected an ordinary folder, without a link"));
    }
    Ok(HeldDirectory { _handle: file })
}

#[cfg(not(windows))]
pub(crate) fn hold(dir: &Path) -> io::Result<HeldDirectory> {
    if !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("expected an ordinary folder, without a link"));
    }
    Ok(HeldDirectory {})
}

/// Check the chosen path from the outside in, before resolving it or creating
/// missing directories. Keep the result alive until the last write.
pub fn hold_folders(path: &Path, create: bool) -> io::Result<Vec<HeldDirectory>> {
    let absolute = std::path::absolute(path)?;
    let mut held = Vec::new();
    for dir in absolute.ancestors().collect::<Vec<_>>().into_iter().rev() {
        match hold(dir) {
            Ok(h) => held.push(h),
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                match std::fs::create_dir(dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e),
                }
                held.push(hold(dir)?);
            }
            Err(e) => return Err(e),
        }
    }
    Ok(held)
}

#[test]
fn redirected_folders_are_never_destinations() {
    assert!(ordinary_directory(0x10));
    for flags in [0, 0x80, 0x400, 0x410, 0x411, 0x1410] {
        assert!(!ordinary_directory(flags));
    }
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-held-{id}"));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::File::create_new(&file).unwrap();
    assert!(hold_folders(&dir, false).is_ok());
    assert!(hold_folders(&file.join("below"), true).is_err());
    assert!(!file.join("below").exists());
}

/// Contents of the archive's "downloaded from the internet" marker, if it has one that matters.
#[cfg(windows)]
pub(crate) fn read_web_mark(archive: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut mark = Vec::new();
    std::fs::File::open(stream(archive)).ok()?.take(64 * 1024).read_to_end(&mut mark).ok()?;
    let text = String::from_utf8_lossy(&mark);
    let zone = text.lines().find_map(|l| l.trim().strip_prefix("ZoneId="))?.trim().parse::<u32>();
    // 3 = internet, 4 = restricted. Treat anything unreadable as untrusted too.
    if zone.is_ok_and(|z| z < 3) { None } else { Some(mark) }
}

#[cfg(windows)]
pub(crate) fn write_web_mark(file: &Path, mark: &[u8]) -> io::Result<()> {
    std::fs::write(stream(file), mark)
}

#[cfg(windows)]
fn stream(path: &Path) -> std::path::PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(":Zone.Identifier");
    s.into()
}

#[cfg(not(windows))]
pub(crate) fn read_web_mark(_: &Path) -> Option<Vec<u8>> {
    None
}

#[cfg(not(windows))]
pub(crate) fn write_web_mark(_: &Path, _: &[u8]) -> io::Result<()> {
    Ok(())
}

pub(crate) fn read_at(file: &std::fs::File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buf, offset);
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buf, offset);
}

pub(crate) fn read_exact_at(file: &std::fs::File, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buf.is_empty() {
        match read_at(file, buf, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
