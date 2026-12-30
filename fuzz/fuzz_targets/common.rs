// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use shoko_core::{Control, ExtractOptions, Limits, Password, list, repair, test};

/// Lists and fully decodes `data` as if it were a file with this extension.
pub fn read_as(extension: &str, data: &[u8]) {
    let path = std::env::temp_dir().join(format!("shoko-fuzz-{}{extension}", std::process::id()));
    std::fs::write(&path, data).unwrap();
    let limits = Limits { max_entries: 10_000, max_total_bytes: 64 << 20, ..Default::default() };
    let options = ExtractOptions { limits, password: Password::new("password"), ..Default::default() };
    let _ = list(&path, &options, &Control::default());
    let _ = test(&path, &options, &Control::default());
    // Only .shoko files have repair data. The others say so at once.
    if let Ok(done) = repair(&path, &Control::default())
        && let Some(copy) = done.output
    {
        std::fs::remove_file(copy).unwrap();
    }
}
