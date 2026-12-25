// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The setup window: paper flies into the chest, the drawers close, and it gets its seal.

use crate::install::{self, EXE, Installed, Options, Places, Shared};
use crate::win;
use egui::epaint::TextShape;
use egui::{Color32, Key, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, ViewportCommand, pos2, vec2};
use shoko_look::*;
use shoko_words::{fill, key, tr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// Shortest time on screen, so the animation can play out.
const SHOW: f32 = 2.4;
const SHEETS: usize = 18;
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, PartialEq)]
enum Screen {
    Welcome,
    Options,
    Working,
    Done,
    Failed(String),
}

/// Who started the setup, and what for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Ask,
    Update,
    Change,
}

pub struct Setup {
    uninstall: bool,
    mode: Mode,
    places: Places,
    options: Options,
    existing: Option<Installed>,
    /// Off when Windows' animation effects are off.
    motion: bool,
    screen: Screen,
    opened: Instant,
    /// When this screen appeared, in seconds since opening.
    since: f32,
    last: f32,
    job: Option<Shared>,
    /// Progress on screen, which trails the real thing.
    shown: f32,
    /// 1 while the options are open and the chest makes room.
    tucked: f32,
    cornered: bool,
    /// The folder of an older copy that had to stay.
    stays: Option<PathBuf>,
    /// It failed because of the folder, so another try starts where that is chosen.
    elsewhere: bool,
    test: Option<Test>,
}

impl Setup {
    pub fn new(
        cc: &eframe::CreationContext,
        uninstall: bool,
        mode: Mode,
        places: Places,
        test: Option<PathBuf>,
    ) -> Setup {
        shoko_look::install(&cc.egui_ctx, 0);
        let mut setup = Setup {
            uninstall,
            mode,
            options: Options::current(&places),
            existing: install::installed(&places),
            places,
            motion: test.is_some() || win::animations(),
            screen: Screen::Welcome,
            opened: Instant::now(),
            since: 0.0,
            last: 0.0,
            job: None,
            shown: 0.0,
            tucked: 0.0,
            cornered: false,
            stays: None,
            elsewhere: false,
            test: test.map(|dir| Test {
                dir,
                step: 0,
                at: 0.0,
                asked: 0,
                saved: Default::default(),
                log: vec![],
                taken: None,
            }),
        };
        match mode {
            // Nothing to update: an ordinary install, with its questions.
            _ if setup.existing.is_none() => setup.mode = Mode::Ask,
            Mode::Update => setup.start(),
            Mode::Change => setup.screen = Screen::Options,
            Mode::Ask => {}
        }
        setup
    }

    fn now(&self) -> f32 {
        self.opened.elapsed().as_secs_f32()
    }

    fn go(&mut self, screen: Screen) {
        self.screen = screen;
        self.since = self.now();
    }

    fn start(&mut self) {
        let job = Shared::default();
        let (shared, places, options, uninstall) = (job.clone(), self.places.clone(), self.options, self.uninstall);
        std::thread::spawn(move || {
            let result = if uninstall {
                install::uninstall(&places, &shared)
            } else {
                install::install(&places, options, &shared)
            };
            if let Ok(mut job) = shared.lock() {
                job.result = Some(result);
            }
        });
        self.job = Some(job);
        self.shown = 0.0;
        self.go(Screen::Working);
    }

    fn tick(&mut self, now: f32, dt: f32) {
        let goal = if self.screen == Screen::Options { 1.0 } else { 0.0 };
        self.tucked = if self.motion { self.tucked + (goal - self.tucked) * (1.0 - (-dt * 11.0).exp()) } else { goal };
        let Some((done, result, elsewhere)) =
            self.job.as_ref().and_then(|j| j.lock().ok().map(|j| (j.done, j.result.clone(), j.elsewhere)))
        else {
            return;
        };
        if let Some(Err(text)) = result {
            self.job = None;
            self.elsewhere = elsewhere;
            return self.go(Screen::Failed(text));
        }
        if self.motion {
            let target = done.min((now - self.since) / SHOW);
            self.shown += (target - self.shown) * (1.0 - (-dt * 8.0).exp());
        } else {
            self.shown = done;
        }
        if result.is_some() && self.shown > 0.995 {
            self.shown = 1.0;
            self.stays = self.job.take().and_then(|j| j.lock().ok()?.stays.take());
            self.go(Screen::Done);
        }
    }

    fn step(&self) -> &'static str {
        let Some(job) = self.job.as_ref().and_then(|j| j.lock().ok()) else { return "" };
        job.steps.iter().rev().find(|s| s.0 <= self.shown + 0.02).or(job.steps.first()).map_or("", |s| tr(s.1))
    }

    // ------------------------------------------------------------ the scene

    fn scene(&self, p: &Painter, full: Rect, now: f32) {
        let age = now - self.since;
        let intro = if self.motion { now } else { 9.0 };
        let working = self.screen == Screen::Working;
        let done = self.screen == Screen::Done;
        // Light crosses the wall when the window opens, and again when the work is finished.
        let sweep = if done { age / 1.5 } else { intro / 1.9 };
        wall(p, full, 0.075 * ease_out(intro / 0.6), ease_out(sweep));

        let tuck = ease_out(self.tucked);
        let drop = (1.0 - ease_back(intro / 0.65)) * -70.0;
        // The last drawer gives the chest a nudge.
        let bump = if done && self.motion { (age * 26.0).sin() * 4.0 * (-age * 7.0).exp() } else { 0.0 };
        let center = pos2(full.center().x, 148.0 - 76.0 * tuck + drop + bump);
        let chest = Rect::from_center_size(center, vec2(136.0, 136.0) * (1.0 - 0.6 * tuck));
        let shadow = Rect::from_center_size(pos2(center.x, chest.bottom() + 5.0), vec2(chest.width() * 0.9, 12.0));
        for i in 0..5 {
            p.add(Shape::ellipse_filled(
                shadow.center(),
                shadow.size() / 2.0 + vec2(5.0, 2.0) * i as f32,
                Color32::from_black_alpha(26),
            ));
        }
        let fill = match (working, done) {
            (true, _) if self.uninstall => 1.0 - self.shown,
            (_, true) if self.uninstall => 0.0,
            // The drawers come out first, then go back in full.
            (true, _) => self.shown.max(1.0 - ease_out(age / 0.4)),
            _ => clamp01((intro - 0.45) / 0.8),
        };
        let gone = if done && self.uninstall { 0.6 * ease_out(age / 1.2) } else { 0.0 };
        Chest { fill, open: [0.0; 2], alpha: clamp01(intro / 0.3) * (1.0 - gone) }.paint(p, chest);

        if working && self.motion {
            for i in 0..SHEETS {
                let at = self.shown * 1.3 - i as f32 / SHEETS as f32;
                let k = clamp01(at / 0.3);
                if k > 0.0 && k < 1.0 {
                    let fly = if self.uninstall { 1.0 - k } else { k };
                    let drawer = fill.min(0.99) * 2.0;
                    sheet(p, full, chest, i, fly, 1 - drawer as usize);
                }
            }
        }
        if done && !self.uninstall {
            let age = if self.motion { age - 0.25 } else { 9.0 };
            seal(p, chest.right_bottom() + vec2(2.0, -14.0), age);
        }
    }

    fn title_bar(&mut self, ui: &mut Ui, full: Rect) {
        let text = match self.uninstall {
            true => tr("Uninstall Shoko").to_owned(),
            false => format!("{}  ·  {VERSION}", tr("Shoko Setup")),
        };
        line(ui.painter(), pos2(full.left() + 18.0, 20.0), &text, font(12.5), theme().muted, 300.0);
        let busy = self.screen == Screen::Working;
        for (i, label) in [tr("Close"), tr("Minimize")].into_iter().enumerate() {
            let r = Rect::from_min_size(pos2(full.right() - 46.0 * (i as f32 + 1.0), full.top()), vec2(46.0, 36.0));
            let on = i == 1 || !busy;
            let hit = ui.interact(r, ui.scope_id().with(("bar", i)), Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, on, label));
            let hover = ui.ctx().animate_bool_with_time(hit.id, on && (hit.hovered() || hit.has_focus()), 0.1);
            let p = ui.painter();
            p.rect_filled(r, 0.0, alpha(if i == 0 { theme().accent } else { theme().hover }, hover));
            let (c, ink) = (r.center(), Stroke::new(1.2, alpha(theme().ink, if on { 0.9 } else { 0.3 })));
            if i == 0 {
                p.line_segment([c - vec2(5.0, 5.0), c + vec2(5.0, 5.0)], ink);
                p.line_segment([c + vec2(-5.0, 5.0), c + vec2(5.0, -5.0)], ink);
            } else {
                p.line_segment([c - vec2(5.0, 0.0), c + vec2(5.0, 0.0)], ink);
            }
            if hit.clicked() && on {
                ui.ctx().send_viewport_cmd(if i == 0 {
                    ViewportCommand::Close
                } else {
                    ViewportCommand::Minimized(true)
                });
            }
        }
        if !busy && ui.input(|i| i.key_pressed(Key::Escape)) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    // ------------------------------------------------------------ screens

    fn words(&self, p: &Painter, full: Rect, age: f32, title: &str, about: &str) {
        let x = full.center().x;
        let k = ease_out(age / 0.5);
        centered(p, pos2(x, 276.0 + 12.0 * (1.0 - k)), title, bold(32.0), alpha(theme().ink, k), 700.0);
        let k = ease_out((age - 0.12) / 0.5);
        // Three lines begin where two would, so they stay clear of the title.
        let high = p.layout(about.to_owned(), font(15.0), theme().muted, 560.0).size().y;
        let y = (298.0 + high / 2.0).max(320.0);
        centered(p, pos2(x, y + 10.0 * (1.0 - k)), about, font(15.0), alpha(theme().muted, k), 560.0);
    }

    fn welcome(&mut self, ui: &mut Ui, full: Rect, age: f32) {
        let buttons = (age - 0.3) / 0.45;
        if self.uninstall {
            let about = tr("Your archives and files are not touched.");
            self.words(ui.painter(), full, age, tr("Remove Shoko?"), about);
            let [keep, remove] = pair(ui, full, [tr("Keep Shoko"), tr("Remove||the whole app")]);
            if button_at(ui, keep, tr("Keep Shoko"), Kind::Plain, true, buttons) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            if button_at(ui, remove, tr("Remove||the whole app"), Kind::Primary, true, buttons - 0.15) {
                self.start();
            }
            return;
        }
        let (about, action) = match &self.existing {
            Some(e) if e.version == VERSION => {
                let text = key("Shoko {version} is already here. Setup can put in a fresh copy.");
                (fill(text, &[("version", &VERSION)]), tr("Reinstall"))
            }
            Some(e) => {
                let text = key("Replaces Shoko {old} with {new}. Your choices stay the same.");
                (fill(text, &[("old", &e.version), ("new", &VERSION)]), tr("Update||button"))
            }
            None => (
                tr("Open, unpack and make archives. For your account only, no admin needed.").into(),
                tr("Install||button"),
            ),
        };
        self.words(ui.painter(), full, age, "Shoko 書庫", &about);
        let [options, go] = pair(ui, full, [tr("Options"), action]);
        if button_at(ui, options, tr("Options"), Kind::Plain, true, buttons) {
            self.go(Screen::Options);
        } else if button_at(ui, go, action, Kind::Primary, true, buttons - 0.15) || (buttons > 1.0 && enter(ui)) {
            self.start();
        }
    }

    fn options(&mut self, ui: &mut Ui, full: Rect, age: f32) {
        let k = |i: f32| ease_out((age - 0.05 * i) / 0.4);
        let x = full.center().x;
        centered(ui.painter(), pos2(x, 130.0), tr("Options"), bold(24.0), alpha(theme().ink, k(0.0)), 600.0);
        let row = |y: f32, h: f32| Rect::from_center_size(pos2(x, y), vec2(500.0, h));
        let folder = row(186.0, 48.0);
        let wide = room(ui, tr("Change"), 84.0);
        let p = ui.painter();
        p.rect_filled(folder, 10.0, alpha(theme().bg, k(1.0)));
        p.rect_stroke(folder, 10.0, Stroke::new(1.0, alpha(theme().line, k(1.0))), StrokeKind::Inside);
        line(
            p,
            folder.left_top() + vec2(14.0, 14.0),
            tr("Install in||a folder"),
            font(12.0),
            alpha(theme().faint, k(1.0)),
            200.0,
        );
        // Pictures of the self-test show an ordinary folder.
        let dir = if self.test.is_some() {
            r"C:\Users\you\AppData\Local\Programs\Shoko".into()
        } else {
            self.places.dir.display().to_string()
        };
        line(p, folder.left_top() + vec2(14.0, 33.0), &dir, font(13.5), alpha(theme().ink, k(1.0)), 464.0 - wide);
        let change = Rect::from_center_size(folder.right_center() - vec2(8.0 + wide / 2.0, 0.0), vec2(wide, 34.0));
        // The copy in Shoko's own folder cannot move itself.
        if self.mode != Mode::Change && button_at(ui, change, tr("Change"), Kind::Plain, true, k(1.0)) {
            let picker = rfd::FileDialog::new().set_title(tr("Install Shoko in"));
            if let Some(dir) = picker.pick_folder() {
                // Always a folder of its own.
                let own = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("shoko"));
                self.places.dir = if own { dir } else { dir.join("Shoko") };
            }
        }
        let o = &mut self.options;
        let toggles = [
            (tr("Right-click menu"), &mut o.menu),
            (tr("Offer Shoko under \"Open with\""), &mut o.open_with),
            (tr("Start menu shortcut"), &mut o.start_menu),
            (tr("Desktop shortcut"), &mut o.desktop),
        ];
        for (i, (label, on)) in toggles.into_iter().enumerate() {
            toggle_at(ui, row(240.0 + 36.0 * i as f32, 34.0), label, on, k(2.0 + i as f32));
        }
        let (back, action) = match (self.mode, &self.existing) {
            (Mode::Change, _) => (tr("Cancel"), tr("Save")),
            (_, Some(_)) => (tr("Back"), tr("Update||button")),
            _ => (tr("Back"), tr("Install||button")),
        };
        let [left, right] = pair(ui, full, [back, action]);
        if button_at(ui, left, back, Kind::Plain, true, k(4.0)) {
            match self.mode {
                Mode::Change => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
                _ => self.go(Screen::Welcome),
            }
        } else if button_at(ui, right, action, Kind::Primary, true, k(5.0)) {
            self.start();
        }
    }

    fn working(&self, ui: &mut Ui, full: Rect, age: f32) {
        let title = match (self.uninstall, &self.existing) {
            (true, _) => tr("Removing Shoko"),
            (_, Some(_)) => tr("Updating Shoko"),
            _ => tr("Installing Shoko"),
        };
        self.words(ui.painter(), full, age + 0.2, title, self.step());
        let bar = Rect::from_center_size(pos2(full.center().x, 366.0), vec2(360.0, 8.0));
        progress(ui.painter(), bar, self.shown, ease_out(age / 0.4));
    }

    fn done(&mut self, ui: &mut Ui, full: Rect, age: f32) {
        let buttons = (age - 0.6) / 0.45;
        if self.uninstall {
            let about = match self.places.copies.exists() {
                true => fill("Open or unverified copies may remain in {folder}.", &[("folder", &r"%TEMP%\Shoko")]),
                false => tr("Everything it added has been removed.").into(),
            };
            self.words(ui.painter(), full, age, tr("Shoko is gone"), &about);
            let rect = Rect::from_center_size(pos2(full.center().x, 406.0), vec2(room(ui, tr("Close"), 150.0), 44.0));
            if button_at(ui, rect, tr("Close"), Kind::Primary, true, buttons) || (buttons > 1.0 && enter(ui)) {
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        if self.mode == Mode::Update {
            let about = fill("This is Shoko {version}.", &[("version", &VERSION)]);
            self.words(ui.painter(), full, age - 0.2, tr("Shoko is up to date"), &about);
            if age > 1.6 {
                self.mode = Mode::Ask;
                self.open_shoko(ui);
            }
            return;
        }
        let about = match (self.options.menu, self.options.open_with) {
            (true, _) => tr("Right-click a file and choose \"Show more options\" to find it."),
            _ => tr("Open it and drop some files on the window."),
        };
        self.words(ui.painter(), full, age - 0.2, tr("Shoko is ready"), about);
        if let Some(old) = &self.stays {
            let text = key("The old one was still open, so it stays in {folder}. You can delete that folder.");
            let text = fill(text, &[("folder", &old.display())]);
            let color = alpha(theme().muted, ease_out((age - 0.4) / 0.5));
            centered(ui.painter(), pos2(full.center().x, 356.0), &text, font(13.0), color, 640.0);
        }
        let [close, default, start] =
            row(ui, full, 10.0, [(tr("Close"), 120.0), (tr("Make it the default"), 208.0), (tr("Open Shoko"), 148.0)]);
        if button_at(ui, close, tr("Close"), Kind::Plain, true, buttons) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
        if button_at(ui, default, tr("Make it the default"), Kind::Plain, self.options.open_with, buttons - 0.1) {
            shoko_shell::open(shoko_shell::DEFAULT_APPS);
        }
        let open = button_at(ui, start, tr("Open Shoko"), Kind::Primary, true, buttons - 0.2);
        if open || (buttons > 1.2 && enter(ui) && self.test.is_none()) {
            self.open_shoko(ui);
        }
    }

    fn open_shoko(&mut self, ui: &Ui) {
        let mut shoko = std::process::Command::new(self.places.exe());
        match shoko_shell::quietly(|| shoko.current_dir(&self.places.dir).spawn()) {
            Ok(_) => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            Err(e) => {
                self.elsewhere = false;
                self.go(Screen::Failed(fill("{file} didn't start ({why}).", &[("file", &EXE), ("why", &e)])));
            }
        }
    }

    fn failed(&mut self, ui: &mut Ui, full: Rect, age: f32, why: &str) {
        self.words(ui.painter(), full, age, tr("That didn't work"), why);
        let [close, again] = pair(ui, full, [tr("Close"), tr("Try again")]);
        if button_at(ui, close, tr("Close"), Kind::Plain, true, (age - 0.3) / 0.4) {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
        if button_at(ui, again, tr("Try again"), Kind::Primary, true, (age - 0.4) / 0.4) {
            self.go(if self.elsewhere { Screen::Options } else { Screen::Welcome });
        }
    }
}

/// Where the left and the right of two buttons go.
fn pair(ui: &Ui, full: Rect, labels: [&str; 2]) -> [Rect; 2] {
    row(ui, full, 12.0, labels.map(|l| (l, 148.0)))
}

/// Buttons side by side in the middle, each with its label and least width.
fn row<const N: usize>(ui: &Ui, full: Rect, gap: f32, buttons: [(&str, f32); N]) -> [Rect; N] {
    let wide = buttons.map(|(label, least)| room(ui, label, least));
    let mut x = full.center().x - (wide.iter().sum::<f32>() + gap * (N as f32 - 1.0)) / 2.0;
    wide.map(|w| {
        let rect = Rect::from_min_size(pos2(x, 384.0), vec2(w, 44.0));
        x += w + gap;
        rect
    })
}

/// One sheet of paper on its way into a drawer. `k` goes from 0 (far away) to 1 (inside).
fn sheet(p: &Painter, full: Rect, chest: Rect, i: usize, k: f32, drawer: usize) {
    let noise = |n: usize| ((i * 37 + n * 61) % 100) as f32 / 100.0;
    let side = if i.is_multiple_of(2) { -1.0 } else { 1.0 };
    let from = pos2(full.center().x + side * (430.0 + 60.0 * noise(1)), 40.0 + 250.0 * noise(2));
    let to = pos2(chest.center().x, chest.top() + chest.height() * Chest::DRAWERS[drawer.min(1)]);
    let bend = pos2(full.center().x + side * (110.0 + 120.0 * noise(3)), 10.0 + 70.0 * noise(4));
    let k = k * k * (3.0 - 2.0 * k);
    let curve = |a: f32, b: f32, c: f32| a * (1.0 - k) * (1.0 - k) + 2.0 * b * k * (1.0 - k) + c * k * k;
    let at = pos2(curve(from.x, bend.x, to.x), curve(from.y, bend.y, to.y));
    // Turns flat as it arrives and slips into the drawer.
    let turn = egui::emath::Rot2::from_angle(side * (1.0 - k) * (1.5 + 3.0 * noise(5)));
    let half = vec2(15.0 + 22.0 * k, 20.0 * (1.0 - 0.85 * k.powi(4)));
    let seen = clamp01((1.0 - k) * 12.0);
    let quad = |move_by: f32| -> Vec<Pos2> {
        let corner = |x: f32, y: f32| at + turn * vec2(half.x * x, half.y * y) + vec2(0.0, move_by);
        vec![corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)]
    };
    p.add(Shape::convex_polygon(quad(5.0), Color32::from_black_alpha((70.0 * seen) as u8), Stroke::NONE));
    p.add(Shape::convex_polygon(quad(0.0), alpha(mix(theme().paper, Color32::WHITE, 0.3), seen), Stroke::NONE));
    for y in [-0.5, -0.1, 0.3] {
        let end = if y > 0.2 { 0.1 } else { 0.6 };
        let mark = [at + turn * vec2(-0.6 * half.x, y * half.y), at + turn * vec2(end * half.x, y * half.y)];
        p.line_segment(mark, Stroke::new(1.5, alpha(theme().faint, 0.7 * seen)));
    }
}

/// A round seal reading 済, "done", pressed on at time zero.
fn seal(p: &Painter, center: Pos2, age: f32) {
    if age <= 0.0 {
        return;
    }
    let k = ease_out(age / 0.22);
    let size = 1.0 + 1.3 * (1.0 - k);
    let ring = clamp01((age - 0.2) / 0.6);
    if ring > 0.0 && ring < 1.0 {
        p.circle_stroke(
            center,
            30.0 + 46.0 * ease_out(ring),
            Stroke::new(3.0 * (1.0 - ring), alpha(theme().accent_ink, 0.8 * (1.0 - ring))),
        );
    }
    p.circle_filled(center + vec2(0.0, 3.0), 30.0 * size, alpha(Color32::BLACK, 0.4 * k));
    p.circle_filled(center, 30.0 * size, alpha(theme().paper, k));
    p.circle_stroke(center, 25.5 * size, Stroke::new(2.6 * size, alpha(theme().accent, k)));
    let galley = p.layout_no_wrap("済".into(), bold(27.0 * size), alpha(theme().accent, k));
    let angle = -0.2f32;
    // Centred on the ink itself, since fonts leave uneven space around it.
    let ink = galley.mesh_bounds.center().to_vec2();
    let at = center - egui::emath::Rot2::from_angle(angle) * ink;
    p.add(TextShape::new(at, galley, theme().accent).with_angle(angle));
}

impl eframe::App for Setup {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme().bg.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        if !std::mem::replace(&mut self.cornered, true)
            && let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(frame)
            && let raw_window_handle::RawWindowHandle::Win32(window) = handle.as_raw()
        {
            win::leave_a_row_free(window.hwnd.get());
            win::round_corners(window.hwnd.get());
        }
        let now = self.now();
        let dt = (now - self.last).clamp(0.0, 0.1);
        self.last = now;
        self.tick(now, dt);
        let full = ui.max_rect();
        ui.painter().rect_filled(full, 0.0, theme().bg);
        // Anywhere without a control moves the window.
        if ui.interact(full, ui.scope_id().with("drag"), Sense::drag()).drag_started() {
            ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
        }
        self.scene(ui.painter(), full, now);
        self.title_bar(ui, full);
        // The first words wait for the chest to land.
        let age = match (self.motion, self.since == 0.0) {
            (false, _) => 9.0,
            (_, true) => now - 0.9,
            _ => now - self.since,
        };
        match self.screen.clone() {
            Screen::Welcome => self.welcome(ui, full, age),
            Screen::Options => self.options(ui, full, age),
            Screen::Working => self.working(ui, full, age),
            Screen::Done => self.done(ui, full, age),
            Screen::Failed(why) => self.failed(ui, full, age, &why),
        }
        if self.test.is_some() {
            self.run_test(ui.ctx(), now);
        }
        if now < 3.0 || now - self.since < 3.0 || self.job.is_some() || self.test.is_some() {
            ui.ctx().request_repaint();
        }
    }
}

// ---------------------------------------------------------------- self-test

struct Test {
    dir: PathBuf,
    step: usize,
    at: f32,
    asked: usize,
    saved: Arc<AtomicUsize>,
    log: Vec<String>,
    /// When this step's picture was asked for. The screen changes only after it is taken.
    taken: Option<f32>,
}

impl Setup {
    /// Clicks through installing and removing, with a picture of each screen.
    fn run_test(&mut self, ctx: &egui::Context, now: f32) {
        let Some(test) = &self.test else { return };
        let waited = now - test.at;
        let idle = self.screen != Screen::Working;
        // Each step: when it is due, the picture to take, then what to do.
        let due = match test.step {
            0 => now > 0.6,
            1 => waited > 1.9,
            2 | 8 => waited > 0.8,
            3 | 9 => self.shown > 0.35 || waited > 9.0,
            4 => self.shown > 0.75 || waited > 9.0,
            5 | 10 => idle && now - self.since > 0.45,
            6 | 11 => waited > 1.5,
            7 => waited > 1.0,
            _ => test.saved.load(Relaxed) >= test.asked || waited > 10.0,
        };
        if !due && test.taken.is_none() {
            return;
        }
        let names = [
            "0 intro",
            "1 welcome",
            "2 options",
            "3 installing",
            "4 installing",
            "5 seal",
            "6 ready",
            "7 remove",
            "",
            "9 removing",
            "",
            "11 removed",
        ];
        let step = test.step;
        if let Some(at) = test.taken {
            if now - at < 0.2 {
                return;
            }
        } else if let Some(name) = names.get(step).filter(|n| !n.is_empty()) {
            self.picture(ctx, name);
            if let Some(test) = &mut self.test {
                test.taken = Some(now);
            }
            return;
        }
        match step {
            1 => self.go(Screen::Options),
            2 | 7 => self.start(),
            6 => {
                self.check_installed();
                self.uninstall = true;
                self.go(Screen::Welcome);
            }
            11 => self.check_removed(),
            12 => self.finish_test(),
            _ => {}
        }
        if let Some(test) = &mut self.test {
            test.step += 1;
            test.at = now;
            test.taken = None;
        }
    }

    fn picture(&mut self, ctx: &egui::Context, name: &str) {
        let Some(test) = &mut self.test else { return };
        test.asked += 1;
        let (path, saved) = (test.dir.join(format!("{name}.bmp")), test.saved.clone());
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(egui::ScreenshotCallback::new(move |image| {
            let _ = save_bmp(&path, &image);
            saved.fetch_add(1, Relaxed);
        })));
    }

    fn check(&mut self, ok: bool, what: &str) {
        if let Some(test) = &mut self.test {
            test.log.push(format!("{} {what}", if ok { "ok  " } else { "FAIL" }));
        }
    }

    fn check_installed(&mut self) {
        let places = self.places.clone();
        let exe = places.exe();
        if let Screen::Failed(why) = self.screen.clone() {
            self.check(false, &why);
        }
        self.check(std::fs::read(&exe).ok() == install::payload().ok(), "Shoko.exe is the packed one");
        self.check(places.dir.join(install::UNINSTALLER).is_file(), "uninstaller");
        self.check(install::opens(&places.start_menu.join("Shoko.lnk"), &exe), "Start menu shortcut");
        self.check(!places.desktop.join("Shoko.lnk").exists(), "no desktop shortcut unless asked");
        self.check(
            install::installed(&places).is_some_and(|i| i.version == VERSION && i.dir == places.dir),
            "registered",
        );
        let menus = places.menus();
        let first = |key: &str| win::reg_get(&format!(r"{key}\shell\1\command"), "");
        self.check(menus.iter().all(|(key, _)| first(key).is_some_and(|c| c.contains("\" --"))), "right-click menus");
        let again = Options::current(&places);
        self.check(
            again.menu && again.open_with && again.start_menu && !again.desktop,
            "an update would keep the choices",
        );
    }

    fn check_removed(&mut self) {
        let places = self.places.clone();
        if let Screen::Failed(why) = self.screen.clone() {
            self.check(false, &why);
        }
        self.check(!places.dir.exists(), "folder gone");
        self.check(!places.start_menu.join("Shoko.lnk").exists(), "shortcut gone");
        self.check(win::reg_get(&places.uninstall_key(), "DisplayName").is_none(), "unregistered");
        self.check(places.menus().iter().all(|(key, _)| win::reg_get(key, "MUIVerb").is_none()), "menus gone");
    }

    fn finish_test(&mut self) {
        let Some(test) = &self.test else { return };
        win::reg_delete(self.places.root.trim_end_matches('\\'));
        let failed = test.log.iter().any(|l| l.starts_with("FAIL")) || test.log.is_empty();
        let _ = std::fs::write(test.dir.join("result.txt"), test.log.join("\n"));
        std::process::exit(i32::from(failed));
    }
}

#[cfg(test)]
#[path = "app_test.rs"]
mod tests;
