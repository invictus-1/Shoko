// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![no_main]
mod common;
libfuzzer_sys::fuzz_target!(|data: &[u8]| common::read_as(".tar.bz2", data));
