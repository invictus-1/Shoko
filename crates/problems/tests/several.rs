// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Several Shokos and one log. This file is its own program, so it starts itself as the others.

use shoko_problems::{finish, is_here, list, note, note_rarely, start, Detail, Problem};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Runs this test program again, as another Shoko that does `what`.
fn another(dir: &Path, what: &str) {
    let me = std::env::current_exe().unwrap();
    let mut run = Command::new(me);
    run.args(["--exact", "several_share_one_log", "--nocapture"]).env("AS", what).env("IN", dir);
    let _ = run.output().unwrap();
}

#[test]
fn several_share_one_log() {
    if let (Ok(what), Some(dir)) = (std::env::var("AS"), std::env::var_os("IN")) {
        start(dir.as_ref());
        match what.as_str() {
            "guest" => {
                assert!(!is_here());
                note(Problem::Create, Detail::System(112));
            }
            "crash" => panic!("diary.txt, hunter2"),
            "alone" => note(Problem::Change, Detail::None),
            _ => {}
        }
        // Ended from outside, as far as the log knows.
        if what == "killed" {
            std::process::exit(0);
        }
        return finish();
    }
    let dir = std::env::temp_dir().join(format!("shoko-several-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    // Alone, each keeps the log for itself.
    another(&dir, "alone");
    assert!(dir.join("Problems/problems.txt").is_file() && !dir.join("Problems/open.txt").exists());
    another(&dir, "killed");

    assert!(start(&dir), "the one before ended without closing");
    assert!(is_here());
    let desk = dir.join("spool/problems");
    another(&dir, "guest");
    another(&dir, "crash");
    // Someone else's files: nothing in them gets in, and too old ones don't either.
    fs::write(desk.join("1-1.txt"), "20 0 0 0 hunter2").unwrap();
    fs::write(desk.join("1-2.txt"), "20 0 0 0").unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    fs::File::options().write(true).open(desk.join("1-2.txt")).unwrap().set_modified(old).unwrap();
    for _ in 0..5 {
        note_rarely(Problem::Bin, Detail::None);
    }

    let mut codes: Vec<(u16, u32)> = list().iter().map(|e| (e.code, e.times)).collect();
    codes.sort();
    let wanted = [Problem::ClosedUnexpectedly, Problem::OtherCrash, Problem::Create, Problem::Change, Problem::Bin];
    assert_eq!(codes, wanted.map(|p| (p as u16, 1)));
    let created = list().into_iter().find(|e| e.code == Problem::Create as u16).unwrap();
    assert!(created.detail.ends_with(" 112") && created.spot.starts_with("lib.rs "), "{}", created.spot);
    let left: Vec<_> = fs::read_dir(&desk).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(left, ["leader"]);
    let text = fs::read_to_string(dir.join("Problems/problems.txt")).unwrap();
    assert!(!text.contains("hunter2") && !text.contains("diary"));

    finish();
    assert!(!dir.join("Problems/open.txt").exists());
    note(Problem::Create, Detail::None);
    // The next one can keep it again.
    another(&dir, "alone");
    fs::remove_dir_all(&dir).unwrap();
}
