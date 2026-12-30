// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Work that runs beside the window.

use shoko_core::*;
use shoko_problems::{Detail, Problem, note};
use shoko_words::{count, decimal, fill, key, sentences, tr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What to create.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    Zip,
    SevenZ,
    Fast,
    /// Shoko's own format.
    Shoko,
}

impl Pack {
    /// In the order the dialog shows them.
    pub const ALL: [Pack; 4] = [Pack::Zip, Pack::SevenZ, Pack::Fast, Pack::Shoko];

    pub fn from_verb(verb: &str) -> Option<Pack> {
        match verb {
            "zip" => Some(Pack::Zip),
            "7z" => Some(Pack::SevenZ),
            "fast" => Some(Pack::Fast),
            "pack" => Some(Pack::Shoko),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Pack::Zip => "zip",
            Pack::SevenZ => "7z",
            Pack::Fast => "tar.zst",
            Pack::Shoko => "shoko",
        }
    }
}

#[derive(Clone)]
pub enum Task {
    ExtractHere {
        archives: Vec<PathBuf>,
        options: ExtractOptions,
        /// Move each archive to the Recycle Bin once everything in it came out.
        bin: bool,
    },
    /// All of them into one folder. Several still don't get mixed, see `apart`.
    Extract {
        archives: Vec<PathBuf>,
        into: PathBuf,
        options: ExtractOptions,
        bin: bool,
    },
    /// Unpack one file to a temporary folder and open it.
    Peek {
        /// It is an archive, and Shoko shows what is inside.
        nest: bool,
        archive: PathBuf,
        into: PathBuf,
        file: PathBuf,
        options: ExtractOptions,
    },
    Create {
        files: Vec<PathBuf>,
        output: PathBuf,
        pack: Pack,
        options: CreateOptions,
    },
    /// Pack archives again as 7z, into their own folder or another.
    Convert {
        archives: Vec<PathBuf>,
        into: Option<PathBuf>,
        options: ExtractOptions,
        create: CreateOptions,
    },
    Test {
        archives: Vec<PathBuf>,
        options: ExtractOptions,
    },
    /// Write a repaired copy beside each damaged archive.
    Repair {
        archives: Vec<PathBuf>,
    },
    /// Unpack to a temporary folder for dragging or copying to another program.
    Take {
        archive: PathBuf,
        into: PathBuf,
        options: ExtractOptions,
    },
    Edit {
        archive: PathBuf,
        change: Change,
        options: ExtractOptions,
        /// What to say when it worked.
        done: String,
    },
    /// Move files on disk to the Recycle Bin.
    Bin {
        files: Vec<PathBuf>,
        /// It is the archive on screen, with all its parts.
        open: bool,
    },
}

impl Task {
    /// For work that goes through several archives, which ones.
    fn archives(&mut self) -> Option<&mut Vec<PathBuf>> {
        match self {
            Task::ExtractHere { archives, .. }
            | Task::Extract { archives, .. }
            | Task::Test { archives, .. }
            | Task::Repair { archives }
            | Task::Convert { archives, .. } => Some(archives),
            _ => None,
        }
    }

    /// The same work again with a password, only for the archives that were locked.
    pub fn unlock(mut self, locked: &[(PathBuf, String)], password: Option<Password>) -> Task {
        let several = self.archives().map_or(0, |a| a.len());
        if let Some(options) = self.options() {
            // The only locked one of several gets the same place as the others did.
            options.destination = apart(options.destination, several);
        }
        if let Some(archives) = self.archives() {
            *archives = locked.iter().map(|(path, _)| path.clone()).collect();
        }
        if let Some(options) = self.options() {
            options.password = password;
        }
        self
    }

    /// The same work again, however much comes out.
    pub fn trust(mut self) -> Task {
        if let Some(options) = self.options() {
            options.limits.any_ratio();
        }
        self
    }

    fn options(&mut self) -> Option<&mut ExtractOptions> {
        match self {
            Task::ExtractHere { options, .. }
            | Task::Test { options, .. }
            | Task::Convert { options, .. }
            | Task::Extract { options, .. }
            | Task::Peek { options, .. }
            | Task::Take { options, .. }
            | Task::Edit { options, .. } => Some(options),
            Task::Create { .. } | Task::Repair { .. } | Task::Bin { .. } => None,
        }
    }
}

/// What was done with archives, and which words count it.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Verb {
    #[default]
    None,
    Unpacked,
    Converted,
    Opened,
    Checked,
    Repaired,
}

impl Verb {
    fn files(self, n: u64) -> String {
        match self {
            Verb::None | Verb::Repaired => count("{n} files", n, &[]),
            Verb::Unpacked => count("Unpacked {n} files", n, &[]),
            Verb::Converted => count("Converted {n} files", n, &[]),
            Verb::Opened => count("Opened {n} files", n, &[]),
            Verb::Checked => count("Checked {n} files", n, &[]),
        }
    }

    fn archives(self, n: u64) -> String {
        match self {
            Verb::None => count("{n} archives", n, &[]),
            Verb::Unpacked => count("Unpacked {n} archives", n, &[]),
            Verb::Converted => count("Converted {n} archives", n, &[]),
            Verb::Opened => count("Opened {n} archives", n, &[]),
            Verb::Checked => count("Checked {n} archives", n, &[]),
            Verb::Repaired => count("Repaired {n} archives", n, &[]),
        }
    }
}

#[derive(Clone, Default)]
pub struct Outcome {
    pub title: String,
    pub detail: String,
    /// Failed, refused or skipped. Shown prominently.
    pub problems: Vec<String>,
    pub notes: Vec<String>,
    pub result: Option<PathBuf>,
    pub cancelled: bool,
    /// The only archive failed, and nothing more is known than why.
    failed: bool,
    /// Cancelled after some of the archives.
    stopped: bool,
    /// Archives that need a password, or a different one, and how to say so.
    pub locked: Vec<(PathBuf, String)>,
    pub wrong_password: bool,
    /// It stopped because too much came out. The user may know better.
    pub swollen: bool,
    /// Damaged archives with repair data.
    pub repairable: Vec<PathBuf>,
    /// Windows' marker for files from the internet got lost.
    pub unmarked: bool,
    verb: Verb,
    /// More than one means they get counted instead of the files.
    archives: u64,
    worked: u64,
    binned: u64,
    files: u64,
    bytes: u64,
    seconds: f64,
}

impl Outcome {
    fn sum_up(&mut self) {
        self.title = match self.verb {
            _ if self.stopped && self.worked == 0 => tr("Cancelled").into(),
            _ if self.stopped => count("Cancelled after {n} archives", self.worked, &[]),
            Verb::Checked if self.problems.is_empty() => tr("No problems found").into(),
            verb if self.archives > 1 => verb.archives(self.worked),
            verb => verb.files(self.files),
        };
        let time = duration(self.seconds);
        self.detail = fill("{size} in {time}", &[("size", &size(self.bytes)), ("time", &time)]);
        if self.archives > 1 && !matches!(self.verb, Verb::Checked | Verb::Repaired) {
            self.detail = format!("{}  ·  {}", Verb::None.files(self.files), self.detail);
        }
        let bin = match self.binned {
            0 => "",
            1 => tr("archive in the Recycle Bin"),
            _ => tr("archives in the Recycle Bin"),
        };
        if !bin.is_empty() {
            self.detail = format!("{}  ·  {bin}", self.detail);
        }
        if self.verb == Verb::Checked && self.problems.is_empty() {
            self.detail = format!("{}  ·  {}", count("{n} files are healthy", self.files, &[]), self.detail);
        }
    }

    fn binned(&mut self, n: usize) -> Outcome {
        self.binned = n as u64;
        if self.verb != Verb::None {
            self.sum_up();
        }
        std::mem::take(self)
    }

    /// Whether anything happened besides finding locked archives.
    pub fn is_partial(&self) -> bool {
        self.files > 0 || !self.problems.is_empty() || !self.notes.is_empty()
    }

    /// Joins the second try at the locked archives to what happened before it.
    pub fn after(mut self, mut earlier: Outcome) -> Outcome {
        if !earlier.is_partial() {
            return self;
        }
        if self.cancelled {
            earlier.stopped = true;
            return earlier.give_up();
        }
        if let ([(path, _)], [problem], true) = (&earlier.locked[..], &mut self.problems[..], self.failed) {
            *problem = named(path, problem);
        }
        earlier.problems.append(&mut self.problems);
        earlier.notes.append(&mut self.notes);
        earlier.result = self.result.or(earlier.result);
        earlier.repairable.append(&mut self.repairable);
        earlier.stopped |= self.stopped;
        earlier.worked += self.worked;
        earlier.binned += self.binned;
        earlier.files += self.files;
        earlier.bytes += self.bytes;
        earlier.seconds += self.seconds;
        (earlier.locked, earlier.wrong_password) = (self.locked, self.wrong_password);
        earlier.sum_up();
        earlier
    }

    /// The locked archives stay locked.
    pub fn give_up(mut self) -> Outcome {
        self.problems.extend(self.locked.drain(..).map(|(path, text)| named(&path, &text)));
        self.sum_up();
        self
    }
}

fn named_only(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

fn named(path: &Path, text: &str) -> String {
    format!("{}: {text}", named_only(path))
}

#[derive(Default)]
struct Done {
    outcome: Mutex<Option<Outcome>>,
    signal: Condvar,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Waiting,
    Working,
    Good,
    Bad,
    Locked,
}

/// How far each archive is when there are several.
pub struct Batch {
    pub names: Vec<String>,
    sizes: Vec<u64>,
    stages: Mutex<Vec<Stage>>,
    pub now: AtomicUsize,
}

impl Batch {
    fn new(archives: &[PathBuf]) -> Batch {
        let size = |p: &PathBuf| Format::all_parts(p).iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
        let several = archives.len() > 1;
        Batch {
            names: archives.iter().map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect(),
            sizes: archives.iter().map(|p| if several { size(p) } else { 0 }).collect(),
            stages: Mutex::new(vec![Stage::Waiting; archives.len()]),
            now: AtomicUsize::new(0),
        }
    }

    pub fn is_list(&self) -> bool {
        self.names.len() > 1
    }

    pub fn stages(&self) -> Vec<Stage> {
        self.stages.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set(&self, i: usize, stage: Stage) {
        if let Some(s) = self.stages.lock().unwrap_or_else(PoisonError::into_inner).get_mut(i) {
            *s = stage;
        }
        self.now.store(i, Relaxed);
    }

    /// All of it, where the archive being worked on is done up to `part`.
    fn fraction(&self, part: f32) -> f32 {
        let now = self.now.load(Relaxed);
        let sum = |s: &[u64]| s.iter().map(|&n| n.max(1) as f64).sum::<f64>();
        let done = sum(&self.sizes[..now]) + sum(&self.sizes[now..=now]) * f64::from(part);
        (done / sum(&self.sizes)) as f32
    }
}

/// Parts of the same archive count once, as their first part.
pub fn whole(archives: &[PathBuf]) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let firsts = archives.iter().map(|p| Format::first_part(p));
    firsts.filter(|p| seen.insert(p.to_string_lossy().to_lowercase())).collect()
}

pub struct Job {
    pub task: Task,
    pub batch: Arc<Batch>,
    pub control: Arc<Control>,
    pub started: Instant,
    done: Arc<Done>,
    /// Smoothed bytes per second, sampled by the window.
    pub speed: f64,
    sample: (Instant, u64),
}

impl Job {
    pub fn start(mut task: Task) -> Job {
        let archives = task.archives().map(|a| {
            *a = whole(a);
            a.clone()
        });
        let batch = Arc::new(Batch::new(&archives.unwrap_or_default()));
        let control = Arc::new(Control::default());
        let done = Arc::new(Done::default());
        let (c, d, t, b) = (control.clone(), done.clone(), task.clone(), batch.clone());
        std::thread::spawn(move || {
            shoko_core::set_free_memory(shoko_shell::free_memory());
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(t, &b, &c)));
            let outcome = run.unwrap_or_else(|_| Outcome {
                title: tr("Something went wrong").into(),
                problems: vec![tr("Shoko hit an internal error.").into()],
                ..Default::default()
            });
            *d.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
            d.signal.notify_all();
        });
        let now = Instant::now();
        Job { task, batch, control, started: now, done, speed: 0.0, sample: (now, 0) }
    }

    /// Unpacking that another Shoko does, for a window that shows it. `running`: for how long already.
    pub fn elsewhere(archive: PathBuf, running: Duration) -> Job {
        let task = Task::Take { archive, into: PathBuf::new(), options: Default::default() };
        let now = Instant::now();
        // What is done by now took all that time, or the first speed on screen would be far too high.
        let started = now.checked_sub(running).unwrap_or(now);
        let (batch, control, done) = (Arc::new(Batch::new(&[])), Default::default(), Default::default());
        Job { task, batch, control, started, done, speed: 0.0, sample: (started, 0) }
    }

    /// Never does anything.
    #[cfg(test)]
    pub fn made_up(mut task: Task) -> Job {
        let batch = Arc::new(Batch::new(&task.archives().map(|a| a.clone()).unwrap_or_default()));
        let now = Instant::now();
        let (control, done) = (Default::default(), Default::default());
        Job { task, batch, control, started: now, done, speed: 0.0, sample: (now, 0) }
    }

    /// For one that never does anything.
    #[cfg(test)]
    pub fn ends_in(&self, time: Duration) {
        let done = self.done.clone();
        std::thread::spawn(move || {
            std::thread::sleep(time);
            *done.outcome.lock().unwrap() = Some(Outcome::default());
        });
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.done.outcome.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn finishes_cleanly_within(&self, limit: Duration) -> bool {
        let guard = self.done.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = self.done.signal.wait_timeout_while(guard, limit, |o| o.is_none());
        let (outcome, _) = waited.unwrap_or_else(PoisonError::into_inner);
        outcome.as_ref().is_some_and(|o| o.problems.is_empty() && o.locked.is_empty())
    }

    /// Waits for the end, however long that takes. For when there is no window.
    pub fn ending(&self) -> impl FnOnce() -> Outcome + use<> {
        let done = self.done.clone();
        move || {
            let guard = done.outcome.lock().unwrap_or_else(PoisonError::into_inner);
            let guard = done.signal.wait_while(guard, |o| o.is_none()).unwrap_or_else(PoisonError::into_inner);
            guard.clone().unwrap_or_default()
        }
    }

    /// Cancels, then gives the workers a moment to remove half-written files.
    pub fn stop(&self) {
        self.control.cancel();
        self.finishes_cleanly_within(Duration::from_secs(3));
    }

    pub fn title(&self) -> String {
        let several = |a: &[PathBuf]| a.len() as u64;
        match &self.task {
            Task::ExtractHere { archives, .. } | Task::Extract { archives, .. } if archives.len() > 1 => {
                count("Unpacking {n} archives", several(archives), &[])
            }
            Task::ExtractHere { archives, .. } | Task::Extract { archives, .. } => {
                fill("Unpacking {name}", &[("name", &named_only(&archives[0]))])
            }
            Task::Peek { file, .. } => fill("Opening {name}", &[("name", &named_only(file))]),
            Task::Create { output, .. } => fill("Creating {name}", &[("name", &named_only(output))]),
            Task::Test { archives, .. } if archives.len() > 1 => count("Checking {n} archives", several(archives), &[]),
            Task::Test { archives, .. } => fill("Checking {name}", &[("name", &named_only(&archives[0]))]),
            Task::Repair { archives } if archives.len() > 1 => count("Repairing {n} archives", several(archives), &[]),
            Task::Repair { archives } => fill("Repairing {name}", &[("name", &named_only(&archives[0]))]),
            Task::Take { archive, .. } => fill("Unpacking from {name}", &[("name", &named_only(archive))]),
            Task::Convert { archives, .. } if archives.len() > 1 => {
                count("Converting {n} archives to 7z", several(archives), &[])
            }
            Task::Convert { archives, .. } => fill("Converting {name} to 7z", &[("name", &named_only(&archives[0]))]),
            Task::Edit { archive, .. } => fill("Changing {name}", &[("name", &named_only(archive))]),
            Task::Bin { files, .. } => match &files[..] {
                [one] => fill("Deleting {name}", &[("name", &named_only(one))]),
                all => count("Deleting {n} items", several(all), &[]),
            },
        }
    }

    /// 0 to 1, or `None` while the total is unknown.
    pub fn fraction(&self) -> Option<f32> {
        let part = self.part();
        if self.batch.is_list() { Some(self.batch.fraction(part.unwrap_or(0.0))) } else { part }
    }

    /// Like `fraction`, for the archive being worked on.
    pub fn part(&self) -> Option<f32> {
        let total = self.control.bytes_total.load(Relaxed);
        (total > 0).then(|| (self.control.bytes_done.load(Relaxed) as f64 / total as f64).min(1.0) as f32)
    }

    pub fn status(&mut self) -> String {
        let (done, total) = (self.control.bytes_done.load(Relaxed), self.control.bytes_total.load(Relaxed));
        if self.control.is_paused() {
            self.sample = (Instant::now(), done);
            return tr("Paused").into();
        }
        let elapsed = self.sample.0.elapsed().as_secs_f64();
        // The next archive starts from zero again.
        self.sample.1 = self.sample.1.min(done);
        if elapsed > 0.25 {
            let now = done.saturating_sub(self.sample.1) as f64 / elapsed;
            self.speed = if self.speed == 0.0 { now } else { self.speed * 0.7 + now * 0.3 };
            self.sample = (Instant::now(), done);
        }
        let mut text = size(done);
        if self.batch.is_list() {
            let (now, all) = (self.batch.now.load(Relaxed) + 1, self.batch.names.len());
            text = fill("{done} of {total}", &[("done", &now), ("total", &all)]);
        } else if total > 0 {
            text = fill("{done} of {total}", &[("done", &text), ("total", &size(total))]);
        }
        if self.speed > 1.0 {
            text += &format!("  ·  {}", fill("{size}/s", &[("size", &size(self.speed as u64))]));
            if total > done && !self.batch.is_list() && self.started.elapsed().as_secs() >= 1 {
                let left = duration((total - done) as f64 / self.speed);
                text += &format!("  ·  {}", fill("{time} left", &[("time", &left)]));
            }
        }
        text
    }
}

/// Sends an archive to the Recycle Bin after a spotless result.
fn finish_off(archive: &Path, options: &ExtractOptions, report: &mut Report) -> bool {
    // Skipped files are only in the archive.
    let skipped = report.skipped || options.conflict == Conflict::Skip;
    if !report.problems.is_empty() || options.selection.is_some() || skipped {
        return false;
    }
    let binned = shoko_shell::recycle(&Format::all_parts(&Format::first_part(archive)));
    if !binned {
        note(Problem::Bin, Detail::None);
        report.notes.push(named(archive, tr("it stays where it is, the Recycle Bin did not take it")));
    }
    binned
}

/// Makes the folder `name` in `folder`, or gives `old` that name. Never replaces anything.
pub fn name_on_disk(folder: &Path, old: Option<&str>, name: &str) -> std::result::Result<(), String> {
    let to = folder.join(name);
    let explain = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::PermissionDenied => tr("Windows does not allow that here, or the file is open").to_owned(),
        std::io::ErrorKind::AlreadyExists => fill("{name} is there already", &[("name", &name)]),
        std::io::ErrorKind::NotFound => tr("It is not there any more. F5 reads the folder again").to_owned(),
        _ => e.to_string(),
    };
    let explain = |e: std::io::Error| {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            note(Problem::Rename, &e);
        }
        explain(e)
    };
    let Some(old) = old else { return std::fs::create_dir(&to).map_err(explain) };
    // Only upper and lower case may differ, which is the same file. Windows would replace any other.
    if old.to_lowercase() != name.to_lowercase() && to.symlink_metadata().is_ok() {
        return Err(fill("{name} is there already", &[("name", &name)]));
    }
    if old == name { Ok(()) } else { std::fs::rename(folder.join(old), to).map_err(explain) }
}

/// Moves files to the Recycle Bin. What it does not take stays where it is.
fn throw_away(files: &[PathBuf]) -> Outcome {
    let there = |f: &&PathBuf| f.symlink_metadata().is_ok();
    let before: Vec<PathBuf> = files.iter().filter(there).cloned().collect();
    if before.is_empty() {
        return Outcome { title: tr("Already gone").into(), ..Default::default() };
    }
    shoko_shell::recycle(&before);
    let left: Vec<&PathBuf> = before.iter().filter(there).collect();
    if left.is_empty() {
        let title = match &before[..] {
            [one] => fill("{name} is in the Recycle Bin", &[("name", &named_only(one))]),
            all => count("{n} items are in the Recycle Bin", all.len() as u64, &[]),
        };
        return Outcome { title, ..Default::default() };
    }
    note(Problem::Bin, Detail::None);
    let why = tr("still there. It may be open in another program, or the Recycle Bin can't take it");
    Outcome {
        title: tr("That didn't work").into(),
        problems: left.into_iter().map(|f| named(f, why)).collect(),
        ..Default::default()
    }
}

/// Several archives straight into one folder would end up as one big mess.
fn apart(wanted: Destination, archives: usize) -> Destination {
    if archives > 1 && wanted == Destination::Direct { Destination::Smart } else { wanted }
}

/// `into`: beside each archive if there is none.
fn unpack_all(
    archives: &[PathBuf],
    into: Option<&Path>,
    mut options: ExtractOptions,
    bin: bool,
    started: Instant,
    batch: &Batch,
    control: &Control,
) -> Outcome {
    options.destination = apart(options.destination, archives.len());
    let binned = AtomicUsize::new(0);
    let mut outcome = many(archives, Verb::Unpacked, started, batch, control, |a| {
        let mut report = told(Problem::Unpack, extract(a, into.unwrap_or(parent(a)), &options, control))?;
        binned.fetch_add((bin && finish_off(a, &options, &mut report)).into(), Relaxed);
        Ok(report)
    });
    outcome.binned(binned.into_inner())
}

fn run(task: Task, batch: &Batch, control: &Control) -> Outcome {
    let started = Instant::now();
    match task {
        Task::Bin { files, .. } => throw_away(&files),
        Task::ExtractHere { archives, options, bin } => {
            unpack_all(&archives, None, options, bin, started, batch, control)
        }
        Task::Extract { archives, into, options, bin } => {
            unpack_all(&archives, Some(&into), options, bin, started, batch, control)
        }
        Task::Convert { archives, into, options, create } => {
            let mut outcome = many(&archives, Verb::Converted, started, batch, control, |a| {
                if Format::is_7z(a) {
                    return Err(Error::Unsupported(tr("this is a 7z already").into()));
                }
                let to = free_name(into.as_deref().unwrap_or(parent(a)), &Format::stem(a), Pack::SevenZ);
                let r = convert(a, &to, create_7z, create.clone(), &options, control);
                let r = r.inspect_err(|e| trouble(Problem::Convert, e))?;
                let before = Format::all_parts(a).iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
                let change = fill("{old} before, {new} as 7z", &[("old", &size(before)), ("new", &size(r.bytes_out))]);
                let notes = std::iter::once(change).chain(r.notes).collect();
                let (files, bytes) = (r.files, r.bytes_in);
                Ok(Report { files, bytes, output: r.output, problems: r.problems, notes, ..Default::default() })
            });
            if outcome.failed {
                outcome.title = tr("The archive was not converted").into();
            }
            outcome
        }
        Task::Peek { archive, into, file, options, nest } => {
            let mut outcome = many(&[archive], Verb::Opened, started, batch, control, |a| {
                let report = told(Problem::Unpack, extract(a, &into, &options, control))?;
                if report.problems.is_empty() {
                    shoko_shell::copies::finished(&into, &report.created);
                }
                Ok(only_with_warning(report))
            });
            if !nest && outcome.problems.is_empty() && outcome.locked.is_empty() && !outcome.cancelled {
                // Changes to this copy would not reach the archive. Programs then offer to save elsewhere.
                if let Ok(mut rights) = std::fs::metadata(&file).map(|m| m.permissions()) {
                    rights.set_readonly(true);
                    let _ = std::fs::set_permissions(&file, rights);
                }
                open(&file);
            }
            outcome.result = None;
            outcome
        }
        Task::Take { archive, into, options, .. } => many(&[archive], Verb::Unpacked, started, batch, control, |a| {
            let report = told(Problem::Unpack, extract(a, &into, &options, control))?;
            if report.problems.is_empty() {
                shoko_shell::copies::finished(&into, &report.created);
            }
            Ok(report)
        }),
        Task::Edit { archive, change, options, done } => match edit(&archive, &change, &options, control) {
            Ok(r) => {
                // A change that went well only shows its title.
                let title = match &r.notes[..] {
                    [] => done,
                    [one] => fill("{done}, but {what}.", &[("done", &done), ("what", one)]),
                    [one, more @ ..] => {
                        let with: [(&str, &dyn std::fmt::Display); 2] = [("done", &done), ("what", one)];
                        count("{done}, but {what}, and {n} more like it.", more.len() as u64, &with)
                    }
                };
                Outcome { title, problems: r.problems, result: Some(archive), ..Default::default() }
            }
            Err(e @ Error::Password { wrong }) => {
                Outcome { locked: vec![(archive, explain(&e))], wrong_password: wrong, ..Default::default() }
            }
            Err(e) => {
                trouble(Problem::Change, &e);
                failed(e, tr("The archive was not changed"))
            }
        },
        Task::Test { archives, options } => {
            let mut outcome = many(&archives, Verb::Checked, started, batch, control, |a| test(a, &options, control));
            outcome.result = None;
            outcome
        }
        Task::Repair { archives } => {
            let mut title = None;
            let mut outcome = many(&archives, Verb::Repaired, started, batch, control, |a| {
                let done = repair(a, control).inspect_err(|e| trouble(Problem::Create, e))?;
                let (said, note) = match &done.output {
                    None => (tr("Nothing is damaged").to_owned(), None),
                    Some(copy) => {
                        let with: [(&str, &dyn std::fmt::Display); 2] =
                            [("size", &size(done.damaged)), ("name", &named_only(copy))];
                        let text =
                            key("{size} were damaged. The repaired copy is {name}, and the damaged archive stays \
                                    where it is.");
                        (fill("Repaired {name}", &[("name", &named_only(a))]), Some(fill(text, &with)))
                    }
                };
                title = Some(said);
                let output = done.output.unwrap_or_else(|| a.to_owned());
                Ok(Report { bytes: done.bytes, output, notes: note.into_iter().collect(), ..Default::default() })
            });
            match title {
                _ if outcome.failed => outcome.title = tr("The archive was not repaired").into(),
                Some(title) if archives.len() == 1 => outcome.title = title,
                _ => {}
            }
            outcome
        }
        Task::Create { files, output, pack, options } => {
            let make = match pack {
                Pack::Zip => create_zip,
                Pack::SevenZ => create_7z,
                Pack::Fast => create_fast,
                Pack::Shoko => create_shoko,
            };
            let made = make(&output, &files, &options, control);
            if made.as_ref().is_ok_and(|r| !r.problems.is_empty()) {
                note(Problem::CreateSome, Detail::None);
            }
            match made.inspect_err(|e| trouble(Problem::Create, e)) {
                Ok(r) => Outcome {
                    title: match r.parts {
                        1 => fill("Created {name}", &[("name", &named_only(&r.output))]),
                        n => count("Created {name} in {n} parts", n as u64, &[("name", &named_only(&output))]),
                    },
                    notes: match r.parts {
                        1 => r.notes,
                        _ => vec![
                            fill(
                                "To unpack it, keep all parts in one folder and open {name}.",
                                &[("name", &named_only(&r.output))],
                            ),
                            match pack {
                                Pack::Shoko => tr("Only Shoko can open it.").into(),
                                _ => tr("Without Shoko, 7-Zip and NanaZip can open it. Windows alone can't.").into(),
                            },
                        ],
                    },
                    detail: fill(
                        "{old} to {new} in {time}",
                        &[
                            ("old", &size(r.bytes_in)),
                            ("new", &size(r.bytes_out)),
                            ("time", &duration(started.elapsed().as_secs_f64())),
                        ],
                    ),
                    problems: r.problems,
                    result: Some(r.output),
                    ..Default::default()
                },
                Err(e) => failed(e, tr("The archive was not created")),
            }
        }
    }
}

/// Without its marker, a program from the internet would start without a word from Windows.
fn only_with_warning(mut report: Report) -> Report {
    if report.unmarked {
        let text = tr(
            "This file comes from the internet, and the drive with Windows' folder for temporary files can't store \
                    that. Windows would not warn about it, so Shoko didn't open it. You can extract it instead.",
        );
        report.problems.push(text.into());
    }
    report
}

/// Notes what went wrong with an archive, and where `writing` says if Windows refused something. A
/// password isn't a problem, and neither is the question about an archive that swells up.
#[track_caller]
pub fn trouble(writing: Problem, e: &Error) {
    let (problem, detail) = match e {
        Error::Cancelled | Error::Password { .. } | Error::Bomb(_) => return,
        // No archive is read here, so this is a crash, which is noted already.
        Error::Corrupt(_) if writing == Problem::Create => return,
        Error::Corrupt(_) | Error::Repairable(_) => (Problem::Damaged, Detail::None),
        Error::Unsupported(_) => (Problem::Unsupported, Detail::None),
        Error::Missing(_) => (Problem::PartMissing, Detail::None),
        Error::Limit(_) => (Problem::TooBig, Detail::None),
        Error::Io { source, .. } => (writing, source.into()),
    };
    note(problem, detail);
}

/// The same for a report, which can also have problems with a few of the files.
#[track_caller]
fn told(writing: Problem, report: Result<Report>) -> Result<Report> {
    match &report {
        Ok(r) if !r.problems.is_empty() => note(Problem::UnpackSome, Detail::None),
        Ok(_) => {}
        Err(e) => trouble(writing, e),
    }
    report
}

fn many(
    archives: &[PathBuf],
    verb: Verb,
    started: Instant,
    batch: &Batch,
    control: &Control,
    mut each: impl FnMut(&Path) -> Result<Report>,
) -> Outcome {
    let mut all = Outcome { verb, archives: archives.len() as u64, ..Default::default() };
    for (i, archive) in archives.iter().enumerate() {
        // Each archive gets its own run of the progress bar.
        control.bytes_total.store(0, Relaxed);
        control.bytes_done.store(0, Relaxed);
        batch.set(i, Stage::Working);
        let result = each(archive);
        batch.set(
            i,
            match &result {
                Ok(r) if r.problems.is_empty() => Stage::Good,
                Err(Error::Password { .. }) => Stage::Locked,
                _ => Stage::Bad,
            },
        );
        if matches!(&result, Ok(Report { repairable: true, .. }) | Err(Error::Repairable(_))) {
            all.repairable.push(archive.clone());
        }
        match result {
            Ok(r) => {
                all.worked += 1;
                all.files += r.files;
                all.bytes += r.bytes;
                let tell = |text: String| if archives.len() > 1 { named(archive, &text) } else { text };
                all.problems.extend(r.problems.into_iter().map(tell));
                all.notes.extend(r.notes.into_iter().map(tell));
                all.result = Some(r.output);
                all.unmarked |= r.unmarked;
            }
            Err(e @ Error::Password { wrong }) => {
                all.locked.push((archive.clone(), explain(&e)));
                all.wrong_password |= wrong;
            }
            Err(e) if archives.len() == 1 => {
                let repairable = all.repairable;
                return Outcome { failed: true, repairable, ..failed(e, tr("That didn't work")) };
            }
            Err(Error::Cancelled) if all.worked == 0 && all.problems.is_empty() && all.locked.is_empty() => {
                return failed(Error::Cancelled, "");
            }
            Err(Error::Cancelled) => {
                all.stopped = true;
                all.seconds = started.elapsed().as_secs_f64();
                return all.give_up();
            }
            Err(e) => all.problems.push(named(archive, &explain(&e))),
        }
    }
    all.seconds = started.elapsed().as_secs_f64();
    all.sum_up();
    all
}

fn failed(e: Error, title: &str) -> Outcome {
    if matches!(e, Error::Cancelled) {
        return Outcome { title: tr("Cancelled").into(), cancelled: true, ..Default::default() };
    }
    let swollen = matches!(e, Error::Bomb(_));
    let advice = swollen.then(|| tr("If you know where the archive comes from, you can go on anyway.").into());
    let problems = std::iter::once(explain(&e)).chain(advice).collect();
    Outcome { title: title.into(), problems, swollen, ..Default::default() }
}

pub fn explain(e: &Error) -> String {
    let mut text = e.to_string();
    if let Error::Io { source, .. } = e
        && source.kind() == std::io::ErrorKind::PermissionDenied
    {
        let why = tr("Windows doesn't let Shoko use this place, or another program has it open.");
        text = sentences(&[&fill("{sentence}.||puts the full stop behind", &[("sentence", &text)]), why]);
    }
    let mut chars = text.chars();
    // Windows paths keep their case; sentences get a capital.
    match chars.next() {
        Some(c) if !text.contains(":\\") => c.to_uppercase().chain(chars).collect(),
        _ => text,
    }
}

pub fn parent(path: &Path) -> &Path {
    path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))
}

/// A free name beside the first file: its own name, or the folder's if there are several.
pub fn default_output(files: &[PathBuf], pack: Pack) -> PathBuf {
    let dir = parent(&files[0]);
    let stem = match files {
        [one] if one.is_dir() => one.file_name(),
        [one] => one.file_stem(),
        _ => dir.file_name(),
    };
    let stem = stem.map_or_else(|| tr("Archive||name for a new file").into(), |s| s.to_string_lossy().into_owned());
    free_name(dir, &stem, pack)
}

pub fn free_name(dir: &Path, stem: &str, pack: Pack) -> PathBuf {
    let ext = pack.extension();
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    path
}

// ---------------------------------------------------------------- Explorer

/// Opens a file or folder the way a double-click would.
pub fn open(path: &Path) {
    explorer("", path);
}

/// Opens the folder that holds `path`, with it selected.
pub fn reveal(path: &Path) {
    explorer("/select,", path);
}

/// Always quoted: Explorer would otherwise split names at commas. File names cannot hold quotes.
#[cfg(windows)]
fn explorer(prefix: &str, path: &Path) {
    use std::os::windows::process::CommandExt;
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let windows = std::env::var_os("SystemRoot").map_or_else(|| r"C:\Windows".into(), PathBuf::from);
    let mut command = std::process::Command::new(windows.join("explorer.exe"));
    command.raw_arg(format!("{prefix}\"{}\"", path.display()));
    if let Err(e) = shoko_shell::quietly(|| command.spawn()) {
        note(Problem::ExplorerStart, &e);
    }
}

#[cfg(not(windows))]
fn explorer(_: &str, path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ---------------------------------------------------------------- words

pub fn size(bytes: u64) -> String {
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 1000.0 && unit < 4 {
        n /= 1024.0;
        unit += 1;
    }
    let digits = usize::from(n < 99.5);
    let text = match unit {
        0 => return count("{n} bytes", bytes, &[]),
        1 => key("{n} KB"),
        2 => key("{n} MB"),
        3 => key("{n} GB"),
        _ => key("{n} TB"),
    };
    fill(text, &[("n", &decimal(n, digits))])
}

pub fn duration(secs: f64) -> String {
    let (h, m, s) = (secs as u64 / 3600, secs as u64 % 3600 / 60, secs as u64 % 60);
    match secs {
        s if s < 0.1 => tr("under 0.1 s").into(),
        s if s < 60.0 => fill("{s} s", &[("s", &decimal(s, usize::from(s < 9.95)))]),
        t if t < 3600.0 => fill("{m} min {s} s", &[("m", &m), ("s", &s)]),
        _ => fill("{h} h {m} min", &[("h", &h), ("m", &m)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder for one test, gone afterwards.
    fn scratch(name: &str) -> crate::browse::TempDir {
        let dir = std::env::temp_dir().join(format!("shoko-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        crate::browse::TempDir(dir)
    }

    /// What was done before it counts, and so does what went wrong with it.
    #[test]
    fn stopping_halfway_says_what_is_done() {
        let archives: Vec<PathBuf> = ["a.zip", "b.zip", "c.zip"].map(PathBuf::from).to_vec();
        let work = |archives: &[PathBuf], results: Vec<Result<Report>>| {
            let results = std::cell::RefCell::new(results.into_iter());
            let each = |_: &Path| results.borrow_mut().next().unwrap();
            many(archives, Verb::Unpacked, Instant::now(), &Batch::new(archives), &Control::default(), each)
        };
        let done = || Ok(Report { files: 2, problems: vec!["x: damaged".into()], ..Default::default() });
        let locked = || Err(Error::Password { wrong: false });
        let one = work(&archives, vec![done(), Err(Error::Cancelled)]);
        assert_eq!((one.title.as_str(), one.problems.len(), one.cancelled), ("Cancelled after 1 archive", 1, false));
        assert!(one.problems[0].contains("a.zip"));
        // Nothing asks for a password after that.
        let one = work(&archives, vec![locked(), done(), Err(Error::Cancelled)]);
        assert!(one.locked.is_empty() && one.problems.len() == 2 && !one.cancelled);
        assert!(work(&archives, vec![Err(Error::Cancelled)]).cancelled);
        let one = work(&archives, vec![locked(), Err(Error::Cancelled)]);
        assert_eq!((one.title.as_str(), one.problems.len(), one.cancelled), ("Cancelled", 1, false));
        // The second try at the locked ones can be stopped, too.
        let first = work(&archives, vec![done(), locked(), done()]);
        let both = work(&archives[1..2], vec![Err(Error::Cancelled)]).after(first);
        assert_eq!(
            (both.title.as_str(), both.problems.len(), both.cancelled),
            ("Cancelled after 2 archives", 3, false)
        );
        assert!(both.locked.is_empty());
    }

    #[test]
    fn a_lost_marker_is_told() {
        let work = |unmarked, look: fn(Report) -> Report| {
            let each = |_: &Path| Ok(look(Report { files: 1, unmarked, ..Default::default() }));
            many(&["a.zip".into()], Verb::Opened, Instant::now(), &Batch::new(&[]), &Control::default(), each)
        };
        assert!(work(false, only_with_warning).problems.is_empty());
        assert_eq!(work(true, only_with_warning).problems.len(), 1);
        assert!(work(true, |r| r).unmarked && !work(false, |r| r).unmarked);
    }

    #[test]
    fn a_protected_folder_is_explained() {
        let denied = |kind| Error::Io { context: "C:\\made up".into(), source: std::io::Error::from(kind) };
        let text = explain(&denied(std::io::ErrorKind::PermissionDenied));
        assert!(text.starts_with("C:\\made up: ") && text.contains("Windows doesn't let Shoko use this place"));
        assert!(!explain(&denied(std::io::ErrorKind::StorageFull)).contains("Windows doesn't"));
    }

    #[test]
    fn a_new_name_never_replaces_a_file() {
        let dir = scratch("names");
        let at = |n: &str| dir.0.join(n);
        std::fs::write(at("one.txt"), "1").unwrap();
        std::fs::write(at("two.txt"), "2").unwrap();
        assert!(name_on_disk(&dir.0, Some("one.txt"), "two.txt").is_err());
        assert!(name_on_disk(&dir.0, Some("one.txt"), "TWO.txt").is_err());
        assert!(name_on_disk(&dir.0, None, "two.txt").is_err());
        assert!(name_on_disk(&dir.0, Some("gone.txt"), "new.txt").is_err());
        assert_eq!(std::fs::read(at("two.txt")).unwrap(), b"2");
        name_on_disk(&dir.0, Some("one.txt"), "One.txt").unwrap();
        name_on_disk(&dir.0, Some("One.txt"), "three.txt").unwrap();
        assert_eq!(std::fs::read(at("three.txt")).unwrap(), b"1");
        name_on_disk(&dir.0, None, "Folder").unwrap();
        assert!(at("Folder").is_dir());
    }

    /// Nothing reaches the bin here: another program has the file open.
    #[test]
    #[cfg(windows)]
    fn a_file_in_use_stays() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = scratch("in-use");
        let file = dir.0.join("in use.txt");
        std::fs::write(&file, "1").unwrap();
        let open = std::fs::File::options().read(true).share_mode(0).open(&file).unwrap();
        let outcome = throw_away(std::slice::from_ref(&file));
        drop(open);
        assert!(file.exists() && outcome.problems.len() == 1);
        assert!(throw_away(&[dir.0.join("never there.txt")]).problems.is_empty());
    }
}
