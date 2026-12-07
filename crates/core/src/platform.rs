// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Everything OS-specific stays in this module so a Linux build remains possible.

use std::{io, path::Path};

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
