// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! For tests only: looks at everything a window drew and tells which words didn't fit. Other languages need more room
//! than English, so every page is drawn in each of them, and once with made-up texts that are longer still.

use egui::epaint::ClippedShape;
use egui::{Rect, Shape};

/// Rounding, and the soft edge of letters.
const NEAR: f32 = 1.0;

struct Text {
    words: String,
    rect: Rect,
    clip: Rect,
    /// Ends with "…", because there was no room.
    cut: bool,
    /// How many shapes were drawn before it.
    at: usize,
}

struct Area {
    rect: Rect,
    /// What is below can't be read any more.
    covers: bool,
    at: usize,
}

fn sort(shape: Shape, clip: Rect, at: &mut usize, texts: &mut Vec<Text>, areas: &mut Vec<Area>) {
    *at += 1;
    match shape {
        Shape::Vec(all) => all.into_iter().for_each(|s| sort(s, clip, at, texts, areas)),
        Shape::Text(t) if !t.galley.job.text.trim().is_empty() => texts.push(Text {
            words: t.galley.job.text.clone(),
            rect: t.galley.rect.translate(t.pos.to_vec2()),
            clip,
            cut: t.galley.elided,
            at: *at,
        }),
        Shape::Rect(r) if r.fill.a() > 0 || !r.stroke.is_empty() => {
            areas.push(Area { rect: r.rect, covers: r.fill.a() >= 100, at: *at });
        }
        _ => {}
    }
}

/// What doesn't fit. Texts with one of `names` in them are paths and the like, which may be cut off.
pub fn faults(shapes: Vec<ClippedShape>, names: &[&str]) -> Vec<String> {
    let (mut texts, mut areas, mut at) = (Vec::new(), Vec::new(), 0);
    for s in shapes {
        sort(s.shape, s.clip_rect, &mut at, &mut texts, &mut areas);
    }
    // Below a card, or scrolled away.
    texts.retain(|t| {
        t.clip.intersects(t.rect) && !areas.iter().any(|a| a.at > t.at && a.covers && a.rect.contains_rect(t.rect))
    });
    let mut wrong = Vec::new();
    for t in &texts {
        let mut say = |what: &str| wrong.push(format!("{:?} {what}", t.words));
        let free = names.iter().any(|n| t.words.contains(n));
        if free {
            continue;
        }
        if t.cut {
            say("is cut off");
        }
        if t.rect.left() < t.clip.left() - NEAR || t.rect.right() > t.clip.right() + NEAR {
            say("goes on beyond what is seen");
        }
        // The button, field or card it stands on. Lines and bars are none.
        let around = areas
            .iter()
            .filter(|a| a.at < t.at && a.rect.height() > 14.0 && a.rect.contains(t.rect.center()))
            .max_by_key(|a| a.at);
        if let Some(a) = around
            && !a.rect.expand(NEAR).contains_rect(t.rect)
        {
            say(&format!("is bigger than what it stands on, {:?} on {:?}", t.rect, a.rect));
        }
        // A button that lies half on it. Cards may.
        if areas.iter().any(|a| {
            let both = a.rect.intersect(t.rect);
            a.at > t.at && a.covers && a.rect.height() < 60.0 && both.width() > 2.0 && both.height() > 4.0
        }) {
            say("is half covered");
        }
    }
    for (i, a) in texts.iter().enumerate() {
        for b in &texts[i + 1..] {
            // Lines are higher than their letters.
            let both = a.rect.shrink2(egui::vec2(0.0, 2.0)).intersect(b.rect.shrink2(egui::vec2(0.0, 2.0)));
            let card = areas.iter().any(|c| c.at > a.at && c.at < b.at && c.covers && c.rect.height() >= 60.0);
            if both.width() > NEAR && both.height() > NEAR && !card {
                wrong.push(format!("{:?} and {:?} lie on each other", a.words, b.words));
            }
        }
    }
    wrong
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::*;
    use shoko_words::set;

    fn drawn(content: impl FnMut(&mut Ui)) -> Vec<String> {
        let ctx = egui::Context::default();
        install(&ctx, 0);
        let screen = Some(Rect::from_min_size(Pos2::ZERO, vec2(300.0, 200.0)));
        let mut out = ctx.run_ui(egui::RawInput { screen_rect: screen, ..Default::default() }, content);
        out.textures_delta.clear();
        faults(out.shapes, &["C:"])
    }

    #[test]
    fn what_does_not_fit_is_seen() {
        let write = |ui: &Ui, x: f32, text: &str, width: f32| {
            line(ui.painter(), pos2(x, 50.0), text, font(14.0), theme().ink, width);
        };
        assert!(drawn(|ui| write(ui, 10.0, "Fine", 200.0)).is_empty());
        assert!(drawn(|ui| write(ui, 10.0, "C:\\a long path to somewhere", 60.0)).is_empty());
        let one = |all: Vec<String>, what: &str| assert!(all.len() == 1 && all[0].contains(what), "{all:?}");
        one(drawn(|ui| write(ui, 10.0, "Much too long for this", 60.0)), "is cut off");
        one(drawn(|ui| write(ui, 270.0, "Out of the window", 200.0)), "beyond what is seen");
        let both = |ui: &mut Ui| {
            write(ui, 10.0, "One", 200.0);
            write(ui, 20.0, "Two", 200.0);
        };
        one(drawn(both), "lie on each other");
        let button = |ui: &mut Ui, wide: f32| {
            let rect = Rect::from_min_size(pos2(80.0, 32.0), vec2(wide, 36.0));
            button_at(ui, rect, "A long button", Kind::Plain, true, 1.0);
        };
        assert!(drawn(|ui| button(ui, 150.0)).is_empty());
        one(drawn(|ui| button(ui, 50.0)), "is bigger than what it stands on");
        let covered = |ui: &mut Ui| {
            write(ui, 10.0, "Goes below the button", 200.0);
            button(ui, 150.0);
        };
        assert!(drawn(covered).iter().any(|w| w.contains("half covered")));
    }

    #[test]
    fn long_words_get_their_room() {
        for l in Lang::ALL.into_iter().chain([Lang::Long]) {
            set(l);
            let all = drawn(|ui| {
                let label = tr("Make it the default");
                let rect = Rect::from_min_size(pos2(5.0, 5.0), vec2(room(ui, label, 208.0), 40.0));
                button_at(ui, rect, label, Kind::Plain, true, 1.0);
            });
            assert!(all.is_empty(), "{l:?} {all:?}");
        }
    }
}
