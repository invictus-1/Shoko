// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! A quick look at a picture or text file. Files in archives are read straight into memory, so
//! nothing is written to disk.

use crate::jobs::{explain, size, trouble};
use egui::{Align2, Color32, ColorImage, Key, Rect, Ui, UiBuilder, pos2, vec2};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use shoko_core::{Control, Error, ExtractOptions, names};
use shoko_look::*;
use shoko_problems::Problem;
use shoko_words::tr;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

const MAX_PICTURE: usize = 256 << 20;
/// Enough to see what it is. More would make the window slow.
const MAX_TEXT: usize = 256 << 10;
/// Pictures get smaller than this on the longest side. No screen shows more.
const MAX_SIDE: u32 = 2560;

pub enum Source {
    Disk(PathBuf),
    /// The options say which file.
    Archive(PathBuf, Box<ExtractOptions>),
}

enum Look {
    Picture(ColorImage, [u32; 2]),
    Text { text: String, cut: bool },
    Nothing(String),
}

enum State {
    Loading(mpsc::Receiver<shoko_core::Result<Look>>),
    Picture(egui::TextureHandle, [u32; 2]),
    Text { text: String, cut: bool },
    Nothing(String),
}

pub struct Preview {
    /// Its place in the list.
    pub id: usize,
    name: String,
    bytes: u64,
    state: State,
    started: Instant,
    control: Arc<Control>,
    /// Nobody looks any more.
    gone: Arc<AtomicBool>,
    /// The key press that opened it must not close it too.
    fresh: bool,
}

impl Drop for Preview {
    fn drop(&mut self) {
        self.gone.store(true, Relaxed);
        self.control.cancel();
    }
}

/// How long to wait before reading. A held arrow key goes past many pictures, and each would keep a processor core busy.
fn pause(last: Option<Instant>) -> Duration {
    let held = last.is_some_and(|at| at.elapsed() < Duration::from_millis(200));
    if held { Duration::from_millis(80) } else { Duration::ZERO }
}

pub enum Wish {
    Close,
    Open,
    /// Up or down the list.
    Step(isize),
    /// The archive needs a password, or a different one.
    Unlock {
        wrong: bool,
    },
}

impl Preview {
    pub fn start(id: usize, name: String, bytes: u64, source: Source, ctx: &egui::Context) -> Preview {
        static LAST: Mutex<Option<Instant>> = Mutex::new(None);
        let last = LAST.lock().unwrap_or_else(PoisonError::into_inner).replace(Instant::now());
        let wait = pause(last);
        let (control, gone) = (Arc::new(Control::default()), Arc::new(AtomicBool::new(false)));
        let (send, result) = mpsc::channel();
        let (c, ctx, n, left) = (control.clone(), ctx.clone(), name.clone(), gone.clone());
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let look = shoko_core::guard(|| look(&n, source, &c, &left));
            let _ = send.send(look.unwrap_or_else(|| Ok(Look::Nothing(tr("This file can't be shown").into()))));
            ctx.request_repaint();
        });
        Preview { id, name, bytes, state: State::Loading(result), started: Instant::now(), control, gone, fresh: true }
    }

    /// Says why this file can't be shown.
    pub fn refused(id: usize, name: String, bytes: u64, why: &str) -> Preview {
        let (state, control, gone) = (State::Nothing(why.into()), Default::default(), Default::default());
        Preview { id, name, bytes, state, started: Instant::now(), control, gone, fresh: true }
    }

    #[cfg(test)]
    pub fn says(&self) -> Option<&str> {
        if let State::Nothing(why) = &self.state { Some(why) } else { None }
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Option<Wish> {
        let mut wish = None;
        if let State::Loading(result) = &self.state
            && let Ok(result) = result.try_recv()
        {
            self.state = match result {
                Ok(Look::Picture(image, full)) => {
                    State::Picture(ui.ctx().load_texture("preview", image, egui::TextureOptions::LINEAR), full)
                }
                Ok(Look::Text { text, cut }) => {
                    // The file's name says nothing about what is in it.
                    letters(ui.ctx(), std::iter::once(text.as_str()));
                    State::Text { text, cut }
                }
                Ok(Look::Nothing(why)) => State::Nothing(why),
                Err(Error::Password { wrong }) => return Some(Wish::Unlock { wrong }),
                Err(e) => {
                    trouble(Problem::Read, &e);
                    State::Nothing(explain(&e))
                }
            };
        }
        let full = ui.max_rect();
        let area = egui::Area::new(egui::Id::unique("preview")).order(egui::Order::Foreground).fixed_pos(full.min);
        area.show(ui.ctx(), |ui| {
            voice::cover(ui);
            let back = ui.allocate_rect(full, egui::Sense::CLICK | egui::Sense::DRAG);
            ui.painter().rect_filled(full, 0.0, Color32::from_black_alpha(170));
            let card = full.shrink2(vec2(full.width() * 0.06, 24.0));
            ui.painter().rect_filled(card, 14.0, theme().surface);
            let head = Rect::from_min_size(card.min, vec2(card.width(), 56.0));
            let body = Rect::from_min_max(head.left_bottom(), card.max).shrink2(vec2(20.0, 0.0));
            let body = body.with_max_y(card.bottom() - 20.0);

            let (close, open) = (room(ui, tr("Close"), 76.0), room(ui, tr("Open"), 72.0));
            let button =
                |x: f32, w: f32| Rect::from_center_size(pos2(head.right() - x, head.center().y), vec2(w, 34.0));
            if button_at(ui, button(16.0 + close / 2.0, close), tr("Close"), Kind::Plain, true, 1.0) {
                wish = Some(Wish::Close);
            }
            if button_at(ui, button(20.0 + close + open / 2.0, open), tr("Open"), Kind::Quiet, true, 1.0) {
                wish = Some(Wish::Open);
            }
            let room = head.width() - 52.0 - close - open;
            let at = pos2(head.left() + 20.0, head.center().y);
            let used = line(ui, at, &self.name, bold(15.5), theme().ink, room * 0.7);
            let about = match &self.state {
                State::Picture(_, [w, h]) => format!("{w} × {h}  ·  {}", size(self.bytes)),
                State::Text { cut: true, .. } => format!("{}  ·  {}", tr("only the beginning"), size(self.bytes)),
                _ => size(self.bytes),
            };
            line(ui, at + vec2(used + 14.0, 0.0), &about, font(12.5), theme().muted, room - used - 14.0);

            match &mut self.state {
                State::Loading(_) if self.started.elapsed().as_millis() < 150 => {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
                State::Loading(_) => {
                    centered(&Loud(ui), body.center(), tr("Loading"), font(14.0), theme().muted, body.width());
                }
                State::Nothing(why) => {
                    centered(&Loud(ui), body.center(), why, font(14.0), theme().muted, body.width());
                }
                State::Picture(texture, _) => {
                    let room = texture.resolution_vec2() / ui.ctx().pixels_per_point();
                    let scale = (body.width() / room.x).min(body.height() / room.y).min(1.0);
                    let rect = Align2::CENTER_CENTER.align_size_within_rect(room * scale, body);
                    let all = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                    ui.painter().image(texture.id(), rect, all, Color32::WHITE);
                }
                State::Text { text, .. } => {
                    ui.painter().rect_filled(body, 9.0, theme().bg);
                    ui.scope_builder(UiBuilder::new().max_rect(body.shrink(14.0)).id_salt(self.id), |ui| {
                        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                            let mut shown = text.as_str();
                            let edit = egui::TextEdit::multiline(&mut shown).font(font(13.5));
                            let shown = ui.add(edit.frame(egui::Frame::NONE).desired_width(f32::INFINITY));
                            shown.ctx.accesskit_node_builder(shown.id, |n| n.set_label(self.name.as_str()));
                        });
                    });
                }
            }
            if back.interact_pointer_pos().is_some_and(|p| back.clicked() && !card.contains(p)) {
                wish = Some(Wish::Close);
            }
        });
        if std::mem::take(&mut self.fresh) {
            ui.ctx().request_repaint();
            return wish;
        }
        ui.input(|i| {
            for (key, then) in [
                (Key::Space, Wish::Close),
                (Key::Escape, Wish::Close),
                (Key::Enter, Wish::Open),
                (Key::ArrowUp, Wish::Step(-1)),
                (Key::ArrowLeft, Wish::Step(-1)),
                (Key::ArrowDown, Wish::Step(1)),
                (Key::ArrowRight, Wish::Step(1)),
            ] {
                // Holding Space down would make it flicker. Arrows may repeat.
                let held = |e: &egui::Event| matches!(e, egui::Event::Key { key: k, repeat: true, .. } if *k == key);
                let held = !matches!(then, Wish::Step(_)) && i.events.iter().any(held);
                if i.key_pressed(key) && !held {
                    wish = Some(then);
                }
            }
        });
        wish
    }
}

/// Holding an arrow key must not start one decoder for each picture on the way.
#[test]
fn pictures_nobody_waits_for_are_not_read() {
    assert_eq!(pause(None), Duration::ZERO);
    assert!(pause(Some(Instant::now())) > Duration::ZERO);
    assert_eq!(pause(Instant::now().checked_sub(Duration::from_secs(1))), Duration::ZERO);
    let nowhere = || Source::Disk("C:\\made up\\nothing.png".into());
    let (control, gone) = (Control::default(), AtomicBool::new(true));
    assert!(matches!(look("a.png", nowhere(), &control, &gone), Err(Error::Cancelled)));
    gone.store(false, Relaxed);
    assert!(matches!(look("a.png", nowhere(), &control, &gone), Err(Error::Io { .. })));
}

fn picture_kind(name: &str) -> Option<ImageFormat> {
    let kind = ImageFormat::from_path(name).ok()?;
    use ImageFormat::{Bmp, Gif, Ico, Jpeg, Png, WebP};
    matches!(kind, Png | Jpeg | Gif | WebP | Bmp | Ico).then_some(kind)
}

fn look(name: &str, source: Source, control: &Control, gone: &AtomicBool) -> shoko_core::Result<Look> {
    let kind = picture_kind(name);
    let most = if kind.is_some() { MAX_PICTURE } else { MAX_TEXT };
    let wanted = || if gone.load(Relaxed) { Err(Error::Cancelled) } else { Ok(()) };
    wanted()?;
    let (data, complete) = match source {
        Source::Disk(path) => read_disk(&path, most)?,
        Source::Archive(path, options) => shoko_core::peek(&path, most, &options, control)?,
    };
    // Unpacking the picture itself is the most work, and can't be stopped.
    wanted()?;
    Ok(match kind {
        Some(_) if !complete => Look::Nothing(tr("This picture is too big to show here").into()),
        Some(kind) => picture(&data, kind).unwrap_or_else(|_| Look::Nothing(tr("This picture can't be read").into())),
        None => text(&data, complete),
    })
}

fn read_disk(path: &Path, most: usize) -> shoko_core::Result<(Vec<u8>, bool)> {
    let mut data = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(most as u64 + 1).read_to_end(&mut data));
    read.map_err(|source| Error::Io { context: path.display().to_string(), source })?;
    let complete = data.len() <= most;
    data.truncate(most);
    Ok((data, complete))
}

/// Refuses pictures that would need more than 512 MB. Their header can claim any size.
fn picture(data: &[u8], kind: ImageFormat) -> image::ImageResult<Look> {
    // Many files carry the wrong ending. Only kinds we know how to read can come out of this.
    let guessed = image::guess_format(data).ok().filter(|k| k.can_read()).unwrap_or(kind);
    let mut decoder = ImageReader::with_format(Cursor::new(data), guessed).into_decoder()?;
    image::Limits::default().reserve(decoder.total_bytes())?;
    let turn = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(turn);
    let full = [image.width(), image.height()];
    if full[0].max(full[1]) > MAX_SIDE {
        image = image.thumbnail(MAX_SIDE, MAX_SIDE);
    }
    let size = [image.width() as usize, image.height() as usize];
    Ok(Look::Picture(ColorImage::from_rgba_unmultiplied(size, &image.into_rgba8()), full))
}

fn text(data: &[u8], complete: bool) -> Look {
    let wide = |from: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = data[2..].as_chunks::<2>().0.iter().map(|u| from(*u)).collect();
        String::from_utf16_lossy(&units)
    };
    let text = match data {
        [] => return Look::Nothing(tr("This file is empty").into()),
        [0xFF, 0xFE, ..] => wide(u16::from_le_bytes),
        [0xFE, 0xFF, ..] => wide(u16::from_be_bytes),
        _ if data.contains(&0) => return Look::Nothing(tr("No preview for this type of file").into()),
        _ => {
            // A letter cut in half at the end must not decide how the rest is read.
            let whole = match std::str::from_utf8(data) {
                Err(e) if !complete && e.error_len().is_none() => &data[..e.valid_up_to()],
                _ if !complete => &data[..data.iter().rposition(|&b| b == b'\n').unwrap_or(data.len())],
                _ => data,
            };
            names::decode(whole.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(whole), names::NameEncoding::Auto)
        }
    };
    let odd = text.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x0C' | '\x1B')).count();
    if odd * 50 > text.chars().count() {
        return Look::Nothing(tr("No preview for this type of file").into());
    }
    Look::Text { text: text.replace("\r\n", "\n"), cut: !complete }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(data: &[u8], complete: bool) -> Option<String> {
        match text(data, complete) {
            Look::Text { text, .. } => Some(text),
            _ => None,
        }
    }

    #[test]
    fn reads_text_and_refuses_the_rest() {
        assert_eq!(shown(b"a\r\nb", true).unwrap(), "a\nb");
        assert_eq!(shown(b"\xFF\xFEh\0i\0", true).unwrap(), "hi");
        assert_eq!(shown("\u{FEFF}日本語".as_bytes(), true).unwrap(), "日本語");
        assert_eq!(shown(&"日本語".as_bytes()[..8], false).unwrap(), "日本");
        assert_eq!(shown(b"\x93\xFA\x96\x7B\x8C\xEA", true).unwrap(), "日本語");
        assert_eq!(shown(b"MZ\0\0", true), None);
        assert_eq!(shown(b"\x01\x02\x03\x04", true), None);
        assert_eq!(shown(b"", true), None);
        assert_eq!(shown(b"\xFF\xFE", true).unwrap(), "");
        assert!(picture(b"\x89PNG\r\n\x1a\n broken", ImageFormat::Png).is_err());
        // 60,000 by 60,000, and not one pixel.
        let mut huge = b"BM\0\0\0\0\0\0\0\0\x36\0\0\0\x28\0\0\0\x60\xEA\0\0\x60\xEA\0\0\x01\0\x18\0".to_vec();
        huge.resize(54, 0);
        assert!(matches!(picture(&huge, ImageFormat::Bmp), Err(image::ImageError::Limits(_))));
        assert!(picture_kind("a.JPG").is_some() && picture_kind("a.tiff").is_none());
    }
}
