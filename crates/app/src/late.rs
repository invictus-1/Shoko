// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Unpacks what was just dropped somewhere, before Windows hands it over.
//!
//! Windows keeps Shoko's window busy until the drop is over, so that window can't ask for a password.
//! A second Shoko does, with nothing but the question, and passes the answer back through a pipe. The
//! drop waits for it, so one drag is enough.

use crate::jobs::{Job, Task};
use shoko_core::Password;
use shoko_problems::{Problem, note};
use shoko_words::key;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Question {
    Password,
    /// The last one was wrong.
    Again,
    /// It unpacks to far more than its size. Go on?
    Anyway,
}

impl Question {
    const ALL: [(&str, Question); 3] =
        [("ask-password", Question::Password), ("ask-again", Question::Again), ("ask-anyway", Question::Anyway)];

    pub fn from_verb(verb: &str) -> Option<Question> {
        Question::ALL.into_iter().find(|q| q.0 == verb).map(|q| q.1)
    }

    fn verb(self) -> &'static str {
        Question::ALL.into_iter().find(|q| q.1 == self).map_or("", |q| q.0)
    }
}

/// Opens the second Shoko and waits. `None` if the user said no, or closed the window.
pub fn ask(question: Question, archive: &Path) -> io::Result<Option<String>> {
    shoko_shell::keep_still();
    let mut run = Command::new(std::env::current_exe()?);
    run.arg(format!("--{}", question.verb())).arg(archive);
    answer(run.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()))
}

fn answer(run: &mut Command) -> io::Result<Option<String>> {
    let mut other = shoko_shell::quietly(|| run.spawn())?;
    // Closes when this Shoko ends, however it ends. See `follow`.
    let _open = other.stdin.take();
    let said = other.wait_with_output()?;
    match String::from_utf8(said.stdout) {
        _ if !said.status.success() => Err(io::ErrorKind::Other.into()),
        Ok(text) => Ok(text.strip_prefix('+').map(str::to_owned)),
        Err(_) => Err(io::ErrorKind::InvalidData.into()),
    }
}

/// In the second Shoko: the answer is yes, or this password.
pub fn tell(text: &str) {
    let mut out = io::stdout().lock();
    let _ = out.write_all(format!("+{text}").as_bytes()).and_then(|()| out.flush());
}

/// In the second Shoko: without the one that asked, the question is pointless.
pub fn follow() {
    std::thread::spawn(|| {
        let _ = io::stdin().read_to_end(&mut Vec::new());
        std::process::exit(0);
    });
}

pub enum End {
    /// Everything is in the folder. With the password that worked, if it was asked for.
    Ready(Option<Password>),
    /// The same, but Windows' marker for files from the internet got lost.
    Unmarked(Option<Password>),
    Cancelled,
    /// Something went wrong, and the job knows what.
    Failed(Box<Job>),
    /// It can't be dropped, and this is why. Not translated yet.
    Refused(&'static str),
}

pub const SAME_NAME: &str = key("The archive has more than one of that name, so use Extract instead of dragging.");
pub const UNMARKED: &str =
    key("These files lost Windows' \"from the internet\" marker, so it won't warn you about them.");
pub const NO_ROOM: &str = key("Windows' folder for temporary files can't be used right now. Try Extract instead.");

/// Unpacks into `into`, and asks as often as it takes. The program that takes the drop was told about
/// `files`, so it is exactly those that have to be there at the end.
#[cfg(test)]
fn unpack(
    task: Task,
    into: &Path,
    files: &[PathBuf],
    ask: impl FnMut(Question, &Path) -> io::Result<Option<String>>,
) -> End {
    let Some(saved) = placeholders(into, files) else { return End::Refused(SAME_NAME) };
    fill(task, into, files, &saved, ask)
}

pub fn fill(
    mut task: Task,
    into: &Path,
    files: &[PathBuf],
    saved: &[Placeholder],
    mut ask: impl FnMut(Question, &Path) -> io::Result<Option<String>>,
) -> End {
    let Ok(_held) = shoko_core::hold_folders(into, false) else { return End::Refused(NO_ROOM) };
    if !same(into, files) && !same(into, &[]) {
        return End::Refused(SAME_NAME);
    }
    if let Err(e) = clear(into, saved) {
        note(Problem::DragPrepare, &e);
        return End::Refused(NO_ROOM);
    }
    let mut typed = None;
    loop {
        // A password retry may reuse our reservation, never another attempt's files.
        if !same(into, &[]) {
            return End::Refused(NO_ROOM);
        }
        let job = Job::start(task.clone());
        let outcome = wait(&job);
        let locked: Option<PathBuf> = outcome.locked.first().map(|l| l.0.clone());
        let (question, archive) = match (locked, &task) {
            _ if outcome.cancelled => return End::Cancelled,
            (Some(archive), _) if outcome.wrong_password => (Question::Again, archive),
            (Some(archive), _) => (Question::Password, archive),
            (None, Task::Take { archive, .. }) if outcome.swollen => (Question::Anyway, archive.clone()),
            _ if outcome.problems.is_empty() && !same(into, files) => return End::Refused(SAME_NAME),
            _ if outcome.problems.is_empty() && outcome.unmarked => return End::Unmarked(typed),
            _ if outcome.problems.is_empty() => return End::Ready(typed),
            _ => return End::Failed(Box::new(job)),
        };
        let said = match ask(question, &archive) {
            Ok(Some(said)) => said,
            Ok(None) => return End::Cancelled,
            Err(e) => {
                note(Problem::AskWindow, &e);
                return End::Refused(key("Shoko couldn't open the window with its question. Try Extract instead."));
            }
        };
        task = match question {
            Question::Anyway => task.trust(),
            _ => {
                typed = Password::new(&said);
                task.unlock(&outcome.locked, typed.clone())
            }
        };
    }
}

#[derive(PartialEq)]
pub struct Placeholder {
    path: PathBuf,
    created: u64,
    changed: u64,
    folder: bool,
}

fn ordinary(path: &Path) -> Option<std::fs::Metadata> {
    let m = path.symlink_metadata().ok()?;
    (!shoko_core::is_link(&m) && (m.is_dir() || m.is_file())).then_some(m)
}

fn placeholder(path: &Path) -> Option<Placeholder> {
    use std::os::windows::fs::MetadataExt;
    let m = ordinary(path)?;
    if if m.is_dir() { path.read_dir().ok()?.next().is_some() } else { m.len() != 0 } {
        return None;
    }
    Some(Placeholder {
        path: path.to_owned(),
        created: m.creation_time(),
        changed: m.last_write_time(),
        folder: m.is_dir(),
    })
}

pub fn placeholders(into: &Path, files: &[PathBuf]) -> Option<Vec<Placeholder>> {
    if same(into, &[]) {
        return Some(vec![]);
    }
    if !same(into, files) {
        return None;
    }
    files.iter().map(|p| placeholder(p)).collect()
}

pub fn clear(into: &Path, saved: &[Placeholder]) -> io::Result<()> {
    let _held = shoko_core::hold_folders(into, false)?;
    let names: Vec<_> = saved.iter().map(|p| p.path.clone()).collect();
    if !same(into, &names) || saved.iter().any(|s| placeholder(&s.path).as_ref() != Some(s)) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let since = Instant::now();
    for item in saved {
        loop {
            if placeholder(&item.path).as_ref() != Some(item) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            let result = if item.folder { std::fs::remove_dir(&item.path) } else { std::fs::remove_file(&item.path) };
            match result {
                Err(_) if since.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(25)),
                done => {
                    done?;
                    break;
                }
            }
        }
    }
    Ok(())
}

/// A read error is different from an empty folder.
fn same(into: &Path, files: &[PathBuf]) -> bool {
    let Ok(entries) = std::fs::read_dir(into) else { return false };
    let mut there = Vec::new();
    for item in entries {
        let Ok(item) = item else { return false };
        if there.len() >= files.len() || ordinary(&item.path()).is_none() {
            return false;
        }
        there.push(item.path());
    }
    let mut wanted = files.to_vec();
    there.sort();
    wanted.sort();
    there == wanted
}

/// Waits with Windows' own progress window, which still works during a drop.
fn wait(job: &Job) -> crate::jobs::Outcome {
    let mut window = None;
    loop {
        if let Some(outcome) = job.outcome() {
            return outcome;
        }
        std::thread::sleep(Duration::from_millis(5));
        // On a busy PC the tests take that long too, and nobody asked them for a window.
        if !cfg!(test) && window.is_none() && job.started.elapsed() > Duration::from_millis(600) {
            window = shoko_shell::Progress::new(&job.title());
        }
        let (done, total) = (job.control.bytes_done.load(Relaxed), job.control.bytes_total.load(Relaxed));
        if window.as_ref().is_some_and(|w| !w.update(done, total)) {
            job.control.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browse::TempDir;
    use shoko_core::{Control, CreateOptions, Destination, ExtractOptions, Limits, create_7z, create_zip};

    /// An archive with `a.txt` in it, and the folder it goes to, with the empty file Windows drags around.
    fn locked(name: &str, password: Option<&str>) -> (TempDir, Task, PathBuf) {
        let dir = std::env::temp_dir().join(format!("shoko-late-{name}-{}", std::process::id()));
        let into = dir.join("into");
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(dir.join("a.txt"), "hello ".repeat(5000)).unwrap();
        std::fs::write(into.join("a.txt"), "").unwrap();
        let archive = dir.join(name);
        let options = CreateOptions { password: password.and_then(Password::new), ..Default::default() };
        let make = if name.ends_with("7z") { create_7z } else { create_zip };
        make(&archive, &[dir.join("a.txt")], &options, &Control::default()).unwrap();
        let options = ExtractOptions { destination: Destination::Direct, ..Default::default() };
        (TempDir(dir), Task::Take { archive, into: into.clone(), options }, into)
    }

    fn arrived(into: &Path) -> bool {
        let names: Vec<_> = std::fs::read_dir(into).unwrap().map(|f| f.unwrap().file_name()).collect();
        names == ["a.txt"] && std::fs::read(into.join("a.txt")).unwrap().len() == 30_000
    }

    #[test]
    fn a_change_before_drop_stops_the_job() {
        let stamp = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("shoko-hold-{stamp}"));
        std::fs::create_dir(&dir).unwrap();
        let first = dir.join("first");
        let second = dir.join("folder");
        std::fs::File::create_new(&first).unwrap();
        std::fs::create_dir(&second).unwrap();
        let files = [first.clone(), second.clone()];
        let saved = placeholders(&dir, &files).unwrap();
        assert!(same(&dir, &files));
        assert!(!same(&dir, &files[..1]));
        assert!(!same(&first, &[]));
        std::fs::File::create_new(second.join("keep")).unwrap();
        assert!(placeholders(&dir, &files).is_none());
        assert!(placeholder(&first).is_some());
        assert!(saved.iter().any(|s| placeholder(&s.path).as_ref() != Some(s)));
    }

    #[test]
    fn nothing_is_asked_without_need() {
        let (_dir, task, into) = locked("open.zip", None);
        let end = unpack(task, &into, &[into.join("a.txt")], |_, _| panic!("there is no password"));
        assert!(matches!(end, End::Ready(None)) && arrived(&into));
    }

    #[test]
    fn asks_until_the_password_fits() {
        for name in ["locked.zip", "locked.7z"] {
            let (_dir, task, into) = locked(name, Some("right"));
            let (mut answers, mut asked) = (vec!["right", "", "wrong"], vec![]);
            let end = unpack(task, &into, &[into.join("a.txt")], |question, archive| {
                assert!(archive.ends_with(name));
                asked.push(question);
                Ok(answers.pop().map(str::to_owned))
            });
            assert_eq!(asked, [Question::Password, Question::Again, Question::Password], "{name}");
            let End::Ready(password) = end else { panic!("{name}") };
            assert!(password == Password::new("right") && arrived(&into), "{name}");
        }
    }

    /// From the main chat's check: a wrong password, then the right one, for an archive with a folder in it.
    #[test]
    fn a_password_retry_keeps_a_folder_in_place() {
        let dir = std::env::temp_dir().join(format!("shoko-late-folder-{}", crate::app::stamp()));
        let into = dir.join("into");
        std::fs::create_dir_all(dir.join("album")).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        let text = "hello ".repeat(5000);
        std::fs::write(dir.join("album").join("a.txt"), &text).unwrap();
        std::fs::create_dir(into.join("album")).unwrap();
        let archive = dir.join("folder.zip");
        let options = CreateOptions { password: Password::new("right"), ..Default::default() };
        create_zip(&archive, &[dir.join("album")], &options, &Control::default()).unwrap();
        let options = ExtractOptions { destination: Destination::Direct, ..Default::default() };
        let task = Task::Take { archive, into: into.clone(), options };
        let (mut answers, mut asked) = (vec!["right", "wrong"], 0);
        let end = unpack(task, &into, &[into.join("album")], |_, _| {
            asked += 1;
            Ok(answers.pop().map(str::to_owned))
        });
        assert!(matches!(end, End::Ready(_)));
        assert_eq!(asked, 2);
        let left: Vec<_> = std::fs::read_dir(&into).unwrap().map(|f| f.unwrap().file_name()).collect();
        assert_eq!(left, ["album"]);
        assert_eq!(std::fs::read_to_string(into.join("album").join("a.txt")).unwrap(), text);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn no_answer_means_no_drop() {
        let (_dir, task, into) = locked("no.zip", Some("right"));
        assert!(matches!(unpack(task.clone(), &into, &[into.join("a.txt")], |_, _| Ok(None)), End::Cancelled));
        assert!(matches!(
            unpack(task, &into, &[into.join("a.txt")], |_, _| Err(io::ErrorKind::NotFound.into())),
            End::Refused(_)
        ));
    }

    #[test]
    fn a_swollen_archive_needs_a_yes() {
        let (_dir, mut task, into) = locked("big.zip", Some("right"));
        if let Task::Take { options, .. } = &mut task {
            options.limits = Limits { max_ratio: 2, ratio_floor: 1000, ..Default::default() };
        }
        let answer = |question, _: &Path| match question {
            Question::Anyway => Ok(None),
            _ => Ok(Some("right".into())),
        };
        assert!(matches!(unpack(task.clone(), &into, &[into.join("a.txt")], answer), End::Cancelled));
        // The password stays known after the second question.
        let mut asked = vec![];
        let end = unpack(task, &into, &[into.join("a.txt")], |question, _| {
            asked.push(question);
            Ok(Some(if question == Question::Anyway { "" } else { "right" }.into()))
        });
        assert!(matches!(end, End::Ready(Some(_))) && arrived(&into));
        assert_eq!(asked, [Question::Password, Question::Anyway]);
    }

    /// The first try must not leave files behind that are in the way of the second.
    #[test]
    fn a_swollen_folder_arrives_after_the_yes() {
        let dir = TempDir(std::env::temp_dir().join(format!("shoko-late-swollen-{}", crate::app::stamp())));
        let into = dir.0.join("into");
        std::fs::create_dir_all(into.join("album")).unwrap();
        std::fs::create_dir(dir.0.join("album")).unwrap();
        for i in 0..40 {
            std::fs::write(dir.0.join(format!("album/{i}.txt")), "hello ".repeat(5000)).unwrap();
        }
        let archive = dir.0.join("folder.zip");
        create_zip(&archive, &[dir.0.join("album")], &CreateOptions::default(), &Control::default()).unwrap();
        let limits = Limits { max_ratio: 20, ratio_floor: 1000, ..Default::default() };
        let options = ExtractOptions { destination: Destination::Direct, limits, ..Default::default() };
        let task = Task::Take { archive, into: into.clone(), options };
        let mut asked = vec![];
        let end = unpack(task, &into, &[into.join("album")], |question, _| {
            asked.push(question);
            Ok(Some(String::new()))
        });
        assert!(matches!(end, End::Ready(None)));
        assert_eq!(asked, [Question::Anyway]);
        assert_eq!(std::fs::read_dir(into.join("album")).unwrap().count(), 40);
    }

    #[test]
    fn damage_is_for_the_window() {
        let (_dir, task, into) = locked("bad.zip", None);
        let Task::Take { archive, .. } = &task else { return };
        std::fs::write(archive, "PK\x03\x04 nonsense").unwrap();
        let End::Failed(job) = unpack(task, &into, &[into.join("a.txt")], |_, _| panic!("nothing to ask")) else {
            panic!()
        };
        assert!(!job.outcome().unwrap().problems.is_empty());
    }

    #[test]
    fn only_what_was_dragged_is_dropped() {
        let (_dir, task, into) = locked("two.zip", None);
        let never = |_, _: &Path| panic!("nothing to ask");
        for files in [vec!["A.txt"], vec!["a.txt", "b.txt"], vec![]] {
            let files: Vec<_> = files.into_iter().map(|f| into.join(f)).collect();
            assert!(matches!(unpack(task.clone(), &into, &files, never), End::Refused(SAME_NAME)), "{files:?}");
        }
    }

    #[test]
    #[cfg(windows)]
    fn an_empty_file_in_use_is_not_dropped() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_dir, task, into) = locked("busy.zip", None);
        let files = [into.join("a.txt")];
        // Nobody else may touch it, as while an antivirus looks at it.
        let busy = std::fs::File::options().read(true).share_mode(0).open(&files[0]).unwrap();
        let never = |_, _: &Path| panic!("nothing to ask");
        assert!(matches!(unpack(task.clone(), &into, &files, never), End::Refused(NO_ROOM)));
        let moment = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(busy);
        });
        assert!(matches!(unpack(task, &into, &files, never), End::Ready(None)) && arrived(&into));
        moment.join().unwrap();
    }

    #[test]
    fn every_question_has_its_own_verb() {
        for (verb, question) in Question::ALL {
            assert_eq!((question.verb(), Question::from_verb(verb)), (verb, Some(question)));
        }
        assert_eq!(Question::from_verb("settings"), None);
    }

    #[test]
    #[cfg(windows)]
    fn answers_come_through_the_pipe() {
        let say = |line: &str| {
            let mut run = Command::new("cmd");
            answer(run.args(["/d", "/c", line]).stdin(Stdio::piped()).stdout(Stdio::piped()))
        };
        assert_eq!(say("<nul set /p=+pass word& exit 0").unwrap().as_deref(), Some("pass word"));
        assert_eq!(say("<nul set /p=+& exit 0").unwrap().as_deref(), Some(""), "yes");
        assert_eq!(say("exit 0").unwrap(), None, "cancel");
        assert!(say("exit 3").is_err(), "the window didn't open");
    }
}
