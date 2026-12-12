// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Selecting with a rectangle that is pulled over the list, like in File Explorer. Nothing here draws.
//! Positions are in the list itself: `y` is 0 at the top of the first row, also when that is scrolled away.

use egui::{Pos2, Rect};
use std::collections::HashSet;
use std::ops::Range;

/// What happens to the rows under the rectangle. Decided when the drag starts, so letting go of Ctrl a
/// moment before the mouse loses nothing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// Nothing else stays selected.
    New,
    /// Shift: on top of what is selected already.
    Add,
    /// Ctrl: what is selected already is let go, the rest is added.
    Toggle,
}

impl Mode {
    pub fn of(ctrl: bool, shift: bool) -> Mode {
        match (ctrl, shift) {
            (_, true) => Mode::Add,
            (true, _) => Mode::Toggle,
            _ => Mode::New,
        }
    }
}

pub struct Band {
    /// The widget the drag started on. As long as egui says it is being dragged, the button is down.
    pub id: egui::Id,
    /// The mouse in the window. It can be outside the list.
    pub mouse: Pos2,
    /// Since when the mouse button is up: from then on the rectangle only fades.
    pub over: Option<f64>,
    mode: Mode,
    from: Pos2,
    to: Pos2,
    before: HashSet<usize>,
    touched: Range<usize>,
}

impl Band {
    /// Starts at `from`. `selected` is what was selected until now.
    pub fn new(id: egui::Id, mouse: Pos2, mode: Mode, from: Pos2, selected: &mut HashSet<usize>) -> Band {
        let before = selected.clone();
        if mode == Mode::New {
            selected.clear();
        }
        Band { id, mouse, over: None, mode, from, to: from, before, touched: 0..0 }
    }

    pub fn rect(&self) -> Rect {
        Rect::from_two_pos(self.from, self.to)
    }

    /// Puts the free corner at `to` and brings `selected` in line. Only rows that came under the rectangle
    /// or went out from under it are looked at, so the length of the list doesn't matter.
    pub fn stretch(&mut self, to: Pos2, height: f32, rows: &[usize], selected: &mut HashSet<usize>) {
        self.to = to;
        let now = touched(self.from.y, to.y, height, rows.len());
        let was = std::mem::replace(&mut self.touched, now.clone());
        let mut set = |id: usize, on: bool| if on { selected.insert(id) } else { selected.remove(&id) };
        let left = (was.start..was.end.min(now.start)).chain(was.start.max(now.end)..was.end);
        for row in left {
            set(rows[row], self.kept(rows[row]));
        }
        for row in now.filter(|row| !was.contains(row)) {
            set(rows[row], self.mode != Mode::Toggle || !self.before.contains(&rows[row]));
        }
    }

    /// Whether this is selected while it isn't under the rectangle.
    fn kept(&self, id: usize) -> bool {
        self.mode != Mode::New && self.before.contains(&id)
    }

    /// The rows where the rectangle starts and ends, for Shift and the arrow keys afterwards.
    pub fn ends(&self) -> Option<(usize, usize)> {
        let (first, last) = (self.touched.start, self.touched.end.checked_sub(1)?);
        match () {
            _ if self.touched.is_empty() => None,
            _ if self.from.y <= self.to.y => Some((first, last)),
            _ => Some((last, first)),
        }
    }

    /// Esc: what was selected before the drag. The rectangle only fades from now on.
    pub fn cancel(&mut self, now: f64) -> HashSet<usize> {
        self.over = Some(now);
        std::mem::take(&mut self.before)
    }
}

/// The rows between two heights. One that is only partly in there counts, one that starts where it ends doesn't.
fn touched(a: f32, b: f32, height: f32, rows: usize) -> Range<usize> {
    let (top, bottom) = (a.min(b), a.max(b));
    if top < 0.0 && bottom <= 0.0 {
        return 0..0;
    }
    // `as` stops at 0 for the part above the first row.
    let first = (top / height) as usize;
    let end = ((bottom / height).ceil() as usize).max(first + 1).min(rows);
    first.min(end)..end
}

/// How fast the list moves, in points a second, with the mouse this far past its edge: slow enough to aim
/// close by, quick for long lists further out.
pub fn speed(past: f32) -> f32 {
    let far = past.abs();
    if far == 0.0 {
        return 0.0;
    }
    (40.0 + far * 8.0 + far * far * 0.12).min(14_000.0).copysign(past)
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::pos2;

    const ROW: f32 = 10.0;

    /// Rows hold other numbers than their place, like in a sorted list.
    fn rows(n: usize) -> Vec<usize> {
        (0..n).map(|i| 1000 - i).collect()
    }

    fn ids(places: &[usize]) -> HashSet<usize> {
        places.iter().map(|i| 1000 - i).collect()
    }

    fn start(mode: Mode, y: f32, selected: &mut HashSet<usize>) -> Band {
        Band::new(egui::Id::NULL, Pos2::ZERO, mode, pos2(5.0, y), selected)
    }

    #[test]
    fn only_touched_rows() {
        assert_eq!(touched(0.0, 0.0, ROW, 5), 0..1);
        assert_eq!(touched(12.0, 29.9, ROW, 5), 1..3);
        assert_eq!(touched(29.9, 12.0, ROW, 5), 1..3, "upwards is the same");
        assert_eq!(touched(12.0, 30.0, ROW, 5), 1..3, "just up to the next row");
        assert_eq!(touched(30.0, 30.0, ROW, 5), 3..4);
        assert_eq!(touched(-50.0, -1.0, ROW, 5), 0..0, "above the list");
        assert_eq!(touched(-50.0, 0.0, ROW, 5), 0..0);
        assert_eq!(touched(-50.0, 1.0, ROW, 5), 0..1);
        assert!(touched(51.0, 90.0, ROW, 5).is_empty(), "below the last row");
        assert_eq!(touched(45.0, 900.0, ROW, 5), 4..5);
        assert!(touched(0.0, 90.0, ROW, 0).is_empty(), "nothing in the list");
    }

    #[test]
    fn a_plain_drag_starts_over_and_follows_the_mouse() {
        let (rows, mut selected) = (rows(10), ids(&[9]));
        let mut band = start(Mode::New, 25.0, &mut selected);
        assert!(selected.is_empty());
        for (y, want) in [(25.0, &[2][..]), (58.0, &[2, 3, 4, 5]), (38.0, &[2, 3]), (5.0, &[0, 1, 2]), (27.0, &[2])] {
            band.stretch(pos2(90.0, y), ROW, &rows, &mut selected);
            assert_eq!(selected, ids(want), "at {y}");
        }
        assert_eq!(band.rect(), Rect::from_min_max(pos2(5.0, 25.0), pos2(90.0, 27.0)));
        assert_eq!((band.cancel(3.0), band.over), (ids(&[9]), Some(3.0)));
    }

    #[test]
    fn from_below_the_last_row() {
        let (rows, mut selected) = (rows(3), HashSet::new());
        let mut band = start(Mode::New, 80.0, &mut selected);
        band.stretch(pos2(0.0, 50.0), ROW, &rows, &mut selected);
        assert!(selected.is_empty() && band.ends().is_none());
        band.stretch(pos2(0.0, 15.0), ROW, &rows, &mut selected);
        assert_eq!((selected.clone(), band.ends()), (ids(&[1, 2]), Some((2, 1))));
        band.stretch(pos2(0.0, 60.0), ROW, &rows, &mut selected);
        assert!(selected.is_empty());
    }

    #[test]
    fn shift_adds() {
        let (rows, mut selected) = (rows(10), ids(&[1, 8]));
        let mut band = start(Mode::of(false, true), 5.0, &mut selected);
        band.stretch(pos2(0.0, 25.0), ROW, &rows, &mut selected);
        assert_eq!(selected, ids(&[0, 1, 2, 8]));
        band.stretch(pos2(0.0, 5.0), ROW, &rows, &mut selected);
        assert_eq!(selected, ids(&[0, 1, 8]), "row 1 was selected before");
    }

    #[test]
    fn ctrl_turns_around_what_it_touches() {
        let (rows, mut selected) = (rows(10), ids(&[1, 8]));
        let mut band = start(Mode::of(true, false), 5.0, &mut selected);
        band.stretch(pos2(0.0, 25.0), ROW, &rows, &mut selected);
        assert_eq!(selected, ids(&[0, 2, 8]));
        band.stretch(pos2(0.0, 5.0), ROW, &rows, &mut selected);
        assert_eq!(selected, ids(&[0, 1, 8]), "row 1 comes back");
    }

    /// However it moves, the result only depends on where it is now.
    #[test]
    fn the_way_there_does_not_matter() {
        let rows = rows(40);
        for mode in [Mode::New, Mode::Add, Mode::Toggle] {
            let old = ids(&[0, 3, 4, 11, 12, 13, 30, 39]);
            let (mut selected, mut seed) = (old.clone(), 7u32);
            let mut band = start(mode, 155.0, &mut selected);
            for _ in 0..500 {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                let y = (seed >> 16) as f32 % 480.0 - 40.0;
                band.stretch(pos2(0.0, y), ROW, &rows, &mut selected);
                let mut straight = old.clone();
                start(mode, 155.0, &mut straight).stretch(pos2(0.0, y), ROW, &rows, &mut straight);
                assert_eq!(selected, straight, "{mode:?} at {y}");
            }
        }
    }

    #[test]
    fn scrolls_faster_further_out() {
        assert_eq!(speed(0.0), 0.0);
        assert!(speed(5.0) > 0.0 && speed(5.0) < speed(50.0) && speed(50.0) < speed(400.0));
        assert_eq!(speed(-50.0), -speed(50.0));
        assert_eq!(speed(1e9), speed(1e7));
    }
}
