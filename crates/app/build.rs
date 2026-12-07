// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Gives Shoko.exe its icon and version details.

#[path = "../../build-support/winres.rs"]
mod winres;

fn main() {
    let icons = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let icons: Vec<_> = [256, 64, 48, 40, 32, 24, 20, 16].iter().map(|px| icons.join(format!("{px}.png"))).collect();
    winres::link(&icons, "Shoko", "shoko-app", "Shoko.exe", None);
}
