// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use crate::output::{BUFFER, fill};
use crate::{Control, Error, Result};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::Ordering::Relaxed;

/// Fingerprints of a file, as lowercase hex.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checksums {
    pub sha256: String,
    pub crc32: String,
}

pub fn checksums(path: &Path, control: &Control) -> Result<Checksums> {
    let mut file = File::open(path).map_err(|e| Error::io(path, e))?;
    control.bytes_total.store(file.metadata().map_err(|e| Error::io(path, e))?.len(), Relaxed);
    let (mut sha, mut crc) = (Sha256::new(), crc32fast::Hasher::new());
    let mut buf = vec![0; BUFFER];
    loop {
        control.check()?;
        let n = fill(&mut file, &mut buf).map_err(|e| Error::io(path, e))?;
        if n == 0 {
            break;
        }
        sha.update(&buf[..n]);
        crc.update(&buf[..n]);
        control.bytes_done.fetch_add(n as u64, Relaxed);
    }
    let sha256 = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(Checksums { sha256, crc32: format!("{:08x}", crc.finalize()) })
}

#[test]
fn known_checksums() {
    let path = std::env::temp_dir().join(format!("shoko-checksum-{}", std::process::id()));
    std::fs::write(&path, "abc").unwrap();
    let sums = checksums(&path, &Control::default()).unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(sums.sha256, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    assert_eq!(sums.crc32, "352441c2");
}
