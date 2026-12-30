// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

use crate::{Conflict, EntryInfo, Error, Result};
use shoko_words::{self as words, tr};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// A file that is already there, and the one that would take its place.
#[derive(Debug, Clone)]
pub struct Clash {
    /// Where it is, seen from the folder everything goes to.
    pub name: String,
    pub old: EntryInfo,
    pub new: EntryInfo,
}

#[derive(Debug, Default)]
enum Question {
    #[default]
    None,
    Asked(Arc<Vec<Clash>>),
    Answered(Vec<Conflict>),
}

/// Shared between a running job and whoever is watching it. The UI polls the counters.
#[derive(Debug, Default)]
pub struct Control {
    cancel: AtomicBool,
    pause: AtomicBool,
    pub bytes_done: AtomicU64,
    /// Zero while unknown (streamed formats do not say how big they are).
    pub bytes_total: AtomicU64,
    pub files_done: AtomicU64,
    current: Mutex<String>,
    question: Mutex<Question>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Relaxed);
    }
    pub fn is_paused(&self) -> bool {
        self.pause.load(Relaxed)
    }
    /// The file most recently started.
    pub fn current(&self) -> String {
        self.current.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    /// What the job waits for (`Conflict::Ask`). The same list until it is answered.
    pub fn question(&self) -> Option<Arc<Vec<Clash>>> {
        match &*self.question.lock().unwrap_or_else(PoisonError::into_inner) {
            Question::Asked(clashes) => Some(clashes.clone()),
            _ => None,
        }
    }
    /// As if something was already there.
    #[cfg(feature = "test")]
    pub fn made_up_question(&self, clashes: Vec<Clash>) {
        *self.question.lock().unwrap_or_else(PoisonError::into_inner) = Question::Asked(Arc::new(clashes));
    }
    /// One answer for each file, in the same order.
    pub fn answer(&self, answers: Vec<Conflict>) {
        *self.question.lock().unwrap_or_else(PoisonError::into_inner) = Question::Answered(answers);
    }
    /// Waits for the answers.
    pub(crate) fn ask(&self, clashes: Vec<Clash>) -> Result<Vec<Conflict>> {
        let slot = || self.question.lock().unwrap_or_else(PoisonError::into_inner);
        *slot() = Question::Asked(Arc::new(clashes));
        loop {
            if self.cancel.load(Relaxed) {
                *slot() = Question::None;
                return Err(Error::Cancelled);
            }
            let mut now = slot();
            if let Question::Answered(answers) = &mut *now {
                let answers = std::mem::take(answers);
                *now = Question::None;
                return Ok(answers);
            }
            drop(now);
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    pub fn set_current(&self, name: &str) {
        // Only for display: skip it rather than make workers wait for each other.
        if let Ok(mut current) = self.current.try_lock() {
            name.clone_into(&mut current);
        }
    }
    pub(crate) fn check(&self) -> Result<()> {
        while self.pause.load(Relaxed) && !self.cancel.load(Relaxed) {
            std::thread::sleep(Duration::from_millis(30));
        }
        if self.cancel.load(Relaxed) { Err(Error::Cancelled) } else { Ok(()) }
    }
}

/// Most memory a file list may take. Two million ordinary files stay below it.
const MAX_LIST: u64 = 1 << 30;

/// Zip-bomb protection. Enforced on bytes actually produced, never on sizes the archive claims.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_entries: u64,
    pub max_total_bytes: u64,
    /// Largest allowed unpacked:packed ratio, only applied past `ratio_floor` bytes written to disk.
    pub max_ratio: u64,
    pub ratio_floor: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_entries: 2_000_000, max_total_bytes: 2 << 40, max_ratio: 250, ratio_floor: 1 << 30 }
    }
}

impl Limits {
    /// For someone who knows the archive.
    pub fn any_ratio(&mut self) {
        self.max_ratio = u64::MAX;
    }
    /// `bytes` is what the file list takes so far. Names can repeat their folders' names endlessly.
    pub(crate) fn check_list(&self, bytes: u64) -> Result<()> {
        if bytes > MAX_LIST { Err(Error::Limit(tr("the file list is too big").into())) } else { Ok(()) }
    }
    pub(crate) fn check_entries(&self, count: u64) -> Result<()> {
        if count > self.max_entries {
            return Err(Error::Limit(words::count("more than {n} entries", self.max_entries, &[])));
        }
        Ok(())
    }
    pub(crate) fn check_bytes(&self, produced: u64) -> Result<()> {
        if produced > self.max_total_bytes {
            return Err(Error::Limit(words::count("unpacks to more than {n} bytes", self.max_total_bytes, &[])));
        }
        Ok(())
    }
    /// Only for what ends up on a disk. Looking at an archive or checking it fills nothing.
    pub(crate) fn check_ratio(&self, produced: u64, archive_size: u64) -> Result<()> {
        if produced > self.ratio_floor && produced / self.max_ratio > archive_size {
            return Err(Error::Bomb(self.max_ratio));
        }
        self.check_bytes(produced)
    }
}
