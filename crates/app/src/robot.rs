// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Debug builds only: plays keys and clicks, then saves a picture of the window and quits.
//!
//! `late:A|D|NAME...` unpacks archive A into the empty folder D, as a drop of NAME... would, with this window stuck
//! meanwhile. What SHOKO_CARD_SHOT, SHOKO_CARD_DO, SHOKO_ASK_SHOT and SHOKO_ASK_DO say is for the second Shoko then.
//!
//!     SHOKO_SHOT=out.bmp  SHOKO_DO="down,shift+down,ctrl+E,click:300:200,rclick:300:200,press:9:9,move:9:90,release,hold:ctrl,drop:file|file,scroll:-300,text:abc,wait"

use egui::{Event, Key, Modifiers, PointerButton, RawInput, ViewportCommand, pos2};

pub struct Robot {
    shot: Option<std::path::PathBuf>,
    steps: Vec<String>,
    next: f64,
    /// For the mouse: what `hold:` said.
    held: Modifiers,
}

impl Default for Robot {
    fn default() -> Self {
        let steps = std::env::var("SHOKO_DO").unwrap_or_default();
        let steps = steps.split(',').filter(|s| !s.is_empty()).rev().map(str::to_owned).collect();
        Robot { shot: std::env::var_os("SHOKO_SHOT").map(Into::into), steps, next: 1.0, held: Modifiers::NONE }
    }
}

/// The second Shoko gets a robot of its own, or none.
pub fn pass_on(run: &mut std::process::Command, who: &str) {
    for what in ["SHOT", "DO"] {
        match std::env::var_os(format!("SHOKO_{who}_{what}")) {
            Some(value) => run.env(format!("SHOKO_{what}"), value),
            None => run.env_remove(format!("SHOKO_{what}")),
        };
    }
}

fn late(what: &str) {
    use crate::late::{End, ask, fill};
    let mut parts = what.split('|').map(std::path::PathBuf::from);
    let (archive, into) = (parts.next().expect("an archive"), parts.next().expect("a folder"));
    let files: Vec<_> = parts.map(|name| into.join(name)).collect();
    let destination = shoko_core::Destination::Direct;
    let options = shoko_core::ExtractOptions { destination, ..Default::default() };
    let task = crate::jobs::Task::Take { archive, into: into.clone(), options };
    let start = std::time::Instant::now();
    let end = match fill(task, &into, &files, &[], ask) {
        End::Ready(_) => "ready",
        End::Unmarked(_) => "unmarked",
        End::Cancelled => "cancelled",
        End::Failed(_) => "failed",
        End::Refused(why) => why,
    };
    println!("late: {end} after {:.1} s", start.elapsed().as_secs_f32());
}

impl Robot {
    pub fn drive(&mut self, ctx: &egui::Context, input: &mut RawInput) {
        if self.shot.is_none() {
            return;
        }
        ctx.request_repaint();
        input.focused = true;
        let time = ctx.input(|i| i.time);
        if time < self.next {
            return;
        }
        self.next = time + 0.1;
        let Some(step) = self.steps.pop() else {
            let Some(path) = self.shot.take() else { return };
            let done = ctx.clone();
            let save = egui::ScreenshotCallback::new(move |image| {
                let _ = shoko_look::save_bmp(&path, &image);
                done.send_viewport_cmd(ViewportCommand::Close);
            });
            return ctx.send_viewport_cmd(ViewportCommand::Screenshot(save));
        };
        if step == "wait" {
            self.next = time + 1.0;
        } else if let Some(what) = step.strip_prefix("late:") {
            late(what);
        } else if let Some(text) = step.strip_prefix("text:") {
            input.events.push(Event::Text(text.into()));
        } else if let Some(by) = step.strip_prefix("scroll:") {
            input.events.push(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
            let delta = egui::vec2(0.0, by.parse().expect("a number"));
            let (unit, phase, source) =
                (egui::MouseWheelUnit::Point, egui::TouchPhase::Move, egui::MouseWheelSource::Wheel);
            input.events.push(egui::Event::MouseWheel { unit, delta, phase, source, modifiers: Default::default() });
        } else if let Some(paths) = step.strip_prefix("drop:") {
            for path in paths.split('|') {
                input.dropped_files.push(std::sync::Arc::new(Dropped(std::path::absolute(path).expect("a path"))));
            }
        } else if let Some(key) = step.strip_prefix("hold:") {
            self.held = match key {
                "ctrl" => Modifiers::CTRL | Modifiers::COMMAND,
                "shift" => Modifiers::SHIFT,
                _ => Modifiers::NONE,
            };
            input.events.push(Event::ModifiersChanged(self.held));
        } else if step == "release" {
            let (button, modifiers) = (PointerButton::Primary, self.held);
            let pos = ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
            input.events.push(Event::PointerButton { pos, button, pressed: false, modifiers });
        } else if let Some((kind @ ("press" | "move"), at)) = step.split_once(':') {
            let at: Vec<f32> = at.split(':').filter_map(|n| n.parse().ok()).collect();
            let (pos, button, modifiers) = (pos2(at[0], at[1]), PointerButton::Primary, self.held);
            input.events.push(Event::PointerMoved(pos));
            if kind == "press" {
                input.events.push(Event::PointerButton { pos, button, pressed: true, modifiers });
            }
        } else if let Some((kind @ ("click" | "rclick"), at)) = step.split_once(':') {
            let at: Vec<f32> = at.split(':').filter_map(|n| n.parse().ok()).collect();
            let pos = pos2(at[0], at[1]);
            input.events.push(Event::PointerMoved(pos));
            for pressed in [true, false] {
                let button = if kind == "click" { PointerButton::Primary } else { PointerButton::Secondary };
                let modifiers = Modifiers::NONE;
                input.events.push(Event::PointerButton { pos, button, pressed, modifiers });
            }
        } else {
            let (modifiers, name) = match step.split_once('+') {
                Some(("ctrl", k)) => (Modifiers::CTRL | Modifiers::COMMAND, k),
                Some((_, k)) => (Modifiers::SHIFT, k),
                None => (Modifiers::NONE, step.as_str()),
            };
            input.events.push(Event::ModifiersChanged(modifiers));
            let key = Key::from_name(name).expect("a key name");
            input.events.push(Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers });
        }
    }
}

#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        Err("not needed".into())
    }
}
