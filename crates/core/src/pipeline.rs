// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Bounded worker pool: one producer, N workers, one consumer on the calling thread.

use crate::{Error, Result};
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError, mpsc};

pub(crate) fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get())
}

/// At most `depth` jobs exist between `produce` and `consume`, which bounds memory.
/// With `ordered`, results arrive in production order. The first error stops everything.
pub(crate) fn run<J: Send, R: Send, S>(
    depth: usize,
    ordered: bool,
    produce: impl FnOnce(&mut (dyn FnMut(J) -> Result<()> + Send)) -> Result<()> + Send,
    state: impl Fn() -> S + Sync,
    work: impl Fn(&mut S, J) -> Result<R> + Sync,
    consume: impl FnOnce(&mut dyn FnMut() -> Result<Option<R>>) -> Result<()>,
) -> Result<()> {
    let (token_tx, token_rx) = mpsc::sync_channel::<()>(depth);
    for _ in 0..depth {
        let _ = token_tx.send(());
    }
    let (job_tx, job_rx) = mpsc::channel::<(u64, J)>();
    let job_rx = Mutex::new(job_rx);
    let (result_tx, result_rx) = mpsc::channel::<(u64, Result<R>)>();

    let hung_up = AtomicBool::new(false);
    let gone = || {
        hung_up.store(true, Relaxed);
        Error::Cancelled
    };
    std::thread::scope(|scope| {
        let producer = scope.spawn(move || {
            let mut seq = 0;
            catch_unwind(AssertUnwindSafe(|| {
                produce(&mut move |job| {
                    token_rx.recv().map_err(|_| gone())?;
                    job_tx.send((seq, job)).map_err(|_| gone())?;
                    seq += 1;
                    Ok(())
                })
            }))
            .unwrap_or_else(|_| Err(decoder_crashed()))
        });
        for _ in 0..threads().min(depth) {
            let (result_tx, job_rx, state, work) = (result_tx.clone(), &job_rx, &state, &work);
            scope.spawn(move || {
                let mut s = state();
                loop {
                    let job = job_rx.lock().unwrap_or_else(PoisonError::into_inner).recv();
                    let Ok((seq, job)) = job else { break };
                    let result =
                        catch_unwind(AssertUnwindSafe(|| work(&mut s, job))).unwrap_or_else(|_| Err(decoder_crashed()));
                    if result_tx.send((seq, result)).is_err() {
                        break;
                    }
                }
            });
        }
        drop(result_tx);

        let mut waiting = BTreeMap::new();
        let mut next = 0u64;
        let mut pull = || -> Result<Option<R>> {
            loop {
                if let Some(r) = waiting.remove(&next) {
                    next += 1;
                    let _ = token_tx.try_send(());
                    return Ok(Some(r));
                }
                match result_rx.recv() {
                    Err(_) => return Ok(None),
                    Ok((seq, r)) => {
                        waiting.insert(if ordered { seq } else { next + waiting.len() as u64 }, r?);
                    }
                }
            }
        };
        let consumed = consume(&mut pull);
        // Hanging up here unblocks the producer and the workers if we stopped early.
        drop(token_tx);
        drop(result_rx);
        let produced = producer.join().unwrap_or_else(|_| Err(decoder_crashed()));
        match produced {
            // The consumer had all it needed and stopped early.
            Err(Error::Cancelled) if hung_up.load(Relaxed) => consumed,
            produced => consumed.and(produced),
        }
    })
}

/// A consumer for jobs whose workers already did everything.
pub(crate) fn drain(next: &mut dyn FnMut() -> Result<Option<()>>) -> Result<()> {
    while next()?.is_some() {}
    Ok(())
}

fn decoder_crashed() -> Error {
    Error::Corrupt("the decoder failed on malformed data".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopping_early_is_not_an_error() {
        let endless = |send: &mut (dyn FnMut(u32) -> Result<()> + Send)| (0..).try_for_each(send);
        run(2, true, endless, || (), |(), n| Ok(n), |next| next().map(drop)).unwrap();
    }
}
