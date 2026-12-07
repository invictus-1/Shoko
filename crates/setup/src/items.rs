// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What the right-click menu offers, for the classic menu and for Windows 11's own (`crates/menu`).

pub const EXTENSIONS: [&str; 21] = [
    ".zip", ".7z", ".rar", ".iso", ".tar", ".gz", ".xz", ".bz2", ".zst", ".cab", ".lzh", ".lha", ".cbz", ".cbr",
    ".cb7", ".tgz", ".txz", ".tbz2", ".tbz", ".tzst", ".001",
];

/// The last one makes no sense for files that are a 7z already.
pub const ARCHIVE_MENU: [(&str, &str); 6] = [
    ("Open", ""),
    ("Extract here", "--extract-here"),
    ("Extract to...", "--extract"),
    ("Check for damage", "--test"),
    ("Add to new archive...", "--add"),
    ("Convert to 7z", "--convert"),
];
pub const FILE_MENU: [(&str, &str); 4] = [
    ("Compress to zip", "--zip"),
    ("Compress to 7z", "--7z"),
    ("Compress (Fast)", "--fast"),
    ("Add to new archive...", "--add"),
];
