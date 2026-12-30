// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

#![cfg_attr(not(any(debug_assertions, test)), windows_subsystem = "windows")]
//! Shoko's window.
//!
//!     Shoko [archive]              browse
//!     Shoko --settings             the settings page
//!     Shoko --extract-here A...    unpack beside the archive
//!     Shoko --extract-own A...     the same, always into a folder named after the archive
//!     Shoko --extract-into D A...  unpack into the folder D without asking
//!     Shoko --extract A...         ask where
//!     Shoko --convert A...         pack again as 7z, beside the archive
//!     Shoko --test A...            check
//!     Shoko --repair A...          write a repaired copy beside a damaged .shoko with repair data
//!     Shoko --zip F...             compress beside the files, also --7z and --fast
//!     Shoko --add F...             ask for name and format
//!
//!     Shoko --ask-password A       for a Shoko that is busy with a drop, also --ask-again and --ask-anyway
//!     Shoko --show-progress A      the same, shows how far it is
//!
//! The right-click menu uses the `--` forms. They show a small progress card, or nothing at all
//! if the job finishes before a window would be worth opening.

mod app;
mod band;
mod browse;
mod jobs;
mod late;
mod model;
mod preview;
mod problem_page;
#[cfg(debug_assertions)]
mod robot;
mod settings;
mod spool;
mod updates;

use jobs::{Job, Pack, Task};
use shoko_core::{Destination, ExtractOptions};
use shoko_shell::Refusal;
use shoko_words::{self as words, count, tr};
use std::path::PathBuf;
use std::time::Duration;

/// A job done within this time never opens a window.
const PATIENCE: Duration = Duration::from_millis(250);

fn main() -> eframe::Result {
    let result = run();
    shoko_problems::finish();
    result
}

/// What Explorer starts once for each selected file.
const MENU: [&str; 10] =
    ["zip", "7z", "fast", "pack", "add", "extract-here", "extract-own", "extract", "convert", "test"];

fn how_to_refuse(verb: Option<&str>) -> Refusal {
    match verb {
        Some(v) if late::is_helper(v) => Refusal::Silent,
        Some(_) => Refusal::Once,
        _ => Refusal::Message,
    }
}

#[test]
fn a_refusal_is_said_once_and_never_by_a_helper() {
    let how = |verbs: &[&str]| verbs.iter().map(|v| how_to_refuse(Some(v))).collect::<Vec<_>>();
    assert_eq!(how(&["ask-password", "ask-again", "ask-anyway", "show-progress"]), [Refusal::Silent; 4]);
    assert_eq!(how(&MENU), [Refusal::Once; 10]);
    assert_eq!(how(&["extract-into"]), [Refusal::Once]);
    assert_eq!(how_to_refuse(None), Refusal::Message);
}

fn run() -> eframe::Result {
    // Until the settings are read, which may say something else.
    words::speak(None);
    let mut args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let verb = args.first().and_then(|a| a.to_str()).and_then(|a| a.strip_prefix("--")).map(str::to_owned);
    // The second Shoko in a drop only asks or shows something, for the first one.
    let helps = verb.as_deref().is_some_and(late::is_helper);
    if let Some(code) = shoko_shell::refused(how_to_refuse(verb.as_deref())) {
        std::process::exit(code);
    }
    if verb.is_some() {
        args.remove(0);
    }
    args = args.into_iter().map(|a| std::path::absolute(&a).unwrap_or(a)).collect();
    // Explorer starts one Shoko per selected file; only one of them gets to continue.
    if let Some(verb) = verb.as_deref().filter(|v| MENU.contains(v)) {
        let mut missing = Vec::new();
        args = spool::gather(verb, args, &mut missing);
        if !missing.is_empty() {
            words::speak(settings::Shared::load().language);
            let left = missing.len().saturating_sub(20);
            missing.truncate(20);
            missing.extend((left > 0).then(|| count("and {n} more", left as u64, &[])));
            let why =
                tr("Another program kept some of the selected files' names from Shoko, maybe a virus scanner. These \
                       are left out, so try them again:");
            let text = format!("{why}\n\n{}", missing.join("\n"));
            rfd::MessageDialog::new().set_title("Shoko").set_description(text).show();
        }
        if args.is_empty() {
            return Ok(());
        }
    }
    let folder = spool::data_dir("LOCALAPPDATA").filter(|_| !helps);
    let crashed = folder.is_some_and(|dir| shoko_problems::start(&dir, shoko_core::guarded));
    let settings = settings::Shared::load();
    words::speak(settings.language);
    let job = |task| app::Start::Job(Box::new(Job::start(task)));
    let start = match verb.as_deref() {
        Some("extract-here") => {
            job(Task::ExtractHere { archives: args, options: settings.extract(), bin: settings.bin })
        }
        Some("extract-own") => {
            let options = ExtractOptions { destination: Destination::Own, ..settings.extract() };
            job(Task::ExtractHere { archives: args, options, bin: settings.bin })
        }
        // From another program that asked for the folder itself. It passes all archives at once.
        Some("extract-into") if args.len() > 1 => {
            let into = args.remove(0);
            job(Task::Extract { archives: args, into, options: settings.extract(), bin: settings.bin })
        }
        Some("extract-into") => app::Start::Home,
        Some("convert") => {
            let create = settings::effort(settings.level);
            job(Task::Convert { archives: args, into: None, options: Default::default(), create })
        }
        Some("test") => job(Task::Test { archives: args, options: Default::default() }),
        Some("repair") if !args.is_empty() => job(Task::Repair { archives: args }),
        Some("add") => app::Start::AskCreate(args),
        Some("settings") => app::Start::Settings,
        Some(verb) if let Some(question) = late::Question::from_verb(verb) => {
            late::follow();
            app::Start::Question(question, args.into_iter().next().unwrap_or_default())
        }
        Some(late::PROGRESS) => {
            // The first Shoko waited a little before it started this one.
            let running = late::SOON + shoko_shell::running_for();
            let job = Job::elsewhere(args.into_iter().next().unwrap_or_default(), running);
            if !late::follow_work(&job.control) {
                return Ok(());
            }
            app::Start::Elsewhere(Box::new(job))
        }
        Some("extract") if !args.is_empty() => app::Start::AskExtract(args),
        verb => match verb.and_then(Pack::from_verb) {
            Some(pack) => {
                let output = jobs::default_output(&args, pack);
                job(Task::Create { output, files: args, pack, options: settings::effort(settings.level) })
            }
            None => args.into_iter().next().map_or(app::Start::Home, app::Start::Browse),
        },
    };
    // Checking exists to show its answer, so that one always opens a window. So does repairing.
    if let app::Start::Job(job) = &start
        && !matches!(job.task, Task::Test { .. } | Task::Convert { .. } | Task::Repair { .. })
        && job.finishes_cleanly_within(PATIENCE)
        && job.outcome().is_some_and(|o| o.notes.is_empty())
    {
        app::reveal(&settings, &job.task, &job.outcome().unwrap_or_default());
        return Ok(());
    }

    let size = match &start {
        app::Start::Job(job) | app::Start::Elsewhere(job) => app::job_size(job).into(),
        app::Start::AskExtract(_) => app::EXTRACT_SIZE.into(),
        app::Start::AskCreate(_) => app::CREATE_SIZE.into(),
        app::Start::Question(..) => app::QUESTION_SIZE.into(),
        _ => [1040.0, 680.0],
    };
    let small = size[0] < 600.0;
    let shows = matches!(start, app::Start::Elsewhere(_));
    // The window it belongs to can't give it the keyboard, so at least it is seen.
    let on_top = shows || matches!(start, app::Start::Question(..));
    let icon = include_bytes!("../../../assets/icon/64.rgba").to_vec();
    let viewport = egui::ViewportBuilder::default()
        .with_title("Shoko")
        .with_inner_size(size)
        .with_min_inner_size(if small { size } else { [560.0, 400.0] })
        .with_resizable(!small)
        .with_maximize_button(!small)
        .with_drag_and_drop(true)
        // The drop is still going on in another program, which keeps the keyboard.
        .with_active(!shows)
        .with_window_level(if on_top { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal })
        .with_icon(egui::IconData { rgba: icon, width: 64, height: 64 });
    let options = eframe::NativeOptions { viewport, centered: true, ..Default::default() };
    let ending = match &start {
        app::Start::Job(job) => Some(job.ending()),
        _ => None,
    };
    let app = move |cc: &eframe::CreationContext| app::App::new(cc, start, settings, small, crashed);
    let result = eframe::run_native("Shoko", options, Box::new(|cc| Ok(Box::new(app(cc)))));
    // Without that window, the first Shoko lets Windows show how far it is.
    if let Err(e) = &result
        && !shows
    {
        shoko_problems::note(shoko_problems::Problem::Page, shoko_problems::Detail::None);
        // Work that was already going on gets finished.
        let done = ending.map(|wait| wait());
        let done = done.map(|o| [vec![o.title], o.problems, o.notes].concat().join("\n")).unwrap_or_default();
        let why = tr("Shoko can't open its window, because this PC's graphics driver has no OpenGL 2. Installing the \
                   driver from the maker of the graphics card usually helps.");
        let text = format!("{done}\n\n{why}\n\n({e})");
        rfd::MessageDialog::new().set_title("Shoko").set_description(text.trim()).show();
    }
    result
}
