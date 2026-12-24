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

/// A link: a junction, a symbolic link or a mount point. Windows marks these as reparse points whose tag has the
/// "name surrogate" bit (0x20000000). Other reparse points are ordinary files and folders that stay where they are,
/// such as OneDrive's files on demand (Desktop and Documents) or deduplicated files, so they are never refused.
#[cfg(test)]
fn link_tag(attributes: u32, tag: u32) -> bool {
    const REPARSE: u32 = 0x400;
    const NAME_SURROGATE: u32 = 0x2000_0000;
    attributes & REPARSE != 0 && tag & NAME_SURROGATE != 0
}

/// Whether `meta`, read without following links (`symlink_metadata`, or an open file), is a link as `link_tag`
/// defines it. Rust's standard library reads the reparse tag (`FileAttributeTagInfo`) for this and applies the same
/// rule; `std_reads_the_tag` checks that on real folders.
pub fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

impl HeldDirectory {
    /// Lets go of the folder before the end of the scope. (On other systems there is nothing to let go of.)
    pub(crate) fn release(self) {}
}

#[cfg(windows)]
pub(crate) fn hold(dir: &Path) -> io::Result<HeldDirectory> {
    use std::os::windows::fs::OpenOptionsExt;
    const ATTRIBUTES: u32 = 0x80;
    // Windows only keeps others from moving a folder that is open for reading, not for a look at its attributes.
    const LIST: u32 = 0x1;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let open = |access| {
        std::fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(3) // read and write, without sharing delete or rename
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(dir)
    };
    // Some folders on the way don't show their contents to everybody. Then the check has to do.
    let file = open(ATTRIBUTES | LIST).or_else(|_| open(ATTRIBUTES))?;
    let meta = file.metadata()?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(io::Error::other(shoko_words::tr("expected an ordinary folder, without a link")));
    }
    Ok(HeldDirectory { _handle: file })
}

/// The same for a file: nobody can delete or replace it meanwhile. Never follows a link.
pub(crate) fn hold_file(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(
        std::os::windows::fs::OpenOptionsExt::share_mode(&mut options, 3),
        0x0020_0000,
    );
    options.read(true).open(path)
}

#[cfg(not(windows))]
pub(crate) fn hold(dir: &Path) -> io::Result<HeldDirectory> {
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(io::Error::other(shoko_words::tr("expected an ordinary folder, without a link")));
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
fn only_name_surrogates_are_links() {
    // Made-up folders: plain, then OneDrive files on demand, deduplication and an unknown non-surrogate tag.
    for (attributes, tag) in
        [(0x10, 0), (0x410, 0x9000_601A), (0x410, 0x9000_001A), (0x420, 0x8000_0013), (0x410, 0x1234)]
    {
        assert!(!link_tag(attributes, tag), "{attributes:#x} {tag:#x}");
    }
    // Junction (mount point), symbolic link, and a made-up surrogate.
    for tag in [0xA000_0003, 0xA000_000C, 0x2000_0042] {
        assert!(link_tag(0x410, tag) && link_tag(0x400, tag), "{tag:#x}");
    }
    // Without the reparse attribute the tag means nothing.
    assert!(!link_tag(0x10, 0xA000_0003));
}

/// Real folders on this PC: a junction is a link, a plain folder isn't, and a reparse point with a tag that isn't a
/// name surrogate (Windows' app aliases, when there are any) isn't either.
#[cfg(windows)]
#[test]
fn std_reads_the_tag() {
    use std::os::windows::fs::MetadataExt;
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-tag-{id}"));
    let (inside, junction) = (dir.join("inside"), dir.join("junction"));
    std::fs::create_dir_all(&inside).unwrap();
    let made = std::process::Command::new("cmd").arg("/c").arg("mklink").arg("/J").arg(&junction).arg(&inside).output();
    assert!(made.unwrap().status.success());
    let meta = junction.symlink_metadata().unwrap();
    assert!(meta.file_attributes() & 0x400 != 0 && is_link(&meta));
    assert!(!is_link(&inside.symlink_metadata().unwrap()));
    assert!(hold_folders(&inside, false).is_ok());
    assert!(hold_folders(&junction, false).is_err());
    assert!(hold_folders(&junction.join("new"), true).is_err());
    assert!(!inside.join("new").exists());
    if let Some(aliases) = std::env::var_os("LOCALAPPDATA").map(|l| Path::new(&l).join("Microsoft\\WindowsApps")) {
        let alias = aliases.read_dir().into_iter().flatten().flatten().map(|e| e.path()).find(|p| {
            p.extension().is_some_and(|e| e == "exe")
                && p.symlink_metadata().is_ok_and(|m| m.file_attributes() & 0x400 != 0)
        });
        if let Some(alias) = alias {
            assert!(!is_link(&alias.symlink_metadata().unwrap()), "{}", alias.display());
        }
    }
    std::fs::remove_dir(&junction).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(windows)]
#[test]
fn a_held_folder_stays_in_place() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-stays-{id}"));
    std::fs::create_dir_all(dir.join("in")).unwrap();
    let held = hold(&dir.join("in")).unwrap();
    assert!(std::fs::rename(dir.join("in"), dir.join("away")).is_err());
    assert!(std::fs::remove_dir(dir.join("in")).is_err());
    std::fs::write(dir.join("in/a.txt"), "a").unwrap();
    std::fs::rename(dir.join("in/a.txt"), dir.join("in/b.txt")).unwrap();
    held.release();
    std::fs::rename(dir.join("in"), dir.join("away")).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn redirected_folders_are_never_destinations() {
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-held-{id}"));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::File::create_new(&file).unwrap();
    assert!(hold_folders(&dir, false).is_ok());
    assert!(hold_folders(&file.join("below"), true).is_err());
    assert!(!file.join("below").exists());
}

/// How often a file that somebody else is looking at gets another try: for about three seconds.
pub(crate) const PATIENCE: u32 = 60;

/// Gives a finished file its place. An antivirus, a backup or Explorer may be looking at it, or at the one it
/// replaces, for a moment, so this tries again and counts `tries` down. Only `replace` ever replaces anything.
pub(crate) fn rename(from: &Path, to: &Path, replace: bool, tries: &mut u32) -> io::Result<()> {
    loop {
        // Looked at each time, because something can appear while this waits.
        if !replace && to.symlink_metadata().is_ok() {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        match std::fs::rename(from, to) {
            Err(_) if *tries > 0 => *tries -= 1,
            done => return done,
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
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
