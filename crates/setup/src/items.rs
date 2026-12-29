// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What the right-click menu offers, for the classic menu and for Windows 11's own (`crates/menu`).

use shoko_words::key;

pub const EXTENSIONS: [&str; 22] = [
    ".zip", ".7z", ".rar", ".iso", ".tar", ".gz", ".xz", ".bz2", ".zst", ".cab", ".lzh", ".lha", ".cbz", ".cbr",
    ".cb7", ".tgz", ".txz", ".tbz2", ".tbz", ".tzst", ".shoko", ".001",
];

/// Not translated yet. The last one makes no sense for files that are a 7z already.
pub const ARCHIVE_MENU: [(&str, &str); 7] = [
    (key("Open"), ""),
    (key("Extract here"), "--extract-here"),
    (key("Extract to own folder"), "--extract-own"),
    (key("Extract to..."), "--extract"),
    (key("Check for damage"), "--test"),
    (key("Add to new archive..."), "--add"),
    (key("Convert to 7z"), "--convert"),
];
pub const FILE_MENU: [(&str, &str); 5] = [
    (key("Compress to zip"), "--zip"),
    (key("Compress to 7z"), "--7z"),
    (key("Compress (Fast)"), "--fast"),
    (key("Compress to shoko"), "--pack"),
    (key("Add to new archive..."), "--add"),
];
