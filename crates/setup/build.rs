// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Packs Shoko into its setup: the exe named by SHOKO_PAYLOAD, compressed into OUT_DIR. Without
//! it the setup has nothing to install, which is only useful while building.

#[path = "../../build-support/winres.rs"]
mod winres;

use std::path::Path;

/// Runs as whoever opened it: Shoko installs for one user and never asks for admin.
const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security><requestedPrivileges><requestedExecutionLevel level="asInvoker" uiAccess="false"/></requestedPrivileges></security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#;

fn main() {
    let icons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon");
    let icons: Vec<_> = [256, 64, 48, 40, 32, 24, 20, 16].iter().map(|px| icons.join(format!("{px}.png"))).collect();
    winres::link(&icons, "Shoko Setup", "shoko-setup", "Shoko-Setup.exe", Some(MANIFEST));

    println!("cargo:rerun-if-env-changed=SHOKO_PAYLOAD");
    let packed = match std::env::var_os("SHOKO_PAYLOAD") {
        Some(path) => {
            println!("cargo:rerun-if-changed={}", Path::new(&path).display());
            let exe = std::fs::read(&path).expect("SHOKO_PAYLOAD names a file that can't be read");
            zstd::bulk::compress(&exe, 19).expect("compressing the payload")
        }
        None => Vec::new(),
    };
    std::fs::write(Path::new(&std::env::var("OUT_DIR").unwrap()).join("payload.zst"), packed).unwrap();
}
