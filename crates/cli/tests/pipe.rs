// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use std::process::{Command, Stdio};

/// As in `shoko list big.zip | head`.
#[test]
fn a_reader_that_stops_early_is_no_error() {
    let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("shoko-pipe-{stamp}"));
    std::fs::create_dir(&dir).unwrap();
    let (file, zip) = (dir.join("a.txt"), dir.join("made up.zip"));
    std::fs::write(&file, "made up").unwrap();
    shoko_core::create_zip(&zip, &[file], &Default::default(), &Default::default()).unwrap();
    for command in ["list", "test"] {
        let mut run = Command::new(env!("CARGO_BIN_EXE_shoko"));
        // Its own folder for temporary files: starting it also looks for work of a Shoko that was stopped.
        run.args([command, "--quiet"]).arg(&zip).env("TMP", &dir).env("TEMP", &dir).env("TMPDIR", &dir);
        let mut run = run.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(run.stdout.take());
        let done = run.wait_with_output().unwrap();
        assert_eq!((String::from_utf8_lossy(&done.stderr).as_ref(), done.status.code()), ("", Some(0)), "{command}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
