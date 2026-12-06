use crate::{Error, Result};
use std::{fs::File, io::Read, path::Path};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compression {
    None,
    Gzip,
    Zstd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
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
            Format::Tar(None) => "TAR",
            Format::Tar(Gzip) => "TAR.GZ",
            Format::Tar(Zstd) => "TAR.ZST",
            Format::Single(None) => "File",
            Format::Single(Gzip) => "GZ",
            Format::Single(Zstd) => "ZST",
        })
    }
}

const EXTENSIONS: &[(&str, Format)] = &[
    (".zip", Format::Zip),
    (".cbz", Format::Zip),
    (".7z", Format::SevenZ),
    (".tar.zst", Format::Tar(Compression::Zstd)),
    (".tzst", Format::Tar(Compression::Zstd)),
    (".tar.gz", Format::Tar(Compression::Gzip)),
    (".tgz", Format::Tar(Compression::Gzip)),
    (".tar", Format::Tar(Compression::None)),
    (".zst", Format::Single(Compression::Zstd)),
    (".gz", Format::Single(Compression::Gzip)),
];

impl Format {
    fn from_name(path: &Path) -> Option<(Format, String)> {
        let name = path.file_name()?.to_str()?;
        EXTENSIONS.iter().find_map(|(ext, format)| {
            let cut = name.len().checked_sub(ext.len())?;
            let (stem, tail) = (name.get(..cut)?, name.get(cut..)?);
            (tail.eq_ignore_ascii_case(ext) && !stem.is_empty()).then(|| (*format, stem.to_owned()))
        })
    }

    /// Whether the name looks like something we can open. Does not touch the file.
    pub fn is_known(path: &Path) -> bool {
        Format::from_name(path).is_some()
    }

    /// The extension picks the reader and the signature must agree. Contents alone never
    /// choose a reader, so a file cannot smuggle itself into an unexpected parser.
    pub fn detect(path: &Path) -> Result<Format> {
        let (format, _) = Format::from_name(path)
            .ok_or_else(|| Error::Unsupported(format!("{} is not a known archive type", path.display())))?;
        let mut head = Vec::new();
        File::open(path).and_then(|f| f.take(512).read_to_end(&mut head)).map_err(|e| Error::io(path, e))?;
        let ok = match format {
            Format::Zip => head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06"),
            Format::SevenZ => head.starts_with(b"7z\xBC\xAF\x27\x1C"),
            Format::Tar(Compression::None) => head.len() == 512,
            Format::Tar(c) | Format::Single(c) => match c {
                Compression::Gzip => head.starts_with(&[0x1F, 0x8B]),
                _ => {
                    head.starts_with(&[0x28, 0xB5, 0x2F, 0xFD])
                        || (head.len() > 4 && head[0] & 0xF0 == 0x50 && head[1..4] == [0x2A, 0x4D, 0x18])
                }
            },
        };
        if ok {
            Ok(format)
        } else {
            Err(Error::Unsupported(format!("the contents of {} do not match its extension", path.display())))
        }
    }

    /// `photos.tar.zst` -> `photos`
    pub fn stem(path: &Path) -> String {
        Format::from_name(path).map_or_else(|| "archive".into(), |(_, stem)| stem)
    }
}
