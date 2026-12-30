// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use crate::parts;
use crate::{Error, Result};
use shoko_words::fill;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Zstd,
    Xz,
    Bzip2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    Rar,
    Iso,
    Cab,
    Lzh,
    /// Shoko's own.
    Shoko,
    Tar(Compression),
    /// One compressed file with no archive around it.
    Single(Compression),
}

impl std::fmt::Display for Format {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        use Compression::*;
        f.write_str(match self {
            Format::Zip => "ZIP",
            Format::SevenZ => "7Z",
            Format::Rar => "RAR",
            Format::Iso => "ISO",
            Format::Cab => "CAB",
            Format::Lzh => "LZH",
            Format::Shoko => "SHOKO",
            Format::Tar(None) => "TAR",
            Format::Tar(Gzip) => "TAR.GZ",
            Format::Tar(Zstd) => "TAR.ZST",
            Format::Tar(Xz) => "TAR.XZ",
            Format::Tar(Bzip2) => "TAR.BZ2",
            Format::Single(None) => "File",
            Format::Single(Gzip) => "GZ",
            Format::Single(Zstd) => "ZST",
            Format::Single(Xz) => "XZ",
            Format::Single(Bzip2) => "BZ2",
        })
    }
}

const EXTENSIONS: &[(&str, Format)] = &[
    (".zip", Format::Zip),
    (".cbz", Format::Zip),
    (".7z", Format::SevenZ),
    (".cb7", Format::SevenZ),
    (".rar", Format::Rar),
    (".cbr", Format::Rar),
    (".iso", Format::Iso),
    (".cab", Format::Cab),
    (".lzh", Format::Lzh),
    (".lha", Format::Lzh),
    (".shoko", Format::Shoko),
    (".tar.zst", Format::Tar(Compression::Zstd)),
    (".tzst", Format::Tar(Compression::Zstd)),
    (".tar.gz", Format::Tar(Compression::Gzip)),
    (".tgz", Format::Tar(Compression::Gzip)),
    (".tar.xz", Format::Tar(Compression::Xz)),
    (".txz", Format::Tar(Compression::Xz)),
    (".tar.bz2", Format::Tar(Compression::Bzip2)),
    (".tbz2", Format::Tar(Compression::Bzip2)),
    (".tbz", Format::Tar(Compression::Bzip2)),
    (".tar", Format::Tar(Compression::None)),
    (".zst", Format::Single(Compression::Zstd)),
    (".gz", Format::Single(Compression::Gzip)),
    (".xz", Format::Single(Compression::Xz)),
    (".bz2", Format::Single(Compression::Bzip2)),
];

/// `movie.part03.rar`: what comes before the number, the number, and how many digits it has.
fn rar_part(stem: &str) -> Option<(&str, u32, usize)> {
    let dot = stem.len().checked_sub(6).and_then(|_| stem.rfind('.'))?;
    let digits = stem.get(dot + 1..dot + 5).filter(|p| p.eq_ignore_ascii_case("part")).and(stem.get(dot + 5..))?;
    let good = (1..=5).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit());
    good.then(|| Some((&stem[..dot], digits.parse().ok()?, digits.len())))?
}

impl Format {
    /// The stem is the name without its extension and part number.
    fn from_name(path: &Path) -> Option<(Format, String)> {
        let name = path.file_name()?.to_str()?;
        let (name, split) = match parts::numbered(name) {
            Some((name, _, _)) => (name, true),
            None => (name, false),
        };
        let (format, stem) = EXTENSIONS.iter().find_map(|(ext, format)| {
            let cut = name.len().checked_sub(ext.len())?;
            let (stem, tail) = (name.get(..cut)?, name.get(cut..)?);
            (tail.eq_ignore_ascii_case(ext) && !stem.is_empty()).then_some((*format, stem))
        })?;
        match format {
            // RAR has its own way to make parts.
            Format::Rar if split => None,
            Format::Rar => Some((format, rar_part(stem).map_or(stem, |p| p.0).to_owned())),
            _ => Some((format, stem.to_owned())),
        }
    }

    /// Whether the name looks like something we can open. Does not touch the file.
    pub fn is_known(path: &Path) -> bool {
        Format::from_name(&Format::first_part(path)).is_some()
    }

    /// Any part of an archive in several parts stands for its first one. Other paths stay the same.
    /// Goes by the name only.
    pub fn first_part(path: &Path) -> PathBuf {
        let first = || -> Option<PathBuf> {
            let name = path.file_name()?.to_str()?;
            if let Some((stem, n, width)) = parts::numbered(name) {
                // After .999 comes .1000, still in the set that starts with .001.
                let width = if n > 999 { 3 } else { width };
                return (n > 1).then(|| path.with_file_name(format!("{stem}.{:0width$}", 1)));
            }
            let (stem, ext) = name.rsplit_once('.').filter(|(s, _)| !s.is_empty())?;
            if ext.eq_ignore_ascii_case("rar") {
                let (start, n, width) = rar_part(stem)?;
                let part = &stem[start.len()..start.len() + 5];
                return (n > 1).then(|| path.with_file_name(format!("{start}{part}{:0width$}.{ext}", 1)));
            }
            // The old style: name.rar, name.r00, name.r01.
            let [letter, a, b] = ext.as_bytes() else { return None };
            let old = matches!(letter, b'r' | b'R') && a.is_ascii_digit() && b.is_ascii_digit();
            let rar = if *letter == b'R' { "RAR" } else { "rar" };
            old.then(|| path.with_file_name(format!("{stem}.{rar}")))
        };
        first().unwrap_or_else(|| path.to_owned())
    }

    /// One file cut into numbered pieces. RAR has its own kind of parts.
    pub(crate) fn is_cut(path: &Path) -> bool {
        path.file_name().and_then(|n| n.to_str()).and_then(parts::numbered).is_some()
    }

    pub fn is_7z(path: &Path) -> bool {
        Format::from_name(path).is_some_and(|(f, _)| f == Format::SevenZ) && !Format::is_cut(path)
    }

    /// Every file that belongs to an archive in several parts, the first one included.
    pub fn all_parts(first: &Path) -> Vec<PathBuf> {
        let pieces = parts::pieces(first).unwrap_or_else(|_| vec![first.to_owned()]);
        if pieces.len() > 1 || !matches!(Format::from_name(first), Some((Format::Rar, _))) {
            return pieces;
        }
        // Case never matters in Windows names.
        let key = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
        let dir = first.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        let entries = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name());
        let others = entries.map(|n| first.with_file_name(n)).filter(|p| {
            let start = Format::first_part(p);
            start != *p && key(&start) == key(first) && p.is_file()
        });
        let mut all: Vec<PathBuf> = std::iter::once(first.to_owned()).chain(others).collect();
        all[1..].sort();
        all
    }

    /// The extension picks the reader and the signature must agree. Contents alone never
    /// choose a reader, so a file cannot smuggle itself into an unexpected parser.
    pub fn detect(path: &Path) -> Result<Format> {
        let (format, _) = Format::from_name(path).ok_or_else(|| {
            Error::Unsupported(fill("{file} is not a known archive type", &[("file", &path.display())]))
        })?;
        let mut file = File::open(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Error::missing(path),
            _ => Error::io(path, e),
        })?;
        let mut head = Vec::new();
        let mut read = |from: u64, len: u64| {
            head.clear();
            file.seek(SeekFrom::Start(from)).and_then(|_| (&file).take(len).read_to_end(&mut head))
        };
        read(0, 512).map_err(|e| Error::io(path, e))?;
        if format == Format::Iso {
            // The volume descriptors, after 32 KB that belong to nobody.
            read(0x8000, 6).map_err(|e| Error::io(path, e))?;
        }
        let ok = match format {
            Format::Zip => head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06"),
            Format::SevenZ => head.starts_with(b"7z\xBC\xAF\x27\x1C"),
            Format::Rar => head.starts_with(b"Rar!\x1A\x07") || head.starts_with(b"RE\x7E\x5E"),
            Format::Iso => matches!(head.get(1..6), Some(b"CD001" | b"BEA01")),
            Format::Cab => head.starts_with(b"MSCF\0\0\0\0"),
            Format::Lzh => matches!(head.get(2..7), Some([b'-', b'l' | b'p', _, _, b'-'])),
            // One whose start is damaged can still be repaired.
            Format::Shoko => head.starts_with(crate::own::MAGIC) || crate::own::repair::has_data(path),
            Format::Tar(Compression::None) => head.len() == 512,
            Format::Tar(c) | Format::Single(c) => match c {
                Compression::Gzip => head.starts_with(&[0x1F, 0x8B]),
                Compression::Xz => head.starts_with(b"\xFD7zXZ\0"),
                Compression::Bzip2 => head.starts_with(b"BZh"),
                _ => {
                    head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
                        || (head.len() > 4 && head[0] & 0xF0 == 0x50 && head[1..4] == [0x2A, 0x4D, 0x18])
                }
            },
        };
        if ok {
            Ok(format)
        } else {
            Err(Error::Unsupported(fill(
                "the contents of {file} do not match its extension",
                &[("file", &path.display())],
            )))
        }
    }

    /// `photos.tar.zst` -> `photos`
    pub fn stem(path: &Path) -> String {
        Format::from_name(path).map_or_else(|| "archive".into(), |(_, stem)| stem)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_lead_to_the_first() {
        let first = |name: &str| Format::first_part(Path::new(name)).to_str().unwrap().to_owned();
        for (part, start) in [
            ("a.7z.002", "a.7z.001"),
            ("a.7z.1000", "a.7z.001"),
            ("a.7z.0002", "a.7z.0001"),
            ("a.part3.rar", "a.part1.rar"),
            ("a.PART03.RAR", "a.PART01.RAR"),
            ("a.b.part010.rar", "a.b.part001.rar"),
            ("a.r00", "a.rar"),
            ("A.R17", "A.RAR"),
            ("a.rar", "a.rar"),
            ("a.part1.rar", "a.part1.rar"),
            ("party1.rar", "party1.rar"),
            ("é.part.rar", "é.part.rar"),
            ("a.zip", "a.zip"),
            ("日本語.r1", "日本語.r1"),
        ] {
            assert_eq!(first(part), start);
        }
        for (name, stem) in [("a.part1.rar", "a"), ("a.rar", "a"), ("a.tar.gz.001", "a"), ("x.part.rar", "x.part")] {
            assert_eq!(Format::stem(Path::new(name)), stem);
        }
        assert!(Format::is_known(Path::new("a.r05")) && Format::is_known(Path::new("a.zip.004")));
        assert!(!Format::is_known(Path::new("a.001")) && !Format::is_known(Path::new("a.rar.001")));
    }
}
