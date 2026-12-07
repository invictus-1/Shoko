// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! A Windows resource (.res) written by hand: icons, a version block and optionally a manifest,
//! handed to MSVC's link.exe, which takes .res files as they are. No resource compiler needed.
//! Shared by the app and its setup. From Ongaku.

use std::path::{Path, PathBuf};

/// Writes the .res into OUT_DIR and links it into the crate's binaries. `icons` are PNGs,
/// biggest first (256 px is stored as "0").
pub fn link(icons: &[PathBuf], description: &str, internal: &str, original: &str, manifest: Option<&str>) {
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let mut res = Vec::new();
    // A .res file starts with an empty entry.
    resource(&mut res, 0, 0, &[]);
    let mut group = Vec::new();
    group.extend_from_slice(&[0, 0, 1, 0]);
    group.extend_from_slice(&(icons.len() as u16).to_le_bytes());
    for (i, file) in icons.iter().enumerate() {
        println!("cargo:rerun-if-changed={}", file.display());
        let png = std::fs::read(file).unwrap();
        // The PNG's own size, from its header.
        let px = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
        let id = i as u16 + 1;
        resource(&mut res, 3, id, &png); // RT_ICON
        let side = if px >= 256 { 0 } else { px as u8 };
        group.extend_from_slice(&[side, side, 0, 0]);
        group.extend_from_slice(&1u16.to_le_bytes());
        group.extend_from_slice(&32u16.to_le_bytes());
        group.extend_from_slice(&(png.len() as u32).to_le_bytes());
        group.extend_from_slice(&id.to_le_bytes());
    }
    resource(&mut res, 14, 1, &group); // RT_GROUP_ICON: the lowest id is the exe's icon
    resource(&mut res, 16, 1, &version_info(description, internal, original)); // RT_VERSION
    if let Some(m) = manifest {
        resource(&mut res, 24, 1, m.as_bytes()); // RT_MANIFEST
    }
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join(format!("{internal}.res"));
    std::fs::write(&out, res).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
    // Libraries the exe names come from System32, not from whatever lies beside it.
    println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
}

/// One entry of a .res file: a 32-byte header, then the data padded to 4 bytes.
fn resource(res: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    res.extend_from_slice(&(data.len() as u32).to_le_bytes());
    res.extend_from_slice(&32u32.to_le_bytes());
    res.extend_from_slice(&[0xFF, 0xFF]);
    res.extend_from_slice(&kind.to_le_bytes());
    res.extend_from_slice(&[0xFF, 0xFF]);
    res.extend_from_slice(&id.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // data version
    res.extend_from_slice(&(if kind == 0 { 0u16 } else { 0x1030u16 }).to_le_bytes()); // moveable, pure, discardable
    res.extend_from_slice(&(if kind == 0 { 0u16 } else { 0x0409u16 }).to_le_bytes()); // US English
    res.extend_from_slice(&0u32.to_le_bytes()); // version
    res.extend_from_slice(&0u32.to_le_bytes()); // characteristics
    res.extend_from_slice(data);
    while !res.len().is_multiple_of(4) {
        res.push(0);
    }
}

/// A VS_VERSIONINFO block: the numbers, and the names Windows shows for the exe.
fn version_info(description: &str, internal: &str, original: &str) -> Vec<u8> {
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let v: Vec<u32> = version.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    let (a, b, c) = (v[0], v[1], v[2]);
    let mut fixed = Vec::new();
    for x in [0xFEEF04BDu32, 0x0001_0000, a << 16 | b, c << 16, a << 16 | b, c << 16, 0x3F, 0, 0x0004_0004, 1, 0, 0, 0]
    {
        fixed.extend_from_slice(&x.to_le_bytes());
    }
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", "invictus-1"),
        ("FileDescription", description),
        ("FileVersion", version.as_str()),
        ("InternalName", internal),
        ("LegalCopyright", "© 2026 invictus-1. Free software, GPLv3"),
        ("OriginalFilename", original),
        ("ProductName", "Shoko"),
        ("ProductVersion", version.as_str()),
    ]
    .iter()
    .map(|(k, val)| {
        let units: Vec<u16> = val.encode_utf16().chain([0]).collect();
        let bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        node(k, &bytes, units.len() as u16, true, &[])
    })
    .collect();
    let table = node("040904B0", &[], 0, true, &strings);
    let string_info = node("StringFileInfo", &[], 0, true, &[table]);
    let var = node("Translation", &[0x09, 0x04, 0xB0, 0x04], 4, false, &[]);
    let var_info = node("VarFileInfo", &[], 0, true, &[var]);
    node("VS_VERSION_INFO", &fixed, fixed.len() as u16, false, &[string_info, var_info])
}

/// One node of a version block: length, value length, type, key, value, children, each
/// starting on a 4-byte boundary.
fn node(key: &str, value: &[u8], value_len: u16, text: bool, children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; 6];
    for u in key.encode_utf16().chain([0]) {
        b.extend_from_slice(&u.to_le_bytes());
    }
    let pad = |b: &mut Vec<u8>| {
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
    };
    pad(&mut b);
    b.extend_from_slice(value);
    for c in children {
        pad(&mut b);
        b.extend_from_slice(c);
    }
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b[2..4].copy_from_slice(&value_len.to_le_bytes());
    b[4..6].copy_from_slice(&u16::from(text).to_le_bytes());
    b
}
