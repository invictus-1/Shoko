// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Many cores on one job, without taking more memory than there is.

use crate::pipeline::{decoder_crashed, threads};
use crate::{Control, Error, Result, guard};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, PoisonError};

pub(crate) struct Team<'a> {
    pub control: &'a Control,
    /// Bytes nobody has taken yet.
    free: Mutex<u64>,
    all: u64,
    back: Condvar,
}

impl<'a> Team<'a> {
    pub fn new(control: &'a Control, memory: u64) -> Team<'a> {
        Team { control, free: Mutex::new(memory), all: memory, back: Condvar::new() }
    }

    fn with<T>(&self, need: u64, work: impl FnOnce() -> T) -> T {
        // One that needs more than there is gets everything, so it always has its turn.
        let need = need.min(self.all);
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        while *free < need {
            free = self.back.wait(free).unwrap_or_else(PoisonError::into_inner);
        }
        *free -= need;
        drop(free);
        let result = work();
        *self.free.lock().unwrap_or_else(PoisonError::into_inner) += need;
        self.back.notify_all();
        result
    }

    /// Does all of them side by side and keeps their order. `need`: how much memory one takes. The first error ends it.
    pub fn each<T: Send, R: Send>(
        &self,
        items: Vec<T>,
        need: impl Fn(&T) -> u64 + Sync,
        work: impl Fn(T) -> Result<R> + Sync,
    ) -> Result<Vec<R>> {
        let count = items.len();
        let items: Vec<Mutex<Option<T>>> = items.into_iter().map(|i| Mutex::new(Some(i))).collect();
        let done: Vec<Mutex<Option<Result<R>>>> = (0..count).map(|_| Mutex::new(None)).collect();
        let (next, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
        let member = || {
            while !stop.load(Relaxed) {
                let i = next.fetch_add(1, Relaxed);
                let Some(slot) = items.get(i) else { break };
                let Some(item) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() else { break };
                let need = need(&item);
                let one = || self.control.check().and_then(|()| work(item));
                let result = self.with(need, || guard(one).unwrap_or_else(|| Err(decoder_crashed())));
                if result.is_err() {
                    stop.store(true, Relaxed);
                }
                *done[i].lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..threads().min(count) {
                scope.spawn(member);
            }
            member();
        });
        let mut all = Vec::with_capacity(count);
        let mut first = None;
        for slot in done {
            match slot.into_inner().unwrap_or_else(PoisonError::into_inner) {
                Some(Ok(r)) => all.push(r),
                Some(Err(e)) => first = first.or(Some(e)),
                None => {}
            }
        }
        match first {
            Some(e) => Err(e),
            None if all.len() == count => Ok(all),
            None => Err(Error::Cancelled),
        }
    }
}
