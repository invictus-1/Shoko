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
use std::time::Duration;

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
    /// The second Shoko didn't start.
    Mute,
}

/// Unpacks into `into`, and asks as often as it takes.
pub fn unpack(mut task: Task, into: &Path, mut ask: impl FnMut(Question, &Path) -> io::Result<Option<String>>) -> End {
    let mut typed = None;
    loop {
        // What is there only stood for the files, or is left from the try before.
        let _ = std::fs::remove_dir_all(into);
        let job = Job::start(task.clone());
        let outcome = wait(&job);
        let locked: Option<PathBuf> = outcome.locked.first().map(|l| l.0.clone());
        let (question, archive) = match (locked, &task) {
            _ if outcome.cancelled => return End::Cancelled,
            (Some(archive), _) if outcome.wrong_password => (Question::Again, archive),
            (Some(archive), _) => (Question::Password, archive),
            (None, Task::Take { archive, .. }) if outcome.swollen => (Question::Anyway, archive.clone()),
            _ if outcome.problems.is_empty() => return End::Ready(typed),
            _ => return End::Failed(Box::new(job)),
        };
        let said = match ask(question, &archive) {
            Ok(Some(said)) => said,
            Ok(None) => return End::Cancelled,
            Err(e) => {
                note(Problem::AskWindow, &e);
                return End::Mute;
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
        let end = unpack(task, &into, |_, _| panic!("there is no password"));
        assert!(matches!(end, End::Ready(None)) && arrived(&into));
    }

    #[test]
    fn asks_until_the_password_fits() {
        for name in ["locked.zip", "locked.7z"] {
            let (_dir, task, into) = locked(name, Some("right"));
            let (mut answers, mut asked) = (vec!["right", "", "wrong"], vec![]);
            let end = unpack(task, &into, |question, archive| {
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
        assert!(matches!(unpack(task.clone(), &into, |_, _| Ok(None)), End::Cancelled));
        assert!(matches!(unpack(task, &into, |_, _| Err(io::ErrorKind::NotFound.into())), End::Mute));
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
        assert!(matches!(unpack(task.clone(), &into, answer), End::Cancelled));
        // The password stays known after the second question.
        let mut asked = vec![];
        let end = unpack(task, &into, |question, _| {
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
        let End::Failed(job) = unpack(task, &into, |_, _| panic!("nothing to ask")) else { panic!() };
        assert!(!job.outcome().unwrap().problems.is_empty());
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
