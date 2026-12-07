// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![no_main]
use libfuzzer_sys::fuzz_target;
use shoko_core::sanitize::sanitize;

fuzz_target!(|raw: &str| {
    if let Ok(path) = sanitize(raw) {
        assert!(!path.components().is_empty());
        for c in path.components() {
            assert!(!c.is_empty() && c != "." && c != "..");
            assert!(!c.contains(['/', '\\', ':', '\0']) && !c.ends_with(['.', ' ']));
        }
        // Cleaning an already clean path must change nothing.
        let again = sanitize(&path.to_string()).expect("clean path was refused");
        assert!(!again.altered && again.components() == path.components());
    }
});
