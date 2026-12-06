//! How Shoko looks: colours, fonts, the drawer chest, and the controls shared by the app and
//! its installer. Storehouse at night: warm charcoal, paper, and one seal-ink red.

use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Key, Painter, Pos2, Rect, Response, Sense,
    Stroke, StrokeKind, Ui, pos2, vec2,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x13, 0x11, 0x10);
pub const SURFACE: Color32 = Color32::from_rgb(0x1B, 0x18, 0x16);
pub const RAISED: Color32 = Color32::from_rgb(0x27, 0x23, 0x20);
pub const HOVER: Color32 = Color32::from_rgb(0x31, 0x2C, 0x28);
pub const LINE: Color32 = Color32::from_rgb(0x38, 0x32, 0x2D);
pub const INK: Color32 = Color32::from_rgb(0xF5, 0xEE, 0xE5);
pub const MUTED: Color32 = Color32::from_rgb(0xB5, 0xA9, 0x9C);
pub const FAINT: Color32 = Color32::from_rgb(0x93, 0x87, 0x7A);
/// Fill only, always with `INK` on top.
pub const ACCENT: Color32 = Color32::from_rgb(0xC4, 0x3D, 0x1F);
/// Accent for text, icons and thin lines.
pub const ACCENT_INK: Color32 = Color32::from_rgb(0xFF, 0x8F, 0x6B);
pub const ACCENT_SOFT: Color32 = Color32::from_rgb(0x47, 0x23, 0x19);
pub const PAPER: Color32 = Color32::from_rgb(0xF3, 0xE2, 0xCB);
const IRON: Color32 = Color32::from_rgb(0x3A, 0x1B, 0x12);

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

/// Uses the fonts that come with Windows, so nothing is bundled or downloaded.
pub fn install(ctx: &egui::Context) {
    let windows = std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from);
    let mut fonts = FontDefinitions::empty();
    let mut load = |name: &str, files: &[&str]| {
        let found = files.iter().find_map(|f| std::fs::read(windows.join("Fonts").join(f)).ok());
        if let Some(bytes) = found {
            let mut data = FontData::from_owned(bytes);
            if name == "japanese" {
                // Sits high beside Segoe UI otherwise.
                data.tweak.y_offset_factor = 0.32;
            }
            fonts.font_data.insert(name.into(), Arc::new(data));
            return Some(name.to_owned());
        }
        None
    };
    let sans = load("sans", &["segoeui.ttf", "arial.ttf"]);
    let semi = load("semi", &["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"]);
    // Japanese first (it is also the closest match for shared characters), then Korean, then symbols.
    let rest = [
        load("japanese", &["YuGothM.ttc", "YuGothR.ttc", "msgothic.ttc", "msyh.ttc"]),
        load("korean", &["malgun.ttf"]),
        load("symbols", &["seguisym.ttf"]),
    ];
    let family =
        |first: &Option<String>| -> Vec<String> { first.iter().chain(rest.iter().flatten()).cloned().collect() };
    let (body, strong) = (family(&sans), family(&semi.clone().or(sans.clone())));
    if body.is_empty() {
        return;
    }
    fonts.families.insert(FontFamily::Proportional, body.clone());
    fonts.families.insert(FontFamily::Monospace, body);
    fonts.families.insert(FontFamily::Name("bold".into()), strong);
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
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
        v.override_text_color = Some(INK);
        v.panel_fill = BG;
        v.window_fill = RAISED;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.menu_corner_radius = CornerRadius::same(8);
        v.text_cursor.stroke.color = ACCENT_INK;
        v.extreme_bg_color = BG;
        v.selection.bg_fill = ACCENT_SOFT;
        v.selection.stroke = Stroke::new(1.0, ACCENT_INK);
        for (w, fill, line) in [
            (&mut v.widgets.noninteractive, SURFACE, LINE),
            (&mut v.widgets.inactive, RAISED, LINE),
            (&mut v.widgets.hovered, HOVER, FAINT),
            (&mut v.widgets.active, HOVER, ACCENT_INK),
            (&mut v.widgets.open, HOVER, FAINT),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::new(1.0, line);
            w.fg_stroke = Stroke::new(1.2, INK);
            w.corner_radius = CornerRadius::same(8);
            w.expansion = 0.0;
        }
    });
}

// ---------------------------------------------------------------- text

/// One line, cut with "…" if it does not fit. Returns its width.
pub fn line(p: &Painter, at: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(8.0));
    let galley = p.layout_job(job);
    let size = galley.size();
    p.galley(pos2(at.x, at.y - size.y / 2.0), galley, color);
    size.x
}

/// Centred text that wraps. Returns its height.
pub fn centered(p: &Painter, center: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> f32 {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, width);
    job.halign = egui::Align::Center;
    let galley = p.layout_job(job);
    let height = galley.size().y;
    p.galley(pos2(center.x, center.y - height / 2.0), galley, color);
    height
}

// ---------------------------------------------------------------- the chest

/// The logo: a chest of three drawers.
#[derive(Clone, Copy)]
pub struct Chest {
    /// 0 is empty, 1 has every drawer in place. Fills from the bottom.
    pub fill: f32,
    /// How far each drawer, from the top, is pulled out (0 to 1).
    pub open: [f32; 3],
    pub alpha: f32,
}

impl Default for Chest {
    fn default() -> Self {
        Chest { fill: 1.0, open: [0.0; 3], alpha: 1.0 }
    }
}

impl Chest {
    pub fn paint(&self, p: &Painter, rect: Rect) {
        let s = rect.width() / 100.0;
        let a = self.alpha;
        let at =
            |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(rect.min + vec2(x * s, y * s), vec2(w * s, h * s));
        let radius = |r: f32| CornerRadius::same((r * s).round().clamp(0.0, 250.0) as u8);
        // Feet, body, and a lighter top edge.
        for x in [14.0, 74.0] {
            p.rect_filled(at(x, 92.0, 12.0, 8.0), radius(2.0), alpha(mix(ACCENT, IRON, 0.55), a));
        }
        p.rect_filled(at(2.0, 2.0, 96.0, 93.0), radius(12.0), alpha(ACCENT, a));
        p.rect_filled(at(10.0, 5.0, 80.0, 2.0), radius(1.0), alpha(mix(ACCENT, INK, 0.35), a));
        for i in 0..3 {
            let slot = at(11.0, 12.0 + i as f32 * 26.5, 78.0, 22.5);
            p.rect_filled(slot, radius(4.0), alpha(IRON, a));
            let k = clamp01(self.fill * 3.0 - (2 - i) as f32);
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
                    radius(4.0),
                    alpha(Color32::BLACK, 0.45 * seen),
                );
            }
            p.rect_filled(front, radius(4.0), alpha(mix(PAPER, Color32::WHITE, 0.25 * out), seen));
            p.circle_filled(front.center(), 4.2 * s, alpha(IRON, seen));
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
                p.line_segment([from, to], Stroke::new(2.0, alpha(PAPER, strength * fade * (0.35 + light))));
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
        ui.painter().rect_stroke(rect.expand(2.0), radius + 2.0, Stroke::new(2.0, ACCENT_INK), StrokeKind::Outside);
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
        _ if !enabled => (SURFACE, FAINT),
        Kind::Primary => (mix(ACCENT, Color32::from_rgb(0xD4, 0x4A, 0x2A), hover), Color32::WHITE),
        Kind::Plain => (mix(RAISED, HOVER, hover), INK),
        Kind::Quiet => (alpha(RAISED, hover), mix(MUTED, INK, hover)),
    };
    p.rect_filled(shape, 9.0, alpha(fill, a));
    if kind == Kind::Plain {
        p.rect_stroke(shape, 9.0, Stroke::new(1.0, alpha(mix(LINE, FAINT, hover), a)), StrokeKind::Inside);
    }
    let galley = p.layout_no_wrap(label.to_owned(), bold(14.0), alpha(ink, a));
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
    line(
        p,
        pos2(row.left(), row.center().y),
        label,
        font(14.0),
        alpha(mix(MUTED, INK, 0.5 + hover), a),
        row.width() - 56.0,
    );
    let track = Rect::from_center_size(pos2(row.right() - 20.0, row.center().y), vec2(40.0, 22.0));
    p.rect_filled(track, 11.0, alpha(mix(HOVER, ACCENT, k), a));
    p.circle_filled(pos2(track.left() + 11.0 + 18.0 * k, track.center().y), 7.5, alpha(INK, a));
    focus_ring(ui, &r, track, 11.0);
    if r.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
}

/// Side-by-side choices filling `rect`.
pub fn choice_at(ui: &mut Ui, rect: Rect, labels: &[&str], chosen: &mut usize) {
    ui.painter().rect_filled(rect, 9.0, BG);
    let width = rect.width() / labels.len() as f32;
    for (i, label) in labels.iter().enumerate() {
        let cell = Rect::from_min_size(rect.min + vec2(width * i as f32, 0.0), vec2(width, rect.height())).shrink(3.0);
        let r = ui.interact(cell, ui.scope_id().with(("choice", rect.min.y as i32, i)), Sense::click());
        if r.clicked() {
            *chosen = i;
        }
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, *chosen == i, *label));
        let k = ui.ctx().animate_bool_with_time(r.id, *chosen == i, 0.12);
        let p = ui.painter();
        p.rect_filled(cell, 7.0, if r.hovered() { mix(RAISED, ACCENT_SOFT, k) } else { alpha(ACCENT_SOFT, k) });
        let galley = p.layout_no_wrap((*label).to_owned(), font(13.5), mix(MUTED, INK, k));
        p.galley(cell.center() - galley.size() / 2.0, galley, INK);
        focus_ring(ui, &r, cell, 7.0);
    }
}

pub fn progress(p: &Painter, rect: Rect, done: f32, a: f32) {
    p.rect_filled(rect, rect.height() / 2.0, alpha(HOVER, a));
    let width = rect.width() * clamp01(done);
    if width >= 1.0 {
        let fill = Rect::from_min_size(rect.min, vec2(width.max(rect.height()), rect.height()));
        p.rect_filled(fill, rect.height() / 2.0, alpha(mix(ACCENT, ACCENT_INK, 0.45), a));
    }
}

/// Enter was pressed and no text field or button wants it.
pub fn enter(ui: &Ui) -> bool {
    ui.input(|i| i.key_pressed(Key::Enter)) && ui.memory(|m| m.focused().is_none())
}

/// Saves a window screenshot as a .bmp. Used by the self-tests.
pub fn save_bmp(path: &std::path::Path, image: &egui::ColorImage) -> std::io::Result<()> {
    let [w, h] = image.size;
    let size = (w * h * 4) as u32;
    let mut out = b"BM".to_vec();
    for n in [size + 54, 0, 54, 40, w as u32, (h as u32).wrapping_neg(), 0x0020_0001, 0, size, 0, 0, 0, 0] {
        out.extend(n.to_le_bytes());
    }
    out.extend(image.pixels.iter().flat_map(|c| [c.b(), c.g(), c.r(), 255]));
    std::fs::write(path, out)
}
