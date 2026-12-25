// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! How Shoko looks: colours, fonts, the drawer chest, and the controls shared by the app and
//! its installer. The first theme is the storehouse at night: warm charcoal, paper, and one seal-ink red.

#[cfg(any(test, feature = "test"))]
pub mod fits;
mod scene;
pub mod voice;

pub use scene::{Motif, SETTLED, scene, scene_as, scene_below, shade};
pub use voice::{Ink, Loud, Named};

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Key, Painter, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use shoko_words::{Lang, key, lang, tr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Theme {
    pub name: &'static str,
    pub about: &'static str,
    pub dark: bool,
    pub bg: Color32,
    pub surface: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub muted: Color32,
    pub faint: Color32,
    /// Fill only, with `on_accent` on top.
    pub accent: Color32,
    pub on_accent: Color32,
    /// Accent for text, icons and thin lines.
    pub accent_ink: Color32,
    /// Behind selected things, with `ink` on top.
    pub accent_soft: Color32,
    /// The chest, its drawers, and what is behind and on them.
    pub chest: Color32,
    pub paper: Color32,
    pub iron: Color32,
    pub motif: Motif,
}

const fn theme_of(name: &'static str, about: &'static str, dark: bool, motif: Motif, c: [u32; 13]) -> Theme {
    const fn rgb(c: u32) -> Color32 {
        Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
    }
    Theme {
        name,
        about,
        dark,
        bg: rgb(c[0]),
        surface: rgb(c[1]),
        raised: rgb(c[2]),
        hover: rgb(c[3]),
        line: rgb(c[4]),
        ink: rgb(c[5]),
        muted: rgb(c[6]),
        faint: rgb(c[7]),
        accent: rgb(c[8]),
        on_accent: Color32::WHITE,
        chest: rgb(c[8]),
        accent_ink: rgb(c[9]),
        accent_soft: rgb(c[10]),
        paper: rgb(c[11]),
        iron: rgb(c[12]),
        motif,
    }
}

/// The first dark and the first light one are used when following Windows.
#[rustfmt::skip]
pub static THEMES: [Theme; 6] = [
    theme_of("Kura", key("Warm dark"), true, Motif::Tiles, [
        0x131110, 0x1B1816, 0x272320, 0x312C28, 0x38322D, 0xF5EEE5, 0xB5A99C, 0x93877A,
        0xC43D1F, 0xFF8F6B, 0x472319, 0xF3E2CB, 0x3A1B12,
    ]),
    theme_of("Washi", key("Paper light"), false, Motif::Paper, [
        0xF6F0E6, 0xFFFBF4, 0xEDE4D6, 0xE2D7C6, 0xD0C2AE, 0x2A211B, 0x5F5145, 0x716355,
        0xB93618, 0xA32F13, 0xF3CFC0, 0xF8E9D5, 0x3A1B12,
    ]),
    // White buttons, because grey ones look switched off.
    Theme { on_accent: Color32::from_gray(16), chest: Color32::from_gray(94), ..theme_of("Sumi", key("Pure black"), true, Motif::Ink, [
        0x000000, 0x101010, 0x1C1C1C, 0x292929, 0x363636, 0xF2F2F2, 0xABABAB, 0x8C8C8C,
        0xE6E6E6, 0xD8D8D8, 0x333333, 0xEDEDED, 0x1C1C1C,
    ]) },
    theme_of("Ai", key("Indigo dark"), true, Motif::Stitch, [
        0x0E1220, 0x151A2B, 0x1F263B, 0x2A324B, 0x343E5A, 0xECF0FA, 0xA5B0CB, 0x8390AF,
        0x3D5BD0, 0x8FAAFF, 0x22305F, 0xE3E8F6, 0x131C44,
    ]),
    theme_of("Matcha", key("Green dark"), true, Motif::Bamboo, [
        0x101410, 0x171D17, 0x212921, 0x2C362C, 0x374337, 0xEDF3E8, 0xA9B6A3, 0x88967F,
        0x47752F, 0xA3D483, 0x26401C, 0xEEEFD6, 0x1B2E12,
    ]),
    theme_of("Sakura", key("Pink light"), false, Motif::Blossom, [
        0xFBF1F3, 0xFFFAFB, 0xF5E3E7, 0xECD3D9, 0xDCBDC5, 0x33202A, 0x684F5B, 0x79606C,
        0xB83A66, 0xA52E58, 0xF6CBD8, 0xFFE9EE, 0x4A1428,
    ]),
];

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// The colours in use.
pub fn theme() -> &'static Theme {
    THEMES.get(CURRENT.load(Relaxed)).unwrap_or(&THEMES[0])
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
pub fn ease_out(x: f32) -> f32 {
    1.0 - (1.0 - clamp01(x)).powi(3)
}
/// Overshoots slightly before settling.
pub fn ease_back(x: f32) -> f32 {
    let x = clamp01(x) - 1.0;
    1.0 + 2.4 * x.powi(3) + 1.4 * x.powi(2)
}
pub fn alpha(c: Color32, a: f32) -> Color32 {
    c.gamma_multiply(clamp01(a))
}
pub fn mix(a: Color32, b: Color32, k: f32) -> Color32 {
    a.lerp_to_gamma(b, clamp01(k))
}

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

/// Sets up fonts and the theme.
pub fn install(ctx: &egui::Context, theme: usize) {
    ctx.add_plugin(voice::Voice::default());
    fonts(ctx);
    apply(ctx, theme);
}

/// Uses the fonts that come with Windows, so nothing is bundled or downloaded. Again when the language changes: the
/// same Chinese character is drawn differently in Chinese, Japanese and Korean, so the font of Shoko's own comes first.
pub fn fonts(ctx: &egui::Context) {
    let windows = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from);
    let mut fonts = FontDefinitions::empty();
    let mut load = |name: &str, files: &[(&str, u32)]| {
        let read = |f: &(&str, u32)| Some((std::fs::read(windows.join("Fonts").join(f.0)).ok()?, f.1));
        if let Some((bytes, index)) = files.iter().find_map(read) {
            let data = FontData { index, ..FontData::from_owned(bytes) };
            fonts.font_data.insert(name.into(), Arc::new(data));
            return Some(name.to_owned());
        }
        None
    };
    let sans = load("sans", &[("segoeui.ttf", 0), ("arial.ttf", 0)]);
    let semi = load("semi", &[("seguisb.ttf", 0), ("segoeuib.ttf", 0), ("arialbd.ttf", 0)]);
    // Shoko's own language, and its bold cut for titles and buttons.
    let (own, own_bold) = match lang() {
        Lang::Zh => (load("own", &[("msyh.ttc", 1), ("simsun.ttc", 0)]), load("own bold", &[("msyhbd.ttc", 1)])),
        Lang::Ja => (load("own", &[("YuGothM.ttc", 1), ("msgothic.ttc", 0)]), load("own bold", &[("YuGothB.ttc", 2)])),
        Lang::Ko => (load("own", &[("malgun.ttf", 0)]), load("own bold", &[("malgunbd.ttf", 0)])),
        _ => (None, None),
    };
    // Japanese first (it is also the closest match for shared characters), then Korean, then symbols.
    let mut rest = vec![
        load("japanese", &[("YuGothM.ttc", 0), ("YuGothR.ttc", 0), ("msgothic.ttc", 0), ("msyh.ttc", 0)]),
        load("korean", &[("malgun.ttf", 0)]),
        load("symbols", &[("seguisym.ttf", 0)]),
    ];
    // What names needed before the language changed.
    let had = HAVE.load(Relaxed);
    for (_, (name, files)) in MORE.iter().enumerate().filter(|(i, _)| had >> i & 1 == 1) {
        rest.push(load(name, &files.map(|f| (f, 0))));
    }
    let family = |first: [&Option<String>; 3]| -> Vec<String> {
        first.into_iter().chain(rest.iter()).flatten().cloned().collect()
    };
    let (body, strong) = (family([&sans, &own, &None]), family([&semi.clone().or(sans.clone()), &own_bold, &own]));
    if body.is_empty() {
        return;
    }
    fonts.families.insert(FontFamily::Proportional, body.clone());
    fonts.families.insert(FontFamily::Monospace, body);
    fonts.families.insert(FontFamily::Name("bold".into()), strong);
    ctx.set_fonts(fonts);
}

/// Fonts for rarer letters, each read when a name first needs it.
const MORE: [(&str, [&str; 2]); 3] = [
    ("indian", ["Nirmala.ttc", "Nirmala.ttf"]),
    ("thai", ["LeelawUI.ttf", "leelawad.ttf"]),
    ("chinese", ["msyh.ttc", "simsun.ttc"]),
];
static HAVE: AtomicUsize = AtomicUsize::new(0);

/// Loads Windows' font for letters the usual ones lack, the first time such a name shows up.
pub fn letters<'a>(ctx: &egui::Context, text: impl Iterator<Item = &'a str>) {
    // Everything below comes with Segoe UI.
    let odd: std::collections::HashSet<char> = text.flat_map(str::chars).filter(|&c| c >= '\u{900}').collect();
    let mut need = 0;
    for c in odd.into_iter().filter(|c| !ctx.fonts_mut(|f| f.has_glyph(&font(14.0), *c))) {
        need |= match c {
            '\u{900}'..='\u{DFF}' => 1,
            '\u{E00}'..='\u{EFF}' | '\u{1780}'..='\u{17FF}' => 2,
            '\u{2E80}'..='\u{9FFF}' | '\u{F900}'..='\u{FFEF}' | '\u{20000}'.. => 4,
            _ => 0,
        };
    }
    let new = need & !HAVE.fetch_or(need, Relaxed);
    let dir = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from).join("Fonts");
    for (_, (name, files)) in MORE.into_iter().enumerate().filter(|(i, _)| new >> i & 1 == 1) {
        let Some(bytes) = files.iter().find_map(|f| std::fs::read(dir.join(f)).ok()) else { continue };
        let priority = egui::epaint::text::FontPriority::Lowest;
        let family = |family| egui::epaint::text::InsertFontFamily { family, priority };
        let all = [FontFamily::Proportional, FontFamily::Monospace, FontFamily::Name("bold".into())];
        ctx.add_font(egui::epaint::text::FontInsert::new(name, FontData::from_owned(bytes), all.map(family).into()));
    }
}

/// Switches to a theme from `THEMES`.
pub fn apply(ctx: &egui::Context, index: usize) {
    CURRENT.store(index, Relaxed);
    ctx.set_theme(if theme().dark { egui::Theme::Dark } else { egui::Theme::Light });
    ctx.all_styles_mut(|style| {
        use egui::TextStyle::*;
        style.text_styles = [
            (Heading, bold(20.0)),
            (Body, font(14.0)),
            (Button, font(14.0)),
            (Small, font(12.0)),
            (Monospace, font(13.0)),
        ]
        .into();
        style.animation_time = 0.12;
        style.spacing.interact_size = vec2(32.0, 32.0);
        style.spacing.button_padding = vec2(10.0, 6.0);
        let v = &mut style.visuals;
        v.override_text_color = Some(theme().ink);
        v.panel_fill = theme().bg;
        v.window_fill = theme().raised;
        v.window_stroke = Stroke::new(1.0, theme().line);
        v.menu_corner_radius = CornerRadius::same(8);
        v.text_cursor.stroke.color = theme().accent_ink;
        v.extreme_bg_color = theme().bg;
        v.selection.bg_fill = theme().accent_soft;
        v.selection.stroke = Stroke::new(1.0, theme().accent_ink);
        for (w, fill, line) in [
            (&mut v.widgets.noninteractive, theme().surface, theme().line),
            (&mut v.widgets.inactive, theme().raised, theme().line),
            (&mut v.widgets.hovered, theme().hover, theme().faint),
            (&mut v.widgets.active, theme().hover, theme().accent_ink),
            (&mut v.widgets.open, theme().hover, theme().faint),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.2, theme().ink);
            w.corner_radius = CornerRadius::same(8);
            w.expansion = 0.0;
        }
    });
}

// ---------------------------------------------------------------- text

/// One line, cut with "…" if it does not fit. Returns its width.
pub fn line(on: &impl Ink, at: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let p = on.ink();
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font.clone(), color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(8.0));
    let galley = p.layout_job(job);
    let size = galley.size();
    let place = pos2(at.x, at.y - size.y / 2.0);
    p.galley(place, galley, color);
    on.words(Rect::from_min_size(place, size), text, &font);
    size.x
}

/// Laid out in one line and drawn a little smaller, down to three quarters, if it would be wider than `width`. For
/// Shoko's own words: some languages need more room than there is.
fn fitted(p: &Painter, text: &str, font: &FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let galley = p.layout_no_wrap(text.to_owned(), font.clone(), color);
    let k = width / galley.size().x.max(1.0);
    if k >= 1.0 || lang() == Lang::En {
        return galley;
    }
    let size = (font.size * k * 4.0).floor() / 4.0;
    p.layout_no_wrap(text.to_owned(), FontId::new(size.max(font.size * 0.75), font.family.clone()), color)
}

/// Like `line`, for Shoko's own words, which get smaller before anything is cut off. Returns the width.
pub fn say(on: &impl Ink, at: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let p = on.ink();
    let galley = fitted(p, text, &font, color, width);
    if galley.size().x > width {
        return line(on, at, text, FontId::new(font.size * 0.75, font.family), color, width);
    }
    let size = galley.size();
    let place = pos2(at.x, at.y - size.y / 2.0);
    p.galley(place, galley, color);
    on.words(Rect::from_min_size(place, size), text, &font);
    size.x
}

/// How wide a button with these words is: `least`, as in English, or more where the words need it.
pub fn room(ui: &Ui, label: &str, least: f32) -> f32 {
    if lang() == Lang::En {
        return least;
    }
    least.max((ui.painter().layout_no_wrap(label.to_owned(), bold(14.0), theme().ink).size().x + 28.0).ceil())
}

/// How far to the right of their names the fields of a page begin.
pub fn column(ui: &Ui, names: &[&str], least: f32) -> f32 {
    if lang() == Lang::En {
        return least;
    }
    let wide = |n: &&str| ui.painter().layout_no_wrap((*n).to_owned(), font(14.0), theme().ink).size().x + 16.0;
    names.iter().map(wide).fold(least, f32::max).min(least + 60.0).ceil()
}

/// Centred text that wraps. Returns its height.
pub fn centered(on: &impl Ink, center: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let p = on.ink();
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font.clone(), color, width);
    job.halign = egui::Align::Center;
    let galley = p.layout_job(job);
    let (wide, height) = (galley.size().x, galley.size().y);
    p.galley(pos2(center.x, center.y - height / 2.0), galley, color);
    on.words(Rect::from_center_size(center, vec2(wide, height)), text, &font);
    height
}

// ---------------------------------------------------------------- the chest

/// The gold of the labels on the drawers, the same in every theme.
pub const GOLD: Color32 = Color32::from_rgb(0xFF, 0xDB, 0x78);

/// The logo: a chest of two drawers under a lid, each drawer with a pull and a gold label. Drawn in the
/// theme's colours, the shape of `assets/icon/icon.svg` without its dark tile.
#[derive(Clone, Copy)]
pub struct Chest {
    /// 0 is empty, 1 has every drawer in place. Fills from the bottom.
    pub fill: f32,
    /// How far each drawer, from the top, is pulled out (0 to 1).
    pub open: [f32; 2],
    pub alpha: f32,
}

impl Default for Chest {
    fn default() -> Self {
        Chest { fill: 1.0, open: [0.0; 2], alpha: 1.0 }
    }
}

impl Chest {
    /// Where the middle of each drawer is, as a share of the chest's height from its top.
    pub const DRAWERS: [f32; 2] = [0.345, 0.69];

    pub fn paint(&self, p: &Painter, rect: Rect) {
        self.paint_as(p, rect, theme());
    }

    pub fn paint_as(&self, p: &Painter, rect: Rect, theme: &Theme) {
        let s = rect.width() / 100.0;
        let a = self.alpha;
        let at =
            |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(rect.min + vec2(x * s, y * s), vec2(w * s, h * s));
        let radius = |r: f32| CornerRadius::same((r * s).round().clamp(0.0, 250.0) as u8);
        // The body, and the lid on it, a little wider.
        p.rect_filled(at(5.2, 12.1, 89.6, 79.3), radius(8.6), alpha(theme.chest, a));
        p.rect_filled(at(0.0, 8.6, 100.0, 10.3), radius(5.2), alpha(mix(theme.chest, theme.paper, 0.28), a));
        for i in 0..2 {
            let slot = at(13.8, 20.7 + i as f32 * 34.5, 72.4, 27.6);
            p.rect_filled(slot, radius(3.4), alpha(theme.iron, a));
            let k = clamp01(self.fill * 2.0 - (1 - i) as f32);
            if k <= 0.0 {
                continue;
            }
            // Slides in from the front: starts large and low, then seats itself in the slot.
            let out = self.open[i].max(1.0 - ease_out(k));
            let size = slot.size() * (1.0 + 0.10 * out);
            let front = Rect::from_center_size(slot.center() + vec2(0.0, 7.0 * s * out), size);
            let seen = a * clamp01(k * 2.5);
            if out > 0.02 {
                p.rect_filled(
                    front.translate(vec2(0.0, 3.0 * s * out)),
                    radius(3.4),
                    alpha(Color32::BLACK, 0.45 * seen),
                );
            }
            p.rect_filled(front, radius(3.4), alpha(mix(theme.paper, Color32::WHITE, 0.25 * out), seen));
            // The pull sits a little above the middle, as in the icon.
            pull(p, front.center() - vec2(0.0, 0.9 * s), s, theme, seen);
        }
    }
}

/// What a drawer is pulled by, with its gold label. The label takes the theme's motif, except where it is
/// too small to tell apart, in a list.
fn pull(p: &Painter, c: Pos2, s: f32, theme: &Theme, seen: f32) {
    let (iron, gold) = (alpha(theme.iron, seen), alpha(GOLD, seen));
    p.rect_filled(Rect::from_center_size(c, vec2(27.6, 12.1) * s), 3.4 * s, iron);
    let label = |p: &Painter| {
        p.rect_filled(Rect::from_center_size(c, vec2(17.2, 5.2) * s), 1.7 * s, gold);
    };
    match theme.motif {
        _ if s < 0.25 => label(p),
        Motif::Tiles | Motif::Paper => label(p),
        // One short stroke of the brush, thick where it starts.
        Motif::Ink => {
            let at = |x: f32, y: f32| c + vec2(x, y) * s;
            let stroke = vec![at(-7.0, -2.4), at(8.6, -0.6), at(8.6, 0.6), at(-7.0, 2.4)];
            p.add(egui::Shape::convex_polygon(stroke, gold, Stroke::NONE));
            p.circle_filled(at(-7.0, 0.0), 2.4 * s, gold);
        }
        Motif::Stitch => {
            for x in [-8.6, -2.0, 4.6] {
                p.line_segment([c + vec2(x * s, 0.0), c + vec2((x + 4.0) * s, 0.0)], Stroke::new(2.4 * s, gold));
            }
        }
        // A piece of bamboo.
        Motif::Bamboo => {
            label(p);
            for x in [-3.2, 3.2] {
                p.line_segment([c + vec2(x, -2.6) * s, c + vec2(x, 2.6) * s], Stroke::new(1.2 * s, iron));
            }
        }
        Motif::Blossom => {
            for i in 0..5 {
                let way = egui::Vec2::angled((i as f32 - 1.25) * std::f32::consts::TAU / 5.0);
                p.circle_filled(c + way * 2.3 * s, 1.9 * s, gold);
            }
            p.circle_filled(c, 1.0 * s, iron);
        }
    }
}

/// The diamond tiles of a storehouse wall, as a quiet backdrop. `sweep` moves a band of light.
pub fn wall(p: &Painter, rect: Rect, strength: f32, sweep: f32) {
    let p = p.with_clip_rect(rect);
    let step = 46.0;
    let count = ((rect.width() + rect.height()) / step) as i32 + 2;
    let band = rect.left() + (rect.width() + 500.0) * sweep - 250.0;
    for dir in [1.0f32, -1.0] {
        for i in -1..=count {
            let x0 =
                if dir > 0.0 { rect.left() - rect.height() + i as f32 * step } else { rect.left() + i as f32 * step };
            // Drawn in pieces so the light can fall on part of a line.
            let pieces = 10;
            for k in 0..pieces {
                let point = |k: i32| {
                    let y = rect.height() * k as f32 / pieces as f32;
                    pos2(x0 + dir * y, rect.top() + y)
                };
                let (from, to) = (point(k), point(k + 1));
                let light = 1.0 - clamp01(((from.x + to.x) / 2.0 - band).abs() / 190.0);
                let fade = 1.0 - 0.75 * (k as f32 / pieces as f32);
                p.line_segment([from, to], Stroke::new(2.0, alpha(theme().ink, strength * fade * (0.35 + light))));
            }
        }
    }
}

// ---------------------------------------------------------------- controls

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Primary,
    Plain,
    Quiet,
}

fn focus_ring(ui: &Ui, r: &Response, rect: Rect, radius: f32) {
    if r.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            radius + 2.0,
            Stroke::new(2.0, theme().accent_ink),
            StrokeKind::Outside,
        );
    }
}

/// A button painted at `rect`. `appear` goes from 0 to 1 as it enters; pass 1 for none.
pub fn button_at(ui: &mut Ui, rect: Rect, label: &str, kind: Kind, enabled: bool, appear: f32) -> bool {
    let a = clamp01(appear);
    if a <= 0.0 {
        return false;
    }
    let rect = rect.translate(vec2(0.0, (1.0 - ease_back(appear)) * 14.0));
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let r = ui.interact(rect, ui.scope_id().with(("button", label)), sense);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    let hover = ui.ctx().animate_bool_with_time(r.id, enabled && r.hovered(), 0.1);
    let shape = if r.is_pointer_button_down_on() { rect.shrink(1.0) } else { rect };
    let p = ui.painter();
    let (fill, ink) = match kind {
        _ if !enabled => (theme().surface, theme().faint),
        Kind::Primary => (mix(theme().accent, Color32::WHITE, 0.08 * hover), theme().on_accent),
        Kind::Plain => (mix(theme().raised, theme().hover, hover), theme().ink),
        Kind::Quiet => (alpha(theme().raised, hover), mix(theme().muted, theme().ink, hover)),
    };
    p.rect_filled(shape, 9.0, alpha(fill, a));
    if kind == Kind::Plain {
        p.rect_stroke(
            shape,
            9.0,
            Stroke::new(1.0, alpha(mix(theme().line, theme().faint, hover), a)),
            StrokeKind::Inside,
        );
    }
    let galley = fitted(p, label, &bold(14.0), alpha(ink, a), shape.width() - 10.0);
    p.galley(shape.center() - galley.size() / 2.0, galley, ink);
    focus_ring(ui, &r, shape, 9.0);
    if enabled && r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    enabled && a > 0.6 && r.clicked()
}

/// A labelled switch filling `row`. The whole row flips it.
pub fn toggle_at(ui: &mut Ui, row: Rect, label: &str, on: &mut bool, appear: f32) {
    let a = clamp01(appear);
    if a <= 0.0 {
        return;
    }
    let r = ui.interact(row, ui.scope_id().with(("toggle", label)), Sense::click());
    if r.clicked() {
        *on = !*on;
    }
    r.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    let k = ui.ctx().animate_bool_with_time(r.id, *on, 0.14);
    let hover = ui.ctx().animate_bool_with_time(r.id.with("hover"), r.hovered(), 0.1);
    let p = ui.painter();
    say(
        p,
        pos2(row.left(), row.center().y),
        label,
        font(14.0),
        alpha(mix(theme().muted, theme().ink, 0.5 + hover), a),
        row.width() - 56.0,
    );
    let track = Rect::from_center_size(pos2(row.right() - 20.0, row.center().y), vec2(40.0, 22.0));
    p.rect_filled(track, 11.0, alpha(mix(theme().hover, theme().accent, k), a));
    p.circle_filled(
        pos2(track.left() + 11.0 + 18.0 * k, track.center().y),
        7.5,
        alpha(mix(theme().muted, theme().on_accent, k), a),
    );
    focus_ring(ui, &r, track, 11.0);
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

/// All as wide as each other, or where one doesn't fit then, each as wide as its words need.
fn cells(ui: &Ui, labels: &[&str], width: f32) -> Vec<f32> {
    let even = width / labels.len() as f32;
    let needs: Vec<f32> = labels.iter().map(|l| choice_needs(ui, l)).collect();
    if lang() == Lang::En || needs.iter().all(|n| *n <= even) {
        return vec![even; labels.len()];
    }
    let all: f32 = needs.iter().sum();
    let spare = (width - all) / labels.len() as f32;
    needs.iter().map(|n| if spare >= 0.0 { n + spare } else { n * width / all }).collect()
}

fn choice_needs(ui: &Ui, label: &str) -> f32 {
    ui.painter().layout_no_wrap(label.to_owned(), font(13.5), theme().ink).size().x + 20.0
}

/// How wide a choice has to be for all of its words: `least`, as in English, or more.
pub fn choice_room(ui: &Ui, labels: &[&str], least: f32) -> f32 {
    if lang() == Lang::En { least } else { labels.iter().map(|l| choice_needs(ui, l)).sum::<f32>().max(least).ceil() }
}

/// Side-by-side choices filling `rect`.
pub fn choice_at(ui: &mut Ui, rect: Rect, labels: &[&str], chosen: &mut usize) {
    ui.painter().rect_filled(rect, 9.0, theme().bg);
    let widths = cells(ui, labels, rect.width());
    let mut x = 0.0;
    let ui = &mut voice::group(ui, rect);
    for (i, (label, width)) in labels.iter().zip(widths).enumerate() {
        let cell = Rect::from_min_size(rect.min + vec2(x, 0.0), vec2(width, rect.height())).shrink(3.0);
        x += width;
        let r = ui.interact(cell, ui.scope_id().with(("choice", labels, i)), Sense::click());
        if r.clicked() {
            *chosen = i;
        }
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, *chosen == i, *label));
        let k = ui.ctx().animate_bool_with_time(r.id, *chosen == i, 0.12);
        let p = ui.painter();
        p.rect_filled(
            cell,
            7.0,
            if r.hovered() { mix(theme().raised, theme().accent_soft, k) } else { alpha(theme().accent_soft, k) },
        );
        let galley = fitted(p, label, &font(13.5), mix(theme().muted, theme().ink, k), cell.width() - 6.0);
        p.galley(cell.center() - galley.size() / 2.0, galley, theme().ink);
        focus_ring(ui, &r, cell, 7.0);
    }
}

pub fn progress(on: &impl Ink, rect: Rect, done: f32, a: f32) {
    let p = on.ink();
    on.part(rect, done);
    p.rect_filled(rect, rect.height() / 2.0, alpha(theme().hover, a));
    let width = rect.width() * clamp01(done);
    if width >= 1.0 {
        let fill = Rect::from_min_size(rect.min, vec2(width.max(rect.height()), rect.height()));
        p.rect_filled(fill, rect.height() / 2.0, alpha(mix(theme().accent, theme().accent_ink, 0.45), a));
    }
}

/// A quiet button with a gear on it.
pub fn gear_at(ui: &mut Ui, center: Pos2) -> bool {
    let rect = Rect::from_center_size(center, vec2(36.0, 36.0));
    let r = ui.interact(rect, ui.scope_id().with("settings"), Sense::click()).on_hover_text(tr("Settings"));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Settings")));
    let k = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus(), 0.15);
    let (p, color) = (ui.painter(), mix(theme().muted, theme().ink, k));
    p.rect_filled(rect, 9.0, alpha(theme().raised, k));
    for i in 0..8 {
        let way = egui::Vec2::angled((i as f32 + k) * std::f32::consts::TAU / 8.0);
        p.line_segment([center + way * 6.0, center + way * 8.6], Stroke::new(2.8, color));
    }
    p.circle_stroke(center, 5.4, Stroke::new(2.0, color));
    focus_ring(ui, &r, rect, 9.0);
    r.clicked()
}

/// Small drawings for what people do with files every day.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Bin,
    /// Out of the archive, so it can't be mistaken for the bin.
    TakeOut,
    Pencil,
    NewFolder,
    Refresh,
    Copy,
    Info,
    Outside,
}

impl Icon {
    /// Drawn around `c`, about 16 points wide.
    pub fn paint(self, p: &Painter, c: Pos2, color: Color32) {
        let stroke = Stroke::new(1.5, color);
        let at = |x: f32, y: f32| c + vec2(x, y);
        let path = |points: &[(f32, f32)]| {
            p.line(points.iter().map(|&(x, y)| at(x, y)).collect(), stroke);
        };
        let round = |from: f32, to: f32, r: f32| {
            let turn = |i: i32| c + egui::Vec2::angled((from + (to - from) * i as f32 / 20.0).to_radians()) * r;
            p.line((0..=20).map(turn).collect(), stroke);
        };
        match self {
            Icon::Bin => {
                path(&[(-7.0, -4.5), (7.0, -4.5)]);
                path(&[(-2.5, -4.5), (-2.5, -7.0), (2.5, -7.0), (2.5, -4.5)]);
                path(&[(-5.2, -4.5), (-4.4, 7.0), (4.4, 7.0), (5.2, -4.5)]);
                path(&[(-1.6, -1.5), (-1.6, 4.0)]);
                path(&[(1.6, -1.5), (1.6, 4.0)]);
            }
            Icon::TakeOut => {
                path(&[(-0.5, 7.0), (-5.5, 7.0), (-5.5, -7.0), (1.0, -7.0), (4.5, -3.5), (4.5, 0.5)]);
                path(&[(1.0, -7.0), (1.0, -3.5), (4.5, -3.5)]);
                path(&[(1.5, 4.5), (7.5, 4.5)]);
            }
            Icon::Pencil => {
                path(&[(-6.5, 6.5), (-5.5, 2.5), (3.5, -6.5), (6.5, -3.5), (-2.5, 5.5), (-6.5, 6.5)]);
                path(&[(1.3, -4.3), (4.3, -1.3)]);
            }
            Icon::NewFolder => {
                path(&[(0.5, 5.5), (-7.5, 5.5), (-7.5, -5.5), (-2.5, -5.5), (-0.5, -3.5), (6.5, -3.5), (6.5, -0.5)]);
                path(&[(5.0, 2.0), (5.0, 8.0)]);
                path(&[(2.0, 5.0), (8.0, 5.0)]);
            }
            Icon::Refresh => {
                round(-30.0, -330.0, 6.2);
                path(&[(6.6, -7.0), (6.2, -2.8), (2.0, -3.2)]);
            }
            Icon::Copy => {
                let sheet = |x, y| Rect::from_min_size(at(x, y), vec2(9.0, 10.5));
                p.rect_stroke(sheet(-2.5, -3.5), 2.0, stroke, StrokeKind::Middle);
                path(&[(-4.8, 3.5), (-6.5, 3.5), (-6.5, -7.0), (2.5, -7.0), (2.5, -5.6)]);
            }
            Icon::Info => {
                p.circle_stroke(c, 7.0, stroke);
                path(&[(0.0, -0.8), (0.0, 3.6)]);
                p.circle_filled(at(0.0, -3.4), 1.1, color);
            }
            Icon::Outside => {
                path(&[(-0.5, -5.5), (-6.5, -5.5), (-6.5, 6.5), (5.5, 6.5), (5.5, 0.5)]);
                path(&[(-0.5, 0.5), (6.5, -6.5)]);
                path(&[(2.2, -6.5), (6.5, -6.5), (6.5, -2.2)]);
            }
        }
    }
}

/// A button with a drawing. `label` stands beside it, or shows up as a hint when `words` is off.
pub fn tool_at(ui: &mut Ui, rect: Rect, icon: Icon, label: &str, words: bool) -> bool {
    let mut r = ui.interact(rect, ui.scope_id().with(("tool", label)), Sense::click());
    if !words {
        r = r.on_hover_text(label);
    }
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let hover = ui.ctx().animate_bool_with_time(r.id, r.hovered() || r.has_focus(), 0.1);
    let shape = if r.is_pointer_button_down_on() { rect.shrink(1.0) } else { rect };
    let (p, color) = (ui.painter(), mix(theme().muted, theme().ink, hover));
    p.rect_filled(shape, 9.0, alpha(theme().raised, hover));
    if words {
        let galley = p.layout_no_wrap(label.to_owned(), bold(14.0), color);
        let left = shape.center().x - (galley.size().x + 24.0) / 2.0;
        icon.paint(p, pos2(left + 8.0, shape.center().y), color);
        p.galley(pos2(left + 24.0, shape.center().y - galley.size().y / 2.0), galley, color);
    } else {
        icon.paint(p, shape.center(), color);
    }
    focus_ring(ui, &r, shape, 9.0);
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    r.clicked()
}

/// Enter was pressed and no text field or button wants it.
pub fn enter(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Enter)) && ui.memory(|m| m.focused().is_none())
}

/// Saves a window screenshot as a .bmp. Used by the self-tests.
pub fn save_bmp(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = image.resolution();
    let size = (w * h * 4) as u32;
    let mut out = b"BM".to_vec();
    for n in [size + 54, 0, 54, 40, w as u32, (h as u32).wrapping_neg(), 0x0020_0001, 0, size, 0, 0, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    out.extend(image.pixels().iter().flat_map(|c| [c.b(), c.g(), c.r(), 255]));
    std::fs::write(path, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let c = egui::Rgba::from(c);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b() + 0.05
        };
        (light(a) / light(b)).max(light(b) / light(a))
    }

    /// A row that scrolls to where another one was must not take over its highlight.
    #[test]
    fn choices_keep_still_while_scrolling() {
        let ctx = egui::Context::default();
        let draw = |top: f32, time: f64| {
            let input = egui::RawInput { time: Some(time), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                for (row, (labels, mut chosen)) in [(["a", "b"], 0), (["c", "d"], 1)].into_iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(0.0, top + 44.0 * row as f32), vec2(200.0, 36.0));
                    choice_at(ui, rect, &labels, &mut chosen);
                }
            });
            output.textures_delta.clear();
            let fill = |s: egui::epaint::ClippedShape| match s.shape {
                egui::Shape::Rect(r) => Some(r.fill),
                _ => None,
            };
            output.shapes.into_iter().filter_map(fill).collect::<Vec<_>>()
        };
        let still = draw(100.0, 0.0);
        assert!(still.len() > 4);
        assert_eq!(still, draw(56.0, 0.02));
    }

    #[test]
    fn every_theme_is_readable() {
        for t in &THEMES {
            let pairs = [
                (t.ink, t.bg),
                (t.ink, t.hover),
                (t.ink, t.accent_soft),
                (t.muted, t.bg),
                (t.muted, t.raised),
                (t.faint, t.bg),
                (t.faint, t.surface),
                (t.accent_ink, t.bg),
                (t.accent_ink, t.surface),
                (t.on_accent, t.accent),
            ];
            for (i, (a, b)) in pairs.into_iter().enumerate() {
                assert!(contrast(a, b) >= 4.5, "{} pair {i}: {}", t.name, contrast(a, b));
            }
        }
    }

    /// What each picture costs per frame: cargo test --release -p shoko-look cost -- --ignored --nocapture
    #[test]
    #[ignore]
    fn cost() {
        for (w, h) in [(1040.0, 680.0), (2560.0, 1440.0)] {
            for t in &THEMES {
                let ctx = egui::Context::default();
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(w, h));
                let start = std::time::Instant::now();
                let mut size = 0;
                for _ in 0..50 {
                    let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                    let mut out = ctx.run_ui(input, |ui| scene_as(ui.painter(), screen, t, 1.0, 9.0, 1.0));
                    out.textures_delta.clear();
                    let shapes = ctx.tessellate(out.shapes, 1.0);
                    size = shapes.len();
                }
                println!("{w} {:7} {:?} ({size})", t.name, start.elapsed() / 50);
            }
        }
    }
}
