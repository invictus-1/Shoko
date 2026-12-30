// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use shoko_words::{count, fill, key, tr};
use std::{fmt, io, path::Path};

/// Said wherever damage is found and there is repair data.
pub(crate) const CAN_REPAIR: &str = key("The archive has repair data, so Shoko can probably repair it.");

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Cancelled,
    /// The file is not a format we open, or its contents do not match its extension.
    Unsupported(String),
    /// Damaged, truncated or deliberately malformed archive.
    Corrupt(String),
    /// The same, but it has repair data, so `repair` may put it right.
    Repairable(String),
    Password {
        /// False when none was given.
        wrong: bool,
    },
    /// This piece of a split archive is not there.
    Missing(String),
    /// More than any real archive holds.
    Limit(String),
    /// It unpacks to far more than its own size. Usually harmless, but zip bombs work that way too.
    /// `Limits::any_ratio` allows it.
    Bomb(u64),
    Io {
        context: String,
        source: io::Error,
    },
}

impl Error {
    pub(crate) fn corrupt(e: impl fmt::Display) -> Self {
        Error::Corrupt(e.to_string())
    }
    pub(crate) fn io(path: &Path, source: io::Error) -> Self {
        Error::Io { context: path.display().to_string(), source }
    }
    /// A piece of a split archive is not there.
    pub(crate) fn missing(piece: &Path) -> Self {
        let name = piece.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Error::Missing(name)
    }
    /// Errors that must stop the whole job rather than only the current entry.
    pub(crate) fn is_fatal(&self) -> bool {
        match self {
            Error::Cancelled | Error::Limit(_) | Error::Bomb(_) | Error::Missing(_) => true,
            Error::Io { source, .. } => source.kind() == io::ErrorKind::StorageFull,
            _ => false,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Cancelled => f.write_str(tr("cancelled")),
            Error::Unsupported(m) => f.write_str(&fill("not supported: {what}", &[("what", m)])),
            Error::Corrupt(m) => f.write_str(&fill("damaged archive: {what}", &[("what", m)])),
            Error::Repairable(m) => {
                write!(f, "{}", fill("damaged archive: {what}", &[("what", m)]))?;
                write!(f, ". {}", tr(CAN_REPAIR))
            }
            Error::Password { wrong: false } => f.write_str(tr("needs a password")),
            Error::Password { wrong: true } => f.write_str(tr("wrong password, or the archive is damaged")),
            Error::Missing(m) => f.write_str(&fill("{name} is missing", &[("name", m)])),
            Error::Limit(m) => f.write_str(&fill("stopped by safety limit: {what}", &[("what", m)])),
            Error::Bomb(n) => {
                f.write_str(&count("this unpacks to over {n} times its size, which could be a zip bomb", *n, &[]))
            }
            Error::Io { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for Error {}
