// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What the user chose, kept as plain text in settings.txt, and the page to change it.

use crate::jobs;
use crate::spool::data_dir;
use crate::updates::{self, State, Updates};
use egui::{Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use shoko_core::{CreateOptions, Destination, ExtractOptions};
use shoko_look::*;
use shoko_problems::{Detail, Problem, note};
use shoko_words::{Lang, fill, key, tr};
use std::path::{Path, PathBuf};

pub const FORMATS: [&str; 4] = [key("Zip, for anyone"), key("7z, for many"), key("Fast, for you"), key("Shoko, small")];
/// Safe for Discord and e-mail up to the USB sticks that can't hold bigger files.
pub const PARTS: [&str; 6] = [key("One file"), key("10 MB"), key("25 MB"), key("100 MB"), key("1 GB"), key("4 GB")];
pub const PART_MB: [u64; 6] = [0, 10, 25, 100, 1000, 4000];
pub const LEVELS: [&str; 3] = [key("Speed"), key("Balance"), key("Small size")];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// Place in `THEMES`, or `None` to follow Windows.
    pub theme: Option<usize>,
    /// Loose files get a folder of their own.
    pub tidy: bool,
    /// Show the files once they are unpacked.
    pub reveal: bool,
    /// Archives go to the Recycle Bin once everything came out.
    pub bin: bool,
    /// Place in `Pack::ALL`.
    pub pack: usize,
    pub level: usize,
    pub recent: bool,
    pub updates: bool,
    /// When GitHub last answered, in seconds since 1970.
    pub checked: u64,
    /// A version the user does not want.
    pub skip: String,
    pub window: Option<shoko_shell::Placement>,
    /// `None` for the one Windows uses.
    pub language: Option<Lang>,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            theme: Some(0),
            tidy: true,
            reveal: false,
            bin: false,
            pack: 0,
            level: 1,
            recent: true,
            updates: true,
            checked: 0,
            skip: String::new(),
            window: None,
            language: None,
        }
    }
}

fn file() -> Option<PathBuf> {
    data_dir("APPDATA").map(|d| d.join("settings.txt"))
}

/// Written beside the file and flushed first, so the file is always the old one or the new one, never half of it.
pub fn write_beside(file: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let _held = shoko_core::hold_folders(jobs::parent(file), true)?;
    match file.symlink_metadata() {
        Ok(m) if m.is_file() && !shoko_core::is_link(&m) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    }
    let temp = file.with_extension(format!("{}.new", crate::app::stamp()));
    {
        let mut out = std::fs::File::create_new(&temp)?;
        out.write_all(text.as_bytes())?;
        out.sync_all()?;
    }
    std::fs::rename(&temp, file).inspect_err(|_| drop(std::fs::remove_file(&temp)))
}

/// The settings as one window has them, beside the file that all windows share.
pub struct Shared {
    now: Settings,
    /// What the file said last. Whatever differs from it was changed here and isn't saved yet.
    saved: Settings,
    file: Option<PathBuf>,
}

impl std::ops::Deref for Shared {
    type Target = Settings;
    fn deref(&self) -> &Settings {
        &self.now
    }
}

impl Shared {
    pub fn load() -> Shared {
        Shared::at(file())
    }

    pub fn at(file: Option<PathBuf>) -> Shared {
        // Something may hold the file for a moment. Without it, a look and habits nobody chose would show up.
        let read = |wait: u64| {
            std::thread::sleep(std::time::Duration::from_millis(wait));
            Settings::read(file.as_deref()?).ok()
        };
        let saved = if file.is_some() { [0, 50, 100, 200].into_iter().find_map(read) } else { None };
        let saved = saved.unwrap_or_default();
        Shared { now: saved.clone(), saved, file }
    }

    #[cfg(test)]
    pub fn made_up(now: Settings) -> Shared {
        Shared { saved: now.clone(), now, file: None }
    }

    /// Uses `new` and saves it. False if that didn't work: then this window still keeps to it, the file stays as it
    /// is, and the next time all of it is tried again.
    pub fn keep(&mut self, new: Settings) -> bool {
        self.now = new;
        if !self.refresh() {
            return false;
        }
        let done = self.file.as_deref().is_some_and(|f| self.now.save(f));
        if done {
            self.saved = self.now.clone();
        }
        done
    }

    /// Takes over what another window saved. False if the file can't be read now, which changes nothing.
    pub fn refresh(&mut self) -> bool {
        let read = self.file.as_deref().map(Settings::read);
        match read {
            Some(Ok(saved)) => {
                self.now = self.now.clone().over(&self.saved, saved.clone());
                self.saved = saved;
                true
            }
            Some(Err(e)) => {
                note(Problem::SettingsSave, &e);
                false
            }
            None => false,
        }
    }
}

impl Settings {
    /// Without a file, everything is as at the start. Any other error is one: the file is there and says something.
    fn read(path: &Path) -> std::io::Result<Settings> {
        match std::fs::read_to_string(path) {
            Ok(text) => Ok(Self::parse(&text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    pub fn remember_window(place: shoko_shell::Placement) {
        let Some(path) = file() else { return };
        let Ok(_held) = shoko_core::hold_folders(jobs::parent(&path), true) else { return };
        let mut current = match Self::read(&path) {
            Ok(current) => current,
            Err(e) => return note(Problem::SettingsSave, &e),
        };
        if current.window != Some(place) {
            current.window = Some(place);
            current.save(&path);
        }
    }

    /// False if it could not be saved.
    fn save(&self, file: &Path) -> bool {
        write_beside(file, &self.text()).inspect_err(|e| note(Problem::SettingsSave, e)).is_ok()
    }

    /// What changed since `before`, and for the rest what `now` says.
    pub fn over(self, before: &Settings, now: Settings) -> Settings {
        fn pick<T: PartialEq>(new: T, before: &T, now: T) -> T {
            if new == *before { now } else { new }
        }
        Settings {
            theme: pick(self.theme, &before.theme, now.theme),
            tidy: pick(self.tidy, &before.tidy, now.tidy),
            reveal: pick(self.reveal, &before.reveal, now.reveal),
            bin: pick(self.bin, &before.bin, now.bin),
            pack: pick(self.pack, &before.pack, now.pack),
            level: pick(self.level, &before.level, now.level),
            recent: pick(self.recent, &before.recent, now.recent),
            updates: pick(self.updates, &before.updates, now.updates),
            checked: pick(self.checked, &before.checked, now.checked),
            skip: pick(self.skip, &before.skip, now.skip),
            window: pick(self.window, &before.window, now.window),
            language: pick(self.language, &before.language, now.language),
        }
    }

    /// Anything missing or unreadable keeps its default.
    fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let (key, value) = (key.trim(), value.trim());
            let flag = |now: bool| value.parse().unwrap_or(now);
            let choice = |now: usize, of: usize| value.parse().ok().filter(|&n| n < of).unwrap_or(now);
            match key {
                "theme" if value == "Windows" => s.theme = None,
                "theme" => s.theme = THEMES.iter().position(|t| t.name == value).or(s.theme),
                "tidy" => s.tidy = flag(s.tidy),
                "reveal" => s.reveal = flag(s.reveal),
                "bin" => s.bin = flag(s.bin),
                "format" => s.pack = choice(s.pack, FORMATS.len()),
                "level" => s.level = choice(s.level, 3),
                "recent" => s.recent = flag(s.recent),
                "updates" => s.updates = flag(s.updates),
                "checked" => s.checked = value.parse().unwrap_or(0),
                "skip" => s.skip = value.to_owned(),
                "language" => s.language = Lang::from_tag(value),
                "window" => {
                    s.window = value
                        .split_whitespace()
                        .take(7)
                        .map(str::parse::<i32>)
                        .collect::<Result<Vec<_>, _>>()
                        .ok()
                        .and_then(|p| p.try_into().ok())
                        .filter(|p| shoko_shell::valid_place(*p));
                }
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        let theme = self.theme.and_then(|i| THEMES.get(i)).map_or("Windows", |t| t.name);
        let Settings { tidy, reveal, bin, pack, level, recent, updates, checked, skip, .. } = self;
        let language = self.language.map_or("Windows", Lang::tag);
        let window = self
            .window
            .map(|[x, y, w, h, big, small]| format!("window={x} {y} {w} {h} {big} {small}\n"))
            .unwrap_or_default();
        format!(
            "theme={theme}\ntidy={tidy}\nreveal={reveal}\nbin={bin}\nformat={pack}\nlevel={level}\nrecent={recent}\n\
             updates={updates}\nchecked={checked}\nskip={skip}\nlanguage={language}\n{window}"
        )
    }

    /// Place in `THEMES`. Windows' own choice only matters when following it.
    pub fn look(&self, windows_is_dark: bool) -> usize {
        self.theme.unwrap_or_else(|| THEMES.iter().position(|t| t.dark == windows_is_dark).unwrap_or(0))
    }

    pub fn extract(&self) -> ExtractOptions {
        let destination = if self.tidy { Destination::Smart } else { Destination::Direct };
        ExtractOptions { destination, ..Default::default() }
    }
}

/// Place in `LEVELS` to compression levels.
pub fn effort(level: usize) -> CreateOptions {
    CreateOptions {
        zip_level: [1, 6, 9][level],
        zstd_level: [1, 3, 15][level],
        lzma_level: [3, 5, 9][level],
        strong: level == 2,
        ..Default::default()
    }
}

// ---------------------------------------------------------------- the page

/// The setup program, which Shoko's folder keeps as its uninstaller.
fn setup() -> Option<PathBuf> {
    let path = std::env::current_exe().ok()?.with_file_name("Uninstall Shoko.exe");
    path.is_file().then_some(path)
}

/// Opens a web page, or one of Windows' settings.
#[track_caller]
pub fn open(page: &str) {
    if !shoko_shell::open(page) {
        note(Problem::PageOpen, Detail::None);
    }
}

struct Page<'a> {
    ui: &'a mut Ui,
    /// What stands beside the next button is news.
    loud: bool,
}

impl Page<'_> {
    fn row(&mut self, height: f32) -> Rect {
        self.ui.allocate_exact_size(vec2(self.ui.available_width(), height), Sense::hover()).0
    }

    fn title(&mut self, text: &str) {
        let r = self.row(50.0);
        line(&*self.ui, pos2(r.left(), r.bottom() - 16.0), text, bold(16.0), theme().ink, r.width());
    }

    fn about(&mut self, text: &str) {
        let width = self.ui.available_width() - 60.0;
        let galley = self.ui.painter().layout(text.into(), font(12.5), theme().muted, width);
        let r = self.row(galley.size().y + 8.0);
        self.ui.painter().galley(r.min, galley, theme().muted);
        self.ui.words(r, text, &font(12.5));
    }

    fn toggle(&mut self, label: &str, on: &mut bool) {
        let r = self.row(36.0);
        toggle_at(self.ui, r, label, on, 1.0);
    }

    fn choice(&mut self, label: &str, labels: &[&str], chosen: &mut usize) {
        let r = self.row(44.0);
        let side = column(self.ui, &[tr("Format"), tr("Aim for")], 92.0);
        voice::about(self.ui, label);
        say(self.ui.painter(), pos2(r.left(), r.center().y), label, font(14.0), theme().ink, side - 2.0);
        let rect = Rect::from_min_max(pos2(r.left() + side, r.top() + 4.0), pos2(r.right(), r.bottom() - 4.0));
        self.ui.painter().rect_stroke(rect, 9.0, Stroke::new(1.0, theme().line), StrokeKind::Outside);
        choice_at(self.ui, rect, labels, chosen);
    }

    /// Every language by its own name, in two rows.
    fn languages(&mut self, chosen: &mut Option<Lang>) {
        let r = self.row(84.0);
        let rect = Rect::from_min_max(r.min + vec2(0.0, 4.0), r.max - vec2(0.0, 4.0));
        self.ui.painter().rect_stroke(rect, 9.0, Stroke::new(1.0, theme().line), StrokeKind::Outside);
        let all: Vec<Option<Lang>> = std::iter::once(None).chain(Lang::ALL.map(Some)).collect();
        let names: Vec<&str> = all.iter().map(|l| l.map_or(tr("Same as Windows"), Lang::name)).collect();
        letters(self.ui.ctx(), names.iter().copied());
        let now = all.iter().position(|l| l == chosen).unwrap_or(0);
        for (row, names) in names.chunks(4).enumerate() {
            let place = Rect::from_min_size(rect.min + vec2(0.0, 38.0 * row as f32), vec2(rect.width(), 38.0));
            // The other row has it.
            let before = now.checked_sub(4 * row).filter(|n| *n < 4).unwrap_or(usize::MAX);
            let mut here = before;
            voice::about(self.ui, tr("Language"));
            choice_at(self.ui, place, names, &mut here);
            if here != before {
                *chosen = all[4 * row + here];
            }
        }
    }

    /// Text with a button on the right. True when pressed.
    fn button(&mut self, label: &str, button: &str, kind: Kind, enabled: bool) -> bool {
        let r = self.row(44.0);
        let wide = room(self.ui, button, 132.0);
        let (at, room) = (pos2(r.left(), r.center().y), r.width() - wide - 18.0);
        match self.loud {
            true => say(&Loud(self.ui), at, label, font(14.0), theme().ink, room),
            false => say(&*self.ui, at, label, font(14.0), theme().ink, room),
        };
        let rect = Rect::from_min_size(pos2(r.right() - wide, r.top() + 4.0), vec2(wide, 36.0));
        button_at(self.ui, rect, button, kind, enabled, 1.0)
    }

    fn themes(&mut self, chosen: &mut Option<usize>) {
        let gap = 10.0;
        let across = if self.ui.available_width() > 560.0 { 4 } else { 3 };
        let all: Vec<Option<usize>> = std::iter::once(None).chain((0..THEMES.len()).map(Some)).collect();
        for part in all.chunks(across) {
            let r = self.row(112.0);
            let width = (r.width() - gap * (across - 1) as f32) / across as f32;
            for (i, &which) in part.iter().enumerate() {
                let at = r.min + vec2(i as f32 * (width + gap), 0.0);
                self.tile(Rect::from_min_size(at, vec2(width, 102.0)), which, chosen);
            }
        }
    }

    fn tile(&mut self, r: Rect, which: Option<usize>, chosen: &mut Option<usize>) {
        let t = which.map_or(&THEMES[0], |i| &THEMES[i]);
        let (name, about) = if which.is_some() { (t.name, tr(t.about)) } else { (tr("Automatic"), tr("Like Windows")) };
        let hit = self.ui.interact(r, self.ui.scope_id().with(("theme", which)), Sense::click());
        hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, *chosen == which, name));
        if hit.clicked() {
            *chosen = which;
        }
        let p = self.ui.painter();
        p.rect_filled(r, 10.0, t.bg);
        if which.is_some() {
            // Above the words.
            scene_as(p, r.shrink(2.0).with_max_y(r.bottom() - 46.0), t, 1.0, SETTLED, 0.26);
        }
        if which.is_none()
            && let Some(light) = THEMES.iter().find(|t| !t.dark)
        {
            // Half dark, half light, above the words.
            let half = Rect::from_min_max(pos2(r.center().x, r.top()), pos2(r.right(), r.bottom() - 46.0));
            p.rect_filled(half, egui::CornerRadius { nw: 0, ne: 10, sw: 0, se: 0 }, light.bg);
        }
        let chest = Rect::from_center_size(pos2(r.center().x, r.top() + 30.0), vec2(34.0, 34.0));
        Chest::default().paint_as(p, chest, t);
        centered(p, pos2(r.center().x, r.bottom() - 34.0), name, bold(13.5), t.ink, r.width());
        centered(p, pos2(r.center().x, r.bottom() - 16.0), about, font(12.0), t.muted, r.width());
        let (width, color) = match (*chosen == which, hit.hovered() || hit.has_focus()) {
            (true, _) => (2.5, theme().accent_ink),
            (_, true) => (1.5, theme().faint),
            _ => (1.0, theme().line),
        };
        p.rect_stroke(r, 10.0, Stroke::new(width, color), StrokeKind::Inside);
    }
}

/// What the page was left for.
#[derive(Clone, Copy, PartialEq)]
pub enum Leave {
    Done,
    Problems,
}

pub fn page(ui: &mut Ui, s: &mut Settings, updates: &mut Updates, active: bool) -> Option<Leave> {
    let full = ui.max_rect();
    let width = (full.width() - 64.0).min(640.0);
    let left = full.center().x - width / 2.0;
    let head = pos2(left, full.top() + 36.0);
    line(ui, head, tr("Settings"), bold(24.0), theme().ink, 300.0);
    let wide = room(ui, tr("Done"), 92.0);
    let done = Rect::from_min_size(pos2(left + width - wide, head.y - 18.0), vec2(wide, 36.0));
    let mut close = button_at(ui, done, tr("Done"), Kind::Primary, true, 1.0);
    close |= active && ui.input(|i| i.key_pressed(egui::Key::Escape));
    let mut leave = close.then_some(Leave::Done);

    let area = Rect::from_min_max(pos2(left, full.top() + 66.0), pos2(full.right() - 4.0, full.bottom()));
    ui.scope_builder(UiBuilder::new().max_rect(area).id_salt("settings page"), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.set_max_width(width);
            let mut p = Page { ui, loud: false };
            p.title(tr("Theme"));
            p.themes(&mut s.theme);

            p.title(tr("Language"));
            p.languages(&mut s.language);

            p.title(tr("Unpacking"));
            p.toggle(tr("Keep loose files together in their own folder"), &mut s.tidy);
            p.toggle(tr("Show the files when it's done"), &mut s.reveal);

            p.toggle(tr("Move the archive to the Recycle Bin when it's done"), &mut s.bin);
            p.about(tr("Only if every file came out fine. Otherwise the archive stays."));

            p.title(tr("New archives"));
            p.choice(tr("Format"), &FORMATS.map(tr), &mut s.pack);
            p.choice(tr("Aim for"), &LEVELS.map(tr), &mut s.level);
            p.about(tr("New archives start with these. The right-click Compress actions use \"Aim for\" too."));

            p.title(tr("Updates"));
            update_rows(&mut p, updates);
            p.toggle(tr("Check twice a day"), &mut s.updates);
            p.about(tr(
                "While Shoko is open, it asks GitHub for the newest version. Your files are never part of that.",
            ));

            p.title(tr("Privacy"));
            p.toggle(tr("Remember recent archives"), &mut s.recent);

            p.title("Windows");
            if p.button(tr("Open archives with Shoko"), tr("Default apps||Windows' settings page"), Kind::Plain, true) {
                open(shoko_shell::DEFAULT_APPS);
            }
            let setup = setup();
            if p.button(tr("Right-click menu and shortcuts"), tr("Change"), Kind::Plain, setup.is_some())
                && let Some(setup) = setup
            {
                let started = shoko_shell::quietly(|| std::process::Command::new(setup).arg("--change").spawn());
                if let Err(e) = started {
                    note(Problem::SetupStart, &e);
                }
            }

            p.title(tr("Problems"));
            if p.button(tr("What went wrong lately"), tr("Show"), Kind::Plain, true) {
                leave = Some(Leave::Problems);
            }
            p.about(tr("Never names of your files or folders, or anything you typed. It stays on this PC."));

            p.title(tr("About"));
            if p.button(tr("Shoko is free, made by invictus-1"), tr("Official page"), Kind::Plain, true) {
                open(updates::HOME);
            }
            p.about(tr("If you paid someone for it, the money didn't go to the people who made it."));
            p.about(tr("Free software under the GPLv3 with additional terms. It comes without any warranty."));
            p.row(32.0);
        });
    });
    leave
}

fn update_rows(p: &mut Page, updates: &mut Updates) {
    let mine = format!("Shoko {}", updates::VERSION);
    let now = |what: &str| format!("{mine}  ·  {what}");
    let check = tr("Check now");
    let (text, button, kind, enabled) = match &updates.state {
        State::Idle => (mine.clone(), check, Kind::Plain, true),
        State::Checking(_) => (now(tr("checking||for updates")), check, Kind::Plain, false),
        State::Newest => (now(tr("you have the newest version")), check, Kind::Plain, true),
        State::Nothing => (now(tr("no releases on GitHub yet")), check, Kind::Plain, true),
        State::Failed(why) => (why.clone(), tr("Try again"), Kind::Plain, true),
        State::Found(r) => {
            let with: [(&str, &dyn std::fmt::Display); 2] = [("new", &r.version), ("old", &updates::VERSION)];
            (fill("Shoko {new} is out. You have {old}.", &with), tr("Update now"), Kind::Primary, true)
        }
        State::Loading(_) | State::Ready(_) => {
            (tr("Downloading, then Shoko restarts").into(), tr("Update now"), Kind::Primary, false)
        }
    };
    p.loud = !matches!(updates.state, State::Idle);
    let pressed = p.button(&text, button, kind, enabled);
    p.loud = false;
    if pressed {
        let ctx = p.ui.ctx().clone();
        match &updates.state {
            State::Found(_) => updates.download(&ctx),
            _ => updates.check(&ctx, true),
        }
    }
    if let State::Loading(_) = &updates.state {
        let r = p.row(16.0);
        progress(&*p.ui, Rect::from_min_size(r.min, vec2(r.width(), 6.0)), updates.progress(), 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_and_bad_coordinates_start_centered() {
        for line in [
            "level=2",
            "window=0 0 1 1 0",
            "window=0 0 -300 680 1 1",
            "window=0 0 880 680 1 1 2",
            "window=0 0 880 680 1 -1",
        ] {
            assert_eq!(Settings::parse(line).window, None);
        }
        let later = Settings::parse("window=-1280 10 1000 600 1 1");
        let old = Settings::default();
        assert_eq!(old.clone().over(&old, later.clone()), later);
    }

    /// A settings file for one test.
    fn made_up(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shoko-{name}-{}-{}", std::process::id(), crate::app::stamp()));
        std::fs::create_dir(&dir).unwrap();
        let file = dir.join("settings.txt");
        assert!(Settings { theme: Some(2), bin: true, level: 2, ..Default::default() }.save(&file));
        file
    }

    #[test]
    fn a_held_file_costs_no_settings() {
        use std::os::windows::fs::OpenOptionsExt;
        let file = made_up("held");
        let before = std::fs::read(&file).unwrap();
        let mut here = Shared::at(Some(file.clone()));
        let held = std::fs::File::options().read(true).share_mode(0).open(&file).unwrap();
        assert!(!here.keep(Settings { reveal: true, ..here.clone() }), "said to the person");
        assert!(here.reveal && here.bin && here.theme == Some(2), "this window goes on as it was");
        assert!(!here.refresh());
        drop(held);
        assert_eq!(std::fs::read(&file).unwrap(), before);
        // The next change takes the first one along.
        assert!(here.keep(Settings { checked: 5, ..here.clone() }));
        let all = Settings { theme: Some(2), bin: true, level: 2, reveal: true, checked: 5, ..Default::default() };
        assert_eq!(Settings::read(&file).unwrap(), all);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_window_hears_what_another_one_changed() {
        let file = made_up("windows");
        let (mut a, mut b) = (Shared::at(Some(file.clone())), Shared::at(Some(file.clone())));
        assert!(a.keep(Settings { bin: false, recent: false, ..a.clone() }));
        assert!(b.bin && b.refresh());
        assert!(!b.bin && !b.recent && b.level == 2);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn two_windows_keep_each_others_choices() {
        let before = Settings::default();
        let other = Settings { bin: true, ..before.clone() };
        let mine = Settings { level: 2, ..before.clone() }.over(&before, other);
        assert_eq!(mine, Settings { bin: true, level: 2, ..before });
    }

    #[test]
    fn settings_survive_saving_and_nonsense() {
        let s = Settings {
            theme: None,
            tidy: false,
            reveal: true,
            bin: true,
            pack: 3,
            level: 0,
            recent: false,
            updates: false,
            checked: 5,
            skip: "1.2.3".into(),
            window: Some([-1200, 0, 1040, 680, 1, 1]),
            language: Some(Lang::Ja),
        };
        assert_eq!(Settings::parse(&s.text()), s);
        let named = Settings { theme: Some(3), ..Default::default() };
        assert_eq!(Settings::parse(&named.text()), named);
        assert_eq!(
            Settings::parse("theme=x\nlevel=9\nlanguage=tlh\nformat=-1\ntidy=maybe\nchecked=?\n=\n\0"),
            Settings::default()
        );
    }
}
