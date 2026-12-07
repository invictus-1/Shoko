// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What is behind everything: one picture for each theme, drawn rather than loaded. They stay faint and
//! keep to the edges, because files and buttons go on top.

use crate::{Theme, alpha, clamp01, ease_out, mix, theme};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2};
use std::f32::consts::TAU;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Motif {
    /// The tiled wall of a storehouse, with a lantern somewhere near.
    Tiles,
    /// Hills of torn paper under a pale sun.
    Paper,
    /// A circle in one stroke of the brush, and mountains in mist.
    Ink,
    /// White thread on indigo cloth.
    Stitch,
    /// The edge of a bamboo grove.
    Bamboo,
    /// A cherry branch, dropping petals.
    Blossom,
}

/// How long a picture moves after it appears.
pub const SETTLED: f32 = 2.4;

struct Scene<'a> {
    p: Painter,
    r: Rect,
    t: &'a Theme,
    /// How strongly it shows.
    k: f32,
    /// Seconds since it appeared.
    age: f32,
    /// The size of details.
    z: f32,
}

/// The current theme's picture, filling `r`.
pub fn scene(p: &Painter, r: Rect, strength: f32, age: f32) {
    scene_as(p, r, theme(), strength, age, 1.0);
}

pub fn scene_as(p: &Painter, r: Rect, t: &Theme, strength: f32, age: f32, zoom: f32) {
    let s = Scene { p: p.with_clip_rect(r.intersect(p.clip_rect())), r, t, k: strength, age, z: zoom };
    if strength <= 0.0 || !s.p.clip_rect().is_positive() {
        return;
    }
    match t.motif {
        Motif::Tiles => s.tiles(),
        Motif::Paper => s.paper(),
        Motif::Ink => s.ink(),
        Motif::Stitch => s.stitch(),
        Motif::Bamboo => s.bamboo(),
        Motif::Blossom => s.blossom(),
    }
}

/// The part of the window's picture that shows in `free`, an empty stretch below some rows. It comes up
/// slowly from the background, so it has no edge.
pub fn scene_below(p: &Painter, window: Rect, free: Rect) {
    if free.height() < 90.0 {
        return;
    }
    let p = p.with_clip_rect(free.intersect(p.clip_rect()));
    scene(&p, window, 0.75, SETTLED);
    let veil = Rect::from_min_size(free.min, vec2(free.width(), free.height().min(170.0)));
    shade(&p, veil, theme().bg, alpha(theme().bg, 0.0));
}

/// A rectangle that goes from one colour at the top to another at the bottom.
pub fn shade(p: &Painter, r: Rect, top: Color32, bottom: Color32) {
    let mut m = Mesh::default();
    for (at, color) in
        [(r.left_top(), top), (r.right_top(), top), (r.left_bottom(), bottom), (r.right_bottom(), bottom)]
    {
        m.colored_vertex(at, color);
    }
    m.add_triangle(0, 1, 2);
    m.add_triangle(1, 2, 3);
    p.add(m);
}

/// Soft light that fades to nothing at `radius`.
fn glow(p: &Painter, c: Pos2, radius: f32, color: Color32) {
    const N: u32 = 48;
    let mut m = Mesh::default();
    m.colored_vertex(c, color);
    for ring in 1..=4 {
        let far = ring as f32 / 4.0;
        for i in 0..N {
            m.colored_vertex(
                c + Vec2::angled(i as f32 * TAU / N as f32) * radius * far,
                alpha(color, (1.0 - far).powi(2)),
            );
        }
    }
    for i in 0..N {
        let next = (i + 1) % N;
        m.add_triangle(0, 1 + i, 1 + next);
        for ring in 0..3 {
            let (a, b) = (1 + ring * N, 1 + (ring + 1) * N);
            m.add_triangle(a + i, a + next, b + i);
            m.add_triangle(a + next, b + i, b + next);
        }
    }
    p.add(m);
}

/// The same "random" number from 0 to 1 for the same `n`, so nothing jumps about.
fn chance(n: u32) -> f32 {
    let mut x = n.wrapping_mul(0x9E37_79B9) ^ 0x5bd1_e995;
    x = (x ^ (x >> 15)).wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 13)).wrapping_mul(0xC2B2_AE35);
    ((x ^ (x >> 16)) >> 8) as f32 / 16_777_216.0
}

impl Scene<'_> {
    /// From the corner, as a share of the width and height.
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.r.min + vec2(self.r.width() * x, self.r.height() * y)
    }

    /// `c` as it looks faintly over the background. Solid, so overlaps don't show.
    fn tint(&self, c: Color32, k: f32) -> Color32 {
        mix(self.t.bg, c, k * self.k)
    }

    /// A row of hills. Returns its ridge.
    fn hills(&self, ridge: impl Fn(f32) -> f32, step: f32, top: Color32, bottom: Color32) -> Vec<Pos2> {
        let count = (self.r.width() / step).ceil().max(1.0) as u32;
        let line: Vec<Pos2> = (0..=count)
            .map(|i| pos2(self.r.left() + i as f32 * step, self.r.bottom() - ridge(i as f32 * step)))
            .collect();
        let mut m = Mesh::default();
        for &at in &line {
            m.colored_vertex(at, top);
            m.colored_vertex(pos2(at.x, self.r.bottom()), bottom);
        }
        for i in 0..count * 2 {
            m.add_triangle(i, i + 1, i + 2);
        }
        self.p.add(m);
        line
    }

    fn tiles(&self) {
        let lantern = self.at(0.5, 0.3);
        glow(&self.p, lantern, 420.0 * self.z, alpha(self.t.accent, 0.20 * self.k));
        let step = 46.0 * self.z;
        let (w, h) = (self.r.width(), self.r.height());
        let count = ((w + h) / step) as i32 + 2;
        let band = self.r.left() + (w + 500.0) * ease_out(self.age / 1.6) - 250.0;
        let p = &self.p;
        for dir in [1.0f32, -1.0] {
            for i in -1..=count {
                let x0 = self.r.left() + i as f32 * step - if dir > 0.0 { h } else { 0.0 };
                // Drawn in pieces so the light can fall on part of a line.
                for k in 0..10 {
                    let point = |k: i32| pos2(x0 + dir * h * k as f32 / 10.0, self.r.top() + h * k as f32 / 10.0);
                    let (from, to) = (point(k), point(k + 1));
                    if from.x.max(to.x) < self.r.left() || from.x.min(to.x) > self.r.right() {
                        continue;
                    }
                    let middle = from + (to - from) / 2.0;
                    let sweep = 1.0 - clamp01((middle.x - band).abs() / 190.0);
                    let lamp = 1.0 - clamp01(middle.distance(lantern) / (460.0 * self.z));
                    let light = self.k * (0.05 + 0.05 * sweep + 0.075 * lamp);
                    // A ridge of plaster: lit from above, with its shadow below.
                    let below = vec2(0.0, 2.2 * self.z);
                    let shadow = alpha(Color32::BLACK, self.k * 0.34);
                    p.line_segment([from + below, to + below], Stroke::new(2.6 * self.z, shadow));
                    p.line_segment([from, to], Stroke::new(2.6 * self.z, alpha(self.t.paper, light)));
                }
            }
        }
    }

    fn paper(&self) {
        let rise = 1.0 - ease_out(self.age / 1.4);
        let sun = self.at(0.83, 0.25 + 0.12 * rise);
        self.p.circle_filled(sun, 78.0 * self.z, self.tint(self.t.accent, 0.20));
        // Fibres in the sheet.
        let area = self.r.width() * self.r.height() / (self.z * self.z);
        for i in 0..(area / 4200.0).min(420.0) as u32 {
            let n = |k: u32| chance(i * 7 + k);
            let a = self.at(n(0), n(1));
            let way = Vec2::angled(n(2) * TAU) * (8.0 + 22.0 * n(3)) * self.z;
            let bend = vec2(-way.y, way.x) * (n(4) - 0.5) * 1.5;
            let curve = (0..=8).map(|s| s as f32 / 8.0).map(|s| a + way * s + bend * s * (1.0 - s)).collect();
            let (color, k) = if n(5) < 0.06 { (self.t.accent, 0.34) } else { (self.t.faint, 0.16) };
            self.p.line(curve, Stroke::new(0.9 * self.z, alpha(color, k * self.k)));
        }
        let h = self.r.height();
        let colors = [
            mix(self.t.accent, self.t.line, 0.72),
            mix(self.t.accent, self.t.line, 0.5),
            mix(self.t.accent, self.t.paper, 0.35),
        ];
        for (i, color) in colors.into_iter().enumerate() {
            let f = i as f32;
            let wave = |x: f32| {
                let x = x / self.z;
                let hill = (x / 190.0 + f * 2.1).sin() * 0.034 + (x / 83.0 + f * 1.3).sin() * 0.011;
                h * (0.235 - 0.072 * f + hill) - rise * h * (0.06 + 0.05 * f)
            };
            // Torn, so the edge wanders and shows the white inside of the sheet.
            let rag = |x: f32, seed: u32| (chance((x / self.z * 3.0) as u32 + seed) - 0.5) * 4.0 * self.z;
            let seed = i as u32 * 9973;
            let k = self.tint(color, 0.36 + 0.06 * f);
            let edge = self.hills(|x| wave(x) + rag(x, seed), 5.0 * self.z, k, k);
            self.p.line(edge, Stroke::new(3.4 * self.z, mix(k, self.t.surface, 0.9)));
        }
    }

    fn ink(&self) {
        let (w, h) = (self.r.width(), self.r.height());
        for i in 0..3 {
            let f = i as f32;
            let ridge = |x: f32| {
                let x = x / self.z;
                let peak = (x / 133.0 + f * 1.9).sin().abs().powf(1.6) * 0.15;
                let rough = (x / 31.0 + f).sin() * 0.011 + (x / 11.0 + f * 5.0).sin() * 0.004;
                h * (0.20 - 0.055 * f + (peak + rough) * (1.0 - 0.22 * f))
            };
            let top = self.tint(Color32::WHITE, 0.085 + 0.045 * f);
            // Each ridge sinks into the mist in front of it.
            self.hills(ridge, 5.0 * self.z, top, self.t.bg);
        }
        // One circle, one stroke: each bristle starts, ends and dries a little differently.
        let (c, radius) = (self.at(0.5, 0.46), w.min(h) * 0.425);
        let drawn = ease_out(self.age / 1.5);
        for i in 0..34 {
            let n = |k: u32| chance(i * 13 + k);
            let across = i as f32 / 33.0 - 0.5;
            let from = 1.95 + 0.10 * n(0);
            let sweep = (TAU * 0.93 - 1.5 * n(1).powi(2)) * drawn;
            let points = (0..=90).map(|s| {
                let k = s as f32 / 90.0;
                // Heavy where the brush lands, thin where it lifts.
                let width = radius * 0.115 * (1.0 - 0.62 * k) * (0.75 + 0.25 * (k * 9.0).sin());
                let wobble = 1.0 + 0.018 * (k * TAU * 1.5).sin();
                c + Vec2::angled(from + sweep * k) * (radius * wobble + across * width)
            });
            let dark = 0.035 + 0.085 * n(2);
            let line = Stroke::new((0.8 + 1.5 * n(3)) * self.z.max(0.5), alpha(Color32::WHITE, dark * self.k));
            self.p.line(points.collect(), line);
        }
        for i in 0..26 {
            let n = |k: u32| chance(900 + i * 5 + k);
            let at = c + Vec2::angled(1.95 + (n(0) - 0.5) * 0.7) * radius * (1.0 + (n(1) - 0.4) * 0.28);
            self.p.circle_filled(at, (0.6 + 2.2 * n(2).powi(3)) * self.z, alpha(Color32::WHITE, 0.16 * self.k * drawn));
        }
    }

    fn stitch(&self) {
        // The cloth took the dye twice at the top.
        shade(&self.p, self.r, self.tint(Color32::BLACK, 0.30), self.tint(self.t.accent, 0.20));
        let shown = ease_out(self.age / 1.6);
        let reach = (self.r.width() * 0.5).hypot(self.r.height() * 0.5);
        // Grows with the window, so a big one doesn't need thousands more stitches.
        let z = self.z * (reach / (620.0 * self.z)).max(1.0);
        let side = 92.0 * z;
        let tall = side * 0.866;
        let seen = self.p.clip_rect().expand(side / 2.0);
        let sew = |a: Pos2, b: Pos2| {
            let middle = a + (b - a) / 2.0;
            // Densest in the corners, and gone where the words are.
            let far = middle.distance(self.r.center()) / reach;
            let k = clamp01((far - 0.46) / 0.5) * clamp01(shown * 2.0 - far);
            if k <= 0.02 || !seen.contains(middle) {
                return;
            }
            let (way, length) = ((b - a).normalized(), (b - a).length());
            let stitches = (length / (11.0 * z)).round().max(1.0);
            let each = length / stitches;
            let thread = Stroke::new(1.5 * z.clamp(0.55, 1.4), alpha(self.t.paper, 0.34 * k * self.k));
            for i in 0..stitches as u32 {
                let from = a + way * each * (i as f32 + 0.19);
                self.p.line_segment([from, from + way * each * 0.62], thread);
            }
        };
        // Hemp leaves: a net of triangles, each with three lines from its middle.
        for row in 0..=(self.r.height() / tall) as i32 + 1 {
            for col in -1..=(self.r.width() / side) as i32 + 1 {
                let shift = if row % 2 == 0 { 0.0 } else { side / 2.0 };
                let a = self.r.min + vec2(col as f32 * side + shift, row as f32 * tall);
                let b = a + vec2(side, 0.0);
                let (down, left) = (a + vec2(side / 2.0, tall), a + vec2(-side / 2.0, tall));
                sew(a, b);
                sew(a, down);
                sew(a, left);
                for corners in [[a, b, down], [a, down, left]] {
                    let middle = pos2(
                        corners.iter().map(|c| c.x).sum::<f32>() / 3.0,
                        corners.iter().map(|c| c.y).sum::<f32>() / 3.0,
                    );
                    corners.into_iter().for_each(|c| sew(c, middle));
                }
            }
        }
    }

    fn bamboo(&self) {
        let light = self.t.accent_ink;
        glow(&self.p, self.at(0.5, 0.0), 620.0 * self.z, alpha(light, 0.10 * self.k));
        // From the edge, width, how near, and its own number. Far ones first.
        let stalks = [(112.0, 15.0, 0.11, 1), (58.0, 22.0, 0.17, 2), (14.0, 32.0, 0.26, 3)];
        for right in [false, true] {
            for (from_edge, wide, near, seed) in stalks {
                let seed = seed + if right { 40 } else { 0 };
                let lean = (chance(seed) - 0.5) * 30.0 * self.z;
                let edge = (from_edge + 16.0 * chance(seed + 7)) * self.z;
                let foot = if right { self.r.right() - edge } else { self.r.left() + edge };
                self.stalk(foot, lean, wide * self.z, near, seed);
            }
        }
    }

    fn stalk(&self, foot: f32, lean: f32, wide: f32, near: f32, seed: u32) {
        let (h, green) = (self.r.height(), mix(self.t.accent, self.t.accent_ink, 0.45));
        let x = |y: f32| foot + lean * (self.r.bottom() - y) / h;
        let gap = (96.0 + 44.0 * chance(seed + 3)) * self.z;
        let mut y = self.r.bottom() + gap * chance(seed + 4);
        let mut joint = 0;
        while y > self.r.top() {
            let (top, bottom) = (y - gap + 2.5 * self.z, y);
            // Round: dark at the sides, with the light left of the middle.
            let mut m = Mesh::default();
            for (i, (across, k)) in [(-0.5, 0.45), (-0.16, 1.25), (0.12, 0.95), (0.5, 0.35)].into_iter().enumerate() {
                let color = self.tint(green, near * k);
                m.colored_vertex(pos2(x(top) + across * wide, top), color);
                m.colored_vertex(pos2(x(bottom) + across * wide, bottom), color);
                if i > 0 {
                    let n = i as u32 * 2;
                    m.add_triangle(n - 2, n - 1, n);
                    m.add_triangle(n - 1, n, n + 1);
                }
            }
            self.p.add(m);
            let ring = Stroke::new(2.4 * self.z, self.tint(self.t.paper, near * 1.25));
            let half = wide * 0.55;
            self.p.line_segment([pos2(x(bottom) - half, bottom), pos2(x(bottom) + half, bottom)], ring);
            if joint % 2 == 1 {
                let out = if foot > self.r.center().x { -1.0 } else { 1.0 };
                self.leaves(pos2(x(top) + out * half, top), out, near, seed * 31 + joint);
            }
            y -= gap;
            joint += 1;
        }
    }

    fn leaves(&self, at: Pos2, out: f32, near: f32, seed: u32) {
        let open = ease_out(self.age / 1.3);
        for i in 0..4 {
            let n = |k: u32| chance(seed * 17 + i * 5 + k);
            let long = (34.0 + 34.0 * n(0)) * self.z * (0.7 + 1.4 * near) * (0.6 + 0.4 * open);
            let droop = 0.15 + 0.34 * i as f32 + 0.2 * n(1) + 0.3 * (1.0 - open);
            let way = vec2(out * droop.cos(), droop.sin());
            let side = vec2(-way.y, way.x) * long * 0.085;
            let shape = vec![at, at + way * long * 0.3 + side, at + way * long, at + way * long * 0.3 - side];
            let color = self.tint(mix(self.t.accent, self.t.accent_ink, 0.3 + 0.5 * n(2)), near * 1.5);
            self.p.add(Shape::convex_polygon(shape, color, Stroke::NONE));
        }
    }

    fn blossom(&self) {
        // Smaller in a small window, where it would reach the middle.
        let z = self.z * clamp01(self.r.width() / (900.0 * self.z));
        let corner = self.r.right_bottom() - vec2(0.0, 40.0 * z);
        let bark = self.tint(mix(self.t.ink, self.t.accent, 0.3), 0.42);
        // Each twig: where it runs, from the corner, and how thick it starts.
        let twigs: [(&[(f32, f32)], f32); 4] = [
            (&[(10.0, 60.0), (-70.0, 78.0), (-128.0, 62.0), (-196.0, 92.0), (-262.0, 84.0), (-318.0, 112.0)], 9.0),
            (&[(-128.0, 62.0), (-172.0, 36.0), (-226.0, 30.0)], 5.0),
            (&[(-70.0, 78.0), (-92.0, 128.0), (-84.0, 178.0), (-112.0, 222.0)], 5.5),
            (&[(-196.0, 92.0), (-222.0, 132.0), (-214.0, 162.0)], 3.5),
        ];
        let place = |(x, y): (f32, f32)| corner + vec2(x, -y) * z;
        for (points, thick) in twigs {
            let last = points.len() as f32;
            for (i, pair) in points.windows(2).enumerate() {
                let line = Stroke::new(thick * (1.0 - 0.8 * i as f32 / last) * z, bark);
                self.p.line_segment([place(pair[0]), place(pair[1])], line);
                self.p.circle_filled(place(pair[1]), line.width / 2.0, bark);
            }
        }
        let flowers = [
            (-318.0, 112.0, 12.0),
            (-262.0, 84.0, 17.0),
            (-286.0, 100.0, 11.0),
            (-226.0, 30.0, 16.0),
            (-206.0, 42.0, 11.0),
            (-172.0, 36.0, 13.0),
            (-196.0, 92.0, 18.0),
            (-214.0, 162.0, 14.0),
            (-224.0, 138.0, 10.0),
            (-112.0, 222.0, 15.0),
            (-92.0, 200.0, 11.0),
            (-84.0, 178.0, 17.0),
            (-92.0, 128.0, 14.0),
            (-128.0, 62.0, 16.0),
            (-70.0, 78.0, 19.0),
            (-36.0, 62.0, 14.0),
            (-22.0, 88.0, 12.0),
        ];
        for (i, (x, y, size)) in flowers.into_iter().enumerate() {
            let open = ease_out((self.age - i as f32 * 0.04) / 0.8);
            self.flower(place((x, y)), size * z * open, i as u32);
        }
        // Petals come down, then lie where they landed.
        for i in 0..22 {
            let n = |k: u32| chance(300 + i * 7 + k);
            let fallen = ease_out((self.age - 0.5 * n(4)) / (SETTLED - 0.5));
            let land = self.at(n(0), 0.45 + 0.53 * n(1).sqrt());
            let drift = (1.0 - fallen) * self.r.height() * 0.4;
            let sway = ((1.0 - fallen) * 7.0 + n(2) * TAU).sin() * 24.0 * (1.0 - fallen);
            let at = land + vec2(drift * 0.55 + sway, -drift);
            // None on top of the words in the middle.
            if (land.x - self.r.center().x).abs() > 250.0 * self.z || land.y > self.r.bottom() - 40.0 * self.z {
                let color = self.tint(self.t.accent, 0.20 + 0.16 * n(3));
                self.petal(at, Vec2::angled(n(2) * TAU + drift / 40.0), (7.0 + 5.0 * n(3)) * self.z, color);
            }
        }
    }

    fn flower(&self, c: Pos2, size: f32, seed: u32) {
        if size < 0.4 {
            return;
        }
        let turn = chance(seed + 70) * TAU;
        for i in 0..5 {
            let color = self.tint(mix(self.t.accent, Color32::WHITE, 0.30 + 0.06 * i as f32), 0.62);
            self.petal(c, Vec2::angled(turn + i as f32 * TAU / 5.0), size, color);
        }
        let heart = self.tint(self.t.accent, 0.8);
        for i in 0..5 {
            let tip = c + Vec2::angled(turn + (i as f32 + 0.5) * TAU / 5.0) * size * 0.36;
            self.p.line_segment([c, tip], Stroke::new(0.8 * self.z, heart));
            self.p.circle_filled(tip, 0.07 * size, heart);
        }
    }

    /// Two halves that leave a notch at the tip.
    fn petal(&self, base: Pos2, way: Vec2, size: f32, color: Color32) {
        let side = vec2(-way.y, way.x);
        for s in [-1.0, 1.0] {
            let at = |along: f32, across: f32| base + (way * along + side * across * s) * size;
            let half =
                vec![at(0.0, -0.02), at(0.3, 0.27), at(0.62, 0.4), at(0.87, 0.34), at(1.0, 0.17), at(0.86, -0.02)];
            self.p.add(Shape::convex_polygon(half, color, Stroke::NONE));
        }
    }
}
