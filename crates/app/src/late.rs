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
    Cancelled,
    /// Something went wrong, and the job knows what.
    Failed(Box<Job>),
    /// It can't be dropped, and this is why.
    Refused(&'static str),
}

pub const SAME_NAME: &str = "The archive has more than one of that name, so use Extract instead of dragging.";
pub const NO_ROOM: &str = "Windows' folder for temporary files can't be used right now. Try Extract instead.";

/// Unpacks into `into`, and asks as often as it takes. The program that takes the drop was told about
/// `files`, so it is exactly those that have to be there at the end.
pub fn unpack(
    mut task: Task,
    into: &Path,
    files: &[PathBuf],
    mut ask: impl FnMut(Question, &Path) -> io::Result<Option<String>>,
) -> End {
    let mut typed = None;
    loop {
        // What is there only stood for the files, or is left from the try before. If it stayed, the files
        // would get other names, and empty ones would be dropped.
        if let Err(e) = empty(into) {
            note(Problem::DragPrepare, &e);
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
            _ if outcome.problems.is_empty() => return End::Ready(typed),
            _ => return End::Failed(Box::new(job)),
        };
        let said = match ask(question, &archive) {
            Ok(Some(said)) => said,
            Ok(None) => return End::Cancelled,
            Err(e) => {
                note(Problem::AskWindow, &e);
                return End::Refused("Shoko couldn't open the window with its question. Try Extract instead.");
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

/// Removes the folder. Antivirus or the program under the mouse may still be looking at it for a moment.
fn empty(into: &Path) -> io::Result<()> {
    let since = Instant::now();
    loop {
        match std::fs::remove_dir_all(into) {
            Err(_) if into.symlink_metadata().is_err_and(|e| e.kind() == io::ErrorKind::NotFound) => return Ok(()),
            Err(_) if since.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(25)),
            done => return done,
        }
    }
}

/// Whether the folder has these, by their exact names, and nothing else.
fn same(into: &Path, files: &[PathBuf]) -> bool {
    let mut there: Vec<PathBuf> = std::fs::read_dir(into).into_iter().flatten().flatten().map(|f| f.path()).collect();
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
        if window.is_none() && job.started.elapsed() > Duration::from_millis(600) {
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
