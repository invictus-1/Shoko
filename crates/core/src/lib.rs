//! Archive engine: formats, parallel pipeline and extraction safety. No UI code lives here.
#![forbid(unsafe_code)]

mod checksum;
mod control;
mod create;
mod edit;
mod error;
mod extract;
mod format;
mod index;
pub mod names;
mod output;
mod pipeline;
mod platform;
pub mod sanitize;
mod secret;
mod sevenz;
mod tarball;
mod zip;

pub use checksum::{Checksums, checksums};
pub use control::{Control, Limits};
pub use create::{CreateOptions, CreateReport, create_7z, create_fast, create_zip};
pub use edit::{Change, edit};
pub use error::{Error, Result};
pub use extract::{Destination, EntryInfo, ExtractOptions, Listing, extract, list, test};
pub use format::Format;
pub use names::NameEncoding;
pub use output::{Conflict, Report, Selection};
pub use secret::Password;
