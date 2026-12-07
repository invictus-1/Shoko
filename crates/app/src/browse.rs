//! The inside of an archive: folder tree, file list, search and selection.

use crate::jobs::{count, size};
use crate::model::{Sort, Tree};
use egui::{Align2, Key, Painter, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use shoko_core::{Control, Error, ExtractOptions, Format, Listing, NameEncoding, Password, Selection};
use shoko_look::*;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

const ROW: f32 = 34.0;
const ENCODINGS: [(NameEncoding, &str); 4] = [
    (NameEncoding::Auto, "Automatic"),
    (NameEncoding::Utf8, "UTF-8"),
    (NameEncoding::ShiftJis, "Japanese (Shift-JIS)"),
    (NameEncoding::Cp437, "Western (CP437)"),
];

/// Reads an archive's file list beside the window.
pub struct Loading {
    pub path: PathBuf,
    pub encoding: NameEncoding,
    pub control: Arc<Control>,
    pub result: mpsc::Receiver<shoko_core::Result<Browser>>,
}

impl Loading {
    pub fn start(path: PathBuf, encoding: NameEncoding, password: Option<Password>, ctx: &egui::Context) -> Loading {
        let control = Arc::new(Control::default());
        let (send, result) = mpsc::channel();
        let (p, c, ctx) = (path.clone(), control.clone(), ctx.clone());
        std::thread::spawn(move || {
            let options = ExtractOptions { encoding, password, ..Default::default() };
            let read = || shoko_core::list(&p, &options, &c).map(|l| Browser::new(p.clone(), l, options.clone()));
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(read));
            let _ = send.send(read.unwrap_or_else(|_| Err(Error::Corrupt("the file list is unreadable".into()))));
            ctx.request_repaint();
        });
        Loading { path, encoding, control, result }
    }
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

pub enum Act {
    Home,
    Open(usize),
    Extract(Option<Selection>),
    Test,
    Encoding(NameEncoding),
    Blocked,
}

pub struct Browser {
    pub path: PathBuf,
    pub encoding: NameEncoding,
    /// Remembered only while the archive is open.
    pub password: Option<Password>,
    pub tree: Tree,
    format: Format,
    folder: usize,
    search: String,
    sort: Sort,
    reverse: bool,
    rows: Vec<usize>,
    stale: bool,
    selected: HashSet<usize>,
    /// Row numbers: where a Shift selection starts, and where the keyboard is.
    anchor: usize,
    cursor: usize,
    reveal: bool,
    expanded: HashSet<usize>,
    /// Visible sidebar folders with their depth.
    side: Vec<(usize, usize)>,
    side_stale: bool,
}

impl Browser {
    fn new(path: PathBuf, listing: Listing, options: ExtractOptions) -> Browser {
        let tree = Tree::new(&listing.entries);
        // Skip through a lone wrapper folder in the sidebar.
        let expanded = match tree.nodes[0].children[..] {
            [one] if tree.nodes[one].is_dir => HashSet::from([0, one]),
            _ => HashSet::from([0]),
        };
        Browser {
            path,
            encoding: options.encoding,
            password: options.password,
            tree,
            format: listing.format,
            folder: 0,
            search: String::new(),
            sort: Sort::Name,
            reverse: false,
            rows: Vec::new(),
            stale: true,
            selected: HashSet::new(),
            anchor: 0,
            cursor: 0,
            reveal: false,
            expanded,
            side: Vec::new(),
            side_stale: true,
        }
    }

    pub fn go(&mut self, folder: usize) {
        self.folder = folder;
        self.search.clear();
        self.selected.clear();
        (self.anchor, self.cursor) = (0, 0);
        self.reveal = true;
        self.stale = true;
        let mut up = folder;
        while up != 0 {
            up = self.tree.nodes[up].parent;
            self.expanded.insert(up);
        }
        self.side_stale = true;
    }

    /// Folders to leave out when unpacking these nodes: the one on screen, or none for search results.
    fn selection(&self) -> Option<Selection> {
        if self.selected.is_empty() {
            return None;
        }
        let names = self.selected.iter().map(|&i| self.tree.path(i)).collect();
        let skip = if self.search.is_empty() { self.tree.trail(self.folder).len() } else { 0 };
        Some(Selection { names, skip })
    }

    fn activate(&mut self, id: usize, act: &mut Option<Act>) {
        let node = &self.tree.nodes[id];
        match (node.is_dir, node.blocked) {
            (true, _) => self.go(id),
            (_, true) => *act = Some(Act::Blocked),
            _ => *act = Some(Act::Open(id)),
        }
    }

    fn select(&mut self, row: usize, toggle: bool, range: bool) {
        let Some(&id) = self.rows.get(row) else { return };
        if range {
            if !toggle {
                self.selected.clear();
            }
            let (a, b) = (self.anchor.min(row), self.anchor.max(row));
            self.selected.extend(&self.rows[a..=b.min(self.rows.len() - 1)]);
        } else {
            if !toggle {
                self.selected.clear();
            }
            if !toggle || !self.selected.remove(&id) {
                self.selected.insert(id);
            }
            self.anchor = row;
        }
        self.cursor = row;
    }

    fn keyboard(&mut self, ui: &mut Ui, search: egui::Id, page: usize, act: &mut Option<Act>) {
        let typing = ui.memory(|m| m.has_focus(search));
        let (ctrl, shift, pressed, typed) = ui.input(|i| {
            let keys = [
                Key::ArrowUp,
                Key::ArrowDown,
                Key::PageUp,
                Key::PageDown,
                Key::Home,
                Key::End,
                Key::Enter,
                Key::Backspace,
                Key::Escape,
                Key::A,
                Key::F,
                Key::E,
            ];
            let pressed: Vec<Key> = keys.into_iter().filter(|&k| i.key_pressed(k)).collect();
            let text =
                i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None });
            (i.modifiers.command, i.modifiers.shift, pressed, text.collect::<String>())
        });
        if !typing && ui.memory(|m| m.focused().is_some()) {
            return;
        }
        // Typing anywhere searches: the field takes the focus now and the typed text with it.
        if !typing && !ctrl && !typed.trim().is_empty() {
            ui.memory_mut(|m| m.request_focus(search));
            let mut state = egui::TextEdit::load_state(ui.ctx(), search).unwrap_or_default();
            let end = egui::text::CCursor::new(self.search.chars().count());
            state.cursor.set_char_range(Some(egui::text::CCursorRange::one(end)));
            egui::TextEdit::store_state(ui.ctx(), search, state);
            return;
        }
        let last = self.rows.len().saturating_sub(1);
        for key in pressed {
            let to = match key {
                Key::ArrowUp => self.cursor.saturating_sub(1),
                Key::ArrowDown if self.selected.is_empty() => self.cursor,
                Key::ArrowDown => (self.cursor + 1).min(last),
                Key::PageUp => self.cursor.saturating_sub(page),
                Key::PageDown => (self.cursor + page).min(last),
                Key::Home if !typing => 0,
                Key::End if !typing => last,
                Key::Enter => {
                    if let Some(&id) = self.rows.get(self.cursor).filter(|id| self.selected.contains(id)) {
                        self.activate(id, act);
                    }
                    return;
                }
                Key::Backspace if !typing => {
                    let up = self.tree.nodes[self.folder].parent;
                    return self.go(up);
                }
                Key::Escape => {
                    self.selected.clear();
                    self.stale |= !self.search.is_empty();
                    self.search.clear();
                    ui.memory_mut(|m| m.surrender_focus(search));
                    return;
                }
                Key::A if ctrl && !typing => {
                    self.selected = self.rows.iter().copied().collect();
                    return;
                }
                Key::F if ctrl => return ui.memory_mut(|m| m.request_focus(search)),
                Key::E if ctrl => {
                    *act = Some(Act::Extract(self.selection()));
                    return;
                }
                _ => continue,
            };
            self.select(to, false, shift);
            self.reveal = true;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, active: bool) -> Option<Act> {
        let mut act = None;
        let full = ui.max_rect();
        let search = egui::Id::unique("search");
        if self.stale {
            self.rows = self.tree.rows(self.folder, &self.search, self.sort, self.reverse);
            self.stale = false;
            self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
            self.anchor = self.anchor.min(self.rows.len().saturating_sub(1));
        }
        let page = ((full.height() - 170.0) / ROW).max(1.0) as usize;
        if active {
            self.keyboard(ui, search, page, &mut act);
        }

        let top = Rect::from_min_size(full.min, vec2(full.width(), 64.0));
        self.top_bar(ui, top, &mut act);
        let bar = Rect::from_min_size(top.left_bottom(), vec2(full.width(), 44.0));
        self.path_bar(ui, bar, search);
        let status = Rect::from_min_max(pos2(full.left(), full.bottom() - 32.0), full.max);
        self.status_bar(ui, status, &mut act);

        let mut list = Rect::from_min_max(bar.left_bottom(), status.right_top());
        let has_folders = self.tree.nodes.iter().any(|n| n.is_dir && n.parent == 0 && !n.name.is_empty());
        if has_folders && full.width() > 780.0 {
            let side = Rect::from_min_max(list.min, pos2(list.left() + 230.0, list.bottom()));
            list.min.x = side.right();
            self.sidebar(ui, side);
        }
        self.list(ui, list.shrink2(vec2(8.0, 0.0)), &mut act);
        act
    }

    fn top_bar(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        let logo = Rect::from_center_size(pos2(r.left() + 34.0, r.center().y), vec2(28.0, 28.0));
        let home =
            ui.interact(logo.expand(8.0), ui.scope_id().with("home"), Sense::click()).on_hover_text("Close archive");
        home.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close archive"));
        let k = ui.ctx().animate_bool_with_time(home.id, home.hovered() || home.has_focus(), 0.15);
        Chest { open: [k, k * 0.6, k * 0.3], ..Default::default() }.paint(ui.painter(), logo);
        if home.clicked() {
            *act = Some(Act::Home);
        }
        let mut right = r.right() - 16.0;
        let mut button = |ui: &mut Ui, label: &str, width: f32, kind| {
            let rect = Rect::from_min_size(pos2(right - width, r.center().y - 18.0), vec2(width, 36.0));
            right -= width + 8.0;
            button_at(ui, rect, label, kind, true, 1.0)
        };
        if button(ui, "Extract all", 112.0, if self.selected.is_empty() { Kind::Primary } else { Kind::Plain }) {
            *act = Some(Act::Extract(None));
        }
        if !self.selected.is_empty() && button(ui, "Extract selected", 148.0, Kind::Primary) {
            *act = Some(Act::Extract(self.selection()));
        }
        if button(ui, "Check", 72.0, Kind::Quiet) {
            *act = Some(Act::Test);
        }
        let name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let x = logo.right() + 16.0;
        line(ui.painter(), pos2(x, r.center().y - 9.0), &name, bold(16.0), INK, right - x - 12.0);
        let root = &self.tree.nodes[0];
        let about = format!("{}  ·  {}  ·  {}", self.format, count(root.files, "file"), size(root.size));
        line(ui.painter(), pos2(x, r.center().y + 12.0), &about, font(12.5), MUTED, right - x - 12.0);
    }

    fn path_bar(&mut self, ui: &mut Ui, r: Rect, search: egui::Id) {
        let field = Rect::from_min_max(
            pos2((r.right() - 256.0).max(r.center().x), r.top() + 4.0),
            pos2(r.right() - 16.0, r.bottom() - 8.0),
        );
        let edit = egui::TextEdit::singleline(&mut self.search).id(search).hint_text("Search").font(font(13.5));
        let edit = edit.align(Align2::LEFT_CENTER).margin(egui::Margin::symmetric(10, 4));
        let edited = ui.put(field, edit);
        crate::app::edit_menu(&edited, false);
        if edited.changed() {
            self.stale = true;
            self.selected.clear();
            (self.cursor, self.anchor, self.reveal) = (0, 0, true);
        }
        let mut x = r.left() + 14.0;
        if !self.search.is_empty() {
            let text = format!("{} for \"{}\"", count(self.rows.len() as u64, "result"), self.search);
            line(ui.painter(), pos2(x + 6.0, r.center().y - 2.0), &text, font(13.5), MUTED, field.left() - x - 20.0);
            return;
        }
        let trail: Vec<usize> = std::iter::once(0).chain(self.tree.trail(self.folder)).collect();
        // Deep paths keep the start and the last two folders.
        let shown: Vec<Option<usize>> = match trail.len() {
            0..=4 => trail.into_iter().map(Some).collect(),
            n => vec![Some(trail[0]), None, Some(trail[n - 2]), Some(trail[n - 1])],
        };
        let each = ((field.left() - x) / shown.len() as f32 - 30.0).max(30.0);
        let last = shown.len() - 1;
        for (i, node) in shown.into_iter().enumerate() {
            let label = match node {
                None => "…",
                Some(0) => "Archive",
                Some(n) => &self.tree.nodes[n].name,
            };
            let at = pos2(x + 6.0, r.center().y - 2.0);
            let width = line(ui.painter(), at, label, font(13.5), if i == last { INK } else { MUTED }, each);
            let cell = Rect::from_min_size(pos2(x, at.y - 14.0), vec2(width + 12.0, 28.0));
            x = cell.right() + 12.0;
            if i == last {
                break;
            }
            line(ui.painter(), pos2(x - 9.0, at.y), "›", font(14.0), FAINT, 12.0);
            if let Some(n) = node {
                let hit = ui.interact(cell, ui.scope_id().with(("crumb", n)), Sense::click());
                hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
                if hit.hovered() || hit.has_focus() {
                    ui.painter().rect_stroke(cell, 7.0, Stroke::new(1.0, FAINT), StrokeKind::Inside);
                }
                if hit.clicked() {
                    self.go(n);
                    return;
                }
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, LINE));
        let text = if self.selected.is_empty() {
            count(self.rows.len() as u64, "item")
        } else {
            let total = self.selected.iter().fold(0u64, |t, &i| t.saturating_add(self.tree.nodes[i].size));
            format!("{} selected  ·  {}", count(self.selected.len() as u64, "item"), size(total))
        };
        line(ui.painter(), pos2(r.left() + 20.0, r.center().y), &text, font(12.5), MUTED, r.width() / 2.0);
        if self.format != Format::Zip {
            return;
        }
        let current = ENCODINGS.iter().find(|e| e.0 == self.encoding).map_or("", |e| e.1);
        let area = Rect::from_min_max(pos2(r.right() - 260.0, r.top() + 1.0), pos2(r.right() - 12.0, r.bottom()));
        ui.scope_builder(
            UiBuilder::new().max_rect(area).layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                let text = |t: String| egui::RichText::new(t).size(12.5);
                ui.spacing_mut().interact_size.y = 24.0;
                ui.spacing_mut().button_padding = vec2(8.0, 2.0);
                ui.menu_button(text(format!("File names: {current}")).color(MUTED), |ui| {
                    for (encoding, label) in ENCODINGS {
                        if ui.selectable_label(encoding == self.encoding, text(label.into())).clicked() {
                            *act = Some(Act::Encoding(encoding));
                            ui.close();
                        }
                    }
                })
                .response
                .on_hover_text("Change this if names look garbled");
            },
        );
    }

    fn sidebar(&mut self, ui: &mut Ui, r: Rect) {
        if self.side_stale {
            self.side_stale = false;
            self.side.clear();
            let mut todo = vec![(0, 0)];
            while let Some((id, depth)) = todo.pop() {
                self.side.push((id, depth));
                if self.expanded.contains(&id) {
                    let folders =
                        self.tree.rows(id, "", Sort::Name, false).into_iter().filter(|&c| self.tree.nodes[c].is_dir);
                    let mut folders: Vec<_> = folders.map(|c| (c, depth + 1)).collect();
                    folders.reverse();
                    todo.extend(folders);
                }
            }
        }
        ui.painter().vline(r.right() - 1.0, r.y_range(), Stroke::new(1.0, LINE));
        let (mut go, mut flip) = (None, None);
        ui.scope_builder(UiBuilder::new().max_rect(r.shrink2(vec2(8.0, 4.0))).id_salt("side"), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 30.0, self.side.len(), |ui, range| {
                for &(id, depth) in &self.side[range] {
                    let node = &self.tree.nodes[id];
                    let (row, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    let label = if id == 0 { "Archive" } else { &node.name };
                    hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, id == self.folder, label));
                    background(ui.painter(), row, id == self.folder, hit.hovered(), hit.has_focus());
                    // Very deep folders stop indenting so their names stay visible.
                    let x = row.left() + 8.0 + depth.min(8) as f32 * 14.0;
                    let open = self.expanded.contains(&id);
                    let arrow = Rect::from_center_size(pos2(x + 4.0, row.center().y), vec2(20.0, 30.0));
                    if id != 0 && node.children.iter().any(|&c| self.tree.nodes[c].is_dir) {
                        chevron(ui.painter(), arrow.center(), open);
                        if hit.double_clicked()
                            || hit.interact_pointer_pos().is_some_and(|p| hit.clicked() && arrow.contains(p))
                        {
                            flip = Some(id);
                        }
                    }
                    folder_icon(ui.painter(), pos2(x + 22.0, row.center().y), 1.0);
                    let width = row.right() - x - 42.0;
                    line(ui.painter(), pos2(x + 36.0, row.center().y), label, font(13.0), INK, width);
                    if hit.clicked() && flip.is_none() {
                        go = Some(id);
                    }
                }
            });
        });
        if let Some(id) = go {
            self.go(id);
        }
        if let Some(id) = flip {
            if !self.expanded.remove(&id) {
                self.expanded.insert(id);
            }
            self.side_stale = true;
        }
    }

    fn list(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        // Columns from the right edge: size, then date when there is room.
        let dates = r.width() > 520.0;
        let size_right = if dates { r.right() - 170.0 } else { r.right() - 20.0 };
        let name_end = size_right - 96.0;
        let head = Rect::from_min_size(r.min, vec2(r.width(), 28.0));
        let mut columns = vec![
            (Sort::Name, "Name", pos2(r.left() + 42.0, head.center().y), Align2::LEFT_CENTER),
            (Sort::Size, "Size", pos2(size_right, head.center().y), Align2::RIGHT_CENTER),
        ];
        if dates {
            columns.push((Sort::Modified, "Modified", pos2(size_right + 32.0, head.center().y), Align2::LEFT_CENTER));
        }
        for (sort, label, at, align) in columns {
            let on = self.sort == sort;
            let text = format!(
                "{label}{}",
                if !on {
                    ""
                } else if self.reverse {
                    " ↓"
                } else {
                    " ↑"
                }
            );
            let galley = ui.painter().layout_no_wrap(text, font(12.5), if on { INK } else { MUTED });
            let rect = align.anchor_size(at, galley.size());
            ui.painter().galley(rect.min, galley, INK);
            let hit = ui.interact(rect.expand2(vec2(10.0, 6.0)), ui.scope_id().with(("sort", label)), Sense::click());
            hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, format!("Sort by {label}")));
            if hit.has_focus() {
                ui.painter().rect_stroke(rect.expand(4.0), 4.0, Stroke::new(1.0, ACCENT_INK), StrokeKind::Outside);
            }
            if hit.clicked() {
                // Big and new first is what people look for.
                self.reverse = if on { !self.reverse } else { sort != Sort::Name };
                (self.sort, self.stale) = (sort, true);
            }
        }
        let body = Rect::from_min_max(head.left_bottom(), r.max);
        if self.rows.is_empty() {
            let text = if self.search.is_empty() { "This folder is empty" } else { "Nothing matches" };
            centered(ui.painter(), body.center(), text, font(14.0), MUTED, body.width());
            return;
        }
        let (mut click, mut open) = (None, None);
        ui.scope_builder(UiBuilder::new().max_rect(body).id_salt("list"), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut area = egui::ScrollArea::vertical().auto_shrink(false).id_salt("rows");
            if std::mem::take(&mut self.reveal) {
                let offset = ui.data(|d| d.get_temp::<f32>(ui.scope_id())).unwrap_or(0.0);
                let y = self.cursor as f32 * ROW;
                area = area.vertical_scroll_offset(offset.clamp((y + ROW - body.height()).max(0.0).min(y), y));
            }
            let shown = area.show_rows(ui, ROW, self.rows.len(), |ui, range| {
                for row in range {
                    let id = self.rows[row];
                    let node = &self.tree.nodes[id];
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let hit = ui.interact(rect, ui.scope_id().with(("row", id)), Sense::CLICK);
                    let chosen = self.selected.contains(&id);
                    hit.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, chosen, &node.name));
                    let p = ui.painter();
                    background(p, rect, chosen, hit.hovered(), false);
                    let y = rect.center().y;
                    if node.is_dir {
                        folder_icon(p, pos2(rect.left() + 20.0, y), 1.15);
                    } else {
                        file_icon(p, pos2(rect.left() + 20.0, y));
                    }
                    let x = rect.left() + 42.0;
                    let mut room = name_end - x;
                    let tag = if node.blocked {
                        "blocked"
                    } else if node.encrypted && self.password.is_none() {
                        "locked"
                    } else {
                        ""
                    };
                    if !tag.is_empty() {
                        room -= 64.0;
                    }
                    let used =
                        line(p, pos2(x, y), &node.name, font(14.0), if node.blocked { FAINT } else { INK }, room);
                    if !tag.is_empty() {
                        line(p, pos2(x + used + 10.0, y), tag, font(12.0), ACCENT_INK, 60.0);
                    } else if !self.search.is_empty() && node.parent != 0 {
                        let at = self.tree.path(node.parent);
                        if room - used > 60.0 {
                            line(p, pos2(x + used + 12.0, y), &at, font(12.0), FAINT, room - used - 12.0);
                        }
                    }
                    p.text(pos2(size_right, y), Align2::RIGHT_CENTER, size(node.size), font(13.0), MUTED);
                    if dates {
                        p.text(pos2(size_right + 32.0, y), Align2::LEFT_CENTER, &node.modified, font(13.0), MUTED);
                    }
                    if hit.double_clicked() {
                        open = Some(id);
                    } else if hit.clicked() {
                        click = Some(row);
                    }
                }
            });
            let offset = shown.state.clamped_offset().y;
            ui.data_mut(|d| d.insert_temp(ui.scope_id(), offset));
        });
        if let Some(row) = click {
            let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            self.select(row, ctrl, shift);
            ui.memory_mut(|m| m.stop_text_input());
        }
        if let Some(id) = open {
            self.activate(id, act);
        }
    }

    /// What to unpack, and where the result lands, to look at one file.
    pub fn peek(&self, id: usize, into: &Path) -> (PathBuf, Selection) {
        let skip = self.tree.trail(id).len() - 1;
        (into.join(&self.tree.nodes[id].name), Selection { names: HashSet::from([self.tree.path(id)]), skip })
    }
}

fn background(p: &Painter, rect: Rect, chosen: bool, hover: bool, focus: bool) {
    let rect = rect.shrink2(vec2(0.0, 1.0));
    if chosen || hover {
        p.rect_filled(rect, 7.0, if chosen { ACCENT_SOFT } else { SURFACE });
    }
    if focus {
        p.rect_stroke(rect, 7.0, Stroke::new(1.0, ACCENT_INK), StrokeKind::Inside);
    }
}

fn chevron(p: &Painter, c: egui::Pos2, open: bool) {
    let turn = |x: f32, y: f32| if open { c + vec2(-y, x) } else { c + vec2(x, y) };
    p.line(vec![turn(-1.5, -3.5), turn(2.0, 0.0), turn(-1.5, 3.5)], Stroke::new(1.4, MUTED));
}

fn folder_icon(p: &Painter, c: egui::Pos2, s: f32) {
    let color = mix(PAPER, ACCENT, 0.28);
    p.rect_filled(Rect::from_min_size(c + vec2(-8.0, -6.5) * s, vec2(7.5, 4.0) * s), 1.5, mix(color, BG, 0.25));
    p.rect_filled(Rect::from_min_size(c + vec2(-8.0, -4.5) * s, vec2(16.0, 11.0) * s), 2.0, color);
}

fn file_icon(p: &Painter, c: egui::Pos2) {
    let page = Rect::from_center_size(c, vec2(12.0, 16.0));
    p.rect_filled(page, 2.0, mix(BG, PAPER, 0.2));
    p.rect_stroke(page, 2.0, Stroke::new(1.0, FAINT), StrokeKind::Inside);
    for y in [-2.5, 0.5, 3.5] {
        p.hline(c.x - 3.0..=c.x + 3.0, c.y + y, Stroke::new(1.0, MUTED));
    }
}
