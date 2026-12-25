// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What went wrong lately, as a list for people and as a report to copy. Both hold only Shoko's own words
//! and a few numbers; see `shoko_problems`.

use egui::{Rect, RichText, Ui, UiBuilder, pos2, vec2};
use shoko_look::*;
use shoko_problems::{Keeper, Shown};
use shoko_words::{count, fill, moment, tr};
use std::time::{Duration, Instant};

/// What the log said a moment ago.
struct Seen {
    keeper: Keeper,
    on: bool,
    list: Vec<Shown>,
    report: String,
    at: Instant,
}

#[derive(Default)]
pub struct ProblemPage {
    seen: Option<Seen>,
    copied: bool,
    /// The file couldn't be emptied or switched off, so it would be wrong to act as if it was.
    stuck: bool,
}

impl ProblemPage {
    fn look(&mut self) {
        let keeper = shoko_problems::keeper();
        let (list, report) = match keeper {
            Keeper::Here => (shoko_problems::list(), shoko_problems::report()),
            _ => Default::default(),
        };
        // Copied is what was on the screen then.
        self.copied &= self.seen.as_ref().is_some_and(|s| s.report == report);
        self.seen = Some(Seen { keeper, on: shoko_problems::is_on(), list, report, at: Instant::now() });
    }

    /// Returns true when the page should close.
    pub fn ui(&mut self, ui: &mut Ui, active: bool) -> bool {
        // Other windows may hand something over meanwhile.
        if self.seen.as_ref().is_none_or(|s| s.at.elapsed() > Duration::from_secs(2)) {
            self.look();
        }
        ui.ctx().request_repaint_after(Duration::from_secs(2));
        let Some(seen) = &self.seen else { return false };
        let full = ui.max_rect();
        let width = (full.width() - 64.0).min(640.0);
        let left = full.center().x - width / 2.0;
        let head = pos2(left, full.top() + 36.0);
        line(ui, head, tr("Problems"), bold(24.0), theme().ink, 300.0);
        let wide = room(ui, tr("Back"), 92.0);
        let back = Rect::from_min_size(pos2(left + width - wide, head.y - 18.0), vec2(wide, 36.0));
        let mut close = button_at(ui, back, tr("Back"), Kind::Primary, true, 1.0);
        close |= active && ui.input(|i| i.key_pressed(egui::Key::Escape));

        let (mut on, mut clear, mut copy) = (seen.on, false, false);
        let area = Rect::from_min_max(pos2(left, full.top() + 66.0), pos2(full.right() - 4.0, full.bottom()));
        ui.scope_builder(UiBuilder::new().max_rect(area).id_salt("problem page"), |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.set_max_width(width);
                text(
                    ui,
                    tr("When something goes wrong, Shoko writes down what, where and when, so it's easier to fix. It never \
                     writes down names of archives, files or folders, or anything you typed. The list stays on this PC, \
                     and Shoko removes entries older than 30 days."),
                );
                ui.add_space(10.0);
                let why = match seen.keeper {
                    Keeper::Here => None,
                    Keeper::Another => {
                        Some(tr("Another Shoko window keeps the list. Look there, or close that window."))
                    },
                    Keeper::Nobody => Some(
                        tr("This Shoko writes nothing down. It runs as administrator, or can't write to its own folder in \
                         AppData."),
                    ),
                };
                if let Some(why) = why {
                    return text(ui, why);
                }
                if seen.list.is_empty() {
                    text(ui, if seen.on { tr("The list is empty.") } else { tr("Recording is off.") });
                }
                for entry in &seen.list {
                    card(ui, |ui| one(ui, entry));
                }
                if !seen.list.is_empty() {
                    title(ui, tr("Report"));
                    text(
                        ui,
                        tr("This is all that gets copied. Shoko never sends it: paste it wherever you ask for help."),
                    );
                    card(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&seen.report).size(12.5).color(theme().ink)).wrap());
                    });
                    let r = ui.allocate_exact_size(vec2(width, 44.0), egui::Sense::hover()).0;
                    let button = |x: f32, w: f32| Rect::from_min_size(pos2(r.left() + x, r.top() + 4.0), vec2(w, 36.0));
                    let (first, second) = (room(ui, tr("Copy report"), 118.0), room(ui, tr("Delete all"), 104.0));
                    copy = button_at(ui, button(0.0, first), tr("Copy report"), Kind::Primary, true, 1.0);
                    clear = button_at(ui, button(first + 8.0, second), tr("Delete all"), Kind::Plain, true, 1.0);
                    if self.copied {
                        let at = pos2(r.left() + first + second + 24.0, r.center().y);
                        line(&Loud(ui), at, tr("Copied."), font(13.0), theme().muted, 100.0);
                    }
                }
                title(ui, tr("Recording"));
                let r = ui.allocate_exact_size(vec2(width, 36.0), egui::Sense::hover()).0;
                toggle_at(ui, r, tr("Keep a list of problems"), &mut on, 1.0);
                text(ui, tr("Turning it off also deletes the list."));
                if self.stuck {
                    let why = tr("That didn't work, so nothing has changed. Another program may be using the file with the \
                               list. Wait a moment and try again.");
                    let told = ui.add(egui::Label::new(RichText::new(why).size(13.0).color(theme().accent_ink)).wrap());
                    ui.ctx().accesskit_node_builder(told.id, |n| n.set_live(egui::accesskit::Live::Assertive));
                }
                ui.add_space(32.0);
            });
        });
        if copy {
            ui.ctx().copy_text(seen.report.clone());
            self.copied = true;
        }
        if on != seen.on {
            self.stuck = !shoko_problems::set_on(on);
            self.look();
        } else if clear {
            self.stuck = !shoko_problems::clear();
            self.look();
        }
        close
    }
}

fn title(ui: &mut Ui, text: &str) {
    ui.add_space(18.0);
    ui.label(RichText::new(text).font(bold(16.0)).color(theme().ink));
    ui.add_space(4.0);
}

fn text(ui: &mut Ui, text: &str) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(theme().muted)).wrap());
}

fn card(ui: &mut Ui, content: impl FnOnce(&mut Ui)) {
    egui::Frame::new().fill(theme().surface).corner_radius(10.0).inner_margin(14.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        content(ui);
    });
    ui.add_space(4.0);
}

fn one(ui: &mut Ui, e: &Shown) {
    let times = if e.times > 1 { format!("  ·  {}", count("{n} times", e.times.into(), &[])) } else { String::new() };
    ui.label(RichText::new(tr(e.place)).font(bold(14.5)).color(theme().ink));
    ui.label(RichText::new(format!("{}{times}", moment(&e.when))).size(12.5).color(theme().faint));
    ui.add(egui::Label::new(RichText::new(tr(e.what)).size(13.5).color(theme().ink)).wrap());
    text(ui, tr(e.fix));
    let detail = if e.detail.is_empty() { String::new() } else { format!("  ·  {}", e.detail) };
    let code = fill("code {code}", &[("code", &e.code)]);
    let small = format!("{code}{detail}  ·  {}  ·  Shoko {}", e.spot, e.version);
    ui.label(RichText::new(small).size(12.0).color(theme().faint));
}
