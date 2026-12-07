// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![no_main]
mod common;

// 7z protects its file list with checksums that random changes would never get past. So the input
// is only the packed data and the list, and the start of the file is made to match.
libfuzzer_sys::fuzz_target!(|data: &[u8]| {
    let Some((&[a, b], rest)) = data.split_first_chunk() else { return };
    let (packed, list) = rest.split_at(usize::from(u16::from_le_bytes([a, b])).min(rest.len()));
    let mut start = Vec::new();
    start.extend((packed.len() as u64).to_le_bytes());
    start.extend((list.len() as u64).to_le_bytes());
    start.extend(crc32fast::hash(list).to_le_bytes());
    let mut file = b"7z\xBC\xAF\x27\x1C\0\x04".to_vec();
    file.extend(crc32fast::hash(&start).to_le_bytes());
    file.extend(start);
    file.extend(rest);
    common::read_as(".7z", &file);
});
