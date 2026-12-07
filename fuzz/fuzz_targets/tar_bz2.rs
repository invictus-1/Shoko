#![no_main]
mod common;
libfuzzer_sys::fuzz_target!(|data: &[u8]| common::read_as(".tar.bz2", data));
