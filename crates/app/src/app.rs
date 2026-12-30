// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The window: home screen, dialogs and the progress card.

use crate::browse::{Act, Browser, Loading, TempDir, menu_item};
use crate::jobs::{self, Job, Outcome, Pack, Stage, Task};
use crate::late::{self, End, Question};
use crate::preview::{Preview, Source, Wish};
use crate::problem_page::ProblemPage;
use crate::settings::{self, Settings, Shared};
use crate::spool::data_dir;
use crate::updates::{self, State, Updates};
use egui::{Align2, Key, Rect, Sense, Ui, UiBuilder, ViewportCommand, pos2, vec2};
use shoko_core::{
    Change, Checksums, Clash, Conflict, Control, CreateOptions, Destination, EntryInfo, Error, ExtractOptions, Format,
    NameEncoding, Password, Selection,
};
use shoko_look::*;
use shoko_problems::{Detail, Problem, note};
use shoko_words::{self as words, count, fill, key, sentences, tr};
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, atomic::Ordering::Relaxed, mpsc};
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "app_test.rs"]
mod tests;

pub const EXTRACT_SIZE: egui::Vec2 = vec2(580.0, 326.0);
pub const CREATE_SIZE: egui::Vec2 = vec2(520.0, 492.0);
/// How much higher it is for Shoko's own format, which can have repair data.
pub const REPAIR_ROW: egui::Vec2 = vec2(0.0, 38.0);
pub const QUESTION_SIZE: egui::Vec2 = vec2(460.0, 250.0);

pub fn job_size(job: &Job) -> egui::Vec2 {
    vec2(460.0, if job.batch.is_list() { 400.0 } else { 250.0 })
}

pub enum Start {
    Home,
    Settings,
    Browse(PathBuf),
    AskExtract(Vec<PathBuf>),
    AskCreate(Vec<PathBuf>),
    /// For the Shoko in the middle of a drop.
    Question(Question, PathBuf),
    Job(Box<Job>),
    /// Also for that one, which does the work.
    Elsewhere(Box<Job>),
}

struct ExtractDialog {
    /// Never empty.
    archives: Vec<PathBuf>,
    into: String,
    smart: bool,
    /// Only asked for several: a folder named after each, also where the archive has one of its own.
    own: bool,
    conflict: usize,
    encoding: NameEncoding,
    password: Option<Password>,
    selection: Option<Selection>,
    /// `None` where the archive can't go to the Recycle Bin.
    bin: Option<bool>,
}

struct CreateDialog {
    files: Vec<PathBuf>,
    name: String,
    folder: String,
    /// Place in `Pack::ALL`.
    pack: usize,
    level: usize,
    /// Place in `settings::PARTS`.
    parts: usize,
    /// Only for Shoko's own format.
    repair: bool,
    password: String,
    /// Off at first: seeing the text is what stops a typo from locking the files away.
    hidden: bool,
    taken: Taken,
    /// The names there are letters for.
    lettered: String,
}

/// Which archive of that name is there already. Asked beside the window and once per name, because a network folder
/// that is switched off takes long to answer.
struct Taken {
    /// What the last question was about, and whether it was in parts.
    asked: Option<(PathBuf, bool)>,
    answer: Option<mpsc::Receiver<Option<PathBuf>>>,
    found: Option<PathBuf>,
    exists: fn(&Path) -> bool,
}

impl Taken {
    fn look(&mut self, output: PathBuf, parts: bool, ctx: &egui::Context) -> Option<&Path> {
        if let Some(answer) = &self.answer {
            match answer.try_recv() {
                Ok(found) => (self.found, self.answer) = (found, None),
                Err(mpsc::TryRecvError::Disconnected) => self.answer = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let now = Some((output, parts));
        if self.asked != now {
            self.found = None;
            // One question at a time, however fast someone types.
            if self.answer.is_none()
                && let Some((output, _)) = &now
            {
                let mut first = output.clone().into_os_string();
                first.push(".001");
                let names = [Some(output.clone()), parts.then(|| first.into())];
                let ((send, answer), exists, ctx) = (mpsc::channel(), self.exists, ctx.clone());
                std::thread::spawn(move || {
                    let _ = send.send(names.into_iter().flatten().find(|p| exists(p)));
                    ctx.request_repaint();
                });
                (self.asked, self.answer) = (now, Some(answer));
            }
        }
        self.found.as_deref()
    }
}

struct PasswordDialog {
    title: String,
    wrong: bool,
    text: String,
    hidden: bool,
    /// Until the field has the keyboard, which the button behind the card may still hold.
    fresh: bool,
    then: Then,
}

/// What the password is for.
enum Then {
    /// An archive that came out of another keeps its temporary folder.
    Load(PathBuf, NameEncoding, Option<TempDir>),
    /// A quick look at this file.
    Look(usize),
    /// The finished job, and an outcome that still has locked archives.
    Retry(Box<Job>, Box<Outcome>),
    /// The Shoko that asked.
    Tell,
}

/// A yes-or-no question before an archive is changed.
struct AskDialog {
    title: String,
    text: String,
    go: &'static str,
    /// `None` tells the Shoko that asked.
    task: Option<Task>,
    /// Something else that could have been meant.
    other: Option<(&'static str, Other)>,
}

#[derive(Clone)]
enum Other {
    Open(PathBuf),
    Pack(Vec<PathBuf>),
}

/// A name for a new folder, or a new one for a file in the open archive.
struct NameDialog {
    title: String,
    text: String,
    /// The path that gets a new name, or `None` for a new folder.
    old: Option<String>,
    folder: String,
    /// Lowercase names that are there already.
    taken: HashSet<String>,
    fresh: bool,
}

impl NameDialog {
    fn objection(&self) -> Option<&'static str> {
        let name = self.text.trim();
        let clean = shoko_core::sanitize::sanitize(name).is_ok_and(|s| s.components() == [name]);
        match () {
            _ if name.is_empty() => Some(""),
            _ if !clean => Some(tr("Windows does not allow that name")),
            _ if self.taken.contains(&name.to_lowercase()) => Some(tr("That name is taken")),
            _ => None,
        }
    }
}

struct InfoDialog {
    title: String,
    rows: Vec<(&'static str, String)>,
    sums: Option<Sums>,
    compare: String,
}

/// Checksums, worked out beside the window.
struct Sums {
    control: Arc<Control>,
    result: mpsc::Receiver<shoko_core::Result<Checksums>>,
    done: Option<shoko_core::Result<Checksums>>,
}

impl Sums {
    fn start(path: PathBuf) -> Sums {
        let control = Arc::new(Control::default());
        let (send, result) = mpsc::channel();
        let c = control.clone();
        std::thread::spawn(move || send.send(shoko_core::checksums(&path, &c)));
        Sums { control, result, done: None }
    }
}

impl Drop for Sums {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

enum Dialog {
    Ask(Box<AskDialog>),
    Info(InfoDialog),
    Extract(ExtractDialog),
    Create(CreateDialog),
    Name(NameDialog),
    Password(PasswordDialog),
}

impl Dialog {
    fn extract(
        s: &Settings,
        archives: Vec<PathBuf>,
        encoding: NameEncoding,
        password: Option<Password>,
        selection: Option<Selection>,
    ) -> Dialog {
        let into = jobs::parent(&archives[0]).display().to_string();
        let (bin, smart, own) = (selection.is_none().then_some(s.bin), s.tidy, false);
        let conflict = 0;
        Dialog::Extract(ExtractDialog { archives, into, smart, own, conflict, encoding, password, selection, bin })
    }
    fn create(s: &Settings, files: Vec<PathBuf>) -> Dialog {
        let mut dialog = CreateDialog {
            files: vec![],
            name: String::new(),
            folder: String::new(),
            pack: s.pack,
            level: s.level,
            parts: 0,
            repair: false,
            password: String::new(),
            hidden: false,
            taken: Taken { asked: None, answer: None, found: None, exists: Path::exists },
            lettered: String::new(),
        };
        dialog.add(files);
        Dialog::Create(dialog)
    }
    fn question(question: Question, archive: &Path) -> Dialog {
        if question != Question::Anyway {
            return Dialog::password(locked_title(archive), question == Question::Again, Then::Tell);
        }
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        let text =
            tr("It unpacks to far more than its size, and a few archives do that to fill up a disk. If you know \
                    where it comes from, you can go on.");
        let (title, text) = (fill("Unpack {name} anyway?", &[("name", &name)]), text.into());
        Dialog::Ask(Box::new(AskDialog { title, text, go: tr("Go on"), task: None, other: None }))
    }
    /// It has repair data.
    fn damaged(archive: PathBuf) -> Dialog {
        let name = archive.file_name().unwrap_or_default().to_string_lossy();
        let title = fill("{name} is damaged", &[("name", &name)]);
        let text = tr("But it has repair data, so Shoko can probably repair it. That makes a new archive beside it, \
                       and the damaged one stays as it is.");
        let (go, task) = (tr("Repair"), Some(Task::Repair { archives: vec![archive] }));
        Dialog::Ask(Box::new(AskDialog { title, text: text.into(), go, task, other: None }))
    }
    fn password(title: String, wrong: bool, then: Then) -> Dialog {
        Dialog::Password(PasswordDialog { title, wrong, text: String::new(), hidden: true, fresh: true, then })
    }
}

impl CreateDialog {
    fn add(&mut self, files: Vec<PathBuf>) {
        let first = self.files.is_empty();
        let mut seen: HashSet<PathBuf> = self.files.iter().cloned().collect();
        self.files.extend(files.into_iter().filter(|f| seen.insert(f.clone())));
        if first && !self.files.is_empty() {
            let output = jobs::default_output(&self.files, Pack::ALL[self.pack]);
            self.folder = jobs::parent(&output).display().to_string();
            self.name = Format::stem(&output);
        }
    }

    fn output(&self) -> PathBuf {
        let ext = Pack::ALL[self.pack].extension();
        Path::new(self.folder.trim()).join(format!("{}.{ext}", self.name.trim()))
    }

    /// Why the Create button is off.
    fn objection(&mut self, ctx: &egui::Context) -> Option<String> {
        let name = self.name.trim();
        if self.files.is_empty() {
            return Some(tr("Add some files first").into());
        }
        let clean = shoko_core::sanitize::sanitize(name).is_ok_and(|s| s.components() == [name]);
        if !clean {
            return Some(if name.is_empty() {
                tr("Give it a name").into()
            } else {
                tr("Windows does not allow that name").into()
            });
        }
        let output = self.output();
        let taken = self.taken.look(output, self.parts > 0, ctx);
        taken.map(|p| fill("{name} already exists", &[("name", &p.file_name().unwrap_or_default().to_string_lossy())]))
    }

    /// What the dialog shows for its files.
    fn contents(&self) -> String {
        match &self.files[..] {
            [] => tr("Nothing yet").into(),
            [one] => one.file_name().unwrap_or(one.as_os_str()).to_string_lossy().into_owned(),
            [first, ..] => {
                let first = first.file_name().unwrap_or_default().to_string_lossy();
                count("{name} and {n} more", self.files.len() as u64 - 1, &[("name", &first)])
            }
        }
    }
}

enum Answer {
    Cancel,
    Go(Box<Task>),
    Yes,
    Unlock(Option<Password>),
    Other(Other),
    Name,
}

pub struct App {
    /// A progress or dialog window from the right-click menu, not the main one.
    small: bool,
    main_window: Option<isize>,
    settings: Shared,
    /// The window had the keyboard when it last looked.
    focused: bool,
    /// The settings page is open.
    page: bool,
    /// The list of problems is, on top of the settings.
    problems: Option<ProblemPage>,
    updates: Updates,
    /// Whether Windows is in dark mode, as last heard.
    windows_dark: bool,
    recent: Vec<PathBuf>,
    browser: Option<Browser>,
    loading: Option<(Loading, Instant)>,
    dialog: Option<Dialog>,
    preview: Option<Preview>,
    /// What a small window was last told to be.
    size: Cell<egui::Vec2>,
    job: Option<Job>,
    /// The job is another Shoko's, and this one only shows it.
    link: Option<late::Link>,
    /// Files that are already there, while the job waits for what to do with them.
    asked: Option<Asked>,
    /// The finished job's outcome and when it arrived.
    outcome: Option<(Outcome, Instant)>,
    /// A minimized window blinks in the taskbar once when it needs the person.
    called: bool,
    /// How the other archives went, while the locked ones get another try.
    earlier: Option<Outcome>,
    /// Windows keeps the end of a drag to itself, so the window has to be told.
    let_go: bool,
    message: Option<(String, Instant)>,
    /// Work of a Shoko that was stopped, and where more of it comes in.
    left: Vec<shoko_core::Left>,
    left_over: mpsc::Receiver<Vec<shoko_core::Left>>,
    /// The one that goes away right now, and what still stays of it.
    removing: Option<mpsc::Receiver<Option<shoko_core::Left>>>,
    /// A folder that was to go, and that something is still in.
    kept: Option<PathBuf>,
    /// Nothing was drawn yet.
    fresh: bool,
    #[cfg(debug_assertions)]
    robot: crate::robot::Robot,
}

/// One question about files that are already there. The next one has a list of its own, even if it's as long.
struct Asked {
    clashes: Arc<Vec<Clash>>,
    /// Places in `CLASH`.
    picks: Vec<usize>,
    since: Instant,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, start: Start, settings: Shared, small: bool, crashed: bool) -> App {
        let windows_dark = cc.egui_ctx.system_theme() != Some(egui::Theme::Light);
        install(&cc.egui_ctx, settings.look(windows_dark));
        title_bar(&cc.egui_ctx, &settings);
        let main = matches!(start, Start::Home | Start::Settings | Start::Browse(_));
        let left_over = mpsc::channel();
        let recent = if small { vec![] } else { read_recent().unwrap_or_default() };
        let mut app = App { windows_dark, recent, left_over: left_over.1, ..App::bare(settings, small) };
        match start {
            Start::Home => {}
            Start::Settings => app.page = true,
            Start::Browse(path) => app.load(path, NameEncoding::Auto, None, &cc.egui_ctx),
            Start::AskExtract(archives) => {
                let archives = jobs::whole(&archives);
                app.dialog = Some(Dialog::extract(&app.settings, archives, NameEncoding::Auto, None, None))
            }
            Start::AskCreate(files) => app.dialog = Some(Dialog::create(&app.settings, files)),
            Start::Question(question, archive) => app.dialog = Some(Dialog::question(question, &archive)),
            Start::Job(job) => app.job = Some(*job),
            Start::Elsewhere(job) => (app.job, app.link) = (Some(*job), Some(Default::default())),
        }
        if crashed && !small {
            app.say(tr("Shoko didn't close properly last time. Settings, Problems says more."));
        }
        if let Ok(handle) = raw_window_handle::HasWindowHandle::window_handle(cc)
            && let raw_window_handle::RawWindowHandle::Win32(window) = handle.as_raw()
        {
            // A small window has a place of its own that nobody wants back.
            shoko_shell::at_sign_out(
                window.hwnd.get(),
                if main && !small { sign_out } else { |_| shoko_problems::finish() },
            );
            if main && !small {
                app.main_window = Some(window.hwnd.get());
                if let Some(place) = app.settings.window {
                    shoko_shell::restore(window.hwnd.get(), place);
                }
            }
        }
        // The other Shoko ends that one at any moment.
        if app.link.is_some() {
            return app;
        }
        let ctx = cc.egui_ctx.clone();
        std::thread::spawn(move || {
            let left = shoko_core::tidy_up();
            if !small {
                if !left.is_empty() && left_over.0.send(left).is_ok() {
                    ctx.request_repaint();
                }
                tidy();
            }
        });
        app
    }

    /// Before anything was read or started.
    fn bare(settings: Shared, small: bool) -> App {
        App {
            small,
            main_window: None,
            settings,
            focused: true,
            page: false,
            problems: None,
            updates: Updates::new(),
            windows_dark: true,
            recent: vec![],
            browser: None,
            loading: None,
            dialog: None,
            preview: None,
            size: Cell::default(),
            job: None,
            link: None,
            asked: None,
            outcome: None,
            called: false,
            earlier: None,
            let_go: false,
            message: None,
            left: Vec::new(),
            left_over: mpsc::channel().1,
            removing: None,
            kept: None,
            fresh: true,
            #[cfg(debug_assertions)]
            robot: Default::default(),
        }
    }

    fn load(&mut self, path: PathBuf, encoding: NameEncoding, password: Option<Password>, ctx: &egui::Context) {
        // An empty path is the list of drives.
        let mut path = if path.as_os_str().is_empty() { path } else { std::path::absolute(&path).unwrap_or(path) };
        let first = Format::first_part(&path);
        if first.is_file() {
            path = first;
        }
        self.page = false;
        self.message = None;
        self.preview = None;
        self.loading = Some((Loading::start(path, encoding, password, ctx), Instant::now()));
    }

    /// Like `load`, then goes to a folder in the archive or selects a file in the folder.
    fn load_at(&mut self, path: PathBuf, back: String, password: Option<Password>, ctx: &egui::Context) {
        let encoding = self.browser.as_ref().filter(|b| b.path == path).map_or(NameEncoding::Auto, |b| b.encoding);
        self.load(path, encoding, password, ctx);
        if let Some((loading, _)) = &mut self.loading {
            loading.back = back;
        }
    }

    fn say(&mut self, text: impl Into<String>) {
        self.message = Some((text.into(), Instant::now()));
    }

    fn start(&mut self, task: Task) {
        self.dialog = None;
        self.outcome = None;
        self.earlier = None;
        self.job = Some(Job::start(task));
    }

    fn pick_archive(&mut self, ui: &Ui, frame: &eframe::Frame) {
        let types = [
            "shoko", "zip", "7z", "rar", "iso", "tar", "gz", "xz", "bz2", "zst", "cab", "lzh", "lha", "cbz", "cbr",
            "cb7", "tgz", "txz", "tbz2", "tbz", "tzst", "001",
        ];
        let picker = rfd::FileDialog::new()
            .set_parent(frame)
            .add_filter(tr("Archives"), &types)
            .add_filter(tr("All files"), &["*"]);
        if let Some(path) = picker.pick_file() {
            self.load(path, NameEncoding::Auto, None, ui.ctx());
        }
    }

    fn dropped(&mut self, ui: &Ui) {
        let files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        // Dragged out of this window and dropped back on it.
        if files.is_empty() || self.job.is_some() || files.iter().any(|f| f.starts_with(peek_dir())) {
            return;
        }
        match (&mut self.dialog, &files[..]) {
            (Some(Dialog::Create(d)), _) => d.add(files),
            (Some(_), _) => {}
            _ if self.preview.is_some() => {}
            (None, _) if !self.page && self.browser.as_ref().is_some_and(|b| b.editable) => self.ask_add(files),
            (None, [one]) if Format::is_known(one) && one.is_file() => {
                self.load(one.clone(), NameEncoding::Auto, None, ui.ctx())
            }
            (None, _) if files.iter().all(|f| Format::is_known(f) && f.is_file()) => match &jobs::whole(&files)[..] {
                [one] => self.load(one.clone(), NameEncoding::Auto, None, ui.ctx()),
                all => self.ask_unpack(all.to_vec(), files),
            },
            (None, _) => self.dialog = Some(Dialog::create(&self.settings, files)),
        }
    }

    /// Several archives at once: unpack them, or pack them together?
    fn ask_unpack(&mut self, archives: Vec<PathBuf>, files: Vec<PathBuf>) {
        let title = count("Unpack {n} archives?", archives.len() as u64, &[]);
        let bin = if self.settings.bin { tr("Archives that came out fine then go to the Recycle Bin.") } else { "" };
        let text = sentences(&[tr("Each one gets its own folder, right beside it."), bin]);
        let task = Task::ExtractHere { archives, options: self.settings.extract(), bin: self.settings.bin };
        let other = Some((tr("Pack them together"), Other::Pack(files)));
        self.dialog = Some(Dialog::Ask(Box::new(AskDialog { title, text, go: tr("Unpack"), task: Some(task), other })));
    }

    fn ask_name(&mut self, rename: bool) {
        let Some(b) = &self.browser else { return };
        let id = match rename {
            true => match b.renamable() {
                Some(id) => Some(id),
                None => return,
            },
            false => None,
        };
        let place = id.map_or(b.folder, |id| b.tree.nodes[id].parent);
        let others = b.tree.nodes[place].children.iter().filter(|&&i| Some(i) != id);
        let taken = others.map(|&i| b.tree.nodes[i].name.to_lowercase()).collect();
        self.dialog = Some(Dialog::Name(NameDialog {
            title: id.map_or(tr("New folder").into(), |id| fill("Rename {name}", &[("name", &b.tree.nodes[id].name)])),
            text: id.map_or(String::new(), |id| b.tree.nodes[id].name.clone()),
            old: id.map(|id| b.tree.path(id)),
            folder: b.tree.path(place),
            taken,
            fresh: true,
        }));
    }

    fn named(&mut self, d: &NameDialog, ctx: &egui::Context) {
        let Some(b) = &self.browser else { return };
        let name = d.text.trim().to_owned();
        if b.on_disk {
            let (folder, old) = (b.path.clone(), d.old.clone());
            return match jobs::name_on_disk(&folder, old.as_deref(), &name) {
                Ok(()) => self.load_at(folder, name, None, ctx),
                Err(text) => self.say(text),
            };
        }
        let (change, done) = match &d.old {
            None => {
                let done = fill("Made the folder {name}", &[("name", &name)]);
                (Change { new_folder: Some(name), folder: d.folder.clone(), ..Default::default() }, done)
            }
            Some(old) => {
                let new = if d.folder.is_empty() { name.clone() } else { format!("{}/{name}", d.folder) };
                if new == *old {
                    return;
                }
                (
                    Change { rename: Some((old.clone(), new)), ..Default::default() },
                    fill("Renamed to {name}", &[("name", &name)]),
                )
            }
        };
        self.start(edit_task(b, change, done));
    }

    /// Opens a quick look at a file, or moves the open one.
    fn look(&mut self, id: usize, ctx: &egui::Context) {
        let Some(b) = &self.browser else { return };
        let node = &b.tree.nodes[id];
        let source = if b.on_disk {
            Source::Disk(b.path.join(&node.name))
        } else {
            let selection = Some(Selection { names: HashSet::from([b.tree.path(id)]), skip: 0 });
            let (encoding, password) = (b.encoding, b.password.clone());
            let options = ExtractOptions { encoding, password, selection, ..Default::default() };
            Source::Archive(b.path.clone(), Box::new(options))
        };
        self.preview = Some(match b.twin(id) {
            true => Preview::refused(id, node.name.clone(), node.size, tr(TWICE)),
            false => Preview::start(id, node.name.clone(), node.size, source, ctx),
        });
    }

    fn preview_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let Some(preview) = self.preview.as_mut().filter(|_| self.dialog.is_none()) else { return };
        let id = preview.id;
        let Some(wish) = preview.ui(ui) else { return };
        match wish {
            Wish::Close => self.preview = None,
            Wish::Step(by) => {
                if let Some(next) = self.browser.as_mut().and_then(|b| b.step(by)) {
                    self.look(next, ui.ctx());
                }
            }
            Wish::Open => {
                self.preview = None;
                let Some(b) = &self.browser else { return };
                let act = match b.on_disk {
                    true => Act::Visit(b.path.join(&b.tree.nodes[id].name)),
                    false => Act::Open(id),
                };
                self.act(act, ui, frame);
            }
            Wish::Unlock { wrong } => {
                self.preview = None;
                let Some(b) = &mut self.browser else { return };
                b.password = None;
                self.dialog = Some(Dialog::password(locked_title(&b.path), wrong, Then::Look(id)));
            }
        }
        ui.ctx().request_repaint();
    }

    /// Asks before putting files in the open archive.
    fn ask_add(&mut self, files: Vec<PathBuf>) {
        let Some(b) = &self.browser else { return };
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let taken: HashSet<String> =
            b.tree.nodes[b.folder].children.iter().map(|&i| b.tree.nodes[i].name.to_lowercase()).collect();
        let replaced = files.iter().filter(|f| taken.contains(&name(f).to_lowercase())).count() as u64;
        let (folder, n) = (b.tree.path(b.folder), files.len() as u64);
        let (what, done) = match (&files[..], folder.as_str()) {
            ([one], "") => (fill("{name} will be added.", &[("name", &name(one))]), added(&name(one))),
            ([one], f) => {
                let with: [(&str, &dyn std::fmt::Display); 2] = [("name", &name(one)), ("folder", &f)];
                (fill("{name} will be added to the folder {folder}.", &with), added(&name(one)))
            }
            (_, "") => (count("{n} items will be added.", n, &[]), count("Added {n} items", n, &[])),
            (_, f) => (
                count("{n} items will be added to the folder {folder}.", n, &[("folder", &f)]),
                count("Added {n} items", n, &[]),
            ),
        };
        let same = if replaced > 0 { tr("Files with the same name will be replaced.") } else { "" };
        let text = sentences(&[&what, same, slow(b.format)]);
        let other = match &files[..] {
            [one] if Format::is_known(one) && one.is_file() => Some((tr("Open it instead"), Other::Open(one.clone()))),
            _ => None,
        };
        let change = Change { add: files, folder, ..Default::default() };
        let title = fill("Add to {archive}", &[("archive", &b.title())]);
        let task = edit_task(b, change, done);
        self.dialog = Some(Dialog::Ask(Box::new(AskDialog { title, text, go: tr("Add"), task: Some(task), other })));
    }

    /// To the Recycle Bin. One file goes right away, since it can be put back. More than that could be a
    /// slip of the hand, so Shoko asks.
    fn throw_away(&mut self) {
        let Some(b) = &self.browser else { return };
        let files = b.chosen();
        let folder = b.selected.iter().any(|&i| b.tree.nodes[i].is_dir);
        let task = Task::Bin { files: files.clone(), open: false };
        let (title, text) = match &files[..] {
            [] => return,
            [_] if !folder => return self.start(task),
            [one] => (
                fill("Delete {name}?", &[("name", &one.file_name().unwrap_or_default().to_string_lossy())]),
                tr("The folder and everything in it goes to the Recycle Bin."),
            ),
            all => (count("Delete {n} items?", all.len() as u64, &[]), tr("They go to the Recycle Bin.")),
        };
        let (text, go) = (text.to_owned(), tr("Delete"));
        self.dialog = Some(Dialog::Ask(Box::new(AskDialog { title, text, go, task: Some(task), other: None })));
    }

    fn ask_delete(&mut self) {
        let Some(b) = &self.browser else { return };
        if b.on_disk {
            return self.throw_away();
        }
        let remove = b.take().names;
        let (title, done) = match remove.iter().next() {
            Some(one) if remove.len() == 1 => {
                let one = one.rsplit('/').next().unwrap_or(one);
                (fill("Delete {name}?", &[("name", &one)]), fill("Deleted {name}", &[("name", &one)]))
            }
            _ => {
                let n = remove.len() as u64;
                (count("Delete {n} items?", n, &[]), count("Deleted {n} items", n, &[]))
            }
        };
        let gone = key("It will be gone from {archive} for good. There is no Recycle Bin for this.");
        let text = sentences(&[&fill(gone, &[("archive", &b.title())]), slow(b.format)]);
        let (task, go) = (edit_task(b, Change { remove, ..Default::default() }, done), tr("Delete"));
        self.dialog = Some(Dialog::Ask(Box::new(AskDialog { title, text, go, task: Some(task), other: None })));
    }

    fn info(&mut self) {
        let Some(b) = &self.browser else { return };
        let one = b.selected.iter().next().filter(|_| b.selected.len() == 1).copied();
        let mut rows = Vec::new();
        let (title, file) = match one {
            Some(id) if b.on_disk => {
                let node = &b.tree.nodes[id];
                if !node.is_dir {
                    rows.push((tr("Size"), exact(node.size)));
                }
                rows.push((tr("Changed||the date"), words::moment(&node.modified)));
                rows.push((tr("Folder"), b.path.display().to_string()));
                (node.name.clone(), (!node.is_dir).then(|| b.path.join(&node.name)))
            }
            Some(id) => {
                let node = &b.tree.nodes[id];
                if node.is_dir {
                    rows.push((tr("Contains"), count("{n} files", node.files, &[])));
                }
                rows.push((tr("Size"), exact(node.size)));
                rows.push((tr("Changed||the date"), words::moment(&node.modified)));
                rows.push((tr("Folder"), format!("{}/{}", b.title(), b.tree.path(node.parent))));
                (node.name.clone(), None)
            }
            None => {
                let root = &b.tree.nodes[0];
                let parts = Format::all_parts(&b.path);
                let packed = parts.iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
                let locked = b.tree.nodes.iter().any(|n| n.encrypted);
                let kind = b.format.to_string();
                let kind = if locked { fill("{type}, with a password", &[("type", &kind)]) } else { kind };
                rows.push((tr("Type"), kind));
                rows.push((tr("Contains"), count("{n} files", root.files, &[])));
                let small = match root.size {
                    0 => exact(packed),
                    size => {
                        let part = words::decimal(packed as f64 * 100.0 / size as f64, 0);
                        fill("{size}, {percent}% of the original", &[("size", &exact(packed)), ("percent", &part)])
                    }
                };
                rows.push((tr("Unpacked||size without compression"), exact(root.size)));
                rows.push((tr("Archive||size of the file"), small));
                if parts.len() > 1 {
                    rows.push((tr("Parts"), parts.len().to_string()));
                }
                rows.push((tr("Folder"), b.home().display().to_string()));
                (b.title(), (parts.len() == 1).then(|| b.path.clone()))
            }
        };
        rows.retain(|r| !r.1.is_empty());
        self.dialog =
            Some(Dialog::Info(InfoDialog { title, rows, sums: file.map(Sums::start), compare: String::new() }));
    }

    /// The files in `into` are ready to paste.
    fn unpacked(&mut self, into: &Path, unmarked: bool) {
        let files: Vec<PathBuf> = std::fs::read_dir(into).into_iter().flatten().flatten().map(|f| f.path()).collect();
        match files.is_empty() {
            true => self.say(tr("There was nothing to unpack.")),
            false => self.copied(&files, unmarked),
        }
    }

    fn copied(&mut self, files: &[PathBuf], unmarked: bool) {
        match shoko_shell::copy(files) {
            true if unmarked => self.say(tr(late::UNMARKED)),
            true => self.say(count("Copied {n} items. Paste in any folder.", files.len() as u64, &[])),
            false => {
                note(Problem::Clipboard, Detail::None);
                self.say(tr("Windows did not accept the copy. Try again."));
            }
        }
    }

    fn take(&mut self, drag: bool, ui: &Ui) {
        let Some(b) = &self.browser else { return };
        if b.on_disk {
            let files = b.chosen();
            if !drag {
                return self.copied(&files, false);
            }
            // Only ever a copy, so a slip of the mouse cannot move anyone's files.
            self.let_go = true;
            shoko_shell::drag(&files);
            return ui.ctx().request_repaint();
        }
        let (archive, selection) = (b.path.clone(), b.take());
        let (tops, twice) = (b.tops(&selection), b.twice(&selection));
        let options = ExtractOptions {
            destination: Destination::Direct,
            encoding: b.encoding,
            password: b.password.clone(),
            selection: Some(selection),
            ..Default::default()
        };
        if drag {
            if tops.is_empty() {
                return self.say(tr("There is nothing here that can be dragged out."));
            }
            // Windows takes names that differ only in capitals for the same file.
            let names: HashSet<String> = tops.iter().map(|t| t.0.to_lowercase()).collect();
            if twice || names.len() < tops.len() {
                return self.say(tr(late::SAME_NAME));
            }
        }
        let into = peek_dir().join(format!("take-{}", stamp()));
        if let Err(e) = reserve_take(&into) {
            note(Problem::DragPrepare, &e);
            return self.say(tr(late::NO_ROOM));
        }
        let task = Task::Take { archive, into: into.clone(), options };
        if !drag {
            return self.start(task);
        }
        let Ok(_held) = shoko_core::hold_folders(&into, false) else { return self.say(tr(late::NO_ROOM)) };
        // Windows needs something to drag, so these are empty until the mouse button comes up.
        let mut files = Vec::new();
        for (name, is_dir) in tops {
            let path = into.join(name);
            let made = if is_dir { std::fs::create_dir(&path) } else { std::fs::File::create_new(&path).map(drop) };
            match made {
                Ok(()) => files.push(path),
                Err(e) => {
                    note(Problem::DragPrepare, &e);
                    return self.say(tr(late::NO_ROOM));
                }
            }
        }
        let Some(saved) = late::placeholders(&into, &files).filter(|s| s.len() == files.len()) else {
            return self.say(tr(late::NO_ROOM));
        };
        let saved = Rc::new(saved);
        let before = saved.clone();
        let end = Rc::new(RefCell::new(None));
        let (slot, to, wanted) = (end.clone(), into.clone(), files.clone());
        let fill = move || {
            let end = late::fill(task.clone(), &to, &wanted, &before, late::ask);
            let ready = matches!(end, End::Ready(_) | End::Unmarked(_));
            *slot.borrow_mut() = Some(end);
            ready
        };
        self.let_go = true;
        if !shoko_shell::drag_late(&files, fill) && end.borrow().is_none() && late::clear(&into, &saved).is_ok() {
            drop(_held);
            let _ = std::fs::remove_dir(&into);
        }
        let end = end.take();
        if matches!(end, Some(End::Unmarked(_))) {
            self.say(tr(late::UNMARKED));
        }
        match end {
            // The open archive keeps the password, so it is asked for only once.
            Some(End::Ready(Some(password)) | End::Unmarked(Some(password))) => {
                if let Some(b) = &mut self.browser {
                    b.password = Some(password);
                }
            }
            Some(End::Failed(job)) => self.job = Some(*job),
            Some(End::Refused(why)) => self.say(tr(why)),
            Some(End::Ready(None) | End::Unmarked(None) | End::Cancelled) | None => {}
        }
        ui.ctx().request_repaint();
    }

    /// So many steps out of nested archives, then to the folder around them.
    fn leave(&mut self, steps: usize, ctx: &egui::Context) {
        for _ in 0..steps {
            let Some(mut browser) = self.browser.take() else { return };
            if let Some(outer) = browser.outer.take() {
                ctx.send_viewport_cmd(ViewportCommand::Title(format!("{} - Shoko", outer.browser.title())));
                self.browser = Some(outer.browser);
                continue;
            }
            let (to, back) = match browser.path.parent() {
                Some(p) => (p.to_owned(), browser.title()),
                None => (PathBuf::new(), browser.path.display().to_string()),
            };
            self.browser = Some(browser);
            return self.load_at(to, back, None, ctx);
        }
    }

    fn act(&mut self, act: Act, ui: &Ui, frame: &eframe::Frame) {
        let Some(browser) = &self.browser else { return };
        let (archive, encoding, password) = (browser.path.clone(), browser.encoding, browser.password.clone());
        match act {
            Act::Leave(steps) => self.leave(steps, ui.ctx()),
            Act::Preview(id) => self.look(id, ui.ctx()),
            Act::Rename => self.ask_name(true),
            Act::NewFolder => self.ask_name(false),
            Act::Convert => {
                let (archives, into) = match browser.on_disk {
                    true => (browser.chosen(), None),
                    false => (vec![archive], Some(browser.home())),
                };
                let options = ExtractOptions { encoding, password, ..Default::default() };
                self.start(Task::Convert { archives, into, options, create: settings::effort(self.settings.level) });
            }
            Act::Visit(path) => {
                if path.as_os_str().is_empty() || path.is_dir() || Format::is_known(&path) {
                    self.load(path, NameEncoding::Auto, None, ui.ctx());
                } else {
                    jobs::open(&path);
                }
            }
            Act::Take { drag } => self.take(drag, ui),
            Act::Add => {
                let files = rfd::FileDialog::new().set_parent(frame).set_title(tr("Add to the archive")).pick_files();
                if let Some(files) = files {
                    self.ask_add(files);
                }
            }
            Act::Delete => self.ask_delete(),
            Act::DeleteArchive => {
                if browser.deletable() {
                    let files = Format::all_parts(&Format::first_part(&archive));
                    self.start(Task::Bin { files, open: true });
                }
            }
            Act::Refresh => self.load(archive, NameEncoding::Auto, None, ui.ctx()),
            Act::Show => {
                if let [one] = &browser.chosen()[..] {
                    jobs::reveal(one);
                }
            }
            Act::Info => self.info(),
            Act::Compress => self.dialog = Some(Dialog::create(&self.settings, browser.chosen())),
            Act::Extract(_) if browser.on_disk => match &jobs::whole(&browser.chosen())[..] {
                [one] => self.dialog = Some(Dialog::extract(&self.settings, vec![one.clone()], encoding, None, None)),
                archives => {
                    let (options, bin) = (self.settings.extract(), self.settings.bin);
                    self.start(Task::ExtractHere { archives: archives.to_vec(), options, bin });
                }
            },
            Act::Test if browser.on_disk => {
                self.start(Task::Test { archives: browser.chosen(), options: Default::default() });
            }
            Act::Settings => self.page = true,
            Act::PickArchive => self.pick_archive(ui, frame),
            Act::NewArchive => self.dialog = Some(Dialog::create(&self.settings, vec![])),
            Act::Explorer => jobs::open(&archive),
            Act::Home => {
                ui.ctx().send_viewport_cmd(ViewportCommand::Title("Shoko".into()));
                self.browser = None;
                if let Some(recent) = read_recent() {
                    self.recent = recent;
                }
            }
            Act::Extract(selection) => {
                let (home, nested) = (browser.home(), browser.outer.is_some());
                let mut dialog = Dialog::extract(&self.settings, vec![archive], encoding, password, selection);
                if let Dialog::Extract(d) = &mut dialog {
                    d.into = home.display().to_string();
                    d.bin = d.bin.filter(|_| !nested);
                }
                self.dialog = Some(dialog);
            }
            Act::Test => {
                let options = ExtractOptions { password, ..Default::default() };
                self.start(Task::Test { archives: vec![archive], options });
            }
            Act::Encoding(encoding) => self.load(archive, encoding, password, ui.ctx()),
            Act::Blocked => self.say(tr("Blocked: this file tries to unpack outside the folder you choose.")),
            Act::Open(id) if browser.twin(id) => self.say(tr(TWICE)),
            Act::Open(id) => {
                let into = peek_dir().join(stamp());
                if reserve_take(&into).is_err() {
                    return self.say(tr(late::NO_ROOM));
                }
                let (file, selection) = browser.peek(id, &into);
                let (destination, selection) = (Destination::Direct, Some(selection));
                let options = ExtractOptions { destination, encoding, password, selection, ..Default::default() };
                let nest = Format::is_known(&file);
                self.start(Task::Peek { archive, into, file, options, nest });
            }
        }
    }

    // ------------------------------------------------------------ home

    fn home_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let full = ui.max_rect();
        let time = ui.input(|i| i.time) as f32;
        scene(ui.painter(), full, clamp01(time * 2.0), time);
        if time < SETTLED {
            ui.ctx().request_repaint();
        }
        #[derive(Clone, Copy, PartialEq)]
        enum Menu {
            Open,
            New,
            Browse,
            Clear,
            Settings,
        }
        let mut menu = None;
        empty_space(ui, full).context_menu(|ui| {
            menu_item(ui, tr("Open archive"), "Ctrl+O", &mut menu, Menu::Open);
            menu_item(ui, tr("New archive"), "", &mut menu, Menu::New);
            menu_item(ui, tr("Browse folders"), "", &mut menu, Menu::Browse);
            ui.separator();
            if !self.recent.is_empty() {
                menu_item(ui, tr("Clear recent"), "", &mut menu, Menu::Clear);
            }
            menu_item(ui, tr("Settings"), "Ctrl+,", &mut menu, Menu::Settings);
        });
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
        let recent = self.recent.len().min(5).min(((full.height() - 400.0) / 36.0).max(0.0) as usize);
        let height = 300.0 + if recent > 0 { 50.0 + recent as f32 * 36.0 } else { 0.0 };
        let top = full.center().y - height / 2.0;
        let x = full.center().x;

        let k = ui.ctx().animate_bool_with_time(egui::Id::unique("drop"), hovering, 0.18);
        let chest = Rect::from_center_size(pos2(x, top + 56.0), vec2(104.0, 104.0) * (1.0 + 0.08 * k));
        Chest { fill: clamp01(time * 2.2), open: [k, k * 0.5], alpha: 1.0 }.paint(ui.painter(), chest);
        let title = if hovering { tr("Let go||of the mouse button") } else { tr("Drop files here") };
        centered(ui, pos2(x, top + 146.0), title, bold(26.0), theme().ink, full.width() - 40.0);
        let about = tr("Archives open. Anything else gets packed into one.");
        centered(ui, pos2(x, top + 180.0), about, font(14.5), theme().muted, full.width() - 40.0);
        // Side by side in the middle, each as wide as its words need.
        let words = [tr("Open archive"), tr("New archive"), tr("Browse folders")];
        let wide = words.map(|w| room(ui, w, 148.0));
        let from = x - wide.iter().sum::<f32>() / 2.0 - 8.0;
        let button = |i: usize| {
            let left = from + wide[..i].iter().map(|w| w + 8.0).sum::<f32>();
            Rect::from_min_size(pos2(left, top + 214.0), vec2(wide[i], 42.0))
        };
        if button_at(ui, button(2), words[2], Kind::Plain, true, 1.0) || menu == Some(Menu::Browse) {
            let downloads = std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("Downloads"));
            let start = downloads.filter(|d| d.is_dir()).unwrap_or_default();
            self.load(start, NameEncoding::Auto, None, ui.ctx());
        }
        if button_at(ui, button(0), words[0], Kind::Primary, true, 1.0) || menu == Some(Menu::Open) {
            self.pick_archive(ui, frame);
        }
        if button_at(ui, button(1), words[1], Kind::Plain, true, 1.0) || menu == Some(Menu::New) {
            self.dialog = Some(Dialog::create(&self.settings, vec![]));
        }
        if gear_at(ui, pos2(full.right() - 34.0, full.top() + 32.0)) || menu == Some(Menu::Settings) {
            self.page = true;
        }
        if menu == Some(Menu::Clear) {
            self.recent.clear();
            write_recent(&[]);
            return;
        }
        if recent == 0 {
            return;
        }
        let width = (full.width() - 48.0).min(520.0);
        let mut row = Rect::from_min_size(pos2(x - width / 2.0, top + 300.0), vec2(width, 36.0));
        line(ui, pos2(row.left() + 12.0, row.center().y), tr("Recent"), font(12.5), theme().muted, 200.0);
        let clear = Rect::from_min_max(pos2(row.right() - room(ui, tr("Clear"), 64.0), row.top() + 4.0), row.max)
            .with_max_y(row.top() + 32.0);
        if button_at(ui, clear, tr("Clear"), Kind::Quiet, true, 1.0) {
            self.recent.clear();
            write_recent(&[]);
            return;
        }
        let mut open = None;
        for path in &self.recent[..recent] {
            row = row.translate(vec2(0.0, 36.0));
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let hit = ui.interact(row, ui.scope_id().with(path), Sense::click());
            let folder = jobs::parent(path).display().to_string();
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name}, {folder}")));
            if hit.hovered() || hit.has_focus() {
                ui.painter().rect_filled(row, 8.0, theme().raised);
            }
            let used = line(
                ui.painter(),
                pos2(row.left() + 12.0, row.center().y),
                &name,
                font(14.0),
                theme().ink,
                width * 0.6,
            );
            let left = row.left() + used + 26.0;
            line(
                ui.painter(),
                pos2(left, row.center().y),
                &folder,
                font(12.5),
                theme().faint,
                row.right() - left - 12.0,
            );
            if hit.clicked() {
                open = Some(path.clone());
            }
        }
        if let Some(path) = open {
            self.load(path, NameEncoding::Auto, None, ui.ctx());
        }
    }

    // ------------------------------------------------------------ cards

    /// Draws `content` as the whole small window, or as a card over the main one.
    fn card<T>(&self, ui: &mut Ui, id: &str, size: egui::Vec2, content: impl FnOnce(&mut Ui, Rect) -> T) -> T {
        if self.small {
            if self.size.replace(size) != size {
                ui.ctx().send_viewport_cmd(ViewportCommand::MinInnerSize(size));
                ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
            }
            let rect = ui.max_rect().shrink(24.0);
            return ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(id), |ui| content(ui, rect)).inner;
        }
        let frame = egui::Frame::new().fill(theme().surface).corner_radius(14.0).inner_margin(24.0);
        let modal =
            egui::Modal::new(egui::Id::unique(id)).frame(frame).backdrop_color(egui::Color32::from_black_alpha(150));
        // Scrolls in a window that is too low for it.
        let most = (ui.max_rect().height() - 64.0).max(120.0);
        let scroll = egui::ScrollArea::vertical().max_height(most).min_scrolled_height(most);
        let shown = modal.show(ui.ctx(), |ui| {
            voice::cover(ui);
            let show = |ui: &mut Ui| {
                let rect = ui.allocate_exact_size(size - vec2(48.0, 48.0), Sense::hover()).0;
                content(ui, rect)
            };
            if size.y - 48.0 > most { scroll.show(ui, show).inner } else { show(ui) }
        });
        shown.inner
    }

    /// The end of a job, for a minimized window too, where nothing is drawn. Only here, so it happens once.
    fn job_over(&mut self, ctx: &egui::Context) {
        if self.outcome.is_none()
            && let Some(mut outcome) = self.job.as_ref().and_then(Job::outcome)
            && let Some(job) = self.job.take()
        {
            if let Some(earlier) = self.earlier.take() {
                outcome = outcome.after(earlier);
            }
            if !outcome.locked.is_empty() {
                let title = match &outcome.locked[..] {
                    [(one, _)] => locked_title(one),
                    all => count("{n} archives are locked", all.len() as u64, &[]),
                };
                if let Some(b) = &mut self.browser {
                    b.password = None;
                }
                let wrong = outcome.wrong_password;
                let then = Then::Retry(Box::new(job), Box::new(outcome));
                self.dialog = Some(Dialog::password(title, wrong, then));
                return ctx.request_repaint();
            }
            match &job.task {
                // An archive that changed is read again, in the folder that was open.
                Task::Edit { archive, options, .. } if outcome.result.is_some() => {
                    let back = self.browser.as_ref().map_or(String::new(), |b| b.tree.path(b.folder));
                    self.load_at(archive.clone(), back, options.password.clone(), ctx);
                    if outcome.problems.is_empty() {
                        self.say(outcome.title);
                        return self.close_job(ctx);
                    }
                }
                Task::Take { into, .. } if outcome.problems.is_empty() && !outcome.cancelled => {
                    let into = into.clone();
                    self.close_job(ctx);
                    return self.unpacked(&into, outcome.unmarked);
                }
                Task::Take { .. } => {
                    outcome.result = None;
                }
                Task::Peek { into, file, nest: true, .. } => {
                    let copy = TempDir(into.clone());
                    if outcome.problems.is_empty() && !outcome.cancelled {
                        self.load(file.clone(), NameEncoding::Auto, None, ctx);
                        if let Some((loading, _)) = &mut self.loading {
                            loading.nest = Some(copy);
                        }
                    }
                }
                Task::Bin { open, .. } => {
                    let (open, path) = (*open, self.browser.as_ref().map(|b| b.path.clone()));
                    match path {
                        Some(path) if !open => self.load(path, NameEncoding::Auto, None, ctx),
                        Some(path) if !path.exists() => self.leave(1, ctx),
                        _ => {}
                    }
                    if outcome.problems.is_empty() {
                        self.say(outcome.title);
                        return self.close_job(ctx);
                    }
                }
                Task::Extract { .. }
                | Task::ExtractHere { .. }
                | Task::Convert { .. }
                | Task::Create { .. }
                | Task::Repair { .. } => {
                    match &self.browser {
                        // A folder shows the new files, and no archive that is in the Recycle Bin now.
                        Some(b) if b.on_disk => self.load(b.path.clone(), NameEncoding::Auto, None, ctx),
                        // The open archive may be there too.
                        Some(b) if b.outer.is_none() && !b.path.exists() => self.leave(1, ctx),
                        _ => {}
                    }
                }
                _ => {}
            }
            // The copy of one that came out of another archive would be gone with its folder.
            outcome.repairable.retain(|p| !p.starts_with(peek_dir()));
            let peek = matches!(job.task, Task::Peek { .. });
            if outcome.cancelled || (peek && outcome.problems.is_empty()) {
                return self.close_job(ctx);
            }
            reveal(&self.settings, &job.task, &outcome);
            self.job = Some(job);
            self.outcome = Some((outcome, Instant::now()));
            ctx.request_repaint();
        }
        match (&self.job, &self.outcome) {
            // A window that is seen looks far more often.
            (Some(_), None) => ctx.request_repaint_after(Duration::from_millis(250)),
            // From the right-click menu, a clean result needs no reading.
            (Some(_), Some((_, at))) if self.closes_itself() => {
                if at.elapsed() > Duration::from_millis(700) {
                    return self.close_job(ctx);
                }
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            _ => {}
        }
    }

    /// Checking exists to show its answer, so that one stays.
    fn closes_itself(&self) -> bool {
        let checking = self
            .job
            .as_ref()
            .is_some_and(|j| matches!(j.task, Task::Test { .. } | Task::Convert { .. } | Task::Repair { .. }));
        let clean = self.outcome.as_ref().is_some_and(|(o, _)| o.problems.is_empty() && o.notes.is_empty());
        self.small && clean && !checking
    }

    /// The job can't go on, or go away, without the person.
    fn waits(&self) -> bool {
        let asks = self.job.as_ref().is_some_and(|j| j.control.question().is_some());
        let locked = matches!(&self.dialog, Some(Dialog::Password(PasswordDialog { then: Then::Retry(..), .. })));
        asks || locked || (self.outcome.is_some() && !self.closes_itself())
    }

    /// Until the next picture while something works. Each one costs time that the work could use, and Windows
    /// doesn't say when another window covers this one.
    fn pace(&self) -> Duration {
        Duration::from_millis(if self.focused { 33 } else { 100 })
    }

    fn job_ui(&mut self, ui: &mut Ui) {
        let Some(mut job) = self.job.take() else { return };
        let time = ui.input(|i| i.time) as f32;
        let Some((outcome, at)) = self.outcome.clone() else {
            if let Some(clashes) = job.control.question() {
                let same = |a: &Asked| Arc::ptr_eq(&a.clashes, &clashes);
                let mut asked = self.asked.take().filter(same).unwrap_or_else(|| {
                    letters(ui.ctx(), clashes.iter().map(|c| c.name.as_str()));
                    Asked { clashes: clashes.clone(), picks: vec![0; clashes.len()], since: Instant::now() }
                });
                let rows = clashes.len().min(6) as f32;
                // In a narrow window the choice stands above what is said about the files.
                let wide = if self.small { 720.0 } else { (ui.max_rect().width() - 16.0).min(720.0) };
                let size = vec2(wide, 252.0 + rows * clash_row(wide - 48.0));
                // A key that is still held down from before is no answer.
                let sure = asked.since.elapsed() > Duration::from_millis(600);
                match self.card(ui, "clashes", size, |ui, r| clashes_ui(ui, r, &clashes, &mut asked.picks, sure)) {
                    Some(true) => job.control.answer(asked.picks.iter().map(|&p| CLASH[p].1).collect()),
                    Some(false) => job.control.cancel(),
                    None => {}
                }
                self.asked = Some(asked);
                ui.ctx().request_repaint_after(Duration::from_millis(100));
                self.job = Some(job);
                return;
            }
            ui.ctx().request_repaint_after(self.pace());
            // Quick jobs never flash a card.
            if self.small || job.started.elapsed() > Duration::from_millis(200) {
                self.card(ui, "job", job_size(&job), |ui, r| working(ui, r, &mut job, time));
            }
            self.job = Some(job);
            return;
        };
        let lines: Vec<&String> = outcome.problems.iter().chain(&outcome.notes).collect();
        // The mark comes in.
        if at.elapsed() < Duration::from_millis(700) {
            ui.ctx().request_repaint();
        }
        let size = vec2(460.0, if lines.is_empty() { 220.0 } else { 360.0 });
        let close = self.card(ui, "job", size, |ui, r| finished(ui, r, &outcome, &lines, at.elapsed().as_secs_f32()));
        match close {
            None => self.job = Some(job),
            Some(Finish::Close) => self.close_job(ui.ctx()),
            Some(Finish::Again) => self.start(job.task.clone().trust()),
            Some(Finish::Repair) => self.start(Task::Repair { archives: outcome.repairable }),
        }
    }

    /// Tells the Shoko whose job this is what was pressed.
    fn report(&mut self, ctx: &egui::Context) {
        let (Some(link), Some(job)) = (&mut self.link, &self.job) else { return };
        if ctx.input(|i| i.viewport().close_requested()) {
            job.control.cancel();
        }
        if link.tell(&job.control, !self.fresh, std::io::stdout().lock()) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn close_job(&mut self, ctx: &egui::Context) {
        self.job = None;
        self.outcome = None;
        if self.small {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn dialog_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let size = match &dialog {
            Dialog::Ask(_) => vec2(480.0, 240.0),
            Dialog::Info(d) => {
                vec2(600.0, 144.0 + 26.0 * d.rows.len() as f32 + if d.sums.is_some() { 110.0 } else { 0.0 })
            }
            Dialog::Extract(d) if d.bin.is_none() => EXTRACT_SIZE - vec2(0.0, 36.0),
            Dialog::Extract(_) => EXTRACT_SIZE,
            Dialog::Create(d) if Pack::ALL[d.pack] == Pack::Shoko => CREATE_SIZE + REPAIR_ROW,
            Dialog::Create(_) => CREATE_SIZE,
            Dialog::Name(_) => vec2(460.0, 210.0),
            Dialog::Password(_) => QUESTION_SIZE,
        };
        let answer = self.card(ui, "dialog", size, |ui, r| match &mut dialog {
            Dialog::Ask(d) => ask_ui(ui, r, d),
            Dialog::Info(d) => info_ui(ui, r, d),
            Dialog::Extract(d) => extract_ui(ui, r, d, frame),
            Dialog::Create(d) => create_ui(ui, r, d, frame),
            Dialog::Name(d) => name_ui(ui, r, d),
            Dialog::Password(d) => password_ui(ui, r, d),
        });
        match answer {
            None => self.dialog = Some(dialog),
            Some(Answer::Go(task)) => self.start(*task),
            Some(Answer::Yes) => {
                late::tell("");
                ui.ctx().send_viewport_cmd(ViewportCommand::Close);
            }
            Some(Answer::Name) => {
                if let Dialog::Name(d) = &dialog {
                    self.named(d, ui.ctx());
                }
            }
            Some(Answer::Other(Other::Open(path))) => self.load(path, NameEncoding::Auto, None, ui.ctx()),
            Some(Answer::Other(Other::Pack(files))) => self.dialog = Some(Dialog::create(&self.settings, files)),
            Some(Answer::Unlock(password)) => match dialog {
                Dialog::Password(PasswordDialog { then: Then::Load(path, encoding, nest), .. }) => {
                    self.load(path, encoding, password, ui.ctx());
                    if let Some((loading, _)) = &mut self.loading {
                        loading.nest = nest;
                    }
                }
                Dialog::Password(PasswordDialog { then: Then::Look(id), .. }) => {
                    if let Some(b) = &mut self.browser {
                        b.password = password;
                    }
                    self.look(id, ui.ctx());
                }
                Dialog::Password(PasswordDialog { then: Then::Retry(job, outcome), .. }) => {
                    // The open archive keeps it, so it is asked for only once.
                    if let Some(b) = &mut self.browser {
                        b.password = password.clone();
                    }
                    self.start(job.task.clone().unlock(&outcome.locked, password));
                    self.earlier = Some(*outcome);
                }
                Dialog::Password(PasswordDialog { then: Then::Tell, text, .. }) => {
                    late::tell(&text);
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
                _ => {}
            },
            Some(Answer::Cancel)
                if let Dialog::Password(PasswordDialog { then: Then::Retry(_, outcome), .. }) = &dialog
                    && outcome.is_partial() =>
            {
                let Dialog::Password(PasswordDialog { then: Then::Retry(job, outcome), .. }) = dialog else { return };
                // The same key press must not close the summary too.
                ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape));
                self.job = Some(*job);
                self.outcome = Some((outcome.give_up(), Instant::now()));
            }
            Some(Answer::Cancel) if self.small => ui.ctx().send_viewport_cmd(ViewportCommand::Close),
            Some(Answer::Cancel) => {}
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme().bg.to_normalized_gamma_f32()
    }

    /// Before each `ui`, and alone while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.job_over(ctx);
        self.report(ctx);
        // Another window may have changed something meanwhile, like what happens to an archive after unpacking.
        let focused = ctx.input(|i| i.raw.focused);
        if focused && !std::mem::replace(&mut self.focused, focused) {
            self.settings_again(ctx);
        }
        self.focused = focused;
        let calls = self.waits() && ctx.input(|i| i.viewport().minimized == Some(true));
        if calls && !self.called {
            let kind = egui::UserAttentionType::Informational;
            ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(kind));
        }
        self.called = calls;
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        ui.painter().rect_filled(ui.max_rect(), 0.0, if self.small { theme().surface } else { theme().bg });
        self.dropped(ui);
        if std::mem::take(&mut self.fresh) {
            let mut text: Vec<String> = self.recent.iter().map(|p| p.display().to_string()).collect();
            text.extend(self.job.iter().flat_map(|j| j.batch.names.iter().cloned().chain([j.title()])));
            match &self.dialog {
                Some(Dialog::Create(d)) => text.extend([d.folder.clone(), d.name.clone()]),
                Some(Dialog::Extract(d)) => text.extend([d.into.clone(), d.archives[0].display().to_string()]),
                Some(Dialog::Password(d)) => text.push(d.title.clone()),
                Some(Dialog::Ask(d)) => text.push(d.title.clone()),
                _ => {}
            }
            letters(ui.ctx(), text.iter().map(String::as_str));
        }
        if let (Some(_), Some(job)) = (&self.link, &self.job) {
            letters(ui.ctx(), std::iter::once(job.control.current().as_str()));
        }
        if let Some((loading, _)) = &mut self.loading
            && let Ok(result) = loading.result.try_recv()
        {
            let (path, encoding, back) = (loading.path.clone(), loading.encoding, loading.back.clone());
            let nest = loading.nest.take();
            self.loading = None;
            match result {
                Ok(mut browser) => {
                    if let Some(old) = &self.browser {
                        browser.look_like(old);
                    }
                    letters(ui.ctx(), browser.tree.nodes.iter().map(|n| n.name.as_str()));
                    if !browser.on_disk && self.settings.recent && !path.starts_with(peek_dir()) {
                        remember(&path);
                    }
                    ui.ctx().send_viewport_cmd(ViewportCommand::Title(format!("{} - Shoko", browser.title())));
                    if !back.is_empty() {
                        browser.back(&back);
                    }
                    match (nest, self.browser.take()) {
                        (Some(copy), Some(old)) => browser.put_inside(old, copy),
                        // The same archive read again is still inside the other one.
                        (_, Some(old)) if old.path == browser.path && old.outer.is_some() => {
                            (browser.outer, browser.editable) = (old.outer, false);
                        }
                        _ => {}
                    }
                    self.browser = Some(browser);
                }
                Err(Error::Password { wrong }) => {
                    self.dialog = Some(Dialog::password(locked_title(&path), wrong, Then::Load(path, encoding, nest)));
                }
                Err(e @ Error::Repairable(_)) if !path.starts_with(peek_dir()) => {
                    jobs::trouble(Problem::Read, &e);
                    self.dialog = Some(Dialog::damaged(path));
                }
                Err(e) => {
                    jobs::trouble(Problem::Read, &e);
                    self.say(jobs::explain(&e));
                }
            }
        }
        if !self.small {
            let busy = self.dialog.is_some() || self.preview.is_some() || self.job.is_some() || self.loading.is_some();
            if !busy && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.pick_archive(ui, frame);
            }
            // The list usually arrives within a frame or two; only show the wait if it is one.
            let waiting = self.loading.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_millis(120));
            if !busy && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Comma)) {
                self.page = !self.page;
            }
            self.update(ui.ctx(), busy);
            if !self.page {
                self.problems = None;
            }
            if self.page {
                self.settings_ui(ui, !busy);
            } else if waiting {
                self.loading_ui(ui);
            } else if let Some(browser) = &mut self.browser {
                if let Some(act) = browser.ui(ui, !busy) {
                    self.act(act, ui, frame);
                }
            } else if self.loading.is_none() {
                self.home_ui(ui, frame);
            }
            if self.loading.is_some() {
                ui.ctx().request_repaint_after(self.pace());
            }
        }
        self.drop_hint(ui);
        self.left_card(ui);
        self.update_card(ui);
        self.preview_ui(ui, frame);
        self.dialog_ui(ui, frame);
        self.job_ui(ui);
        self.report(ui.ctx());
        self.message_ui(ui);
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if std::mem::take(&mut self.let_go) {
            let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
            // Far outside, so nothing in the window counts as clicked.
            input.events.push(egui::Event::PointerButton { pos: pos2(-9e3, -9e3), button, pressed: false, modifiers });
            input.events.push(egui::Event::PointerGone);
        }
        #[cfg(debug_assertions)]
        self.robot.drive(_ctx, input);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(place) = self.main_window.and_then(shoko_shell::placement) {
            Settings::remember_window(place);
        }
        // Nothing to wait for if it is another Shoko's.
        if let (Some(job), None) = (&self.job, &self.link) {
            job.stop();
        }
    }
}

impl App {
    fn settings_ui(&mut self, ui: &mut Ui, active: bool) {
        if let Some(page) = &mut self.problems {
            if page.ui(ui, active) {
                self.problems = None;
            }
            return;
        }
        let mut new = self.settings.clone();
        match settings::page(ui, &mut new, &mut self.updates, active) {
            Some(settings::Leave::Done) => self.page = false,
            Some(settings::Leave::Problems) => self.problems = Some(ProblemPage::default()),
            None => {}
        }
        if new == *self.settings {
            return;
        }
        if !new.recent {
            self.recent.clear();
            write_recent(&[]);
        }
        self.keep(new, ui.ctx());
    }

    fn keep(&mut self, settings: Settings, ctx: &egui::Context) {
        let before = (self.settings.theme, self.settings.language);
        if !self.settings.keep(settings) {
            self.say(tr("Your settings couldn't be saved."));
        }
        self.dress(before, ctx);
    }

    fn settings_again(&mut self, ctx: &egui::Context) {
        let before = (self.settings.theme, self.settings.language);
        self.settings.refresh();
        if !self.settings.recent {
            self.recent.clear();
        }
        self.dress(before, ctx);
    }

    /// Puts on the theme and the language if they aren't the ones from `before`.
    fn dress(&self, before: (Option<usize>, Option<words::Lang>), ctx: &egui::Context) {
        if self.settings.language != before.1 {
            words::speak(self.settings.language);
            fonts(ctx);
        }
        if self.settings.theme != before.0 {
            apply(ctx, self.settings.look(self.windows_dark));
            title_bar(ctx, &self.settings);
        }
    }

    /// Follows Windows' theme, looks for updates, and starts one once nothing else is going on.
    fn update(&mut self, ctx: &egui::Context, busy: bool) {
        if self.settings.theme.is_none()
            && let Some(now) = ctx.system_theme()
            && (now == egui::Theme::Dark) != self.windows_dark
        {
            self.windows_dark = !self.windows_dark;
            apply(ctx, self.settings.look(self.windows_dark));
        }
        if self.updates.poll(ctx, self.settings.updates, self.settings.checked, &self.settings.skip) {
            self.keep(Settings { checked: updates::now(), ..self.settings.clone() }, ctx);
        }
        if let State::Ready(setup) = &self.updates.state
            && !busy
        {
            match shoko_shell::quietly(|| std::process::Command::new(&setup.path).arg("--update").spawn()) {
                Ok(_) => {
                    self.updates.state = State::Idle;
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
                Err(e) => {
                    note(Problem::UpdateStart, &e);
                    self.updates.state = State::Failed(fill("The update didn't start ({why}).", &[("why", &e)]));
                }
            }
        }
    }

    /// Says in the corner where work of a Shoko that was stopped still lies.
    fn left_card(&mut self, ui: &Ui) {
        self.left.extend(self.left_over.try_iter().flatten());
        match self.removing.as_ref().map(mpsc::Receiver::try_recv) {
            Some(Err(mpsc::TryRecvError::Empty)) => return,
            Some(Ok(Some(rest))) => {
                self.kept = Some(rest.folder.clone());
                self.left.insert(0, rest);
                self.removing = None;
            }
            Some(Ok(None)) => {
                self.say(tr("Removed what was left of the unpacking"));
                self.removing = None;
            }
            Some(Err(mpsc::TryRecvError::Disconnected)) => self.removing = None,
            None => {}
        }
        if self.small || self.page || self.preview.is_some() || self.dialog.is_some() || self.job.is_some() {
            return;
        }
        let Some(left) = self.left.first() else { return };
        let (mut seen, mut remove) = (false, false);
        let area = egui::Area::new(egui::Id::unique("left")).order(egui::Order::Foreground);
        area.anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -48.0)).show(ui.ctx(), |ui| {
            let frame = egui::Frame::new().fill(theme().raised).corner_radius(12.0).inner_margin(18.0);
            frame.stroke(egui::Stroke::new(1.0, theme().line)).show(ui, |ui| {
                let words = [tr("Show folder"), tr("Remove it"), tr("Leave it, don't tell me again")];
                let (show, away) = (room(ui, words[0], 110.0), room(ui, words[1], 110.0));
                let leave = room(ui, words[2], if left.removable { 200.0 } else { 226.0 });
                let wide = 344f32.max(if left.removable { show + 8.0 + away } else { show + 8.0 + leave });
                let text = |text: String, color| ui.painter().layout(text, font(13.0), color, wide);
                let what = text(left.what(), theme().ink);
                let still = match left.removable {
                    true => key("What it had unpacked so far is still here: {folder}"),
                    _ if self.kept.as_ref() == Some(&left.folder) => {
                        key("The rest was changed or is in use, so it stays here: {folder}")
                    }
                    _ => key("Some of its work is still here: {folder}"),
                };
                let place = text(fill(still, &[("folder", &left.folder.display())]), theme().muted);
                let (top, all) = (what.size().y + 8.0, what.size().y + place.size().y + 60.0);
                // Three buttons need two rows.
                let row = if left.removable { 42.0 } else { 0.0 };
                let r = ui.allocate_exact_size(vec2(wide, all + row), Sense::hover()).0;
                Loud(ui).words(r.with_max_y(r.top() + top), &left.what(), &font(13.0));
                Loud(ui).words(r.with_min_y(r.top() + top), place.text(), &font(13.0));
                ui.painter().galley(r.min, what, theme().ink);
                ui.painter().galley(r.min + vec2(0.0, top), place, theme().muted);
                let button = |x: f32, up: f32, w: f32| {
                    Rect::from_min_size(pos2(r.left() + x, r.bottom() - 36.0 - up), vec2(w, 36.0))
                };
                if button_at(ui, button(0.0, row, show), words[0], Kind::Plain, true, 1.0) {
                    jobs::reveal(&left.folder);
                    seen = true;
                }
                if left.removable && button_at(ui, button(show + 8.0, row, away), words[1], Kind::Plain, true, 1.0) {
                    (seen, remove) = (true, true);
                }
                // Its text begins where the others do.
                let at = if left.removable { -12.0 } else { show + 8.0 };
                if button_at(ui, button(at, 0.0, leave), words[2], Kind::Quiet, true, 1.0) {
                    left.forget();
                    seen = true;
                }
            });
        });
        if seen {
            let mut left = self.left.remove(0);
            if remove {
                // Beside the window: it can be many files.
                let ((send, rest), ctx) = (mpsc::channel(), ui.ctx().clone());
                std::thread::spawn(move || {
                    left.removable = false;
                    let _ = send.send((!left.remove()).then_some(left));
                    ctx.request_repaint();
                });
                self.removing = Some(rest);
            }
        }
    }

    /// Offers a new version in the corner.
    fn update_card(&mut self, ui: &Ui) {
        if !self.updates.card
            || !self.left.is_empty()
            || self.small
            || self.page
            || self.preview.is_some()
            || self.dialog.is_some()
            || self.job.is_some()
        {
            return;
        }
        let (title, about) = match &self.updates.state {
            State::Found(r) => (
                fill("Shoko {version} is out", &[("version", &r.version)]),
                fill("You have {version}.", &[("version", &updates::VERSION)]),
            ),
            State::Loading(_) | State::Ready(_) => {
                (tr("Updating Shoko").into(), tr("Shoko restarts when it's ready.").into())
            }
            State::Failed(why) => (tr("The update didn't work").into(), why.clone()),
            _ => return,
        };
        let area = egui::Area::new(egui::Id::unique("update")).order(egui::Order::Foreground);
        area.anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -48.0)).show(ui.ctx(), |ui| {
            let frame = egui::Frame::new().fill(theme().raised).corner_radius(12.0).inner_margin(18.0);
            frame.stroke(egui::Stroke::new(1.0, theme().line)).show(ui, |ui| {
                let words = [tr("Update now"), tr("What's new"), tr("Later"), tr("Skip||this version")];
                let mut wide = [110.0, 102.0, 62.0, 58.0];
                words.iter().zip(&mut wide).for_each(|(w, least)| *least = room(ui, w, *least));
                let found = matches!(self.updates.state, State::Found(_));
                let all = if found { wide.iter().sum::<f32>() + 12.0 } else { 0.0 };
                let r = ui.allocate_exact_size(vec2(all.max(344.0), 92.0), Sense::hover()).0;
                line(&Loud(ui), pos2(r.left(), r.top() + 10.0), &title, bold(16.0), theme().ink, r.width());
                say(&Loud(ui), pos2(r.left(), r.top() + 34.0), &about, font(13.0), theme().muted, r.width());
                let button = |x: f32, w: f32| Rect::from_min_size(pos2(r.left() + x, r.bottom() - 36.0), vec2(w, 36.0));
                match &self.updates.state {
                    State::Found(release) => {
                        let (page, version) = (release.page(), release.version.clone());
                        if button_at(ui, button(0.0, wide[0]), words[0], Kind::Primary, true, 1.0) {
                            self.updates.download(ui.ctx());
                        }
                        if button_at(ui, button(wide[0] + 4.0, wide[1]), words[1], Kind::Quiet, true, 1.0) {
                            settings::open(&page);
                        }
                        if button_at(ui, button(wide[0] + wide[1] + 8.0, wide[2]), words[2], Kind::Quiet, true, 1.0) {
                            self.updates.card = false;
                        }
                        if button_at(ui, button(r.width() - wide[3], wide[3]), words[3], Kind::Quiet, true, 1.0) {
                            self.updates.card = false;
                            self.keep(Settings { skip: version, ..self.settings.clone() }, ui.ctx());
                        }
                    }
                    State::Failed(_) => {
                        if button_at(ui, button(0.0, room(ui, tr("Close"), 80.0)), tr("Close"), Kind::Plain, true, 1.0)
                        {
                            self.updates.card = false;
                        }
                    }
                    _ => {
                        let bar = Rect::from_min_size(pos2(r.left(), r.bottom() - 22.0), vec2(r.width(), 8.0));
                        progress(ui, bar, self.updates.progress(), 1.0);
                    }
                }
            });
        });
    }

    fn loading_ui(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let time = ui.input(|i| i.time) as f32;
        let Some((loading, _)) = &self.loading else { return };
        let chest = Rect::from_center_size(full.center() - vec2(0.0, 60.0), vec2(84.0, 84.0));
        Chest { open: searching(time), ..Default::default() }.paint(ui.painter(), chest);
        let name = loading.path.file_name().unwrap_or_default().to_string_lossy();
        let text = fill("Reading {name}", &[("name", &name)]);
        centered(&Loud(ui), full.center() + vec2(0.0, 20.0), &text, bold(17.0), theme().ink, full.width() - 60.0);
        let about = tr("This type has no file list, so Shoko has to read all of it.");
        centered(ui, full.center() + vec2(0.0, 48.0), about, font(13.5), theme().muted, full.width() - 60.0);
        let rect = Rect::from_center_size(full.center() + vec2(0.0, 96.0), vec2(room(ui, tr("Cancel"), 110.0), 38.0));
        if button_at(ui, rect, tr("Cancel"), Kind::Plain, true, 1.0) {
            self.loading = None;
        }
    }

    fn drop_hint(&self, ui: &Ui) {
        let Some(b) =
            self.browser.as_ref().filter(|b| b.editable && !self.small && !self.page && self.dialog.is_none())
        else {
            return;
        };
        if ui.input(|i| i.raw.hovered_files.is_empty()) {
            return;
        }
        let r = ui.max_rect();
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("drop hint")));
        p.rect_filled(r, 0.0, egui::Color32::from_black_alpha(170));
        p.rect_stroke(r.shrink(12.0), 14.0, egui::Stroke::new(2.0, theme().accent_ink), egui::StrokeKind::Inside);
        let text = fill("Drop to add to {archive}", &[("archive", &b.title())]);
        centered(&p, r.center(), &text, bold(22.0), theme().ink, r.width() - 80.0);
    }

    fn message_ui(&mut self, ui: &mut Ui) {
        let Some((text, at)) = &self.message else { return };
        let age = at.elapsed().as_secs_f32();
        if age > 7.0 {
            self.message = None;
            return;
        }
        ui.ctx().request_repaint_after(Duration::from_millis(if age < 0.3 { 16 } else { 200 }));
        let full = ui.max_rect();
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("message")));
        let galley = p.layout(text.clone(), font(14.0), theme().ink, (full.width() - 80.0).min(560.0));
        let size = galley.size() + vec2(36.0, 24.0);
        let y = full.bottom() - 48.0 - size.y / 2.0 + (1.0 - ease_out(age * 5.0)) * 30.0;
        let rect = Rect::from_center_size(pos2(full.center().x, y), size);
        voice::notice(ui.ctx(), rect, text);
        p.rect_filled(rect, 10.0, theme().hover);
        p.galley(rect.min + vec2(18.0, 12.0), galley, theme().ink);
    }
}

/// The window's own title bar goes light or dark with the theme.
fn title_bar(ctx: &egui::Context, settings: &Settings) {
    ctx.send_viewport_cmd(ViewportCommand::SetTheme(match settings.theme.and_then(|i| THEMES.get(i)) {
        None => egui::SystemTheme::SystemDefault,
        Some(t) if t.dark => egui::SystemTheme::Dark,
        Some(_) => egui::SystemTheme::Light,
    }));
}

/// Opens the folder with what was just unpacked, for those who want that.
pub fn reveal(settings: &Settings, task: &Task, outcome: &Outcome) {
    if let (Task::Extract { .. } | Task::ExtractHere { .. }, Some(result)) = (task, &outcome.result)
        && settings.reveal
        && outcome.problems.is_empty()
    {
        jobs::reveal(result);
    }
}

/// Drawers opening and closing in turn.
fn searching(time: f32) -> [f32; 2] {
    [0.0, 1.2].map(|late: f32| (time * 3.0 - late).sin().max(0.0))
}

fn working(ui: &mut Ui, r: Rect, job: &mut Job, time: f32) {
    let done = job.fraction();
    let chest = Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(56.0, 56.0));
    let open = if done.is_none() { searching(time) } else { [0.0; 2] };
    Chest { fill: done.unwrap_or(1.0), open, alpha: 1.0 }.paint(ui.painter(), chest);
    let x = chest.right() + 18.0;
    let width = r.right() - x;
    line(&Loud(ui), pos2(x, r.top() + 18.0), &job.title(), bold(16.0), theme().ink, width);
    say(ui, pos2(x, r.top() + 44.0), &job.status(), font(13.0), theme().muted, width);
    let bar = Rect::from_min_size(pos2(r.left(), r.top() + 82.0), vec2(r.width(), 8.0));
    match done {
        Some(done) => progress(ui, bar, done, 1.0),
        None => progress(ui.painter(), bar, 0.0, 1.0),
    }
    if done.is_none() {
        let at = bar.left() + (bar.width() - 80.0) * (0.5 - 0.5 * (time * 2.2).cos());
        progress(ui.painter(), Rect::from_min_size(pos2(at, bar.top()), vec2(80.0, 8.0)), 1.0, 1.0);
    }
    let at = pos2(r.left(), bar.bottom() + 20.0);
    line(ui, at, &job.control.current(), font(12.5), theme().faint, r.width());
    if job.batch.is_list() {
        let area = Rect::from_min_max(pos2(r.left(), r.top() + 126.0), pos2(r.right(), r.bottom() - 54.0));
        batch_list(ui, area, job);
    }
    // As wide as the longest of them, so nothing moves when one becomes another.
    let wide = [tr("Pause"), tr("Resume"), tr("Cancel")].iter().fold(102.0, |w: f32, t| w.max(room(ui, t, 102.0)));
    let button =
        |i: f32| Rect::from_min_size(pos2(r.right() - (wide + 8.0) * i + 8.0, r.bottom() - 38.0), vec2(wide, 38.0));
    let paused = job.control.is_paused();
    if button_at(ui, button(2.0), if paused { tr("Resume") } else { tr("Pause") }, Kind::Plain, true, 1.0) {
        job.control.set_paused(!paused);
    }
    if button_at(ui, button(1.0), tr("Cancel"), Kind::Plain, true, 1.0) || ui.input(|i| i.key_pressed(Key::Escape)) {
        job.control.cancel();
    }
}

const CLASH: [(&str, Conflict); 3] =
    [(key("Replace"), Conflict::Overwrite), (key("Skip"), Conflict::Skip), (key("Keep both"), Conflict::Rename)];
fn clash_row(width: f32) -> f32 {
    if width < 640.0 { 74.0 } else { 52.0 }
}

/// One row for each file that is already there, and one on top that sets them all.
fn clashes_ui(ui: &mut Ui, r: Rect, clashes: &[Clash], picks: &mut [usize], sure: bool) -> Option<bool> {
    let labels = CLASH.map(|c| tr(c.0));
    let wide = choice_room(ui, &labels, 264.0);
    let title = count("{n} files are already there", clashes.len() as u64, &[]);
    line(&Loud(ui), pos2(r.left(), r.top() + 10.0), &title, bold(18.0), theme().ink, r.width());
    let text = tr("Keep both gives the new one a number. Skip keeps yours.");
    say(ui, pos2(r.left(), r.top() + 36.0), text, font(13.5), theme().muted, r.width());
    let row = Rect::from_min_size(pos2(r.left(), r.top() + 58.0), vec2(r.width(), 36.0));
    let right = |row: Rect| Rect::from_min_max(pos2(row.right() - 12.0 - wide, row.top()), row.max - vec2(12.0, 0.0));
    let width = (r.width() - wide - 40.0).min(200.0);
    say(ui.painter(), row.left_center() + vec2(12.0, 0.0), tr("All of them"), bold(14.0), theme().ink, width);
    // Nothing is marked while they differ.
    let same = picks.iter().all(|p| *p == picks[0]);
    let mut all = if same { picks[0] } else { usize::MAX };
    let before = all;
    voice::about(ui, tr("All of them"));
    ui.push_id("all", |ui| choice_at(ui, right(row), &labels, &mut all));
    if all != before {
        picks.fill(all);
    }
    let area = Rect::from_min_max(pos2(r.left(), row.bottom() + 8.0), pos2(r.right(), r.bottom() - 54.0));
    ui.painter().rect_filled(area, 9.0, theme().raised);
    ui.scope_builder(UiBuilder::new().max_rect(area.shrink2(vec2(0.0, 4.0))), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let high = clash_row(r.width());
        egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, high, clashes.len(), |ui, range| {
            for i in range {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), high), Sense::hover());
                let (clash, width) = (&clashes[i], row.width() - wide - 40.0);
                let (all, narrow) = (row, high > 52.0);
                let row = row.with_max_y(row.top() + 52.0);
                let at = row.left_center() + vec2(12.0, if narrow { 10.0 } else { 0.0 });
                line(ui.painter(), at - vec2(0.0, 10.0), &clash.name, font(14.0), theme().ink, width);
                let about = |e: &EntryInfo| format!("{}, {}", jobs::size(e.size), words::moment(&e.modified_text()));
                let with: [(&str, &dyn std::fmt::Display); 2] =
                    [("old", &about(&clash.old)), ("new", &about(&clash.new))];
                let about = fill("Yours {old}  ·  New {new}", &with);
                let (below, width) = if narrow { (25.0, all.width() - 24.0) } else { (11.0, width) };
                say(&Named(ui, &clash.name), at + vec2(0.0, below), &about, font(12.0), theme().muted, width);
                let choice = right(row).shrink2(vec2(0.0, 9.0));
                voice::about(ui, &clash.name);
                ui.push_id(i, |ui| choice_at(ui, choice, &labels, &mut picks[i]));
            }
        });
    });
    answers(ui, r, tr("Continue"), sure)
}

/// Every archive of a big job and how it went. Follows the one being worked on.
fn batch_list(ui: &mut Ui, area: Rect, job: &Job) {
    const ROW: f32 = 26.0;
    ui.painter().rect_filled(area, 9.0, theme().bg);
    let (stages, now) = (job.batch.stages(), job.batch.now.load(Relaxed));
    ui.scope_builder(UiBuilder::new().max_rect(area.shrink2(vec2(12.0, 6.0))), |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut list = egui::ScrollArea::vertical().auto_shrink(false);
        // Once per archive, so the list can still be scrolled by hand.
        let seen = ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or_default(ui.scope_id()), now + 1));
        if seen != now + 1 {
            list = list.vertical_scroll_offset((now as f32 * ROW - 2.0 * ROW).max(0.0));
        }
        list.show_rows(ui, ROW, stages.len(), |ui, range| {
            for i in range {
                let (r, told) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                let (text, color) = match stages[i] {
                    Stage::Waiting => (String::new(), theme().faint),
                    Stage::Working => (format!("{:.0}%", job.part().unwrap_or(0.0) * 100.0), theme().ink),
                    Stage::Good => (tr("done||one archive of several").into(), theme().muted),
                    Stage::Bad => (tr("problem||one archive of several").into(), theme().accent_ink),
                    Stage::Locked => (tr("locked").into(), theme().accent_ink),
                };
                let ink = if stages[i] == Stage::Working { theme().ink } else { theme().muted };
                let name = &job.batch.names[i];
                let all = if text.is_empty() { name.clone() } else { format!("{name}, {text}") };
                told.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &all));
                line(ui.painter(), r.left_center(), name, font(13.0), ink, r.width() - 80.0);
                let right = r.right_center() - vec2(10.0, 0.0);
                ui.painter().text(right, Align2::RIGHT_CENTER, text, font(12.5), color);
            }
        });
    });
}

/// Returns true when it should close.
enum Finish {
    Close,
    /// Even though it unpacks to so much.
    Again,
    /// The damaged archives.
    Repair,
}

fn finished(ui: &mut Ui, r: Rect, outcome: &Outcome, lines: &[&String], age: f32) -> Option<Finish> {
    let good = outcome.problems.is_empty();
    let chest = Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(56.0, 56.0));
    let open = if good { [0.0; 2] } else { [0.0, 1.0] };
    Chest { fill: 1.0, open, alpha: 1.0 }.paint(ui.painter(), chest);
    if good {
        // A small stamp: done.
        let k = ease_out(age * 5.0);
        let c = chest.right_bottom() - vec2(4.0, 4.0);
        ui.painter().circle_filled(c, 11.0 * (1.6 - 0.6 * k), alpha(theme().paper, k));
        let mark = vec![c + vec2(-4.5, 0.5), c + vec2(-1.2, 3.8), c + vec2(4.8, -3.2)];
        ui.painter().line(mark, egui::Stroke::new(2.2, alpha(theme().chest, k)));
    }
    let x = chest.right() + 22.0;
    line(&Loud(ui), pos2(x, r.top() + 18.0), &outcome.title, bold(16.0), theme().ink, r.right() - x);
    let detail = match (good, outcome.detail.is_empty()) {
        (true, _) => outcome.detail.clone(),
        (false, true) => tr("Here is why:").into(),
        (false, false) => {
            format!("{}  ·  {}", count("{n} problems", outcome.problems.len() as u64, &[]), outcome.detail)
        }
    };
    say(&Loud(ui), pos2(x, r.top() + 44.0), &detail, font(13.0), theme().muted, r.right() - x);
    if !lines.is_empty() {
        let area = Rect::from_min_max(pos2(r.left(), r.top() + 76.0), pos2(r.right(), r.bottom() - 54.0));
        ui.painter().rect_filled(area, 9.0, theme().bg);
        ui.scope_builder(UiBuilder::new().max_rect(area.shrink(12.0)), |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for text in lines.iter().take(500) {
                    ui.add(egui::Label::new(egui::RichText::new(text.as_str()).size(13.0)).wrap());
                }
                if lines.len() > 500 {
                    ui.label(count("and {n} more", lines.len() as u64 - 500, &[]));
                }
            });
        });
    }
    let done = room(ui, tr("Done"), 102.0);
    let right = Rect::from_min_size(pos2(r.right() - done, r.bottom() - 38.0), vec2(done, 38.0));
    let beside = |wide: f32| Rect::from_min_size(pos2(right.left() - 8.0 - wide, right.top()), vec2(wide, 38.0));
    let mut close = button_at(ui, right, tr("Done"), Kind::Primary, true, 1.0);
    close |= ui.input(|i| i.key_pressed(Key::Escape)) || enter(ui);
    if let Some(result) = &outcome.result {
        let left = beside(room(ui, tr("Show in folder"), 142.0));
        if button_at(ui, left, tr("Show in folder"), Kind::Plain, true, 1.0) {
            jobs::reveal(result);
            close = true;
        }
    }
    if outcome.swollen {
        let left = beside(room(ui, tr("Go on anyway"), 142.0));
        if button_at(ui, left, tr("Go on anyway"), Kind::Plain, true, 1.0) {
            return Some(Finish::Again);
        }
    }
    if !outcome.repairable.is_empty() {
        let rect = Rect::from_min_size(pos2(r.left(), right.top()), vec2(room(ui, tr("Repair"), 102.0), 38.0));
        if button_at(ui, rect, tr("Repair"), Kind::Plain, true, 1.0) {
            return Some(Finish::Repair);
        }
    }
    close.then_some(Finish::Close)
}

/// The background of a page. Ask for it before drawing anything else, and it only gets the clicks nothing else takes.
pub fn empty_space(ui: &Ui, full: Rect) -> egui::Response {
    ui.interact(full, ui.scope_id().with("empty"), Sense::CLICK)
}

/// Cut, Copy and Paste on right-click. Hidden text can only be pasted over.
pub fn edit_menu(field: &egui::Response, hidden: bool) {
    field.context_menu(|ui| {
        ui.set_min_width(110.0);
        for (name, command) in [
            (tr("Cut"), ViewportCommand::RequestCut),
            (tr("Copy"), ViewportCommand::RequestCopy),
            (tr("Paste"), ViewportCommand::RequestPaste),
        ] {
            let on = !hidden || command == ViewportCommand::RequestPaste;
            if ui.add_enabled(on, egui::Button::new(name)).clicked() {
                field.request_focus();
                ui.ctx().send_viewport_cmd(command);
                ui.close();
            }
        }
    });
}

fn field(ui: &mut Ui, rect: Rect, label: &str, text: &mut String) -> egui::Response {
    let edit = egui::TextEdit::singleline(text).font(font(14.0)).align(Align2::LEFT_CENTER);
    let r = ui.put(rect, edit.margin(egui::Margin::symmetric(10, 6)).id_salt(label));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, label));
    edit_menu(&r, false);
    r
}

fn password_field(ui: &mut Ui, rect: Rect, text: &mut String, hidden: &mut bool, hint: &str) -> egui::Response {
    let edit = egui::TextEdit::singleline(text).password(*hidden).hint_text(hint).font(font(14.0));
    let edit = edit.align(Align2::LEFT_CENTER).margin(egui::Margin::symmetric(10, 6)).id_salt("password");
    let wide = room(ui, tr("Show||the password"), 76.0).max(room(ui, tr("Hide||the password"), 76.0));
    let r = ui.put(rect.with_max_x(rect.right() - wide - 8.0), edit);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tr("Password")));
    edit_menu(&r, *hidden);
    let show = rect.with_min_x(rect.right() - wide);
    if button_at(
        ui,
        show,
        if *hidden { tr("Show||the password") } else { tr("Hide||the password") },
        Kind::Plain,
        true,
        1.0,
    ) {
        *hidden = !*hidden;
    }
    r
}

const TWICE: &str = key("The archive has this file twice. Extract it to see both.");

fn locked_title(path: &Path) -> String {
    fill("{name} is locked", &[("name", &path.file_name().unwrap_or_default().to_string_lossy())])
}

fn password_ui(ui: &mut Ui, r: Rect, d: &mut PasswordDialog) -> Option<Answer> {
    line(ui, pos2(r.left(), r.top() + 10.0), &d.title, bold(18.0), theme().ink, r.width());
    let (text, color) = match d.wrong {
        true => (tr("That password didn't work, or the archive is damaged."), theme().accent_ink),
        false => (tr("Type the password to continue."), theme().muted),
    };
    say(&Loud(ui), pos2(r.left(), r.top() + 42.0), text, font(14.0), color, r.width());
    let rect = Rect::from_min_size(pos2(r.left(), r.top() + 72.0), vec2(r.width(), 36.0));
    let field = password_field(ui, rect, &mut d.text, &mut d.hidden, tr("Password"));
    let go = answers(ui, r, tr("Unlock"), !d.text.is_empty());
    d.fresh &= !field.has_focus();
    if d.fresh || ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
    Some(if go? { Answer::Unlock(Password::new(&d.text)) } else { Answer::Cancel })
}

/// `x` is where the field beside it begins. Only painted: the field has this name itself.
fn label(ui: &Ui, r: Rect, x: f32, y: f32, text: &str) {
    voice::about(ui, text);
    say(ui.painter(), pos2(r.left(), y), text, font(13.5), theme().muted, x - r.left() - 8.0);
}

fn pick_folder(frame: &eframe::Frame, now: &mut String) {
    let picker = rfd::FileDialog::new().set_parent(frame).set_directory(now.trim());
    if let Some(path) = picker.pick_folder() {
        *now = path.display().to_string();
    }
}

/// The places for Cancel and the main button.
fn answer_places(ui: &Ui, r: Rect, go: &str) -> [Rect; 2] {
    let (go, no) = (room(ui, go, 120.0), room(ui, tr("Cancel"), 96.0));
    let right = Rect::from_min_size(pos2(r.right() - go, r.bottom() - 40.0), vec2(go, 40.0));
    [Rect::from_min_size(pos2(right.left() - 8.0 - no, right.top()), vec2(no, 40.0)), right]
}

/// Cancel and the main button along the bottom. Escape and Enter work too.
fn answers(ui: &mut Ui, r: Rect, go: &str, enabled: bool) -> Option<bool> {
    let [left, right] = answer_places(ui, r, go);
    if button_at(ui, left, tr("Cancel"), Kind::Quiet, true, 1.0) || ui.input(|i| i.key_pressed(Key::Escape)) {
        return Some(false);
    }
    let pressed = button_at(ui, right, go, Kind::Primary, enabled, 1.0) || (enabled && enter(ui));
    pressed.then_some(true)
}

fn added(name: &str) -> String {
    fill("Added {name}", &[("name", &name)])
}

/// What to say before a change to an archive of this kind.
fn slow(format: Format) -> &'static str {
    match format {
        Format::Zip => "",
        _ => tr("Big archives of this type take a while, because everything is packed again."),
    }
}

fn edit_task(b: &Browser, change: Change, done: String) -> Task {
    let options = ExtractOptions { encoding: b.encoding, password: b.password.clone(), ..Default::default() };
    Task::Edit { archive: b.path.clone(), change, options, done }
}

/// "1.4 MB (1,468,006 bytes)"
fn exact(bytes: u64) -> String {
    match bytes {
        0..1000 => jobs::size(bytes),
        _ => format!("{} ({})", jobs::size(bytes), count("{n} bytes", bytes, &[])),
    }
}

fn ask_ui(ui: &mut Ui, r: Rect, d: &mut AskDialog) -> Option<Answer> {
    line(ui, pos2(r.left(), r.top() + 10.0), &d.title, bold(18.0), theme().ink, r.width());
    let text = ui.painter().layout(d.text.clone(), font(14.0), theme().muted, r.width());
    Loud(ui).words(Rect::from_min_size(r.min + vec2(0.0, 36.0), text.size()), &d.text, &font(14.0));
    ui.painter().galley(pos2(r.left(), r.top() + 36.0), text, theme().muted);
    if let Some((label, other)) = &d.other {
        let rect = Rect::from_min_size(pos2(r.left(), r.bottom() - 40.0), vec2(room(ui, label, 164.0), 40.0));
        if button_at(ui, rect, label, Kind::Plain, true, 1.0) {
            return Some(Answer::Other(other.clone()));
        }
    }
    Some(match (answers(ui, r, d.go, true)?, &d.task) {
        (false, _) => Answer::Cancel,
        (true, Some(task)) => Answer::Go(Box::new(task.clone())),
        (true, None) => Answer::Yes,
    })
}

fn name_ui(ui: &mut Ui, r: Rect, d: &mut NameDialog) -> Option<Answer> {
    line(ui, pos2(r.left(), r.top() + 10.0), &d.title, bold(18.0), theme().ink, r.width());
    let field =
        field(ui, Rect::from_min_size(pos2(r.left(), r.top() + 44.0), vec2(r.width(), 36.0)), tr("Name"), &mut d.text);
    if d.fresh && field.has_focus() {
        d.fresh = false;
        // Like in Explorer, typing replaces the name but keeps the ending.
        let end = d.text.rfind('.').filter(|&dot| dot > 0).unwrap_or(d.text.len());
        let range = [0, d.text[..end].chars().count()].map(egui::text::CCursor::new);
        let mut state = egui::TextEdit::load_state(ui.ctx(), field.id).unwrap_or_default();
        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(range[0], range[1])));
        egui::TextEdit::store_state(ui.ctx(), field.id, state);
    }
    let objection = d.objection();
    if let Some(text) = objection {
        say(&Loud(ui), pos2(r.left(), r.top() + 96.0), text, font(13.0), theme().accent_ink, r.width());
    }
    let go = answers(ui, r, if d.old.is_some() { tr("Rename") } else { tr("Create") }, objection.is_none());
    if d.fresh || ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
    Some(if go? { Answer::Name } else { Answer::Cancel })
}

fn info_ui(ui: &mut Ui, r: Rect, d: &mut InfoDialog) -> Option<Answer> {
    line(ui, pos2(r.left(), r.top() + 10.0), &d.title, bold(18.0), theme().ink, r.width());
    let mut names: Vec<&str> = d.rows.iter().map(|r| r.0).collect();
    names.push(if d.sums.is_some() { tr("Compare") } else { "" });
    let side = column(ui, &names, 92.0);
    let (x, w) = (r.left() + side, r.width() - side);
    let mut y = r.top() + 48.0;
    for (name, value) in &d.rows {
        label(ui, r, x, y, name);
        line(&Named(ui, name), pos2(x, y), value, font(14.0), theme().ink, w);
        y += 26.0;
    }
    if let Some(sums) = &mut d.sums {
        if sums.done.is_none() {
            sums.done = sums.result.try_recv().ok();
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        let (sha, crc) = match &sums.done {
            Some(Ok(s)) => (s.sha256.clone(), s.crc32.clone()),
            Some(Err(e)) => (jobs::explain(e), String::new()),
            None => {
                let (done, all) = (sums.control.bytes_done.load(Relaxed), sums.control.bytes_total.load(Relaxed));
                let part = (done * 100).checked_div(all).unwrap_or(0);
                (fill("Working it out, {percent}%", &[("percent", &part)]), String::new())
            }
        };
        let ready = matches!(sums.done, Some(Ok(_)));
        label(ui, r, x, y, "SHA-256");
        line(&Named(ui, "SHA-256"), pos2(x, y), &sha, font(if ready { 11.5 } else { 14.0 }), theme().ink, w);
        label(ui, r, x, y + 26.0, "CRC-32");
        line(&Named(ui, "CRC-32"), pos2(x, y + 26.0), &crc, font(13.0), theme().ink, w);
        y += 46.0;
        label(ui, r, x, y + 18.0, tr("Compare"));
        field(ui, Rect::from_min_size(pos2(x, y), vec2(w - 150.0, 36.0)), tr("Compare"), &mut d.compare);
        let typed: String = d.compare.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
        let (text, color) = match typed.as_str() {
            "" => (tr("Paste a checksum"), theme().faint),
            _ if !ready => ("", theme().faint),
            t if t == sha || t == crc => (tr("It matches"), theme().ink),
            t if t.len() == 64 || t.len() == 8 => (tr("Does not match"), theme().accent_ink),
            _ => (tr("Not a full checksum"), theme().accent_ink),
        };
        say(&Loud(ui), pos2(x + w - 138.0, y + 18.0), text, font(13.5), color, 138.0);
        let rect =
            Rect::from_min_size(pos2(r.left(), r.bottom() - 40.0), vec2(room(ui, tr("Copy SHA-256"), 136.0), 40.0));
        if button_at(ui, rect, tr("Copy SHA-256"), Kind::Plain, ready, 1.0) {
            ui.ctx().copy_text(sha);
        }
    }
    let wide = room(ui, tr("Close"), 120.0);
    let rect = Rect::from_min_size(pos2(r.right() - wide, r.bottom() - 40.0), vec2(wide, 40.0));
    let close = button_at(ui, rect, tr("Close"), Kind::Primary, true, 1.0);
    (close || enter(ui) || ui.input(|i| i.key_pressed(Key::Escape))).then_some(Answer::Cancel)
}

fn extract_ui(ui: &mut Ui, r: Rect, d: &mut ExtractDialog, frame: &eframe::Frame) -> Option<Answer> {
    let name = d.archives[0].file_name().unwrap_or_default().to_string_lossy().into_owned();
    let several = d.archives.len() > 1;
    let title = match &d.selection {
        Some(s) => count("Extract {n} selected items", s.names.len() as u64, &[]),
        None if several => count("Extract {n} archives", d.archives.len() as u64, &[]),
        None => fill("Extract {name}", &[("name", &name)]),
    };
    line(ui, pos2(r.left(), r.top() + 10.0), &title, bold(18.0), theme().ink, r.width());
    let side = column(ui, &[tr("Into||which folder"), tr("If it exists")], 92.0);
    let (x, w) = (r.left() + side, r.width() - side);
    let (y, browse) = (r.top() + 42.0, room(ui, tr("Browse"), 84.0));
    label(ui, r, x, y + 18.0, tr("Into||which folder"));
    field(ui, Rect::from_min_size(pos2(x, y), vec2(w - browse - 8.0, 36.0)), tr("Into folder"), &mut d.into);
    let beside = Rect::from_min_size(pos2(x + w - browse, y), vec2(browse, 36.0));
    if button_at(ui, beside, tr("Browse"), Kind::Plain, true, 1.0) {
        pick_folder(frame, &mut d.into);
    }
    label(ui, r, x, y + 66.0, tr("If it exists"));
    let rect = Rect::from_min_size(pos2(x, y + 48.0), vec2(w, 36.0));
    choice_at(ui, rect, &[tr("Keep both"), tr("Skip"), tr("Replace"), tr("Let me choose")], &mut d.conflict);
    let row = Rect::from_min_size(pos2(r.left(), y + 100.0), vec2(r.width(), 32.0));
    if several {
        toggle_at(ui, row, tr("Name every folder after its archive"), &mut d.own, 1.0);
    } else {
        toggle_at(ui, row, tr("Keep loose files together in their own folder"), &mut d.smart, 1.0);
    }
    if let Some(bin) = &mut d.bin {
        let row = row.translate(vec2(0.0, 36.0));
        let text = if several {
            tr("Then move the archives to the Recycle Bin")
        } else {
            tr("Then move the archive to the Recycle Bin")
        };
        toggle_at(ui, row, text, bin, 1.0);
    }
    let into = PathBuf::from(d.into.trim());
    let valid = into.is_absolute();
    if !answers(ui, r, tr("Extract"), valid)? {
        return Some(Answer::Cancel);
    }
    let options = ExtractOptions {
        destination: match (several, d.own, d.smart) {
            (true, true, _) => Destination::Own,
            (true, false, _) | (false, _, true) => Destination::Smart,
            (false, _, false) => Destination::Direct,
        },
        conflict: [Conflict::Rename, Conflict::Skip, Conflict::Overwrite, Conflict::Ask][d.conflict],
        encoding: d.encoding,
        password: d.password.clone(),
        selection: d.selection.clone(),
        ..Default::default()
    };
    let (archives, bin) = (d.archives.clone(), d.bin.unwrap_or(false));
    Some(Answer::Go(Box::new(Task::Extract { archives, into, options, bin })))
}

fn create_ui(ui: &mut Ui, r: Rect, d: &mut CreateDialog, frame: &eframe::Frame) -> Option<Answer> {
    line(ui, pos2(r.left(), r.top() + 10.0), tr("New archive"), bold(18.0), theme().ink, r.width());
    let names = [tr("Contents"), tr("Name"), tr("Save in"), tr("Format"), tr("Aim for"), tr("Parts"), tr("Password")];
    let own = Pack::ALL[d.pack] == Pack::Shoko;
    let side = column(ui, &names, 92.0).max(if own { column(ui, &[tr("Repair data")], 92.0) } else { 0.0 });
    let (x, w) = (r.left() + side, r.width() - side);
    let mut y = r.top() + 38.0;
    let at = |x: f32, y: f32, w: f32| Rect::from_min_size(pos2(x, y), vec2(w, 36.0));

    label(ui, r, x, y + 18.0, tr("Contents"));
    let contents = d.contents();
    let names = format!("{contents}{}{}", d.name, d.folder);
    if d.lettered != names {
        letters(ui.ctx(), std::iter::once(names.as_str()));
        d.lettered = names;
    }
    let (files, folder) = (room(ui, tr("Add files"), 92.0), room(ui, tr("Add folder"), 104.0));
    let (at_files, width) = (pos2(x + 2.0, y + 18.0), w - files - folder - 20.0);
    match d.files.is_empty() {
        true => say(&Named(ui, tr("Contents")), at_files, &contents, font(14.0), theme().ink, width),
        false => line(&Named(ui, tr("Contents")), at_files, &contents, font(14.0), theme().ink, width),
    };
    if button_at(ui, at(x + w - folder - 8.0 - files, y, files), tr("Add files"), Kind::Plain, true, 1.0) {
        d.add(rfd::FileDialog::new().set_parent(frame).pick_files().unwrap_or_default());
    }
    if button_at(ui, at(x + w - folder, y, folder), tr("Add folder"), Kind::Plain, true, 1.0) {
        d.add(rfd::FileDialog::new().set_parent(frame).pick_folder().into_iter().collect());
    }
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Name"));
    field(ui, at(x, y, w - 76.0), tr("Name"), &mut d.name);
    let ext = format!(".{}", Pack::ALL[d.pack].extension());
    ui.painter().text(pos2(x + w - 66.0, y + 18.0), Align2::LEFT_CENTER, ext, font(14.0), theme().muted);
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Save in"));
    let browse = room(ui, tr("Browse"), 84.0);
    field(ui, at(x, y, w - browse - 8.0), tr("Save in folder"), &mut d.folder);
    if button_at(ui, at(x + w - browse, y, browse), tr("Browse"), Kind::Plain, true, 1.0) {
        pick_folder(frame, &mut d.folder);
    }
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Format"));
    choice_at(ui, at(x, y, w), &settings::FORMATS.map(tr), &mut d.pack);
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Aim for"));
    choice_at(ui, at(x, y, w), &settings::LEVELS.map(tr), &mut d.level);
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Parts"));
    choice_at(ui, at(x, y, w), &settings::PARTS.map(tr), &mut d.parts);
    y += 46.0;
    label(ui, r, x, y + 18.0, tr("Password"));
    let pack = Pack::ALL[d.pack];
    let typed = !d.password.is_empty();
    if pack == Pack::Fast {
        let color = if typed { theme().accent_ink } else { theme().faint };
        say(ui, pos2(x + 2.0, y + 18.0), tr("Fast archives can't have a password"), font(14.0), color, w);
    } else {
        password_field(ui, at(x, y, w), &mut d.password, &mut d.hidden, tr("None||no password"));
        let about = match pack {
            Pack::Shoko if !typed => tr("Only Shoko can open it. For others, choose Zip."),
            _ if !typed => "",
            Pack::Zip => tr("No way back in without it. File names stay visible."),
            _ => tr("No way back in without it. File names are hidden too."),
        };
        say(ui, pos2(x + 2.0, y + 50.0), about, font(12.5), theme().muted, w);
    }
    if pack == Pack::Shoko {
        y += 46.0 + 20.0;
        label(ui, r, x, y + 16.0, tr("Repair data"));
        let row = Rect::from_min_size(pos2(x + 2.0, y), vec2(w - 2.0, 32.0));
        toggle_at(ui, row, tr("About 5 % bigger, but repairable"), &mut d.repair, 1.0);
    }

    let objection = match Path::new(d.folder.trim()).is_absolute() {
        false if !d.files.is_empty() => Some(tr("Choose a folder to save in").into()),
        _ => d.objection(ui.ctx()),
    };
    if let Some(text) = &objection {
        let width = answer_places(ui, r, tr("Create"))[0].left() - r.left() - 12.0;
        say(ui, pos2(r.left(), r.bottom() - 20.0), text, font(13.0), theme().accent_ink, width);
    }
    if !answers(ui, r, tr("Create"), objection.is_none())? {
        return Some(Answer::Cancel);
    }
    let options = CreateOptions {
        split: Some(settings::PART_MB[d.parts] * 1_000_000).filter(|&n| n > 0),
        repair: d.repair && pack == Pack::Shoko,
        password: if pack == Pack::Fast { None } else { Password::new(&d.password) },
        ..settings::effort(d.level)
    };
    Some(Answer::Go(Box::new(Task::Create { files: d.files.clone(), output: d.output(), pack, options })))
}

// ---------------------------------------------------------------- files Shoko keeps

fn recent_file() -> Option<PathBuf> {
    data_dir("APPDATA").map(|d| d.join("recent.txt"))
}

/// Something may hold the file for a moment.
fn patiently<T>(f: impl Fn() -> std::io::Result<T>) -> std::io::Result<T> {
    for wait in [50, 100, 200] {
        if let Ok(done) = f() {
            return Ok(done);
        }
        std::thread::sleep(std::time::Duration::from_millis(wait));
    }
    f()
}

/// Without a file the list is empty. Any other error is one: the file is there and has a list.
fn recent_in(file: &Path) -> std::io::Result<Vec<PathBuf>> {
    let bytes = patiently(|| match std::fs::read(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        read => read,
    })?;
    Ok(String::from_utf8_lossy(&bytes).lines().filter(|l| !l.is_empty()).map(PathBuf::from).take(8).collect())
}

/// `None` if the list can't be read now.
fn read_recent() -> Option<Vec<PathBuf>> {
    recent_file().and_then(|f| recent_in(&f).ok())
}

fn write_recent_in(file: &Path, list: &[PathBuf]) -> std::io::Result<()> {
    let text: Vec<_> = list.iter().take(8).filter_map(|p| p.to_str()).collect();
    patiently(|| settings::write_beside(file, &text.join("\n")))
}

fn write_recent(list: &[PathBuf]) {
    let Some(file) = recent_file() else { return };
    if let Err(e) = write_recent_in(&file, list) {
        note(Problem::RecentSave, &e);
    }
}

/// A list that can't be read now stays as it is, without `path`.
fn remember_in(file: &Path, path: &Path) -> std::io::Result<()> {
    let mut list = recent_in(file)?;
    list.retain(|p| p != path);
    list.insert(0, path.to_owned());
    write_recent_in(file, &list)
}

fn remember(path: &Path) {
    let Some(file) = recent_file() else { return };
    if let Err(e) = remember_in(&file, path) {
        note(Problem::RecentSave, &e);
    }
}

#[test]
fn a_held_list_of_recent_files_is_not_emptied() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = std::env::temp_dir().join(format!("shoko-recent-{}-{}", std::process::id(), stamp()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("recent.txt");
    assert!(recent_in(&file).unwrap().is_empty(), "no file yet");
    let paths = |names: &[&str]| names.iter().map(PathBuf::from).collect::<Vec<_>>();
    remember_in(&file, Path::new("a.zip")).unwrap();
    remember_in(&file, Path::new("b.zip")).unwrap();
    // Can still be written, but not read: the list was taken for empty then, and written over.
    let held = std::fs::File::options().write(true).share_mode(2).open(&file).unwrap();
    assert!(recent_in(&file).is_err());
    assert!(remember_in(&file, Path::new("c.zip")).is_err());
    drop(held);
    assert_eq!(recent_in(&file).unwrap(), paths(&["b.zip", "a.zip"]));
    // Held for a moment only.
    let held = std::fs::File::options().read(true).share_mode(0).open(&file).unwrap();
    let wait = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(60));
        drop(held);
    });
    remember_in(&file, Path::new("a.zip")).unwrap();
    wait.join().unwrap();
    assert_eq!(recent_in(&file).unwrap(), paths(&["a.zip", "b.zip"]));
    write_recent_in(&file, &[]).unwrap();
    assert!(recent_in(&file).unwrap().is_empty());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "nothing stays beside it");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A folder name nothing else has used.
pub fn stamp() -> String {
    format!("{:x}", std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos()))
}

/// Windows signs out or shuts down with Shoko open: `on_exit` never comes then.
fn sign_out(window: isize) {
    if let Some(place) = shoko_shell::placement(window) {
        Settings::remember_window(place);
    }
    shoko_problems::finish();
}

fn peek_dir() -> PathBuf {
    std::env::temp_dir().join("Shoko")
}

fn reserve_take(into: &Path) -> std::io::Result<()> {
    // Two windows may read the same clock tick. Only the one that made the folder may use it.
    let _parent = shoko_core::hold_folders(jobs::parent(into), true)?;
    std::fs::create_dir(into)
}

#[test]
fn two_drops_never_share_a_folder() {
    let dir = std::env::temp_dir().join(format!("shoko-drops-{}-{}", std::process::id(), stamp()));
    let into = dir.join("take-1");
    reserve_take(&into).unwrap();
    std::fs::write(into.join("first.txt"), "first").unwrap();
    assert_eq!(reserve_take(&into).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(into.join("first.txt")).unwrap(), b"first");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Files opened from inside an archive are temporary copies. Those go after a week. Ones that were
/// dragged or copied elsewhere, and downloaded updates, go after a day.
fn tidy() {
    shoko_shell::copies::sweep(&peek_dir(), true);
}
