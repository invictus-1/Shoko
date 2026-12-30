// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The window in every language: all words have room, the choice is kept, and nothing shows up as an empty box.

use super::*;
use crate::updates::Updates;
use egui::epaint::ClippedShape;
use shoko_words::{Lang, lang, set};

/// The six, English, and one that is 40 % longer than English.
fn all() -> impl Iterator<Item = Lang> {
    Lang::ALL.into_iter().chain([Lang::Long])
}

const SIZES: [egui::Vec2; 2] = [vec2(1040.0, 680.0), vec2(560.0, 400.0)];

/// Draws pages and collects what doesn't fit.
struct Look {
    d: Desk,
    lang: Lang,
    /// Parts of paths, which may be cut off.
    names: Vec<String>,
    wrong: Vec<String>,
}

impl Look {
    fn new(lang: Lang, small: bool) -> Look {
        set(lang);
        let d = Desk::new(small);
        let names = d.dir.ancestors().map(|p| p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned());
        // The path of a folder ends with "…" in a narrow window.
        let names = names.filter(|n| !n.is_empty()).chain(["C:", "empty", tr("This PC")].map(Into::into)).collect();
        Look { names, d, lang, wrong: vec![] }
    }

    /// Once everything has come to rest.
    fn settled(&mut self) -> Vec<ClippedShape> {
        for _ in 0..3 {
            self.d.time += 3.0;
            self.d.draw(vec![]);
        }
        self.d.shapes(vec![])
    }

    fn at(&mut self, what: &str) {
        let shapes = self.settled();
        assert!(shapes.len() > 3, "nothing on {what}");
        let names: Vec<&str> = self.names.iter().map(String::as_str).collect();
        let size = self.d.size;
        let all = shoko_look::fits::faults(shapes, &names);
        self.wrong.extend(all.iter().map(|w| format!("{:?} {what} {}x{}: {w}", self.lang, size.x, size.y)));
    }

    fn click(&mut self, at: egui::Pos2, button: egui::PointerButton) {
        let modifiers = egui::Modifiers::NONE;
        self.d.draw(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.d.draw(vec![egui::Event::PointerButton { pos: at, button, pressed, modifiers }]);
        }
    }

    /// A menu, and Esc so that it goes away again.
    fn menu(&mut self, at: egui::Pos2, what: &str) {
        self.click(at, egui::PointerButton::Secondary);
        self.at(what);
        self.d.key(Key::Escape);
        self.d.draw(vec![egui::Event::PointerGone]);
    }

    fn dialog(&mut self, dialog: Dialog, what: &str) {
        self.d.app.dialog = Some(dialog);
        self.at(what);
        self.d.app.dialog = None;
    }
}

/// Every language on a thread of its own: each has its own language there, and it is quicker.
fn in_all(small: bool, look: fn(&mut Look)) {
    let work = move |l| {
        let mut all = Look::new(l, small);
        look(&mut all);
        std::mem::take(&mut all.wrong)
    };
    let threads: Vec<_> = all().map(|l| std::thread::spawn(move || work(l))).collect();
    let wrong: Vec<String> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    assert!(wrong.is_empty(), "{} don't fit\n{}", wrong.len(), wrong.join("\n"));
}

/// The middle of a word on the screen.
fn find(shapes: &[ClippedShape], word: &str) -> Option<egui::Pos2> {
    shapes.iter().find_map(|s| match &s.shape {
        egui::Shape::Text(t) if t.galley.job.text == word => Some(t.galley.rect.translate(t.pos.to_vec2()).center()),
        _ => None,
    })
}

#[test]
fn home_and_settings_have_room() {
    in_all(false, |l| {
        for size in SIZES {
            l.d.size = size;
            l.d.app.recent = vec![];
            l.at("home");
            l.d.app.recent = ["a.zip", "b.7z"].map(|n| Path::new("C:\\made up").join(n)).into();
            l.at("home with recent");
            l.menu(pos2(40.0, 200.0), "home's menu");
            // High enough for all of it.
            l.d.size.y = 2600.0;
            l.d.app.page = true;
            // The made-up long words are too long for the longest sentence there. The real ones aren't.
            let long = l.lang == Lang::Long;
            for state in Updates::states().into_iter().take(if long { 6 } else { 7 }) {
                l.d.app.updates.state = state;
                l.at("settings");
            }
            l.d.app.page = false;
            l.d.app.updates = Updates::new();
        }
    });
}

#[test]
fn a_folder_and_an_archive_have_room() {
    in_all(false, |l| {
        let files = ["a.txt", "b.txt"].map(|n| l.d.file(n));
        let locked = CreateOptions { password: Password::new("made up"), ..Default::default() };
        let zip = l.d.zip("a.zip", &files);
        let secret = l.d.dir.join("b.zip");
        shoko_core::create_zip(&secret, &files, &locked, &Control::default()).unwrap();
        let bad = l.d.dir.join("c.tar");
        std::fs::write(&bad, tar(&[("../a.txt", "a"), ("b.txt", "b")])).unwrap();
        l.d.open(l.d.dir.clone());
        for size in SIZES {
            for path in [l.d.dir.clone(), zip.clone(), secret.clone(), bad.clone()] {
                let what = path.extension().map_or("folder".into(), |e| e.to_string_lossy().into_owned());
                l.d.size = size;
                l.d.open(path);
                l.at(&what);
                l.menu(pos2(size.x - 200.0, size.y - 60.0), &format!("{what}'s menu"));
                let first = l.d.app.browser.as_ref().unwrap().tree.nodes[0].children.clone();
                for n in [1, first.len()] {
                    l.d.app.browser.as_mut().unwrap().selected =
                        first[..n].iter().copied().collect::<HashSet<_>>().into();
                    l.at(&format!("{what}, {n} selected"));
                }
                let row = find(&l.settled(), "b.txt").unwrap();
                l.menu(row, &format!("menu of a file in {what}"));
                l.d.draw(vec![egui::Event::Text("b".into())]);
                l.at(&format!("search in {what}"));
                l.d.app.info();
                l.at(&format!("info of {what}"));
                if let Some(Dialog::Info(info)) = &mut l.d.app.dialog {
                    info.compare = "a".into();
                    l.at(&format!("info of {what}, comparing"));
                }
                l.d.app.dialog = None;
            }
            // Nothing in it.
            let empty = l.d.dir.join(format!("empty {}", size.x));
            std::fs::create_dir(&empty).unwrap();
            l.d.open(empty);
            l.at("an empty folder");
        }
    });
}

fn dialogs(l: &mut Look) {
    let (zip, file) = (PathBuf::from("C:\\made up\\a.zip"), PathBuf::from("C:\\made up\\a.txt"));
    let ctx = l.d.ctx.clone();
    for (bin, selection) in [(true, None), (false, Some(Selection { names: HashSet::from(["a".into()]), skip: 0 }))] {
        let settings = Settings { bin, ..Default::default() };
        l.dialog(Dialog::extract(&settings, vec![zip.clone()], NameEncoding::Auto, None, selection), "extract");
    }
    for pack in 0..Pack::ALL.len() {
        for password in ["", "made up"] {
            let mut dialog = Dialog::create(&Settings { pack, ..Default::default() }, vec![file.clone()]);
            let Dialog::Create(new) = &mut dialog else { panic!() };
            new.password = password.into();
            new.taken.exists = |_| false;
            l.dialog(dialog, "create");
        }
    }
    // Each reason why it can't be made yet.
    let mut no = [0, 1, 2, 3, 4].map(|_| Dialog::create(&l.d.app.settings, vec![file.clone()]));
    for (i, dialog) in no.iter_mut().enumerate() {
        let Dialog::Create(new) = dialog else { panic!() };
        new.taken.exists = if i == 4 { |_| true } else { |_| false };
        match i {
            0 => new.files.clear(),
            1 => new.name.clear(),
            2 => new.name = "a?".into(),
            3 => new.folder = "made up".into(),
            _ => {
                let start = Instant::now();
                while new.objection(&ctx).is_none() {
                    assert!(start.elapsed() < Duration::from_secs(10));
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }
    no.into_iter().for_each(|dialog| l.dialog(dialog, "create, not yet"));
    for wrong in [false, true] {
        l.dialog(Dialog::password(locked_title(&zip), wrong, Then::Tell), "password");
    }
    l.dialog(Dialog::question(Question::Anyway, &zip), "anyway");
    l.dialog(Dialog::damaged(zip), "damaged");
}

#[test]
fn dialogs_have_room() {
    in_all(false, |l| {
        for size in SIZES {
            l.d.size = size;
            dialogs(l);
            for text in ["", "a?", "taken", "new"] {
                for old in [None, Some("a.txt".to_owned())] {
                    let taken = HashSet::from(["taken".to_owned()]);
                    let title = if old.is_some() {
                        fill("Rename {name}", &[("name", &"a.txt")])
                    } else {
                        tr("New folder").into()
                    };
                    let (text, folder, fresh) = (text.to_owned(), String::new(), true);
                    l.dialog(Dialog::Name(NameDialog { title, text, old, folder, taken, fresh }), "name");
                }
            }
            l.d.app.ask_unpack(vec!["C:\\a.zip".into(), "C:\\b.zip".into()], vec![]);
            l.at("unpack several");
        }
    });
}

/// Those a right-click in File Explorer opens, as big as they are there.
#[test]
fn small_windows_have_room() {
    in_all(true, |l| {
        for (size, show) in [(EXTRACT_SIZE, 0), (CREATE_SIZE, 1), (QUESTION_SIZE, 2)] {
            l.d.size = size;
            match show {
                0 => {
                    let settings = Settings { bin: true, ..Default::default() };
                    for archives in [vec!["C:\\a.zip".into()], vec!["C:\\a.zip".into(), "C:\\b.zip".into()]] {
                        l.dialog(Dialog::extract(&settings, archives, NameEncoding::Auto, None, None), "extract");
                    }
                }
                1 => {
                    for pack in 0..Pack::ALL.len() {
                        let settings = Settings { pack, ..Default::default() };
                        let mut dialog = Dialog::create(&settings, vec!["C:\\a.txt".into()]);
                        let Dialog::Create(new) = &mut dialog else { panic!() };
                        new.password = "made up".into();
                        new.taken.exists = |_| false;
                        // The window grows for the switch that only this format has.
                        l.d.size = if Pack::ALL[pack] == Pack::Shoko { size + REPAIR_ROW } else { size };
                        l.dialog(dialog, "create");
                    }
                }
                _ => {
                    for question in [Question::Password, Question::Again, Question::Anyway] {
                        l.d.size = if question == Question::Anyway { vec2(480.0, 240.0) } else { size };
                        l.dialog(Dialog::question(question, Path::new("C:\\a.zip")), "a question");
                    }
                }
            }
        }
    });
}

fn outcome(title: String, lines: &[&'static str]) -> Outcome {
    let problems = lines.iter().map(|t| format!("a.txt: {}", tr(t))).collect();
    let detail = fill("{size} in {time}", &[("size", &jobs::size(1_234_000)), ("time", &jobs::duration(75.0))]);
    let mut outcome = Outcome::default();
    (outcome.title, outcome.detail, outcome.problems) = (title, detail, problems);
    outcome
}

#[test]
fn work_and_what_came_of_it_have_room() {
    in_all(false, |l| {
        let (one, two): (PathBuf, PathBuf) = ("C:\\made up\\a.zip".into(), "C:\\made up\\b.zip".into());
        let options = ExtractOptions::default;
        for size in SIZES {
            l.d.size = size;
            let tasks = [
                Task::ExtractHere { archives: vec![one.clone()], options: options(), bin: false },
                Task::ExtractHere { archives: vec![one.clone(), two.clone()], options: options(), bin: false },
                Task::Test { archives: vec![one.clone(), two.clone()], options: options() },
                Task::Convert {
                    archives: vec![one.clone(), two.clone()],
                    into: None,
                    options: options(),
                    create: Default::default(),
                },
                Task::Create { files: vec![], output: one.clone(), pack: Pack::Zip, options: Default::default() },
                Task::Bin { files: vec![one.clone(), two.clone()], open: false },
                Task::Repair { archives: vec![one.clone()] },
                Task::Repair { archives: vec![one.clone(), two.clone()] },
            ];
            for task in tasks {
                for paused in [false, true] {
                    let mut job = Job::made_up(task.clone());
                    job.control.bytes_total.store(3_456_000_000, Relaxed);
                    job.control.bytes_done.store(1_234_000_000, Relaxed);
                    (job.speed, job.started) = (12_300_000.0, Instant::now() - Duration::from_secs(9));
                    job.control.set_paused(paused);
                    l.d.app.job = Some(job);
                    l.at("work");
                }
            }
            let good = outcome(count("Unpacked {n} files", 1234, &[]), &[]);
            let mut ends = [
                good,
                outcome(tr("No problems found").into(), &["wrong password, or the archive is damaged"]),
                outcome(
                    tr("The archive was not converted").into(),
                    &["If you know where the archive comes from, you can go on anyway."],
                ),
                outcome(tr("The archive was not created").into(), &["this is a 7z already"]),
                outcome(
                    tr("The archive was not repaired").into(),
                    &["The archive has repair data, so Shoko can probably repair it."],
                ),
            ];
            (ends[4].result, ends[4].repairable) = (Some(one.clone()), vec![one.clone()]);
            (ends[0].result, ends[1].result, ends[2].swollen) = (Some(one.clone()), Some(one.clone()), true);
            for end in ends {
                let task = Task::Test { archives: vec![one.clone()], options: options() };
                l.d.app.job = Some(Job::made_up(task));
                l.d.app.outcome = Some((end, Instant::now()));
                l.at("the end");
                (l.d.app.job, l.d.app.outcome) = (None, None);
            }
        }
    });
}

#[test]
fn a_question_about_files_has_room() {
    in_all(false, |l| {
        let info = |size| EntryInfo {
            name: "a.txt".into(),
            size,
            packed: None,
            modified: Some(std::time::UNIX_EPOCH + Duration::from_secs(1_790_000_000)),
            is_dir: false,
            encrypted: false,
        };
        let clashes: Vec<Clash> =
            ["a.txt", "b.txt"].map(|n| Clash { name: n.into(), old: info(1_234_567), new: info(9_876_543) }).into();
        for size in SIZES {
            l.d.size = size;
            let task = Task::Test { archives: vec!["C:\\a.zip".into()], options: Default::default() };
            let job = Job::made_up(task);
            job.control.made_up_question(clashes.clone());
            l.d.app.job = Some(job);
            l.at("files that are there");
            l.d.app.job = None;
        }
    });
}

#[test]
fn cards_and_messages_have_room() {
    in_all(false, |l| {
        for size in SIZES {
            l.d.size = size;
            for state in Updates::states() {
                (l.d.app.updates.state, l.d.app.updates.card) = (state, true);
                l.at("the update's card");
            }
            l.d.app.updates = Updates::new();
            for removable in [true, false] {
                let folder = PathBuf::from("C:\\made up\\.shoko-unpacking-1");
                for kept in [None, Some(folder.clone())] {
                    l.d.app.kept = kept;
                    l.d.app.left = vec![shoko_core::Left::made_up(&folder, Path::new("C:\\a.zip"), removable)];
                    l.at("what was left");
                }
            }
            (l.d.app.left, l.d.app.kept) = (vec![], None);
            l.d.app.say(tr("Shoko didn't close properly last time. Settings, Problems says more."));
            l.at("a message");
            l.d.app.message = None;
            let loading = Loading::made_up("C:\\made up\\a.gz".into());
            l.d.app.loading = Some((loading, Instant::now() - Duration::from_secs(5)));
            l.at("reading");
            l.d.app.loading = None;
            l.d.app.preview = Some(Preview::refused(1, "a.bin".into(), 5, tr("No preview for this type of file")));
            l.at("quick look");
            l.d.app.preview = None;
        }
    });
}

/// Windows has a font for each, and Shoko loads it: for text and for the bold words of titles and buttons.
#[test]
fn no_letter_is_an_empty_box() {
    for l in Lang::ALL {
        set(l);
        let mut d = Desk::new(false);
        d.draw(vec![]);
        let words = shoko_words::texts(l);
        assert!(l == Lang::En || words.len() > 600);
        let letters: HashSet<char> = words.iter().flat_map(|t| t.chars()).filter(|c| !c.is_control()).collect();
        for font in [font(14.0), bold(14.0)] {
            let missing: String = letters.iter().filter(|c| !d.ctx.fonts_mut(|f| f.has_glyph(&font, **c))).collect();
            assert!(missing.is_empty(), "{l:?} {font:?}: {missing}");
        }
    }
}

#[test]
fn a_chosen_language_shows_at_once_and_is_kept() {
    let mut l = Look::new(Lang::En, false);
    let file = l.d.dir.join("settings.txt");
    l.d.app.settings = Shared::at(Some(file.clone()));
    l.d.app.settings.keep(Settings { recent: false, updates: false, ..Default::default() });
    l.d.app.page = true;
    l.d.size.y = 2600.0;
    let title = |l| {
        set(l);
        tr("Settings")
    };
    let titles = Lang::ALL.map(title);
    set(Lang::En);
    for (want, title) in Lang::ALL.into_iter().zip(titles).rev() {
        let at = find(&l.settled(), want.name()).unwrap();
        l.click(at, egui::PointerButton::Primary);
        assert_eq!((lang(), l.d.app.settings.language), (want, Some(want)));
        assert!(find(&l.settled(), title).is_some(), "{want:?} shows at once");
        // The next start: what the file says, before the window is there.
        set(Lang::En);
        words::speak(Shared::at(Some(file.clone())).language);
        assert_eq!(lang(), want);
        let mut next = Desk::new(false);
        next.draw(vec![]);
        next.time += 3.0;
        assert!(find(&next.shapes(vec![]), tr("Drop files here")).is_some(), "{want:?} starts");
    }
    let at = find(&l.settled(), "Same as Windows").unwrap();
    l.click(at, egui::PointerButton::Primary);
    assert_eq!(Shared::at(Some(file.clone())).language, None);
    assert!(std::fs::read_to_string(&file).unwrap().contains("language=Windows"));
    // Another window hears of it when it is looked at again.
    let mut other = Shared::at(Some(file));
    assert!(other.keep(Settings { language: Some(Lang::Ru), ..other.clone() }));
    let ctx = l.d.ctx.clone();
    l.d.app.settings_again(&ctx);
    assert_eq!(lang(), Lang::Ru);
}
