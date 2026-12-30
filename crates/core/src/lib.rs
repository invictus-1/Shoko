// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Archive engine: formats, parallel pipeline and extraction safety. No UI code lives here.
#![forbid(unsafe_code)]

mod cab;
mod checksum;
mod control;
mod create;
mod edit;
mod error;
mod extract;
mod format;
mod guard;
mod index;
mod iso;
mod lzh;
pub mod names;
mod output;
mod own;
mod parts;
mod pipeline;
mod platform;
mod rar;
pub mod sanitize;
mod secret;
mod sevenz;
mod stream;
mod tarball;
mod tidy;
mod udf;
mod zip;

pub use checksum::{Checksums, checksums};
pub use control::{Clash, Control, Limits};
pub use create::{CreateOptions, CreateReport, create_7z, create_fast, create_shoko, create_zip};
pub use edit::{Change, convert, edit};
pub use error::{Error, Result};
pub use extract::{Destination, EntryInfo, ExtractOptions, Listing, extract, list, peek, test};
pub use format::Format;
pub use guard::{guard, guarded};
pub use names::NameEncoding;
pub use output::{Conflict, Report, Selection};
pub use own::repair::{Repaired, repair};
pub use platform::{HeldDirectory, hold_folders, is_link};
pub use secret::Password;
pub use sevenz::set_free_memory;
pub use tidy::{Left, tidy_up};
