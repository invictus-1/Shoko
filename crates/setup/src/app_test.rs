// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Every page of the setup, in every language: all words have room. Nothing is installed here.

use super::*;
use shoko_words::{Lang, set};

const STEPS: [&str; 10] = [
    "Unpacking||step",
    "Copying files",
    "Adding shortcuts",
    "Setting up the right-click menu",
    "Registering with Windows",
    "Done||finished",
    "Removing files",
    "Removing shortcuts",
    "Removing the right-click menu",
    "Tidying up",
];

/// What can be told when it fails, the long ones.
const REASONS: [&str; 10] = [
    "This setup is damaged. Download it again.",
    "Choose a folder in Options.",
    "Setup can't write to {folder}. Choose another folder in Options.",
    "Setup couldn't write to {folder} ({why}).",
    "There are other files with the same names here. Choose an empty folder in Options.",
    "Shoko is busy. Close it, then try again.",
    "A shortcut couldn't be made ({why}).",
    "The program or data folder is linked or unreadable. Nothing was removed.",
    "Shoko couldn't check its folder or found a link. Check the location and try again.",
    "{file} didn't start ({why}).",
];

fn made_up(dir: &std::path::Path) -> Setup {
    Setup {
        uninstall: false,
        mode: Mode::Ask,
        places: Places::test(dir),
        options: Options { start_menu: true, desktop: false, menu: true, open_with: true },
        existing: None,
        motion: false,
        screen: Screen::Welcome,
        opened: Instant::now(),
        since: 0.0,
        last: 0.0,
        job: None,
        shown: 0.5,
        tucked: 0.0,
        cornered: true,
        stays: None,
        elsewhere: false,
        test: None,
    }
}

fn faults(setup: &mut Setup, ctx: &egui::Context) -> Vec<String> {
    let screen = Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 480.0)));
    let mut frame = eframe::Frame::_new_kittest();
    let mut shapes = vec![];
    for time in [1.0, 2.0] {
        let input = egui::RawInput { screen_rect: screen, time: Some(time), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| eframe::App::ui(setup, ui, &mut frame));
        out.textures_delta.clear();
        shapes = out.shapes;
    }
    assert!(shapes.len() > 10);
    shoko_look::fits::faults(shapes, &["C:"])
}

#[test]
fn every_page_has_room_in_every_language() {
    let dir = std::path::Path::new("C:\\made up");
    let mut wrong = vec![];
    for l in Lang::ALL.into_iter().chain([Lang::Long]) {
        set(l);
        let ctx = egui::Context::default();
        shoko_look::install(&ctx, 0);
        let mut look = |what: &str, change: &dyn Fn(&mut Setup)| {
            for uninstall in [false, true] {
                for old in [None, Some(VERSION), Some("0.1.0")] {
                    let mut setup = made_up(dir);
                    setup.uninstall = uninstall;
                    setup.existing = old.map(|v| Installed { dir: dir.into(), version: v.into() });
                    change(&mut setup);
                    wrong.extend(faults(&mut setup, &ctx).iter().map(|w| format!("{l:?} {what}: {w}")));
                }
            }
        };
        look("welcome", &|_| {});
        look("options", &|s| s.screen = Screen::Options);
        look("changing", &|s| (s.screen, s.mode) = (Screen::Options, Mode::Change));
        for step in STEPS {
            look("working", &|s| {
                let job = Shared::default();
                job.lock().unwrap().steps.push((0.0, step));
                job.lock().unwrap().done = 0.5;
                (s.screen, s.job) = (Screen::Working, Some(job));
            });
        }
        for menu in [true, false] {
            look("done", &|s| (s.screen, s.options.menu) = (Screen::Done, menu));
        }
        look("updated", &|s| (s.screen, s.mode, s.since) = (Screen::Done, Mode::Update, 0.0));
        look("done, and the old one stays", &|s| {
            (s.screen, s.stays) = (Screen::Done, Some("C:\\made up\\Shoko".into()))
        });
        for why in REASONS {
            let folder = r"C:\Users\made up\AppData\Local\Programs\Shoko";
            let why = fill(why, &[("folder", &folder), ("why", &"Access is denied. (os error 5)"), ("file", &EXE)]);
            look("failed", &|s| s.screen = Screen::Failed(why.clone()));
        }
    }
    wrong.sort();
    wrong.dedup();
    assert!(wrong.is_empty(), "{} don't fit\n{}", wrong.len(), wrong.join("\n"));
}
