use crate::{Error, Result};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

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
}

impl Control {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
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
    pub(crate) fn set_current(&self, name: &str) {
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

/// Zip-bomb protection. Enforced on bytes actually produced, never on sizes the archive claims.
#[derive(Debug, Clone)]
pub struct Limits {
    pub max_entries: u64,
    pub max_total_bytes: u64,
    /// Largest allowed unpacked:packed ratio, only applied past `ratio_floor` bytes of output.
    pub max_ratio: u64,
    pub ratio_floor: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_entries: 2_000_000, max_total_bytes: 2 << 40, max_ratio: 250, ratio_floor: 1 << 30 }
    }
}

impl Limits {
    pub(crate) fn check_entries(&self, count: u64) -> Result<()> {
        if count > self.max_entries {
            return Err(Error::Limit(format!("more than {} entries", self.max_entries)));
        }
        Ok(())
    }
    pub(crate) fn check_bytes(&self, produced: u64, archive_size: u64) -> Result<()> {
        if produced > self.max_total_bytes {
            return Err(Error::Limit(format!("unpacks to more than {} bytes", self.max_total_bytes)));
        }
        if produced > self.ratio_floor && produced / self.max_ratio > archive_size {
            return Err(Error::Limit(format!("unpacks to over {}x its size (possible zip bomb)", self.max_ratio)));
        }
        Ok(())
    }
}
