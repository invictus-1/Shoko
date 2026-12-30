// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Archives cut into pieces. `photos.7z.001`, `photos.7z.002` and so on read as if they were one file.

use crate::platform::read_at;
use crate::{Error, Result};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// More pieces than anyone has. Every piece stays open while its archive is read.
pub(crate) const MOST: u32 = 5000;

/// An archive file, whole or in pieces.
pub(crate) struct Parts {
    /// Each with where it ends.
    files: Vec<(File, u64)>,
    at: u64,
}

/// The name in front of a number like `.001`, the number, and how many digits it has.
pub(crate) fn numbered(name: &str) -> Option<(&str, u32, usize)> {
    let (stem, digits) = name.rsplit_once('.')?;
    let good = (3..=4).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    good.then(|| Some((stem, digits.parse().ok()?, digits.len())))?
}

/// Whether the folder already has a piece of a split archive with this name.
pub(crate) fn taken(dir: &Path, name: &str) -> bool {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name());
    let name = name.to_lowercase();
    files.into_iter().any(|f| f.to_str().and_then(numbered).is_some_and(|(stem, ..)| stem.to_lowercase() == name))
}

/// All the pieces of a split archive, from its first. A path that is not a first piece stays alone.
pub(crate) fn pieces(path: &Path) -> Result<Vec<PathBuf>> {
    let name = path.file_name().and_then(|n| n.to_str()).and_then(numbered);
    let Some((stem, 1, width)) = name else { return Ok(vec![path.to_owned()]) };
    let piece = |n: u32| path.with_file_name(format!("{stem}.{n:0width$}"));
    let mut all = vec![path.to_owned()];
    all.extend((2..=MOST).map(piece).take_while(|p| p.is_file()));
    let next = all.len() as u32 + 1;
    if (next + 1..next + 4).any(|n| piece(n).is_file()) {
        return Err(Error::missing(&piece(next)));
    }
    Ok(all)
}

impl Parts {
    pub fn open(path: &Path) -> Result<Parts> {
        let mut files: Vec<(File, u64)> = Vec::new();
        for piece in pieces(path)? {
            let opened = File::open(&piece).and_then(|f| f.metadata().map(|m| (f, m.len())));
            let (file, len) = opened.map_err(|e| Error::io(&piece, e))?;
            files.push((file, files.last().map_or(0, |f| f.1).saturating_add(len)));
        }
        Ok(Parts { files, at: 0 })
    }

    /// The same, but a piece that a broken copy cut short still takes its whole place, so that everything behind it is
    /// found. Reading fails where there is nothing.
    pub fn padded(path: &Path) -> Result<Parts> {
        let mut parts = Parts::open(path)?;
        let last = parts.files.len() - 1;
        let sizes: Vec<u64> =
            (0..=last).map(|i| parts.files[i].1 - if i == 0 { 0 } else { parts.files[i - 1].1 }).collect();
        let whole = sizes.iter().copied().max().unwrap_or(0);
        let mut end = 0u64;
        for (i, (file, size)) in parts.files.iter_mut().zip(sizes).enumerate() {
            end = end.saturating_add(if i < last { whole } else { size });
            file.1 = end;
        }
        Ok(parts)
    }

    /// How big each piece is, if there are several.
    pub fn part(&self) -> Option<u64> {
        (self.files.len() > 1).then(|| self.files[0].1)
    }

    pub fn len(&self) -> u64 {
        self.files.last().map_or(0, |f| f.1)
    }

    /// May return less than asked for, like any read.
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        let i = self.files.partition_point(|f| f.1 <= offset);
        let Some((file, end)) = self.files.get(i) else { return Ok(0) };
        let start = if i == 0 { 0 } else { self.files[i - 1].1 };
        let room = (end - offset).min(buf.len() as u64) as usize;
        read_at(file, &mut buf[..room], offset - start)
    }

    pub fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            match self.read_at(buf, offset) {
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
}

impl Read for Parts {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.read_at(buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Parts {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(n) => Some(n),
            SeekFrom::Current(n) => self.at.checked_add_signed(n),
            SeekFrom::End(n) => self.len().checked_add_signed(n),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

impl rawzip::ReaderAt for Parts {
    fn read_at(&self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        Parts::read_at(self, buf, offset)
    }
}
