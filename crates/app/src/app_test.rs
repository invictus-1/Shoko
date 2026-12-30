// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The whole window without a screen: keys go in, and what it asks of Windows comes out.

use super::*;
use eframe::App as _;

#[path = "voice_test.rs"]
mod for_a_screen_reader;
#[path = "words_test.rs"]
mod in_every_language;

struct Desk {
    ctx: egui::Context,
    app: App,
    frame: eframe::Frame,
    time: f64,
    size: egui::Vec2,
    /// A folder for one test.
    dir: PathBuf,
}

impl Drop for Desk {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Desk {
    /// Never touches the settings or the recent archives of whoever runs the test.
    fn new(small: bool) -> Desk {
        // Two tests can read the same clock tick, so they are counted too.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("shoko-window-{}-{}-{n}", std::process::id(), stamp()));
        std::fs::create_dir(&dir).unwrap();
        let ctx = egui::Context::default();
        install(&ctx, 0);
        let settings = Settings { recent: false, updates: false, ..Default::default() };
        Desk {
            ctx,
            app: App::bare(Shared::made_up(settings), small),
            frame: eframe::Frame::_new_kittest(),
            time: 0.0,
            size: vec2(1000.0, 600.0),
            dir,
        }
    }

    fn input(&mut self, minimized: bool) -> egui::RawInput {
        self.time += 1.0 / 60.0;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), self.size)),
            time: Some(self.time),
            ..Default::default()
        };
        input.viewports.entry(egui::ViewportId::ROOT).or_default().minimized = Some(minimized);
        input
    }

    /// One frame of a window that is seen.
    fn draw(&mut self, events: Vec<egui::Event>) {
        drop(self.shapes(events));
    }

    /// The same, and what it is made of.
    fn shapes(&mut self, events: Vec<egui::Event>) -> Vec<egui::epaint::ClippedShape> {
        let input = egui::RawInput { events, ..self.input(false) };
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(input, |ui| {
            app.logic(ui.ctx(), frame);
            app.ui(ui, frame);
        });
        out.textures_delta.clear();
        out.shapes
    }

    /// The same for a minimized one, where nothing is drawn. Returns what it asked of Windows.
    fn unseen(&mut self) -> Vec<ViewportCommand> {
        let input = self.input(true);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_logic(&input, |ctx| app.logic(ctx, frame));
        out.viewport_commands.remove(&egui::ViewportId::ROOT).unwrap_or_default()
    }

    fn until(&mut self, what: &str, done: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !done(&self.app) {
            assert!(start.elapsed() < Duration::from_secs(20), "never: {what}");
            self.draw(vec![]);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn open(&mut self, path: PathBuf) {
        let ctx = self.ctx.clone();
        self.app.load(path, NameEncoding::Auto, None, &ctx);
        self.until("the list", |app| app.loading.is_none());
        assert!(self.app.browser.is_some());
    }

    fn key(&mut self, key: Key) {
        let modifiers = egui::Modifiers::NONE;
        self.draw(vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
    }

    fn file(&self, name: &str) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::write(&path, name).unwrap();
        path
    }

    fn zip(&self, name: &str, files: &[PathBuf]) -> PathBuf {
        let path = self.dir.join(name);
        shoko_core::create_zip(&path, files, &Default::default(), &Control::default()).unwrap();
        path
    }

    fn extract(&self, archive: PathBuf, conflict: Conflict) -> Task {
        let options = ExtractOptions { destination: Destination::Direct, conflict, ..Default::default() };
        Task::Extract { archives: vec![archive], into: self.dir.join("into"), options, bin: false }
    }

    fn names(&self) -> Vec<String> {
        self.app.browser.iter().flat_map(|b| b.tree.nodes.iter().skip(1).map(|n| n.name.clone())).collect()
    }
}

/// Runs one job without a window and says what is in `out` then.
fn unpacked(d: &Desk, task: Task) -> (Outcome, Vec<String>) {
    let job = Job::start(task);
    assert!(job.finishes_cleanly_within(Duration::from_secs(30)));
    let mut all = vec![];
    let mut look = vec![d.dir.join("out")];
    while let Some(folder) = look.pop() {
        for at in std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().path()) {
            if at.is_dir() {
                look.push(at);
            } else {
                all.push(at.strip_prefix(d.dir.join("out")).unwrap().display().to_string());
            }
        }
    }
    all.sort();
    (job.outcome().unwrap(), all)
}

#[test]
fn several_archives_into_one_folder_stay_apart() {
    let d = Desk::new(true);
    let (a, b) = (d.file("a.txt"), d.file("b.txt"));
    let archives = vec![d.zip("one.zip", &[a.clone(), b.clone()]), d.zip("two.zip", &[a, b])];
    let options = |destination| ExtractOptions { destination, ..Default::default() };
    let into = d.dir.join("out");
    for destination in [Destination::Direct, Destination::Smart, Destination::Own] {
        let (archives, into) = (archives.clone(), into.clone());
        let task = Task::Extract { archives, into: into.clone(), options: options(destination), bin: false };
        let (outcome, files) = unpacked(&d, task);
        assert!(outcome.problems.is_empty() && !outcome.cancelled);
        assert_eq!(files, [r"one\a.txt", r"one\b.txt", r"two\a.txt", r"two\b.txt"], "{destination:?}");
        std::fs::remove_dir_all(into).unwrap();
    }
    // One alone goes where it was asked to.
    let task =
        Task::Extract { archives: archives[..1].to_vec(), into, options: options(Destination::Direct), bin: false };
    assert_eq!(unpacked(&d, task).1, ["a.txt", "b.txt"]);
}

/// The only one of several that had a password is unpacked later, and alone.
#[test]
fn the_locked_one_of_several_gets_its_folder_too() {
    let options = || ExtractOptions { destination: Destination::Direct, ..Default::default() };
    let (one, two): (PathBuf, PathBuf) = ("C:\\one.zip".into(), "C:\\two.zip".into());
    let locked = [(two.clone(), String::new())];
    for (archives, place) in [(vec![one, two.clone()], Destination::Smart), (vec![two], Destination::Direct)] {
        let tasks = [
            Task::ExtractHere { archives: archives.clone(), options: options(), bin: false },
            Task::Extract { archives, into: "C:\\out".into(), options: options(), bin: false },
        ];
        for task in tasks {
            let (Task::ExtractHere { archives, options, .. } | Task::Extract { archives, options, .. }) =
                task.unlock(&locked, None)
            else {
                panic!()
            };
            assert_eq!((archives.len(), options.destination), (1, place));
        }
    }
}

fn calls(commands: &[ViewportCommand]) -> usize {
    commands.iter().filter(|c| matches!(c, ViewportCommand::RequestUserAttention(_))).count()
}

#[test]
fn a_minimized_window_finishes_its_job_once() {
    let mut d = Desk::new(true);
    let archive = d.zip("made up.zip", &[d.file("a.txt")]);
    d.app.start(d.extract(archive, Conflict::Skip));
    let (start, mut all) = (Instant::now(), vec![]);
    while start.elapsed() < Duration::from_secs(20) && !all.contains(&ViewportCommand::Close) {
        all.extend(d.unseen());
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(d.dir.join("into/a.txt").is_file() && d.app.job.is_none());
    (0..5).for_each(|_| all.extend(d.unseen()));
    d.draw(vec![]);
    assert_eq!(all.iter().filter(|c| **c == ViewportCommand::Close).count(), 1);
    assert_eq!(calls(&all), 0, "nothing to look at");
}

#[test]
fn a_minimized_window_calls_when_it_needs_someone() {
    // A question, and an archive that isn't there.
    for question in [true, false] {
        let mut d = Desk::new(true);
        let mut archive = d.dir.join("nothing.zip");
        if question {
            archive = d.zip("made up.zip", &[d.file("a.txt")]);
            std::fs::create_dir(d.dir.join("into")).unwrap();
            std::fs::write(d.dir.join("into/a.txt"), "mine").unwrap();
        }
        d.app.start(d.extract(archive, Conflict::Ask));
        let (start, mut all) = (Instant::now(), vec![]);
        while start.elapsed() < Duration::from_secs(20) && calls(&all) == 0 {
            all.extend(d.unseen());
            std::thread::sleep(Duration::from_millis(5));
        }
        (0..20).for_each(|_| all.extend(d.unseen()));
        assert_eq!(calls(&all), 1, "once is enough");
        assert!(d.app.job.is_some() && !all.contains(&ViewportCommand::Close));
        assert_eq!(d.app.outcome.is_none(), question);
        if let Some(job) = &d.app.job {
            job.stop();
        }
    }
}

#[test]
fn a_folder_shows_the_new_archive() {
    let mut d = Desk::new(false);
    let file = d.file("a.txt");
    d.open(d.dir.clone());
    let output = d.dir.join("new.zip");
    d.app.start(Task::Create { files: vec![file], output, pack: Pack::Zip, options: CreateOptions::default() });
    d.until("the job", |app| app.outcome.is_some());
    d.until("the list", |app| app.loading.is_none());
    assert_eq!(d.names(), ["a.txt", "new.zip"]);
    // Unpacking may have sent the archive to the Recycle Bin.
    std::fs::rename(d.dir.join("new.zip"), d.dir.join("away.zip")).unwrap();
    d.app.start(d.extract(d.dir.join("away.zip"), Conflict::Skip));
    d.until("the job", |app| app.outcome.is_some());
    d.until("the list", |app| app.loading.is_none());
    assert_eq!(d.names(), ["a.txt", "away.zip", "into"]);
}

/// It is offered where the damage is found: when an archive doesn't open, and when some of it is wrong.
#[test]
fn a_damaged_archive_can_be_repaired() {
    let mut d = Desk::new(false);
    let archive = d.dir.join("made up.shoko");
    let how = CreateOptions { repair: true, ..Default::default() };
    shoko_core::create_shoko(&archive, &[d.file("a.txt")], &how, &Control::default()).unwrap();
    let whole = std::fs::read(&archive).unwrap();
    let copy = d.dir.join("made up (repaired).shoko");
    let spoil = |at: usize| {
        let mut b = whole.clone();
        b[at] ^= 1;
        std::fs::write(&archive, b).unwrap();
    };

    spoil(5);
    let ctx = d.ctx.clone();
    d.app.load(archive.clone(), NameEncoding::Auto, None, &ctx);
    d.until("the question", |app| matches!(app.dialog, Some(Dialog::Ask(_))));
    assert!(!copy.exists());
    d.key(Key::Enter);
    d.until("the repair", |app| app.outcome.is_some());
    let outcome = d.app.outcome.as_ref().unwrap().0.clone();
    assert_eq!((outcome.title.as_str(), outcome.result.as_ref()), ("Repaired made up.shoko", Some(&copy)));
    assert!(outcome.problems.is_empty() && outcome.notes.len() == 1 && std::fs::read(&copy).unwrap() == whole);
    std::fs::remove_file(&copy).unwrap();
    d.key(Key::Enter);

    let work = |d: &mut Desk, task: Task| {
        d.app.start(task);
        d.until("the job", |app| app.outcome.is_some());
        d.app.outcome.take().unwrap().0
    };
    let check = Task::Test { archives: vec![archive.clone()], options: Default::default() };
    // In the repair data, so all files are fine.
    spoil(whole.len() - 100);
    let outcome = work(&mut d, check.clone());
    assert_eq!((outcome.repairable.as_slice(), outcome.problems.len()), ([archive.clone()].as_slice(), 1));
    std::fs::write(&archive, &whole).unwrap();
    assert!(work(&mut d, check).repairable.is_empty());
    let outcome = work(&mut d, Task::Repair { archives: vec![archive.clone()] });
    assert_eq!((outcome.title.as_str(), outcome.problems.len()), ("Nothing is damaged", 0));
    // All of it is too much. Nothing new is left, and nothing offers to try again.
    std::fs::write(&archive, [&whole[..64], &vec![0; whole.len() - 128], &whole[whole.len() - 64..]].concat()).unwrap();
    let outcome = work(&mut d, Task::Repair { archives: vec![archive] });
    assert_eq!((outcome.title.as_str(), outcome.problems.len()), ("The archive was not repaired", 1));
    assert!(outcome.repairable.is_empty() && !copy.exists());
}

#[test]
fn a_cancelled_question_leaves_no_answers() {
    let mut d = Desk::new(false);
    let archive = d.zip("made up.zip", &[d.file("a.txt")]);
    std::fs::create_dir(d.dir.join("into")).unwrap();
    std::fs::write(d.dir.join("into/a.txt"), "mine").unwrap();
    let long_ago = Instant::now();
    for _ in 0..2 {
        d.app.start(d.extract(archive.clone(), Conflict::Ask));
        d.until("the question", |app| app.job.as_ref().is_some_and(|j| j.control.question().is_some()));
        d.draw(vec![]);
        let asked = d.app.asked.as_mut().unwrap();
        assert_eq!(asked.picks, [0], "always starts with the first choice");
        assert!(asked.since > long_ago, "and with the short wait");
        (asked.picks, asked.since) = (vec![2], long_ago);
        d.key(Key::Escape);
        d.until("the end", |app| app.job.is_none());
    }
}

/// Windows has these letters in fonts of their own, which are only read when they show up.
#[test]
fn letters_of_other_scripts_are_not_boxes() {
    let mut d = Desk::new(false);
    let has = |d: &Desk, c| d.ctx.fonts_mut(|f| f.has_glyph(&font(14.0), c));
    d.draw(vec![]);
    // The usual fonts have none of them. On a PC without the others, there is nothing to load either.
    assert!(!has(&d, '简') && !has(&d, 'ก'));
    std::fs::write(d.dir.join("readme.txt"), "简体中文").unwrap();
    d.open(d.dir.clone());
    let ctx = d.ctx.clone();
    d.app.look(1, &ctx);
    d.until("Chinese", |_| ctx.fonts_mut(|f| f.has_glyph(&font(14.0), '简')));
    d.app.preview = None;

    let thai = d.file("ก.txt");
    d.app.dialog = Some(Dialog::create(&d.app.settings, vec![d.dir.join("readme.txt")]));
    d.draw(vec![]);
    assert!(!has(&d, 'ก'));
    if let Some(Dialog::Create(dialog)) = &mut d.app.dialog {
        dialog.files.clear();
        dialog.add(vec![thai]);
    }
    d.until("Thai", |_| ctx.fonts_mut(|f| f.has_glyph(&font(14.0), 'ก')));
}

#[test]
fn the_disk_is_asked_once_for_each_name() {
    use std::sync::atomic::AtomicUsize;
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let mut d = Desk::new(false);
    let mut dialog = Dialog::create(&d.app.settings, vec![d.file("a.txt")]);
    let Dialog::Create(new) = &mut dialog else { panic!() };
    // Like a network folder that's switched off.
    new.taken.exists = |p| {
        ASKED.fetch_add(1, Relaxed);
        std::thread::sleep(Duration::from_millis(300));
        p.ends_with("b.zip")
    };
    d.app.dialog = Some(dialog);
    let start = Instant::now();
    (0..10).for_each(|_| d.draw(vec![]));
    assert!(start.elapsed() < Duration::from_millis(300), "the window doesn't wait");
    d.until("the question", |_| ASKED.load(Relaxed) > 0);
    assert_eq!(ASKED.load(Relaxed), 1);
    if let Some(Dialog::Create(new)) = &mut d.app.dialog {
        new.name = "b".into();
    }
    let ctx = d.ctx.clone();
    let start = Instant::now();
    loop {
        d.draw(vec![]);
        let Some(Dialog::Create(new)) = &mut d.app.dialog else { panic!() };
        match new.objection(&ctx) {
            Some(text) => break assert_eq!(text, "b.zip already exists"),
            None => assert!(start.elapsed() < Duration::from_secs(10)),
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(ASKED.load(Relaxed), 2);
}

/// A tar where a newer version of a file was added behind the old one, as `tar -r` does.
fn tar(files: &[(&str, &str)]) -> Vec<u8> {
    let mut all = Vec::new();
    for (name, text) in files {
        let mut head = [0u8; 512];
        head[..name.len()].copy_from_slice(name.as_bytes());
        head[100..108].copy_from_slice(b"0000644\0");
        head[124..136].copy_from_slice(format!("{:011o}\0", text.len()).as_bytes());
        head[136..148].copy_from_slice(b"00000000000\0");
        head[148..156].fill(b' ');
        head[156] = b'0';
        head[257..265].copy_from_slice(b"ustar\x0000");
        let sum: u32 = head.iter().map(|&b| u32::from(b)).sum();
        head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        all.extend(head);
        all.extend(text.as_bytes());
        all.resize(all.len().next_multiple_of(512), 0);
    }
    all.resize(all.len() + 1024, 0);
    all
}

#[test]
fn a_file_that_is_there_twice_is_not_guessed() {
    let mut d = Desk::new(false);
    let path = d.dir.join("made up.tar");
    std::fs::write(&path, tar(&[("a.txt", "old"), ("b.txt", "b"), ("a.txt", "new")])).unwrap();
    d.open(path);
    let ctx = d.ctx.clone();
    for (id, twice) in [(1, true), (2, false), (3, true)] {
        d.app.look(id, &ctx);
        assert_eq!(d.app.preview.as_ref().and_then(Preview::says), twice.then_some(TWICE), "{id}");
    }
    d.app.preview = None;
    let (input, app, frame) = (d.input(false), &mut d.app, &d.frame);
    let mut out = d.ctx.run_ui(input, |ui| app.act(Act::Open(3), ui, frame));
    out.textures_delta.clear();
    assert!(app.job.is_none() && app.message.as_ref().is_some_and(|m| m.0 == TWICE));
}

/// The window for the work of a Shoko that is in the middle of a drop.
#[test]
fn work_elsewhere_can_be_cancelled_and_needs_no_waiting() {
    for close in [false, true] {
        let mut d = Desk::new(true);
        let job = Job::elsewhere("C:\\made up\\big.zip".into(), Duration::from_secs(1));
        let control = job.control.clone();
        (d.app.job, d.app.link) = (Some(job), Some(Default::default()));
        d.draw(vec![]);
        assert!(!control.is_cancelled() && d.unseen().is_empty());
        if close {
            let mut input = d.input(true);
            let window = input.viewports.entry(egui::ViewportId::ROOT).or_default();
            window.events.push(egui::ViewportEvent::Close);
            let _ = d.ctx.run_logic(&input, |ctx| d.app.logic(ctx, &mut d.frame));
        } else {
            d.key(Key::Escape);
        }
        assert!(control.is_cancelled());
        assert!(d.unseen().contains(&ViewportCommand::Close));
        // The job here never ends, so waiting for it would take three seconds.
        let since = Instant::now();
        d.app.on_exit(None);
        assert!(since.elapsed() < Duration::from_secs(1));
    }
}
