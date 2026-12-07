//! The window: home screen, dialogs and the progress card.

use crate::browse::{Act, Browser, Loading};
use crate::jobs::{self, Job, Outcome, Pack, Task, count};
use crate::spool::data_dir;
use egui::{Align2, Key, Rect, Sense, Ui, UiBuilder, ViewportCommand, pos2, vec2};
use shoko_core::{
    Conflict, CreateOptions, Destination, Error, ExtractOptions, Format, NameEncoding, Password, Selection,
};
use shoko_look::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub enum Start {
    Home,
    Browse(PathBuf),
    AskExtract(PathBuf),
    AskCreate(Vec<PathBuf>),
    Job(Box<Job>),
}

struct ExtractDialog {
    archive: PathBuf,
    into: String,
    smart: bool,
    conflict: usize,
    encoding: NameEncoding,
    password: Option<Password>,
    selection: Option<Selection>,
}

struct CreateDialog {
    files: Vec<PathBuf>,
    name: String,
    folder: String,
    /// Place in `Pack::ALL`.
    pack: usize,
    level: usize,
    password: String,
    /// Off at first: seeing the text is what stops a typo from locking the files away.
    hidden: bool,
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
    Load(PathBuf, NameEncoding),
    /// The finished job, and an outcome that still has locked archives.
    Retry(Box<Job>, Box<Outcome>),
}

enum Dialog {
    Extract(ExtractDialog),
    Create(CreateDialog),
    Password(PasswordDialog),
}

impl Dialog {
    fn extract(
        archive: PathBuf,
        encoding: NameEncoding,
        password: Option<Password>,
        selection: Option<Selection>,
    ) -> Dialog {
        let into = jobs::parent(&archive).display().to_string();
        Dialog::Extract(ExtractDialog { archive, into, smart: true, conflict: 0, encoding, password, selection })
    }
    fn create(files: Vec<PathBuf>) -> Dialog {
        let mut dialog = CreateDialog {
            files: vec![],
            name: String::new(),
            folder: String::new(),
            pack: 0,
            level: 1,
            password: String::new(),
            hidden: false,
        };
        dialog.add(files);
        Dialog::Create(dialog)
    }
    fn password(title: String, wrong: bool, then: Then) -> Dialog {
        Dialog::Password(PasswordDialog { title, wrong, text: String::new(), hidden: true, fresh: true, then })
    }
}

impl CreateDialog {
    fn add(&mut self, files: Vec<PathBuf>) {
        let first = self.files.is_empty();
        for f in files {
            if !self.files.contains(&f) {
                self.files.push(f);
            }
        }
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
    fn objection(&self) -> Option<String> {
        let name = self.name.trim();
        if self.files.is_empty() {
            return Some("Add some files first".into());
        }
        let clean = shoko_core::sanitize::sanitize(name).is_ok_and(|s| s.components() == [name]);
        if !clean {
            return Some(if name.is_empty() {
                "Give it a name".into()
            } else {
                "Windows does not allow that name".into()
            });
        }
        let output = self.output();
        output.exists().then(|| format!("{} already exists", output.file_name().unwrap_or_default().to_string_lossy()))
    }
}

enum Answer {
    Cancel,
    Go(Task),
    Unlock(Option<Password>),
}

pub struct App {
    /// A progress or dialog window from the right-click menu, not the main one.
    small: bool,
    recent: Vec<PathBuf>,
    browser: Option<Browser>,
    loading: Option<(Loading, Instant)>,
    dialog: Option<Dialog>,
    job: Option<Job>,
    /// The finished job's outcome and when it arrived.
    outcome: Option<(Outcome, Instant)>,
    /// How the other archives went, while the locked ones get another try.
    earlier: Option<Outcome>,
    message: Option<(String, Instant)>,
    #[cfg(debug_assertions)]
    robot: crate::robot::Robot,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, start: Start, small: bool) -> App {
        install(&cc.egui_ctx);
        let mut app = App {
            small,
            recent: if small { vec![] } else { read_recent() },
            browser: None,
            loading: None,
            dialog: None,
            job: None,
            outcome: None,
            earlier: None,
            message: None,
            #[cfg(debug_assertions)]
            robot: Default::default(),
        };
        match start {
            Start::Home => {}
            Start::Browse(path) => app.load(path, NameEncoding::Auto, None, &cc.egui_ctx),
            Start::AskExtract(path) => app.dialog = Some(Dialog::extract(path, NameEncoding::Auto, None, None)),
            Start::AskCreate(files) => app.dialog = Some(Dialog::create(files)),
            Start::Job(job) => app.job = Some(*job),
        }
        if !small {
            std::thread::spawn(tidy);
        }
        app
    }

    fn load(&mut self, path: PathBuf, encoding: NameEncoding, password: Option<Password>, ctx: &egui::Context) {
        let path = std::path::absolute(&path).unwrap_or(path);
        self.message = None;
        self.loading = Some((Loading::start(path, encoding, password, ctx), Instant::now()));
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
        let types = ["zip", "7z", "cbz", "tar", "zst", "tzst", "gz", "tgz"];
        let picker =
            rfd::FileDialog::new().set_parent(frame).add_filter("Archives", &types).add_filter("All files", &["*"]);
        if let Some(path) = picker.pick_file() {
            self.load(path, NameEncoding::Auto, None, ui.ctx());
        }
    }

    fn dropped(&mut self, ui: &Ui) {
        let files: Vec<PathBuf> = ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if files.is_empty() || self.job.is_some() {
            return;
        }
        match (&mut self.dialog, &files[..]) {
            (Some(Dialog::Create(d)), _) => d.add(files),
            (Some(_), _) => {}
            (None, [one]) if Format::is_known(one) && one.is_file() => {
                self.load(one.clone(), NameEncoding::Auto, None, ui.ctx())
            }
            (None, _) => self.dialog = Some(Dialog::create(files)),
        }
    }

    fn act(&mut self, act: Act, ui: &Ui) {
        let Some(browser) = &self.browser else { return };
        let (archive, encoding, password) = (browser.path.clone(), browser.encoding, browser.password.clone());
        match act {
            Act::Home => {
                self.browser = None;
                self.recent = read_recent();
            }
            Act::Extract(selection) => self.dialog = Some(Dialog::extract(archive, encoding, password, selection)),
            Act::Test => {
                let options = ExtractOptions { password, ..Default::default() };
                self.start(Task::Test { archives: vec![archive], options });
            }
            Act::Encoding(encoding) => self.load(archive, encoding, password, ui.ctx()),
            Act::Blocked => self.say("Blocked: this file tries to unpack outside the folder you choose."),
            Act::Open(id) => {
                let stamp = std::time::UNIX_EPOCH.elapsed().map_or(0, |d| d.as_nanos());
                let into = peek_dir().join(format!("{stamp:x}"));
                let (file, selection) = browser.peek(id, &into);
                let (destination, selection) = (Destination::Direct, Some(selection));
                let options = ExtractOptions { destination, encoding, password, selection, ..Default::default() };
                self.start(Task::Peek { archive, into, file, options });
            }
        }
    }

    // ------------------------------------------------------------ home

    fn home_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let full = ui.max_rect();
        let time = ui.input(|i| i.time) as f32;
        wall(ui.painter(), full, 0.035 * clamp01(time * 2.0), ease_out(time / 1.6));
        if time < 1.6 {
            ui.ctx().request_repaint();
        }
        let hovering = ui.input(|i| !i.raw.hovered_files.is_empty());
        let recent = self.recent.len().min(5).min(((full.height() - 400.0) / 36.0).max(0.0) as usize);
        let height = 300.0 + if recent > 0 { 50.0 + recent as f32 * 36.0 } else { 0.0 };
        let top = full.center().y - height / 2.0;
        let x = full.center().x;

        let k = ui.ctx().animate_bool_with_time(egui::Id::unique("drop"), hovering, 0.18);
        let chest = Rect::from_center_size(pos2(x, top + 56.0), vec2(104.0, 104.0) * (1.0 + 0.08 * k));
        Chest { fill: clamp01(time * 2.2), open: [k, k * 0.65, k * 0.3], alpha: 1.0 }.paint(ui.painter(), chest);
        let title = if hovering { "Let go" } else { "Drop files here" };
        centered(ui.painter(), pos2(x, top + 146.0), title, bold(26.0), INK, full.width() - 40.0);
        let about = "Archives open. Anything else gets packed into one.";
        centered(ui.painter(), pos2(x, top + 180.0), about, font(14.5), MUTED, full.width() - 40.0);
        let button = |dx: f32| Rect::from_min_size(pos2(x + dx, top + 214.0), vec2(148.0, 42.0));
        if button_at(ui, button(-154.0), "Open archive", Kind::Primary, true, 1.0) {
            self.pick_archive(ui, frame);
        }
        if button_at(ui, button(6.0), "New archive", Kind::Plain, true, 1.0) {
            self.dialog = Some(Dialog::create(vec![]));
        }
        if recent == 0 {
            return;
        }
        let width = (full.width() - 48.0).min(520.0);
        let mut row = Rect::from_min_size(pos2(x - width / 2.0, top + 300.0), vec2(width, 36.0));
        line(ui.painter(), pos2(row.left() + 12.0, row.center().y), "Recent", font(12.5), MUTED, 200.0);
        let clear = Rect::from_min_size(pos2(row.right() - 64.0, row.top() + 4.0), vec2(64.0, 28.0));
        if button_at(ui, clear, "Clear", Kind::Quiet, true, 1.0) {
            self.recent.clear();
            write_recent(&[]);
            return;
        }
        let mut open = None;
        for path in &self.recent[..recent] {
            row = row.translate(vec2(0.0, 36.0));
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let hit = ui.interact(row, ui.scope_id().with(path), Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name.as_ref()));
            if hit.hovered() || hit.has_focus() {
                ui.painter().rect_filled(row, 8.0, RAISED);
            }
            let used = line(ui.painter(), pos2(row.left() + 12.0, row.center().y), &name, font(14.0), INK, width * 0.6);
            let folder = jobs::parent(path).display().to_string();
            let left = row.left() + used + 26.0;
            line(ui.painter(), pos2(left, row.center().y), &folder, font(12.5), FAINT, row.right() - left - 12.0);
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
            let rect = ui.max_rect().shrink(24.0);
            return ui.scope_builder(UiBuilder::new().max_rect(rect).id_salt(id), |ui| content(ui, rect)).inner;
        }
        let frame = egui::Frame::new().fill(SURFACE).corner_radius(14.0).inner_margin(24.0);
        let modal =
            egui::Modal::new(egui::Id::unique(id)).frame(frame).backdrop_color(egui::Color32::from_black_alpha(150));
        let shown = modal.show(ui.ctx(), |ui| {
            let rect = ui.allocate_exact_size(size - vec2(48.0, 48.0), Sense::hover()).0;
            content(ui, rect)
        });
        shown.inner
    }

    fn job_ui(&mut self, ui: &mut Ui) {
        let Some(mut job) = self.job.take() else { return };
        if self.outcome.is_none()
            && let Some(mut outcome) = job.outcome()
        {
            if let Some(earlier) = self.earlier.take() {
                outcome = outcome.after(earlier);
            }
            if !outcome.locked.is_empty() {
                let title = match &outcome.locked[..] {
                    [(one, _)] => locked_title(one),
                    all => format!("{} archives are locked", all.len()),
                };
                if let Some(b) = &mut self.browser {
                    b.password = None;
                }
                let wrong = outcome.wrong_password;
                let then = Then::Retry(Box::new(job), Box::new(outcome));
                self.dialog = Some(Dialog::password(title, wrong, then));
                return ui.ctx().request_repaint();
            }
            let peek = matches!(job.task, Task::Peek { .. });
            if outcome.cancelled || (peek && outcome.problems.is_empty()) {
                return self.close_job(ui);
            }
            self.outcome = Some((outcome, Instant::now()));
        }
        let time = ui.input(|i| i.time) as f32;
        let Some((outcome, at)) = self.outcome.clone() else {
            ui.ctx().request_repaint_after(Duration::from_millis(16));
            // Quick jobs never flash a card.
            if self.small || job.started.elapsed() > Duration::from_millis(200) {
                self.card(ui, "job", vec2(460.0, 250.0), |ui, r| working(ui, r, &mut job, time));
            }
            self.job = Some(job);
            return;
        };
        // From the right-click menu, a clean result needs no reading.
        let checking = matches!(job.task, Task::Test { .. });
        if self.small && outcome.problems.is_empty() && !checking {
            ui.ctx().request_repaint();
            if at.elapsed() > Duration::from_millis(700) {
                return self.close_job(ui);
            }
        }
        let lines: Vec<&String> = outcome.problems.iter().chain(&outcome.notes).collect();
        let size = vec2(460.0, if lines.is_empty() { 220.0 } else { 360.0 });
        let grow =
            ui.ctx().data_mut(|d| !std::mem::replace(d.get_temp_mut_or_default(egui::Id::unique("grown")), true));
        if self.small && grow && !lines.is_empty() {
            ui.ctx().send_viewport_cmd(ViewportCommand::MinInnerSize(size));
            ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(size));
        }
        let close = self.card(ui, "job", size, |ui, r| finished(ui, r, &outcome, &lines, at.elapsed().as_secs_f32()));
        if close {
            self.close_job(ui);
        } else {
            self.job = Some(job);
        }
    }

    fn close_job(&mut self, ui: &Ui) {
        self.job = None;
        self.outcome = None;
        if self.small {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn dialog_ui(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let Some(mut dialog) = self.dialog.take() else { return };
        let size = match &dialog {
            Dialog::Extract(_) => vec2(520.0, 290.0),
            Dialog::Create(_) => vec2(520.0, 446.0),
            Dialog::Password(_) => vec2(460.0, 250.0),
        };
        let answer = self.card(ui, "dialog", size, |ui, r| match &mut dialog {
            Dialog::Extract(d) => extract_ui(ui, r, d, frame),
            Dialog::Create(d) => create_ui(ui, r, d, frame),
            Dialog::Password(d) => password_ui(ui, r, d),
        });
        match answer {
            None => self.dialog = Some(dialog),
            Some(Answer::Go(task)) => {
                if self.small {
                    ui.ctx().send_viewport_cmd(ViewportCommand::MinInnerSize(vec2(460.0, 250.0)));
                    ui.ctx().send_viewport_cmd(ViewportCommand::InnerSize(vec2(460.0, 250.0)));
                }
                self.start(task);
            }
            Some(Answer::Unlock(password)) => match dialog {
                Dialog::Password(PasswordDialog { then: Then::Load(path, encoding), .. }) => {
                    self.load(path, encoding, password, ui.ctx());
                }
                Dialog::Password(PasswordDialog { then: Then::Retry(job, outcome), .. }) => {
                    // The open archive keeps it, so it is asked for only once.
                    if let Some(b) = &mut self.browser {
                        b.password = password.clone();
                    }
                    self.start(job.task.clone().unlock(&outcome.locked, password));
                    self.earlier = Some(*outcome);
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
        BG.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        ui.painter().rect_filled(ui.max_rect(), 0.0, if self.small { SURFACE } else { BG });
        self.dropped(ui);
        if let Some((loading, _)) = &self.loading
            && let Ok(result) = loading.result.try_recv()
        {
            let (path, encoding) = (loading.path.clone(), loading.encoding);
            self.loading = None;
            match result {
                Ok(browser) => {
                    remember(&path);
                    ui.ctx().send_viewport_cmd(ViewportCommand::Title(format!(
                        "{} - Shoko",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    )));
                    self.browser = Some(browser);
                }
                Err(Error::Password { wrong }) => {
                    self.dialog = Some(Dialog::password(locked_title(&path), wrong, Then::Load(path, encoding)));
                }
                Err(e) => self.say(jobs::explain(&e)),
            }
        }
        if !self.small {
            let busy = self.dialog.is_some() || self.job.is_some() || self.loading.is_some();
            if !busy && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::O)) {
                self.pick_archive(ui, frame);
            }
            // The list usually arrives within a frame or two; only show the wait if it is one.
            let waiting = self.loading.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_millis(120));
            if waiting {
                self.loading_ui(ui);
            } else if let Some(browser) = &mut self.browser {
                if let Some(act) = browser.ui(ui, !busy) {
                    self.act(act, ui);
                }
            } else if self.loading.is_none() {
                self.home_ui(ui, frame);
            }
            if self.loading.is_some() {
                ui.ctx().request_repaint_after(Duration::from_millis(16));
            }
        }
        self.dialog_ui(ui, frame);
        self.job_ui(ui);
        self.message_ui(ui);
    }

    #[cfg(debug_assertions)]
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.robot.drive(ctx, input);
    }

    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) {
        if let Some(job) = &self.job {
            job.stop();
        }
    }
}

impl App {
    fn loading_ui(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let time = ui.input(|i| i.time) as f32;
        let Some((loading, _)) = &self.loading else { return };
        let chest = Rect::from_center_size(full.center() - vec2(0.0, 60.0), vec2(84.0, 84.0));
        Chest { open: searching(time), ..Default::default() }.paint(ui.painter(), chest);
        let name = loading.path.file_name().unwrap_or_default().to_string_lossy();
        let text = format!("Reading {name}");
        centered(ui.painter(), full.center() + vec2(0.0, 20.0), &text, bold(17.0), INK, full.width() - 60.0);
        let about = "This type has no file list, so Shoko has to read all of it.";
        centered(ui.painter(), full.center() + vec2(0.0, 48.0), about, font(13.5), MUTED, full.width() - 60.0);
        let rect = Rect::from_center_size(full.center() + vec2(0.0, 96.0), vec2(110.0, 38.0));
        if button_at(ui, rect, "Cancel", Kind::Plain, true, 1.0) {
            self.loading = None;
        }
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
        let galley = p.layout(text.clone(), font(14.0), INK, (full.width() - 80.0).min(560.0));
        let size = galley.size() + vec2(36.0, 24.0);
        let y = full.bottom() - 48.0 - size.y / 2.0 + (1.0 - ease_out(age * 5.0)) * 30.0;
        let rect = Rect::from_center_size(pos2(full.center().x, y), size);
        p.rect_filled(rect, 10.0, HOVER);
        p.galley(rect.min + vec2(18.0, 12.0), galley, INK);
    }
}

/// Drawers opening and closing in turn.
fn searching(time: f32) -> [f32; 3] {
    [0.0, 0.8, 1.6].map(|late: f32| (time * 3.0 - late).sin().max(0.0))
}

fn working(ui: &mut Ui, r: Rect, job: &mut Job, time: f32) {
    let done = job.fraction();
    let chest = Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(56.0, 56.0));
    let open = if done.is_none() { searching(time) } else { [0.0; 3] };
    Chest { fill: done.unwrap_or(1.0), open, alpha: 1.0 }.paint(ui.painter(), chest);
    let x = chest.right() + 18.0;
    let width = r.right() - x;
    line(ui.painter(), pos2(x, r.top() + 18.0), &job.title(), bold(16.0), INK, width);
    line(ui.painter(), pos2(x, r.top() + 44.0), &job.status(), font(13.0), MUTED, width);
    let bar = Rect::from_min_size(pos2(r.left(), r.top() + 82.0), vec2(r.width(), 8.0));
    progress(ui.painter(), bar, done.unwrap_or(0.0), 1.0);
    if done.is_none() {
        let at = bar.left() + (bar.width() - 80.0) * (0.5 - 0.5 * (time * 2.2).cos());
        progress(ui.painter(), Rect::from_min_size(pos2(at, bar.top()), vec2(80.0, 8.0)), 1.0, 1.0);
    }
    line(ui.painter(), pos2(r.left(), bar.bottom() + 20.0), &job.control.current(), font(12.5), FAINT, r.width());
    let button = |i: f32| Rect::from_min_size(pos2(r.right() - 110.0 * i + 8.0, r.bottom() - 38.0), vec2(102.0, 38.0));
    let paused = job.control.is_paused();
    if button_at(ui, button(2.0), if paused { "Resume" } else { "Pause" }, Kind::Plain, true, 1.0) {
        job.control.set_paused(!paused);
    }
    if button_at(ui, button(1.0), "Cancel", Kind::Plain, true, 1.0) || ui.input(|i| i.key_pressed(Key::Escape)) {
        job.control.cancel();
    }
}

/// Returns true when it should close.
fn finished(ui: &mut Ui, r: Rect, outcome: &Outcome, lines: &[&String], age: f32) -> bool {
    let good = outcome.problems.is_empty();
    let chest = Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(56.0, 56.0));
    let open = if good { [0.0; 3] } else { [0.0, 0.0, 1.0] };
    Chest { fill: 1.0, open, alpha: 1.0 }.paint(ui.painter(), chest);
    if good {
        // A small stamp: done.
        let k = ease_out(age * 5.0);
        let c = chest.right_bottom() - vec2(4.0, 4.0);
        ui.painter().circle_filled(c, 11.0 * (1.6 - 0.6 * k), alpha(PAPER, k));
        let mark = vec![c + vec2(-4.5, 0.5), c + vec2(-1.2, 3.8), c + vec2(4.8, -3.2)];
        ui.painter().line(mark, egui::Stroke::new(2.2, alpha(ACCENT, k)));
    }
    let x = chest.right() + 22.0;
    line(ui.painter(), pos2(x, r.top() + 18.0), &outcome.title, bold(16.0), INK, r.right() - x);
    let detail = match (good, outcome.detail.is_empty()) {
        (true, _) => outcome.detail.clone(),
        (false, true) => "Here is why:".into(),
        (false, false) => {
            format!("{}  ·  {}", count(outcome.problems.len() as u64, "problem"), outcome.detail)
        }
    };
    line(ui.painter(), pos2(x, r.top() + 44.0), &detail, font(13.0), MUTED, r.right() - x);
    if !lines.is_empty() {
        let area = Rect::from_min_max(pos2(r.left(), r.top() + 76.0), pos2(r.right(), r.bottom() - 54.0));
        ui.painter().rect_filled(area, 9.0, BG);
        ui.scope_builder(UiBuilder::new().max_rect(area.shrink(12.0)), |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for text in lines.iter().take(500) {
                    ui.add(egui::Label::new(egui::RichText::new(text.as_str()).size(13.0)).wrap());
                }
                if lines.len() > 500 {
                    ui.label(format!("and {} more", lines.len() - 500));
                }
            });
        });
    }
    let right = Rect::from_min_size(pos2(r.right() - 102.0, r.bottom() - 38.0), vec2(102.0, 38.0));
    let mut close = button_at(ui, right, "Done", Kind::Primary, true, 1.0);
    close |= ui.input(|i| i.key_pressed(Key::Escape)) || enter(ui);
    if let Some(result) = &outcome.result {
        let left = Rect::from_min_size(pos2(right.left() - 150.0, right.top()), vec2(142.0, 38.0));
        if button_at(ui, left, "Show in folder", Kind::Plain, true, 1.0) {
            jobs::reveal(result);
            close = true;
        }
    }
    close
}

/// Cut, Copy and Paste on right-click. Hidden text can only be pasted over.
pub fn edit_menu(field: &egui::Response, hidden: bool) {
    field.context_menu(|ui| {
        ui.set_min_width(110.0);
        for (name, command) in [
            ("Cut", ViewportCommand::RequestCut),
            ("Copy", ViewportCommand::RequestCopy),
            ("Paste", ViewportCommand::RequestPaste),
        ] {
            if ui.add_enabled(!hidden || name == "Paste", egui::Button::new(name)).clicked() {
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
    let edit = edit.align(Align2::LEFT_CENTER).margin(egui::Margin::symmetric(10, 6)).id_salt("Password");
    let r = ui.put(rect.with_max_x(rect.right() - 84.0), edit);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Password"));
    edit_menu(&r, *hidden);
    let show = rect.with_min_x(rect.right() - 76.0);
    if button_at(ui, show, if *hidden { "Show" } else { "Hide" }, Kind::Plain, true, 1.0) {
        *hidden = !*hidden;
    }
    r
}

fn locked_title(path: &Path) -> String {
    format!("{} is locked", path.file_name().unwrap_or_default().to_string_lossy())
}

fn password_ui(ui: &mut Ui, r: Rect, d: &mut PasswordDialog) -> Option<Answer> {
    line(ui.painter(), pos2(r.left(), r.top() + 10.0), &d.title, bold(18.0), INK, r.width());
    let (text, color) = match d.wrong {
        true => ("That password didn't work, or the archive is damaged.", ACCENT_INK),
        false => ("Type the password to continue.", MUTED),
    };
    line(ui.painter(), pos2(r.left(), r.top() + 42.0), text, font(14.0), color, r.width());
    let rect = Rect::from_min_size(pos2(r.left(), r.top() + 72.0), vec2(r.width(), 36.0));
    let field = password_field(ui, rect, &mut d.text, &mut d.hidden, "Password");
    let go = answers(ui, r, "Unlock", !d.text.is_empty());
    d.fresh &= !field.has_focus();
    if d.fresh || ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
    Some(if go? { Answer::Unlock(Password::new(&d.text)) } else { Answer::Cancel })
}

fn label(ui: &Ui, r: Rect, y: f32, text: &str) {
    line(ui.painter(), pos2(r.left(), y), text, font(13.5), MUTED, 120.0);
}

fn pick_folder(frame: &eframe::Frame, now: &mut String) {
    let picker = rfd::FileDialog::new().set_parent(frame).set_directory(now.trim());
    if let Some(path) = picker.pick_folder() {
        *now = path.display().to_string();
    }
}

/// Cancel and the main button along the bottom. Escape and Enter work too.
fn answers(ui: &mut Ui, r: Rect, go: &str, enabled: bool) -> Option<bool> {
    let right = Rect::from_min_size(pos2(r.right() - 120.0, r.bottom() - 40.0), vec2(120.0, 40.0));
    let left = Rect::from_min_size(pos2(right.left() - 104.0, right.top()), vec2(96.0, 40.0));
    if button_at(ui, left, "Cancel", Kind::Quiet, true, 1.0) || ui.input(|i| i.key_pressed(Key::Escape)) {
        return Some(false);
    }
    let pressed = button_at(ui, right, go, Kind::Primary, enabled, 1.0) || (enabled && enter(ui));
    pressed.then_some(true)
}

fn extract_ui(ui: &mut Ui, r: Rect, d: &mut ExtractDialog, frame: &eframe::Frame) -> Option<Answer> {
    let name = d.archive.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let title = match &d.selection {
        Some(s) => format!("Extract {}", count(s.names.len() as u64, "selected item")),
        None => format!("Extract {name}"),
    };
    line(ui.painter(), pos2(r.left(), r.top() + 10.0), &title, bold(18.0), INK, r.width());
    let (x, w) = (r.left() + 92.0, r.width() - 92.0);
    let y = r.top() + 42.0;
    label(ui, r, y + 18.0, "Into");
    field(ui, Rect::from_min_size(pos2(x, y), vec2(w - 92.0, 36.0)), "Into folder", &mut d.into);
    if button_at(ui, Rect::from_min_size(pos2(x + w - 84.0, y), vec2(84.0, 36.0)), "Browse", Kind::Plain, true, 1.0) {
        pick_folder(frame, &mut d.into);
    }
    label(ui, r, y + 66.0, "If it exists");
    let rect = Rect::from_min_size(pos2(x, y + 48.0), vec2(w, 36.0));
    choice_at(ui, rect, &["Keep both", "Skip", "Replace"], &mut d.conflict);
    let row = Rect::from_min_size(pos2(r.left(), y + 100.0), vec2(r.width(), 32.0));
    toggle_at(ui, row, "Keep loose files together in their own folder", &mut d.smart, 1.0);
    let into = PathBuf::from(d.into.trim());
    let valid = into.is_absolute();
    if !answers(ui, r, "Extract", valid)? {
        return Some(Answer::Cancel);
    }
    let options = ExtractOptions {
        destination: if d.smart { Destination::Smart } else { Destination::Direct },
        conflict: [Conflict::Rename, Conflict::Skip, Conflict::Overwrite][d.conflict],
        encoding: d.encoding,
        password: d.password.clone(),
        selection: d.selection.clone(),
        ..Default::default()
    };
    Some(Answer::Go(Task::Extract { archive: d.archive.clone(), into, options }))
}

fn create_ui(ui: &mut Ui, r: Rect, d: &mut CreateDialog, frame: &eframe::Frame) -> Option<Answer> {
    line(ui.painter(), pos2(r.left(), r.top() + 10.0), "New archive", bold(18.0), INK, r.width());
    let (x, w) = (r.left() + 92.0, r.width() - 92.0);
    let mut y = r.top() + 38.0;
    let at = |x: f32, y: f32, w: f32| Rect::from_min_size(pos2(x, y), vec2(w, 36.0));

    label(ui, r, y + 18.0, "Contents");
    let contents = match &d.files[..] {
        [] => "Nothing yet".into(),
        [one] => one.file_name().unwrap_or(one.as_os_str()).to_string_lossy().into_owned(),
        [first, ..] => {
            let first = first.file_name().unwrap_or_default().to_string_lossy();
            format!("{first} and {} more", d.files.len() - 1)
        }
    };
    line(ui.painter(), pos2(x + 2.0, y + 18.0), &contents, font(14.0), INK, w - 216.0);
    if button_at(ui, at(x + w - 204.0, y, 92.0), "Add files", Kind::Plain, true, 1.0) {
        d.add(rfd::FileDialog::new().set_parent(frame).pick_files().unwrap_or_default());
    }
    if button_at(ui, at(x + w - 104.0, y, 104.0), "Add folder", Kind::Plain, true, 1.0) {
        d.add(rfd::FileDialog::new().set_parent(frame).pick_folder().into_iter().collect());
    }
    y += 46.0;
    label(ui, r, y + 18.0, "Name");
    field(ui, at(x, y, w - 76.0), "Name", &mut d.name);
    let ext = format!(".{}", Pack::ALL[d.pack].extension());
    ui.painter().text(pos2(x + w - 66.0, y + 18.0), Align2::LEFT_CENTER, ext, font(14.0), MUTED);
    y += 46.0;
    label(ui, r, y + 18.0, "Save in");
    field(ui, at(x, y, w - 92.0), "Save in folder", &mut d.folder);
    if button_at(ui, at(x + w - 84.0, y, 84.0), "Browse", Kind::Plain, true, 1.0) {
        pick_folder(frame, &mut d.folder);
    }
    y += 46.0;
    label(ui, r, y + 18.0, "Format");
    choice_at(ui, at(x, y, w), &["Zip, for anyone", "7z, smallest", "Fast, for you"], &mut d.pack);
    y += 46.0;
    label(ui, r, y + 18.0, "Aim for");
    choice_at(ui, at(x, y, w), &["Speed", "Balance", "Small size"], &mut d.level);
    y += 46.0;
    label(ui, r, y + 18.0, "Password");
    let pack = Pack::ALL[d.pack];
    let typed = !d.password.is_empty();
    if pack == Pack::Fast {
        let color = if typed { ACCENT_INK } else { FAINT };
        line(ui.painter(), pos2(x + 2.0, y + 18.0), "Only Zip and 7z can have a password", font(14.0), color, w);
    } else {
        password_field(ui, at(x, y, w), &mut d.password, &mut d.hidden, "None");
        let about = match pack {
            _ if !typed => "",
            Pack::Zip => "No way back in without it. File names stay visible.",
            _ => "No way back in without it. File names are hidden too.",
        };
        line(ui.painter(), pos2(x + 2.0, y + 50.0), about, font(12.5), MUTED, w);
    }

    let objection = d.objection().or_else(|| {
        let ok = Path::new(d.folder.trim()).is_absolute();
        (!ok).then(|| "Choose a folder to save in".into())
    });
    if let Some(text) = &objection {
        line(ui.painter(), pos2(r.left(), r.bottom() - 20.0), text, font(13.0), ACCENT_INK, r.width() - 236.0);
    }
    if !answers(ui, r, "Create", objection.is_none())? {
        return Some(Answer::Cancel);
    }
    let options = CreateOptions {
        zip_level: [1, 6, 9][d.level],
        zstd_level: [1, 3, 15][d.level],
        lzma_level: [3, 5, 9][d.level],
        password: if pack == Pack::Fast { None } else { Password::new(&d.password) },
    };
    Some(Answer::Go(Task::Create { files: d.files.clone(), output: d.output(), pack, options }))
}

// ---------------------------------------------------------------- files Shoko keeps

fn recent_file() -> Option<PathBuf> {
    data_dir("APPDATA").map(|d| d.join("recent.txt"))
}

fn read_recent() -> Vec<PathBuf> {
    let text = recent_file().and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    text.lines().filter(|l| !l.is_empty()).map(PathBuf::from).take(8).collect()
}

fn write_recent(list: &[PathBuf]) {
    let Some(file) = recent_file() else { return };
    let text: Vec<_> = list.iter().take(8).filter_map(|p| p.to_str()).collect();
    let _ = std::fs::create_dir_all(jobs::parent(&file)).and_then(|()| std::fs::write(file, text.join("\n")));
}

fn remember(path: &Path) {
    let mut list = read_recent();
    list.retain(|p| p != path);
    list.insert(0, path.to_owned());
    write_recent(&list);
}

fn peek_dir() -> PathBuf {
    std::env::temp_dir().join("Shoko")
}

/// Files opened from inside an archive are temporary copies; week-old ones go.
fn tidy() {
    // An update leaves the previous exe behind if it was running.
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::fs::remove_file(exe.with_file_name("Shoko.exe.old"));
    }
    let week = Duration::from_secs(7 * 24 * 3600);
    for entry in std::fs::read_dir(peek_dir()).into_iter().flatten().flatten() {
        let old = entry.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|e| e > week));
        if old && entry.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}
