//! Work that runs beside the window.

use shoko_core::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// What to create.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pack {
    Zip,
    SevenZ,
    Fast,
}

impl Pack {
    /// In the order the dialog shows them.
    pub const ALL: [Pack; 3] = [Pack::Zip, Pack::SevenZ, Pack::Fast];

    pub fn from_verb(verb: &str) -> Option<Pack> {
        match verb {
            "zip" => Some(Pack::Zip),
            "7z" => Some(Pack::SevenZ),
            "fast" => Some(Pack::Fast),
            _ => None,
        }
    }

    pub fn extension(self) -> &'static str {
        match self {
            Pack::Zip => "zip",
            Pack::SevenZ => "7z",
            Pack::Fast => "tar.zst",
        }
    }
}

#[derive(Clone)]
pub enum Task {
    ExtractHere {
        archives: Vec<PathBuf>,
        options: ExtractOptions,
    },
    Extract {
        archive: PathBuf,
        into: PathBuf,
        options: ExtractOptions,
    },
    /// Unpack one file to a temporary folder and open it.
    Peek {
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
    Test {
        archives: Vec<PathBuf>,
    },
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
}

#[derive(Default)]
struct Done {
    outcome: Mutex<Option<Outcome>>,
    signal: Condvar,
}

pub struct Job {
    pub task: Task,
    pub control: Arc<Control>,
    pub started: Instant,
    done: Arc<Done>,
    /// Smoothed bytes per second, sampled by the window.
    pub speed: f64,
    sample: (Instant, u64),
}

impl Job {
    pub fn start(task: Task) -> Job {
        let control = Arc::new(Control::default());
        let done = Arc::new(Done::default());
        let (c, d, t) = (control.clone(), done.clone(), task.clone());
        std::thread::spawn(move || {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(t, &c)));
            let outcome = run.unwrap_or_else(|_| Outcome {
                title: "Something went wrong".into(),
                problems: vec!["Shoko hit an internal error.".into()],
                ..Default::default()
            });
            *d.outcome.lock().unwrap_or_else(PoisonError::into_inner) = Some(outcome);
            d.signal.notify_all();
        });
        let now = Instant::now();
        Job { task, control, started: now, done, speed: 0.0, sample: (now, 0) }
    }

    pub fn outcome(&self) -> Option<Outcome> {
        self.done.outcome.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn finishes_cleanly_within(&self, limit: Duration) -> bool {
        let guard = self.done.outcome.lock().unwrap_or_else(PoisonError::into_inner);
        let waited = self.done.signal.wait_timeout_while(guard, limit, |o| o.is_none());
        let (outcome, _) = waited.unwrap_or_else(PoisonError::into_inner);
        outcome.as_ref().is_some_and(|o| o.problems.is_empty())
    }

    /// Cancels, then gives the workers a moment to remove half-written files.
    pub fn stop(&self) {
        self.control.cancel();
        self.finishes_cleanly_within(Duration::from_secs(3));
    }

    pub fn title(&self) -> String {
        let name = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match &self.task {
            Task::ExtractHere { archives, .. } if archives.len() > 1 => {
                format!("Unpacking {} archives", archives.len())
            }
            Task::ExtractHere { archives, .. } => format!("Unpacking {}", name(&archives[0])),
            Task::Extract { archive, .. } => format!("Unpacking {}", name(archive)),
            Task::Peek { file, .. } => format!("Opening {}", name(file)),
            Task::Create { output, .. } => format!("Creating {}", name(output)),
            Task::Test { archives } if archives.len() > 1 => format!("Checking {} archives", archives.len()),
            Task::Test { archives } => format!("Checking {}", name(&archives[0])),
        }
    }

    /// 0 to 1, or `None` while the total is unknown.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.control.bytes_total.load(Relaxed);
        (total > 0).then(|| (self.control.bytes_done.load(Relaxed) as f64 / total as f64).min(1.0) as f32)
    }

    pub fn status(&mut self) -> String {
        let (done, total) = (self.control.bytes_done.load(Relaxed), self.control.bytes_total.load(Relaxed));
        if self.control.is_paused() {
            self.sample = (Instant::now(), done);
            return "Paused".into();
        }
        let elapsed = self.sample.0.elapsed().as_secs_f64();
        if elapsed > 0.25 {
            let now = done.saturating_sub(self.sample.1) as f64 / elapsed;
            self.speed = if self.speed == 0.0 { now } else { self.speed * 0.7 + now * 0.3 };
            self.sample = (Instant::now(), done);
        }
        let mut text = size(done);
        if total > 0 {
            text = format!("{text} of {}", size(total));
        }
        if self.speed > 1.0 {
            text += &format!("  ·  {}/s", size(self.speed as u64));
            if total > done && self.started.elapsed().as_secs() >= 1 {
                text += &format!("  ·  {} left", duration((total - done) as f64 / self.speed));
            }
        }
        text
    }
}

fn run(task: Task, control: &Control) -> Outcome {
    let started = Instant::now();
    match task {
        Task::ExtractHere { archives, options } => {
            let unpack = |a: &Path| extract(a, parent(a), &options, control);
            many(&archives, "Unpacked", started, control, unpack)
        }
        Task::Extract { archive, into, options } => {
            many(&[archive], "Unpacked", started, control, |a| extract(a, &into, &options, control))
        }
        Task::Peek { archive, into, file, options } => {
            let mut outcome = many(&[archive], "Opened", started, control, |a| extract(a, &into, &options, control));
            if outcome.problems.is_empty() && !outcome.cancelled {
                open(&file);
            }
            outcome.result = None;
            outcome
        }
        Task::Test { archives } => {
            let mut outcome = many(&archives, "Checked", started, control, |a| test(a, &Default::default(), control));
            outcome.result = None;
            if outcome.problems.is_empty() && !outcome.cancelled {
                outcome.title = "No problems found".into();
            }
            outcome
        }
        Task::Create { files, output, pack, options } => {
            let make = match pack {
                Pack::Zip => create_zip,
                Pack::SevenZ => create_7z,
                Pack::Fast => create_fast,
            };
            match make(&output, &files, &options, control) {
                Ok(r) => Outcome {
                    title: format!("Created {}", r.output.file_name().unwrap_or_default().to_string_lossy()),
                    detail: format!(
                        "{} to {} in {}",
                        size(r.bytes_in),
                        size(r.bytes_out),
                        duration(started.elapsed().as_secs_f64())
                    ),
                    problems: r.problems,
                    result: Some(r.output),
                    ..Default::default()
                },
                Err(e) => failed(e, "The archive was not created"),
            }
        }
    }
}

fn many(
    archives: &[PathBuf],
    verb: &str,
    started: Instant,
    control: &Control,
    each: impl Fn(&Path) -> Result<Report>,
) -> Outcome {
    let mut all = Outcome::default();
    let (mut files, mut bytes) = (0, 0);
    for archive in archives {
        // Each archive gets its own run of the progress bar.
        control.bytes_total.store(0, Relaxed);
        control.bytes_done.store(0, Relaxed);
        match each(archive) {
            Ok(r) => {
                files += r.files;
                bytes += r.bytes;
                all.problems.extend(r.problems);
                all.notes.extend(r.notes);
                all.result = Some(r.output);
            }
            Err(e) if archives.len() == 1 => return failed(e, "That didn't work"),
            Err(Error::Cancelled) => return failed(Error::Cancelled, ""),
            Err(e) => {
                let name = archive.file_name().unwrap_or_default().to_string_lossy();
                all.problems.push(format!("{name}: {}", explain(&e)));
            }
        }
    }
    all.title = format!("{verb} {}", count(files, "file"));
    all.detail = format!("{} in {}", size(bytes), duration(started.elapsed().as_secs_f64()));
    all
}

fn failed(e: Error, title: &str) -> Outcome {
    if matches!(e, Error::Cancelled) {
        return Outcome { title: "Cancelled".into(), cancelled: true, ..Default::default() };
    }
    Outcome { title: title.into(), problems: vec![explain(&e)], ..Default::default() }
}

pub fn explain(e: &Error) -> String {
    let text = e.to_string();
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
    let stem = stem.map_or_else(|| "Archive".into(), |s| s.to_string_lossy().into_owned());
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
    let _ = std::process::Command::new("explorer.exe").raw_arg(format!("{prefix}\"{}\"", path.display())).spawn();
}

#[cfg(not(windows))]
fn explorer(_: &str, path: &Path) {
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

// ---------------------------------------------------------------- words

pub fn size(bytes: u64) -> String {
    if bytes == 1 {
        return "1 byte".into();
    }
    let (mut n, mut unit) = (bytes as f64, 0);
    while n >= 1000.0 && unit < 4 {
        n /= 1024.0;
        unit += 1;
    }
    let unit_name = ["bytes", "KB", "MB", "GB", "TB"][unit];
    if unit == 0 || n >= 99.5 { format!("{n:.0} {unit_name}") } else { format!("{n:.1} {unit_name}") }
}

pub fn duration(secs: f64) -> String {
    match secs {
        s if s < 0.1 => "under 0.1 s".into(),
        s if s < 9.95 => format!("{s:.1} s"),
        s if s < 60.0 => format!("{s:.0} s"),
        s if s < 3600.0 => format!("{} min {} s", s as u64 / 60, s as u64 % 60),
        s => format!("{} h {} min", s as u64 / 3600, s as u64 % 3600 / 60),
    }
}

pub fn count(n: u64, what: &str) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(c);
    }
    format!("{text} {what}{}", if n == 1 { "" } else { "s" })
}
