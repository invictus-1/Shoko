// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Damaged archives can crash a decoder. That is expected, so it only counts as damage.

use std::cell::Cell;
use std::panic::{AssertUnwindSafe, catch_unwind};

thread_local! {
    static GUARDED: Cell<bool> = const { Cell::new(false) };
}

/// `None` if it crashed.
pub fn guard<T>(work: impl FnOnce() -> T) -> Option<T> {
    let before = GUARDED.replace(true);
    let result = catch_unwind(AssertUnwindSafe(work));
    GUARDED.set(before);
    result.ok()
}

/// Whether a crash of this thread would end in `guard`, so it is no news to anyone.
pub fn guarded() -> bool {
    GUARDED.get()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_whether_a_crash_is_expected() {
        assert!(!guarded());
        assert_eq!(guard(|| (guard(|| -> () { panic!("inside") }), guarded())), Some((None, true)));
        assert!(!guarded() && guard(|| -> () { panic!("outside") }).is_none());
    }
}
