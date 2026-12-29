// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The inside of an archive, or a folder on disk: folder tree, file list, search and selection.

use crate::band::{Band, Mode, speed};
use crate::jobs::size;
use crate::model::{Sort, Tree};
use egui::{Align2, Key, Painter, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2};
use shoko_core::{Control, EntryInfo, Error, ExtractOptions, Format, Listing, NameEncoding, Password, Selection};
use shoko_look::*;
use shoko_words::{self as words, count, fill, key, tr};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};

const ROW: f32 = 34.0;
const ENCODINGS: [(NameEncoding, &str); 4] = [
    (NameEncoding::Auto, key("Automatic")),
    (NameEncoding::Utf8, "UTF-8"),
    (NameEncoding::ShiftJis, key("Japanese (Shift-JIS)")),
    (NameEncoding::Cp437, key("Western (CP437)")),
];

/// Reads an archive's file list, or a folder, beside the window.
pub struct Loading {
    pub path: PathBuf,
    pub encoding: NameEncoding,
    /// Where to go once it is open: a folder in the archive, or a file in the folder.
    pub back: String,
    pub control: Arc<Control>,
    pub result: mpsc::Receiver<shoko_core::Result<Browser>>,
    /// Set for an archive that came out of the one on screen.
    pub nest: Option<TempDir>,
}

/// A nested archive copy. Only a still-matching inventory can be discarded.
pub struct TempDir(pub PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        shoko_shell::copies::discard(&self.0);
    }
}

/// The archive around the one on screen, just as it was left.
pub struct Outer {
    pub browser: Browser,
    pub _copy: TempDir,
}

impl Loading {
    /// Never ends.
    #[cfg(test)]
    pub fn made_up(path: PathBuf) -> Loading {
        let (control, result) = (Default::default(), mpsc::channel().1);
        Loading { path, encoding: NameEncoding::Auto, back: String::new(), control, result, nest: None }
    }

    pub fn start(path: PathBuf, encoding: NameEncoding, password: Option<Password>, ctx: &egui::Context) -> Loading {
        let control = Arc::new(Control::default());
        let (send, result) = mpsc::channel();
        let (p, c, ctx) = (path.clone(), control.clone(), ctx.clone());
        std::thread::spawn(move || {
            let options = ExtractOptions { encoding, password, ..Default::default() };
            if p.as_os_str().is_empty() || p.is_dir() {
                let _ = send.send(read_folder(&p).map(|tree| Browser::folder(p, tree)));
                return ctx.request_repaint();
            }
            let read = || shoko_core::list(&p, &options, &c).map(|l| Browser::new(p.clone(), l, options.clone()));
            let _ = send.send(
                shoko_core::guard(read)
                    .unwrap_or_else(|| Err(Error::Corrupt(tr("the file list is unreadable").into()))),
            );
            ctx.request_repaint();
        });
        Loading { path, encoding, back: String::new(), control, result, nest: None }
    }
}

/// Lists a folder on disk, or the drives for an empty path. Hidden files stay hidden.
fn read_folder(path: &Path) -> shoko_core::Result<Tree> {
    let item = |name: String, is_dir, size, modified| EntryInfo {
        name,
        size,
        packed: None,
        modified,
        is_dir,
        encrypted: false,
    };
    if path.as_os_str().is_empty() {
        let drives = ('A'..='Z').map(|c| format!("{c}:\\")).filter(|d| std::fs::metadata(d).is_ok());
        return Ok(Tree::flat(drives.map(|d| item(d, true, 0, None)).collect()));
    }
    let fail = |source| Error::Io { context: path.display().to_string(), source };
    let mut items = Vec::new();
    for entry in std::fs::read_dir(path).map_err(fail)?.flatten() {
        let Ok(own) = entry.metadata() else { continue };
        #[cfg(windows)]
        if std::os::windows::fs::MetadataExt::file_attributes(&own) & 0x6 != 0 {
            continue;
        }
        // What a link leads to decides how it opens.
        let meta = if own.is_symlink() { std::fs::metadata(entry.path()).unwrap_or(own) } else { own };
        let Ok(name) = entry.file_name().into_string() else { continue };
        let size = if meta.is_dir() { 0 } else { meta.len() };
        items.push(item(name, meta.is_dir(), size, meta.modified().ok()));
    }
    Ok(Tree::flat(items))
}

impl Drop for Loading {
    fn drop(&mut self) {
        self.control.cancel();
    }
}

pub enum Act {
    Home,
    Settings,
    PickArchive,
    NewArchive,
    /// The folder on disk, in File Explorer.
    Explorer,
    Open(usize),
    /// A quick look.
    Preview(usize),
    Extract(Option<Selection>),
    Test,
    Encoding(NameEncoding),
    Blocked,
    /// Up from the top of an archive or folder on disk, this many times.
    Leave(usize),
    /// Open something on disk.
    Visit(PathBuf),
    /// Hand the selected files to another program.
    Take {
        drag: bool,
    },
    Add,
    Delete,
    /// The open archive itself, to the Recycle Bin.
    DeleteArchive,
    Rename,
    NewFolder,
    Convert,
    Info,
    Compress,
    /// Read the folder on disk again.
    Refresh,
    /// The selected file, in File Explorer.
    Show,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Open,
    Preview,
    Extract,
    Copy,
    Compress,
    Convert,
    Test,
    Rename,
    Delete,
    Show,
    Info,
}

/// A button along the top.
struct Button {
    label: &'static str,
    width: f32,
    look: Look,
    /// In a narrow window the highest goes first.
    rank: u8,
    press: Press,
}

enum Look {
    Words(Kind),
    Icon(Icon),
    Both(Icon),
}

/// The buttons there is room for. The rest is still in the right-click menu.
fn fitting(mut buttons: Vec<Button>, room: f32) -> Vec<Button> {
    while buttons.iter().map(|b| b.width + 4.0).sum::<f32>() > room {
        let Some(last) = (0..buttons.len()).max_by_key(|&i| buttons[i].rank) else { break };
        buttons.remove(last);
    }
    buttons
}

/// What a button along the top does.
#[derive(Clone, Copy)]
enum Press {
    Pick(Pick),
    ExtractAll,
    Test,
    Info,
    Add,
    NewFolder,
    Convert,
    DeleteArchive,
    Refresh,
    Explorer,
}

/// What is selected, and what every frame asks about it. Any change forgets the answers.
#[derive(Default)]
pub struct Selected {
    set: HashSet<usize>,
    total: Cell<Option<u64>>,
    archives: Cell<Option<bool>>,
}

impl std::ops::Deref for Selected {
    type Target = HashSet<usize>;
    fn deref(&self) -> &HashSet<usize> {
        &self.set
    }
}

impl std::ops::DerefMut for Selected {
    fn deref_mut(&mut self) -> &mut HashSet<usize> {
        (self.total, self.archives) = Default::default();
        &mut self.set
    }
}

impl From<HashSet<usize>> for Selected {
    fn from(set: HashSet<usize>) -> Selected {
        Selected { set, ..Default::default() }
    }
}

pub struct Browser {
    pub path: PathBuf,
    pub encoding: NameEncoding,
    /// Remembered only while the archive is open.
    pub password: Option<Password>,
    pub tree: Tree,
    /// Shows `path` as a folder on disk. Empty means the list of drives.
    pub on_disk: bool,
    /// Shoko can add and delete files here.
    pub editable: bool,
    /// Set while looking at an archive inside another one.
    pub outer: Option<Box<Outer>>,
    pub format: Format,
    pub folder: usize,
    search: String,
    sort: Sort,
    reverse: bool,
    rows: Vec<usize>,
    stale: bool,
    pub selected: Selected,
    /// Row numbers: where a Shift selection starts, and where the keyboard is.
    anchor: usize,
    cursor: usize,
    reveal: bool,
    /// The row whose menu was opened with the keyboard, and whether that is still to be done.
    menu: Option<(usize, bool)>,
    /// The selection rectangle, while it is pulled and until it has faded.
    band: Option<Band>,
    /// `anchor` and `cursor` from before it.
    resting: (usize, usize),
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
            on_disk: false,
            editable: listing.editable,
            outer: None,
            format: listing.format,
            folder: 0,
            search: String::new(),
            sort: Sort::Name,
            reverse: false,
            rows: Vec::new(),
            stale: true,
            selected: Selected::default(),
            anchor: 0,
            cursor: 0,
            reveal: false,
            menu: None,
            band: None,
            resting: (0, 0),
            expanded,
            side: Vec::new(),
            side_stale: true,
        }
    }

    fn folder(path: PathBuf, tree: Tree) -> Browser {
        let nothing = Listing { format: Format::Zip, instant: true, editable: false, entries: Vec::new() };
        Browser { tree, on_disk: true, ..Browser::new(path, nothing, ExtractOptions::default()) }
    }

    pub fn title(&self) -> String {
        match self.path.file_name() {
            Some(name) => name.to_string_lossy().into_owned(),
            None if self.path.as_os_str().is_empty() => tr("This PC").into(),
            None => self.path.display().to_string(),
        }
    }

    /// Puts this archive inside the one it came out of. Changes would only reach the copy on screen.
    pub fn put_inside(&mut self, browser: Browser, copy: TempDir) {
        self.outer = Some(Box::new(Outer { browser, _copy: copy }));
        self.editable = false;
    }

    /// The archives around this one, nearest first.
    fn around(&self) -> Vec<&Browser> {
        std::iter::successors(self.outer.as_ref(), |o| o.browser.outer.as_ref()).map(|o| &o.browser).collect()
    }

    /// The real folder this is all in, where new files should go.
    pub fn home(&self) -> PathBuf {
        let outermost = self.around().last().map_or(&self.path, |b| &b.path);
        crate::jobs::parent(outermost).to_owned()
    }

    /// Selects the next file up or down the list, past folders.
    pub fn step(&mut self, by: isize) -> Option<usize> {
        let mut row = self.cursor;
        loop {
            row = row.checked_add_signed(by).filter(|&r| r < self.rows.len())?;
            let node = &self.tree.nodes[self.rows[row]];
            if !node.is_dir && !node.blocked {
                self.select(row, false, false);
                self.reveal = true;
                return Some(self.rows[row]);
            }
        }
    }

    /// A real folder, not the list of drives.
    fn real_folder(&self) -> bool {
        self.on_disk && !self.path.as_os_str().is_empty()
    }

    /// Files here can be renamed and deleted, and folders made.
    fn changeable(&self) -> bool {
        self.editable || self.real_folder()
    }

    /// The archive on screen is a file on disk, not a copy out of another archive.
    pub fn deletable(&self) -> bool {
        !self.on_disk && self.outer.is_none()
    }

    /// The same folder or archive read again keeps its order and search.
    pub fn look_like(&mut self, old: &Browser) {
        if self.on_disk == old.on_disk && self.path == old.path {
            (self.sort, self.reverse, self.search) = (old.sort, old.reverse, old.search.clone());
            self.stale = true;
        }
    }

    /// The one selected thing, if it can be renamed.
    pub fn renamable(&self) -> Option<usize> {
        let one = self.selected.iter().next().filter(|_| self.changeable() && self.selected.len() == 1);
        one.copied().filter(|&i| !self.tree.nodes[i].blocked)
    }

    /// The selected file, if a quick look at it makes sense.
    fn peekable(&self) -> Option<usize> {
        let one = self.selected.iter().next().filter(|_| self.selected.len() == 1);
        let fits = |i: &usize| {
            let node = &self.tree.nodes[*i];
            !node.is_dir && !node.blocked && !Format::is_known(Path::new(&node.name))
        };
        one.copied().filter(fits)
    }

    /// Returns to a folder of the archive, or selects a file in the folder.
    pub fn back(&mut self, to: &str) {
        let Some(id) = (1..self.tree.nodes.len()).find(|&i| self.tree.path(i) == to) else { return };
        if !self.on_disk {
            // From `look_like`: whoever deletes one of the results wants to go on with the others.
            let search = std::mem::take(&mut self.search);
            self.go(id);
            self.search = search;
            return;
        }
        self.rows = self.tree.rows(0, &self.search, self.sort, self.reverse);
        self.stale = false;
        // A search may not find the new name of a file.
        if let Some(row) = self.rows.iter().position(|&r| r == id) {
            self.select(row, false, false);
            self.reveal = true;
        }
    }

    /// The selected files on disk.
    pub fn chosen(&self) -> Vec<PathBuf> {
        let mut names: Vec<_> = self.selected.iter().map(|&i| self.path.join(&self.tree.nodes[i].name)).collect();
        names.sort();
        names
    }

    fn all_archives(&self) -> bool {
        let archive = |&i: &usize| !self.tree.nodes[i].is_dir && Format::is_known(Path::new(&self.tree.nodes[i].name));
        let known = self.selected.archives.get();
        let all = known.unwrap_or_else(|| !self.selected.is_empty() && self.selected.iter().all(archive));
        self.selected.archives.set(Some(all));
        all
    }

    /// The size of all selected files together.
    fn total(&self) -> u64 {
        let add = |t: u64, &i: &usize| t.saturating_add(self.tree.nodes[i].size);
        let total = self.selected.total.get().unwrap_or_else(|| self.selected.iter().fold(0, add));
        self.selected.total.set(Some(total));
        total
    }

    /// The selected files without the folders around them.
    pub fn take(&self) -> Selection {
        let parents: HashSet<usize> = self.selected.iter().map(|&i| self.tree.nodes[i].parent).collect();
        let skip = match parents.iter().next() {
            Some(&one) if parents.len() == 1 => self.tree.trail(one).len(),
            _ => 0,
        };
        Selection { names: self.selected.iter().map(|&i| self.tree.path(i)).collect(), skip }
    }

    /// What can be done with the selected files.
    fn picks(&self) -> Vec<(&'static str, Pick)> {
        let mut picks = Vec::new();
        if self.selected.len() == 1 {
            picks.push((tr("Open"), Pick::Open));
        }
        if self.peekable().is_some() {
            picks.push((tr("Quick look"), Pick::Preview));
        }
        // Asked once: it looks at every selected name.
        let archives = self.on_disk && self.all_archives();
        if !self.on_disk || archives {
            picks.push((tr("Extract"), Pick::Extract));
        }
        if archives {
            picks.push((tr("Test"), Pick::Test));
            if self.selected.iter().any(|&i| !Format::is_7z(Path::new(&self.tree.nodes[i].name))) {
                picks.push((tr("Convert to 7z"), Pick::Convert));
            }
        }
        if self.real_folder() {
            picks.push((tr("Compress"), Pick::Compress));
        }
        picks.push((tr("Copy"), Pick::Copy));
        if self.renamable().is_some() {
            picks.push((tr("Rename"), Pick::Rename));
        }
        if self.changeable() {
            picks.push((tr("Delete"), Pick::Delete));
        }
        if self.real_folder() && self.selected.len() == 1 {
            picks.push((tr("Show in File Explorer"), Pick::Show));
        }
        if self.selected.len() == 1 {
            picks.push((tr("Info"), Pick::Info));
        }
        picks
    }

    fn run(&mut self, pick: Pick, act: &mut Option<Act>) {
        *act = Some(match pick {
            Pick::Open => {
                if let Some(&id) = self.selected.iter().next() {
                    self.activate(id, act);
                }
                return;
            }
            Pick::Preview => match self.peekable() {
                Some(id) => Act::Preview(id),
                None => return,
            },
            Pick::Rename => Act::Rename,
            Pick::Convert => Act::Convert,
            Pick::Extract => Act::Extract(self.selection()),
            Pick::Copy => Act::Take { drag: false },
            Pick::Compress => Act::Compress,
            Pick::Test => Act::Test,
            Pick::Delete => Act::Delete,
            Pick::Show => Act::Show,
            Pick::Info => Act::Info,
        });
    }

    fn up(&mut self, act: &mut Option<Act>) {
        if self.folder != 0 {
            self.go(self.tree.nodes[self.folder].parent);
        } else if !(self.on_disk && self.path.as_os_str().is_empty()) {
            *act = Some(Act::Leave(1));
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
        if self.on_disk {
            *act = Some(Act::Visit(self.path.join(&node.name)));
            return;
        }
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
        let (alt, copy) = ui.input(|i| (i.modifiers.alt, i.events.iter().any(|e| matches!(e, egui::Event::Copy))));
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
                Key::N,
                Key::F2,
                Key::F5,
                Key::Space,
                Key::Delete,
                Key::Menu,
                Key::F10,
            ];
            let pressed: Vec<Key> = keys.into_iter().filter(|&k| i.key_pressed(k)).collect();
            let text =
                i.events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.as_str()) } else { None });
            (i.modifiers.command, i.modifiers.shift, pressed, text.collect::<String>())
        });
        // An open menu has the keys to itself.
        if egui::Popup::is_any_open(ui.ctx()) || !typing && ui.memory(|m| m.focused().is_some()) {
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
        if copy && !typing && !self.selected.is_empty() {
            *act = Some(Act::Take { drag: false });
            return;
        }
        let last = self.rows.len().saturating_sub(1);
        for key in pressed {
            let to = match key {
                Key::ArrowUp if alt => return self.up(act),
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
                Key::Backspace if !typing => return self.up(act),
                Key::F5 if self.on_disk => {
                    *act = Some(Act::Refresh);
                    return;
                }
                Key::Delete if !typing && self.changeable() && !self.selected.is_empty() => {
                    *act = Some(Act::Delete);
                    return;
                }
                // Like a right-click on the row the keyboard is on.
                Key::Menu | Key::F10 if !typing && !self.selected.is_empty() && (shift || key == Key::Menu) => {
                    self.menu = Some((self.cursor, true));
                    self.reveal = true;
                    return;
                }
                Key::Space if !typing && !ctrl => {
                    *act = self.peekable().map(Act::Preview);
                    return;
                }
                Key::F2 if self.renamable().is_some() => {
                    *act = Some(Act::Rename);
                    return;
                }
                Key::N if ctrl && shift && self.changeable() => {
                    *act = Some(Act::NewFolder);
                    return;
                }
                Key::Escape => {
                    self.selected.clear();
                    if !self.search.is_empty() {
                        self.search.clear();
                        self.arrange();
                    }
                    ui.memory_mut(|m| m.surrender_focus(search));
                    return;
                }
                Key::A if ctrl && !typing => {
                    *self.selected = self.rows.iter().copied().collect();
                    return;
                }
                Key::F if ctrl => return ui.memory_mut(|m| m.request_focus(search)),
                Key::E if ctrl && (!self.on_disk || self.all_archives()) => {
                    *act = Some(Act::Extract(self.selection()));
                    return;
                }
                _ => continue,
            };
            self.select(to, false, shift);
            self.reveal = true;
        }
    }

    /// The rows in another order, or more of them. The keyboard and the start of a Shift selection stay on their files.
    fn arrange(&mut self) {
        let files = [self.anchor, self.cursor].map(|row| self.rows.get(row).copied());
        self.rows = self.tree.rows(self.folder, &self.search, self.sort, self.reverse);
        let row = |file: Option<usize>| file.and_then(|f| self.rows.iter().position(|&r| r == f)).unwrap_or(0);
        (self.anchor, self.cursor) = (row(files[0]), row(files[1]));
        (self.stale, self.band) = (false, None);
    }

    pub fn ui(&mut self, ui: &mut Ui, active: bool) -> Option<Act> {
        let mut act = None;
        let full = ui.max_rect();
        let search = egui::Id::unique("search");
        if self.stale {
            self.rows = self.tree.rows(self.folder, &self.search, self.sort, self.reverse);
            self.stale = false;
            self.band = None;
            self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
            self.anchor = self.anchor.min(self.rows.len().saturating_sub(1));
        }
        let page = ((full.height() - 170.0) / ROW).max(1.0) as usize;
        if active && !self.pulling() {
            self.keyboard(ui, search, page, &mut act);
        }
        // Under everything else, so it only gets what nothing else takes.
        self.empty_menu(&crate::app::empty_space(ui, full), &mut act);

        let top = Rect::from_min_size(full.min, vec2(full.width(), 64.0));
        shade(ui.painter(), top.with_max_y(top.max.y + 44.0), theme().raised, theme().bg);
        self.top_bar(ui, top, &mut act);
        let bar = Rect::from_min_size(top.left_bottom(), vec2(full.width(), 44.0));
        self.path_bar(ui, bar, search, &mut act);
        let status = Rect::from_min_max(pos2(full.left(), full.bottom() - 32.0), full.max);
        self.status_bar(ui, status, &mut act);

        let mut list = Rect::from_min_max(bar.left_bottom(), status.right_top());
        if !self.on_disk && self.tree.nodes[0].folders && full.width() > 780.0 {
            let side = Rect::from_min_max(list.min, pos2(list.left() + 230.0, list.bottom()));
            list.min.x = side.right();
            self.sidebar(ui, full, side);
        }
        self.list(ui, full, list.shrink2(vec2(8.0, 0.0)), &mut act);
        act
    }

    /// Right-click on nothing: what can be done with the whole archive or folder.
    fn empty_menu(&mut self, empty: &egui::Response, act: &mut Option<Act>) {
        if empty.secondary_clicked() {
            self.selected.clear();
        }
        empty.context_menu(|ui| {
            let drives = self.on_disk && self.path.as_os_str().is_empty();
            if self.on_disk {
                menu_item(ui, tr("Open archive"), "Ctrl+O", act, Act::PickArchive);
                menu_item(ui, tr("New archive"), "", act, Act::NewArchive);
                ui.separator();
                if !drives {
                    menu_item(ui, tr("New folder"), "Ctrl+Shift+N", act, Act::NewFolder);
                    menu_item(ui, tr("Open in File Explorer"), "", act, Act::Explorer);
                }
                menu_item(ui, tr("Refresh"), "F5", act, Act::Refresh);
            } else {
                menu_item(ui, tr("Extract all"), "", act, Act::Extract(None));
                menu_item(ui, tr("Test"), "", act, Act::Test);
                if !Format::is_7z(&self.path) {
                    menu_item(ui, tr("Convert to 7z"), "", act, Act::Convert);
                }
                menu_item(ui, tr("Info"), "", act, Act::Info);
                if self.editable {
                    ui.separator();
                    menu_item(ui, tr("Add files"), "", act, Act::Add);
                    menu_item(ui, tr("New folder"), "Ctrl+Shift+N", act, Act::NewFolder);
                }
                if self.deletable() {
                    ui.separator();
                    menu_item(ui, tr("Delete this archive"), "", act, Act::DeleteArchive);
                }
            }
            ui.separator();
            if !self.rows.is_empty()
                && ui.add(egui::Button::new(tr("Select all")).shortcut_text(words::keys("Ctrl+A"))).clicked()
            {
                *self.selected = self.rows.iter().copied().collect();
                ui.close();
            }
            if !drives
                && ui.add(egui::Button::new(tr("Up one folder")).shortcut_text(words::keys("Backspace"))).clicked()
            {
                self.up(act);
                ui.close();
            }
            ui.separator();
            if !self.on_disk {
                menu_item(ui, tr("Open another archive"), "Ctrl+O", act, Act::PickArchive);
            }
            menu_item(ui, tr("Home"), "", act, Act::Home);
            menu_item(ui, tr("Settings"), "Ctrl+,", act, Act::Settings);
        });
    }

    fn top_bar(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        let logo = Rect::from_center_size(pos2(r.left() + 34.0, r.center().y), vec2(28.0, 28.0));
        let home = ui.interact(logo.expand(8.0), ui.scope_id().with("home"), Sense::click()).on_hover_text(tr("Home"));
        home.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Home")));
        let k = ui.ctx().animate_bool_with_time(home.id, home.hovered() || home.has_focus(), 0.15);
        Chest { open: [k, k * 0.5], ..Default::default() }.paint(ui.painter(), logo);
        if home.clicked() {
            *act = Some(Act::Home);
        }
        let x = logo.right() + 16.0;
        if gear_at(ui, pos2(r.right() - 34.0, r.center().y)) {
            *act = Some(Act::Settings);
        }
        let mut buttons = self.buttons();
        for b in &mut buttons {
            // Beside the words, one of them has a drawing.
            let more = if matches!(b.look, Look::Both(_)) { 24.0 } else { 0.0 };
            if !matches!(b.look, Look::Icon(_)) {
                b.width = room(ui, b.label, b.width - more) + more;
            }
        }
        let root = &self.tree.nodes[0];
        let about = match self.on_disk {
            true => self.path.display().to_string(),
            false => format!("{}  ·  {}  ·  {}", self.format, count("{n} files", root.files, &[]), size(root.size)),
        };
        // What is said about an archive may need more room than in English. The buttons that go are in the menu too.
        let mut least = 130.0;
        if !self.on_disk && words::lang() != words::Lang::En {
            let wide = ui.painter().layout_no_wrap(about.clone(), font(12.5), theme().muted).size().x;
            least = (wide + 17.0).clamp(least, 240.0);
        }
        let buttons = fitting(buttons, r.right() - 60.0 - x - least);
        let mut right = r.right() - 60.0;
        let mut press = None;
        for b in buttons.iter().rev() {
            let rect = Rect::from_min_size(pos2(right - b.width, r.center().y - 18.0), vec2(b.width, 36.0));
            right -= b.width + 4.0;
            let hit = match b.look {
                Look::Words(kind) => button_at(ui, rect, b.label, kind, true, 1.0),
                Look::Icon(icon) => tool_at(ui, rect, icon, b.label, false),
                Look::Both(icon) => tool_at(ui, rect, icon, b.label, true),
            };
            if hit {
                press = Some(b.press);
            }
        }
        match press {
            None => {}
            Some(Press::Pick(pick)) => self.run(pick, act),
            Some(Press::ExtractAll) => *act = Some(Act::Extract(None)),
            Some(Press::Test) => *act = Some(Act::Test),
            Some(Press::Info) => *act = Some(Act::Info),
            Some(Press::Add) => *act = Some(Act::Add),
            Some(Press::NewFolder) => *act = Some(Act::NewFolder),
            Some(Press::Convert) => *act = Some(Act::Convert),
            Some(Press::DeleteArchive) => *act = Some(Act::DeleteArchive),
            Some(Press::Refresh) => *act = Some(Act::Refresh),
            Some(Press::Explorer) => *act = Some(Act::Explorer),
        }
        line(ui, pos2(x, r.center().y - 9.0), &self.title(), bold(16.0), theme().ink, right - x - 12.0);
        line(ui, pos2(x, r.center().y + 12.0), &about, font(12.5), theme().muted, right - x - 12.0);
    }

    /// The buttons along the top, left to right: words for what Shoko does with archives, drawings for
    /// what every file manager has.
    fn buttons(&self) -> Vec<Button> {
        let some = !self.selected.is_empty();
        let picks = self.picks();
        let can = |p: Pick| some && picks.iter().any(|q| q.1 == p);
        let named = |label, width, kind, rank, press| Button { label, width, look: Look::Words(kind), rank, press };
        let icon = |label, icon, rank, press| Button { label, width: 36.0, look: Look::Icon(icon), rank, press };
        let mut all = Vec::new();
        let delete = match self.on_disk {
            true => (tr("Delete (Del)"), Icon::Bin, 2, Pick::Delete),
            false => (tr("Remove from the archive (Del)"), Icon::TakeOut, 2, Pick::Delete),
        };
        for (label, i, rank, p) in [
            (tr("Info"), Icon::Info, 8, Pick::Info),
            (tr("Copy (Ctrl+C)"), Icon::Copy, 5, Pick::Copy),
            (tr("Rename (F2)"), Icon::Pencil, 4, Pick::Rename),
            delete,
        ] {
            if can(p) {
                all.push(icon(label, i, rank, Press::Pick(p)));
            }
        }
        if !some && !self.on_disk {
            all.push(icon(tr("Info"), Icon::Info, 8, Press::Info));
        }
        if !some && self.changeable() {
            all.push(icon(tr("New folder (Ctrl+Shift+N)"), Icon::NewFolder, 6, Press::NewFolder));
        }
        if self.on_disk {
            if !some && self.real_folder() {
                all.push(icon(tr("Open in File Explorer"), Icon::Outside, 7, Press::Explorer));
            }
            all.push(icon(tr("Refresh (F5)"), Icon::Refresh, 9, Press::Refresh));
            // The first of these is what people most likely want.
            let wanted = [
                (tr("Extract"), 92.0, 0, Pick::Extract),
                (tr("Compress"), 106.0, 1, Pick::Compress),
                (tr("Test"), 60.0, 3, Pick::Test),
            ];
            let mut kind = Kind::Primary;
            let mut main = Vec::new();
            for (label, width, rank, p) in wanted {
                if can(p) {
                    main.push(named(label, width, kind, rank, Press::Pick(p)));
                    kind = Kind::Quiet;
                }
            }
            main.reverse();
            all.append(&mut main);
            return all;
        }
        if self.deletable() {
            let look = Look::Both(Icon::Bin);
            all.push(Button { label: tr("Delete archive"), width: 142.0, look, rank: 3, press: Press::DeleteArchive });
        }
        if !Format::is_7z(&self.path) && !some {
            all.push(named(tr("Convert to 7z"), 118.0, Kind::Quiet, 10, Press::Convert));
        }
        if self.editable {
            all.push(named(tr("Add"), 56.0, Kind::Quiet, 5, Press::Add));
        }
        all.push(named(tr("Test"), 60.0, Kind::Quiet, 7, Press::Test));
        if some {
            all.push(named(tr("Extract selected"), 148.0, Kind::Primary, 1, Press::Pick(Pick::Extract)));
        }
        all.push(named(tr("Extract all"), 112.0, if some { Kind::Plain } else { Kind::Primary }, 0, Press::ExtractAll));
        all
    }

    fn path_bar(&mut self, ui: &mut Ui, r: Rect, search: egui::Id, act: &mut Option<Act>) {
        let field = Rect::from_min_max(
            pos2((r.right() - 256.0).max(r.center().x), r.top() + 4.0),
            pos2(r.right() - 16.0, r.bottom() - 8.0),
        );
        let edit = egui::TextEdit::singleline(&mut self.search).id(search).hint_text(tr("Search")).font(font(13.5));
        let edit = edit.align(Align2::LEFT_CENTER).margin(egui::Margin::symmetric(10, 4));
        let edited = ui.put(field, edit);
        edited.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, tr("Search")));
        crate::app::edit_menu(&edited, false);
        if edited.changed() {
            self.stale = true;
            self.selected.clear();
            (self.cursor, self.anchor, self.reveal) = (0, 0, true);
        }
        let up = Rect::from_center_size(pos2(r.left() + 34.0, r.center().y - 2.0), vec2(32.0, 30.0));
        let at_top = self.on_disk && self.path.as_os_str().is_empty();
        let hit = ui.interact(up, ui.scope_id().with("up"), if at_top { Sense::hover() } else { Sense::click() });
        hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !at_top, tr("Up||to the folder above")));
        if !at_top && (hit.hovered() || hit.has_focus()) {
            ui.painter().rect_filled(up, 8.0, theme().hover);
        }
        let (c, stroke) = (up.center(), Stroke::new(1.6, if at_top { theme().line } else { theme().ink }));
        ui.painter().line_segment([c + vec2(0.0, 6.0), c - vec2(0.0, 6.0)], stroke);
        ui.painter().line(vec![c + vec2(-5.0, -1.0), c - vec2(0.0, 6.0), c + vec2(5.0, -1.0)], stroke);
        if hit.on_hover_text(tr("Up one folder (Backspace)")).clicked() {
            return self.up(act);
        }
        let mut x = up.right() + 6.0;
        if !self.search.is_empty() {
            let text = count("{n} results for \"{search}\"", self.rows.len() as u64, &[("search", &self.search)]);
            line(
                &Loud(ui),
                pos2(x + 6.0, r.center().y - 2.0),
                &text,
                font(13.5),
                theme().muted,
                field.left() - x - 20.0,
            );
            return;
        }
        enum To {
            Node(usize),
            Disk(PathBuf),
            /// So many steps out.
            Outside(usize),
            Skipped,
        }
        let mut trail: Vec<(String, To)> = Vec::new();
        if self.on_disk {
            trail.push((tr("This PC").into(), To::Disk(PathBuf::new())));
            let mut parts: Vec<&Path> = self.path.ancestors().filter(|p| !p.as_os_str().is_empty()).collect();
            parts.reverse();
            for p in parts {
                let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
                trail.push((name, To::Disk(p.to_owned())));
            }
        } else {
            let around = self.around();
            let parent = self.home();
            let name = parent.file_name().map_or_else(|| parent.display().to_string(), |n| n.to_string_lossy().into());
            trail.push((name, To::Outside(around.len() + 1)));
            trail.extend(around.iter().enumerate().rev().map(|(i, b)| (b.title(), To::Outside(i + 1))));
            trail.push((self.title(), To::Node(0)));
            trail.extend(
                self.tree.trail(self.folder).into_iter().map(|n| (self.tree.nodes[n].name.clone(), To::Node(n))),
            );
        }
        // Deep paths keep the start and the last two folders.
        if trail.len() > 5 {
            trail.splice(2..trail.len() - 2, [("…".into(), To::Skipped)]);
        }
        let each = ((field.left() - x) / trail.len() as f32 - 30.0).max(30.0);
        let last = trail.len() - 1;
        for (i, (label, to)) in trail.into_iter().enumerate() {
            let at = pos2(x + 6.0, r.center().y - 2.0);
            // The others are buttons, with this as their name.
            let width = match i == last {
                true => line(ui, at, &label, font(13.5), theme().ink, each),
                false => line(ui.painter(), at, &label, font(13.5), theme().muted, each),
            };
            let cell = Rect::from_min_size(pos2(x, at.y - 14.0), vec2(width + 12.0, 28.0));
            x = cell.right() + 12.0;
            if i == last {
                break;
            }
            line(ui.painter(), pos2(x - 9.0, at.y), "›", font(14.0), theme().faint, 12.0);
            if matches!(to, To::Skipped) {
                continue;
            }
            let hit = ui.interact(cell, ui.scope_id().with(("crumb", i)), Sense::click());
            hit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            if hit.hovered() || hit.has_focus() {
                ui.painter().rect_stroke(cell, 7.0, Stroke::new(1.0, theme().faint), StrokeKind::Inside);
            }
            if hit.clicked() {
                match to {
                    To::Node(n) => self.go(n),
                    To::Outside(steps) => *act = Some(Act::Leave(steps)),
                    To::Disk(path) => *act = Some(Act::Visit(path)),
                    To::Skipped => {}
                }
                return;
            }
        }
    }

    fn status_bar(&mut self, ui: &mut Ui, r: Rect, act: &mut Option<Act>) {
        ui.painter().hline(r.x_range(), r.top(), Stroke::new(1.0, theme().line));
        let text = if self.selected.is_empty() {
            count("{n} items", self.rows.len() as u64, &[])
        } else {
            format!("{}  ·  {}", count("{n} items selected", self.selected.len() as u64, &[]), size(self.total()))
        };
        line(ui, pos2(r.left() + 20.0, r.center().y), &text, font(12.5), theme().muted, r.width() / 2.0);
        if self.on_disk || matches!(self.format, Format::SevenZ | Format::Shoko | Format::Iso | Format::Single(_)) {
            return;
        }
        let current = ENCODINGS.iter().find(|e| e.0 == self.encoding).map_or("", |e| tr(e.1));
        let area = Rect::from_min_max(pos2(r.right() - 260.0, r.top() + 1.0), pos2(r.right() - 12.0, r.bottom()));
        ui.scope_builder(
            UiBuilder::new().max_rect(area).layout(egui::Layout::right_to_left(egui::Align::Center)),
            |ui| {
                let text = |t: String| egui::RichText::new(t).size(12.5);
                ui.spacing_mut().interact_size.y = 24.0;
                ui.spacing_mut().button_padding = vec2(8.0, 2.0);
                ui.menu_button(
                    text(fill("File names: {encoding}", &[("encoding", &current)])).color(theme().muted),
                    |ui| {
                        for (encoding, label) in ENCODINGS {
                            if ui.selectable_label(encoding == self.encoding, text(tr(label).into())).clicked() {
                                *act = Some(Act::Encoding(encoding));
                                ui.close();
                            }
                        }
                    },
                )
                .response
                .on_hover_text(tr("Change this if names look garbled"));
            },
        );
    }

    fn sidebar(&mut self, ui: &mut Ui, full: Rect, r: Rect) {
        if self.side_stale {
            self.side_stale = false;
            self.side.clear();
            let mut todo = vec![(0, 0)];
            while let Some((id, depth)) = todo.pop() {
                self.side.push((id, depth));
                if self.expanded.contains(&id) {
                    todo.extend(self.tree.folders(id).into_iter().rev().map(|c| (c, depth + 1)));
                }
            }
        }
        let end = (r.top() + 4.0 + self.side.len() as f32 * 30.0).min(r.bottom());
        scene_below(ui.painter(), full, r.with_min_y(end));
        ui.painter().vline(r.right() - 1.0, r.y_range(), Stroke::new(1.0, theme().line));
        let (mut go, mut flip) = (None, None);
        ui.scope_builder(UiBuilder::new().max_rect(r.shrink2(vec2(8.0, 4.0))).id_salt("side"), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let folders = self.side.len();
            egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, 30.0, folders, |ui, range| {
                voice::list(ui, egui::Role::Tree, tr("Archive||the top folder in it"), folders);
                for (at, &(id, depth)) in range.clone().zip(&self.side[range]) {
                    let node = &self.tree.nodes[id];
                    let (row, hit) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    let label = if id == 0 { tr("Archive||the top folder in it") } else { &node.name };
                    voice::row(ui, &hit, egui::Role::TreeItem, at, id == self.folder, label);
                    background(ui.painter(), row, id == self.folder, hit.hovered(), hit.has_focus());
                    // Very deep folders stop indenting so their names stay visible.
                    let x = row.left() + 8.0 + depth.min(8) as f32 * 14.0;
                    let open = self.expanded.contains(&id);
                    let arrow = Rect::from_center_size(pos2(x + 4.0, row.center().y), vec2(20.0, 30.0));
                    if id != 0 && node.folders {
                        chevron(ui.painter(), arrow.center(), open);
                        if voice::folds(ui, &hit, open)
                            || hit.double_clicked()
                            || hit.interact_pointer_pos().is_some_and(|p| hit.clicked() && arrow.contains(p))
                        {
                            flip = Some(id);
                        }
                    }
                    folder_icon(ui.painter(), pos2(x + 22.0, row.center().y), 1.0);
                    let width = row.right() - x - 42.0;
                    line(ui.painter(), pos2(x + 36.0, row.center().y), label, font(13.0), theme().ink, width);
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

    /// A selection rectangle follows the mouse.
    fn pulling(&self) -> bool {
        self.band.as_ref().is_some_and(|b| b.over.is_none())
    }

    /// Starts the selection rectangle where the mouse was pressed: a place in the window, and in the list.
    fn pull(&mut self, ui: &Ui, id: egui::Id, mouse: Pos2, from: Pos2) {
        let mode = ui.input(|i| Mode::of(i.modifiers.command, i.modifiers.shift));
        self.band = Some(Band::new(id, mouse, mode, from, &mut self.selected));
        self.resting = (self.anchor, self.cursor);
        ui.memory_mut(|m| m.stop_text_input());
    }

    /// Brings the rectangle and the selection in line with the mouse, with the list scrolled to `offset`.
    fn stretch(&mut self, body: Rect, offset: f32) {
        let Some(band) = self.band.as_mut().filter(|b| b.over.is_none()) else { return };
        // Only what is on screen: rows further out get their turn when they scroll in.
        let y = band.mouse.y.clamp(body.top(), (body.bottom() - 1.0).max(body.top())) - body.top() + offset;
        band.stretch(pos2(band.mouse.x - body.left(), y), ROW, &self.rows, &mut self.selected);
        if let Some(ends) = band.ends() {
            (self.anchor, self.cursor) = ends;
        }
    }

    /// Esc puts back what was selected before. Returns where the list scrolls to by itself, with the mouse
    /// past its edge.
    fn steer(&mut self, ui: &Ui, body: Rect, offset: f32) -> Option<f32> {
        let band = self.band.as_mut().filter(|b| b.over.is_none())?;
        let (esc, now) = ui.input(|i| (i.key_pressed(Key::Escape), i.time));
        if esc {
            *self.selected = band.cancel(now);
            (self.anchor, self.cursor) = self.resting;
            return None;
        }
        band.mouse = ui.input(|i| i.pointer.interact_pos()).unwrap_or(band.mouse);
        let past = (band.mouse.y - body.top()).min(0.0) + (band.mouse.y - body.bottom()).max(0.0);
        let end = (self.rows.len() as f32 * ROW - body.height()).max(0.0);
        let to = (offset + speed(past) * ui.input(|i| i.stable_dt).min(0.1)).clamp(0.0, end);
        (to != offset).then(|| {
            ui.ctx().request_repaint();
            to
        })
    }

    fn draw_band(&mut self, ui: &Ui, body: Rect, offset: f32) {
        const FADE: f64 = 0.14;
        let Some(band) = &mut self.band else { return };
        let now = ui.input(|i| i.time);
        if band.over.is_none() && ui.ctx().dragged_id() != Some(band.id) {
            band.over = Some(now);
        }
        let left = band.over.map_or(1.0, |at| 1.0 - (now - at) / FADE) as f32;
        if left <= 0.0 {
            self.band = None;
            return;
        }
        if band.over.is_some() {
            ui.ctx().request_repaint();
        }
        let seen = body.expand2(vec2(8.0, 0.0));
        // The far end of a long one is cut off just out of sight.
        let rect = band.rect().translate(body.min.to_vec2() - vec2(0.0, offset)).intersect(seen.expand(20.0));
        let (p, t) = (ui.painter().with_clip_rect(seen), theme());
        p.rect_filled(rect, 4.0, alpha(t.accent_ink, left * if t.dark { 0.13 } else { 0.11 }));
        p.rect_stroke(rect, 4.0, Stroke::new(1.0, alpha(t.accent_ink, left * 0.85)), StrokeKind::Inside);
    }

    fn list(&mut self, ui: &mut Ui, full: Rect, r: Rect, act: &mut Option<Act>) {
        // Columns from the right edge: size, then date when there is room.
        let dates = r.width() > 520.0;
        let size_right = if dates { r.right() - 170.0 } else { r.right() - 20.0 };
        let name_end = size_right - 96.0;
        let head = Rect::from_min_size(r.min, vec2(r.width(), 28.0));
        let mut columns = vec![
            (Sort::Name, tr("Name"), pos2(r.left() + 42.0, head.center().y), Align2::LEFT_CENTER),
            (Sort::Size, tr("Size"), pos2(size_right, head.center().y), Align2::RIGHT_CENTER),
        ];
        if dates {
            columns.push((
                Sort::Modified,
                tr("Modified||the date"),
                pos2(size_right + 32.0, head.center().y),
                Align2::LEFT_CENTER,
            ));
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
            let galley = ui.painter().layout_no_wrap(text, font(12.5), if on { theme().ink } else { theme().muted });
            let rect = align.anchor_size(at, galley.size());
            ui.painter().galley(rect.min, galley, theme().ink);
            let hit = ui.interact(rect.expand2(vec2(10.0, 6.0)), ui.scope_id().with(("sort", label)), Sense::click());
            hit.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::Role::Button,
                    true,
                    on,
                    fill("Sort by {column}", &[("column", &label)]),
                )
            });
            if hit.has_focus() {
                ui.painter().rect_stroke(
                    rect.expand(4.0),
                    4.0,
                    Stroke::new(1.0, theme().accent_ink),
                    StrokeKind::Outside,
                );
            }
            if hit.clicked() {
                // Big and new first is what people look for.
                self.reverse = if on { !self.reverse } else { sort != Sort::Name };
                self.sort = sort;
                self.arrange();
            }
        }
        let body = Rect::from_min_max(head.left_bottom(), r.max);
        let end = (body.top() + self.rows.len() as f32 * ROW).min(body.bottom());
        scene_below(ui.painter(), full, body.with_min_y(end).expand2(vec2(8.0, 0.0)));
        // What no row takes: below the last one, and a little beside them.
        let ground =
            ui.interact(body.expand2(vec2(8.0, 0.0)), ui.scope_id().with("ground"), Sense::CLICK | Sense::DRAG);
        self.empty_menu(&ground, act);
        if ground.clicked() && !ui.input(|i| i.modifiers.command || i.modifiers.shift) {
            self.selected.clear();
            ui.memory_mut(|m| m.stop_text_input());
        }
        let kept = ui.scope_id().with("offset");
        let mut offset = if self.rows.is_empty() { 0.0 } else { ui.data(|d| d.get_temp(kept)).unwrap_or(0.0) };
        if ground.drag_started_by(PointerButton::Primary)
            && let Some(at) = ui.input(|i| i.pointer.press_origin())
        {
            self.pull(ui, ground.id, at, at - body.min.to_vec2() + vec2(0.0, offset));
        }
        let steer = self.steer(ui, body, offset);
        self.stretch(body, steer.unwrap_or(offset));
        if self.rows.is_empty() {
            self.draw_band(ui, body, 0.0);
            let text = if self.search.is_empty() { tr("This folder is empty") } else { tr("Nothing matches") };
            centered(&Loud(ui), body.center(), text, font(14.0), theme().muted, body.width());
            return;
        }
        let (mut click, mut open, mut pick, mut drag) = (None, None, None, false);
        let (pulling, mut pull) = (self.pulling(), None);
        ui.scope_builder(UiBuilder::new().max_rect(body).id_salt("list"), |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let mut area = egui::ScrollArea::vertical().auto_shrink(false).id_salt("rows");
            if std::mem::take(&mut self.reveal) {
                let y = self.cursor as f32 * ROW;
                area = area.vertical_scroll_offset(offset.clamp((y + ROW - body.height()).max(0.0).min(y), y));
            } else if let Some(to) = steer {
                area = area.vertical_scroll_offset(to);
            }
            let shown = area.show_rows(ui, ROW, self.rows.len(), |ui, range| {
                voice::list(ui, egui::Role::ListBox, &self.title(), self.rows.len());
                for row in range {
                    let id = self.rows[row];
                    let node = &self.tree.nodes[id];
                    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
                    let hit = ui.interact(rect, ui.scope_id().with(("row", id)), Sense::CLICK | Sense::DRAG);
                    let chosen = self.selected.contains(&id);
                    let p = ui.painter();
                    background(p, rect, chosen, hit.hovered() && !pulling, false);
                    let y = rect.center().y;
                    if node.is_dir {
                        folder_icon(p, pos2(rect.left() + 20.0, y), 1.15);
                    } else if Format::is_known(Path::new(&node.name)) {
                        let icon = Rect::from_center_size(pos2(rect.left() + 20.0, y), vec2(16.0, 16.0));
                        Chest::default().paint(p, icon);
                    } else {
                        file_icon(p, pos2(rect.left() + 20.0, y));
                    }
                    let x = rect.left() + 42.0;
                    let mut room = name_end - x;
                    let tag = if node.blocked {
                        tr("blocked||a file")
                    } else if node.encrypted && self.password.is_none() {
                        tr("locked")
                    } else {
                        ""
                    };
                    if voice::listening(ui) {
                        let kind = if node.is_dir { tr("Folder") } else { "" };
                        let big = if self.on_disk && node.is_dir { String::new() } else { size(node.size) };
                        let at = match self.search.is_empty() || node.parent == 0 {
                            true => String::new(),
                            false => self.tree.path(node.parent),
                        };
                        let parts = [&node.name, kind, tag, &big, &words::moment(&node.modified), &at];
                        let parts: Vec<&str> = parts.into_iter().filter(|s| !s.is_empty()).collect();
                        voice::row(ui, &hit, egui::Role::ListBoxOption, row, chosen, &parts.join(", "));
                        if row == self.cursor {
                            voice::here(ui, hit.id);
                        }
                    }
                    // English fits into what was always kept free for it.
                    let words = p.layout_no_wrap(tag.to_owned(), font(12.0), theme().accent_ink).size().x;
                    let words = if words::lang() == words::Lang::En { 60.0 } else { words.max(60.0) + 1.0 };
                    if !tag.is_empty() {
                        room -= words + 4.0;
                    }
                    let used = line(
                        p,
                        pos2(x, y),
                        &node.name,
                        font(14.0),
                        if node.blocked { theme().faint } else { theme().ink },
                        room,
                    );
                    let mut name_right = x + used;
                    if !tag.is_empty() {
                        name_right += 10.0;
                        name_right += line(p, pos2(name_right, y), tag, font(12.0), theme().accent_ink, words);
                    } else if !self.search.is_empty() && node.parent != 0 {
                        let at = self.tree.path(node.parent);
                        if room - used > 60.0 {
                            line(p, pos2(x + used + 12.0, y), &at, font(12.0), theme().faint, room - used - 12.0);
                        }
                    }
                    p.text(
                        pos2(size_right, y),
                        Align2::RIGHT_CENTER,
                        if self.on_disk && node.is_dir { String::new() } else { size(node.size) },
                        font(13.0),
                        theme().muted,
                    );
                    if dates {
                        p.text(
                            pos2(size_right + 32.0, y),
                            Align2::LEFT_CENTER,
                            words::moment(&node.modified),
                            font(13.0),
                            theme().muted,
                        );
                    }
                    if hit.double_clicked() {
                        open = Some(id);
                    } else if hit.clicked() || (hit.secondary_clicked() && !chosen) {
                        click = Some(row);
                    } else if hit.drag_started_by(PointerButton::Primary) {
                        // Like in File Explorer: the icon and the name are the file, the rest of the row is
                        // empty space. All of a selected row is the file, so a whole selection is easy to
                        // grab, unless Ctrl or Shift says this is about selecting.
                        let (at, more) =
                            ui.input(|i| (i.pointer.press_origin(), i.modifiers.command || i.modifiers.shift));
                        match at.filter(|at| at.x > name_right + 8.0 && (!chosen || more)) {
                            Some(at) => {
                                pull =
                                    Some((hit.id, at, pos2(at.x - body.left(), at.y - rect.top() + row as f32 * ROW)))
                            }
                            None => (drag, click) = (true, (!chosen).then_some(row)),
                        }
                    }
                    let mut menu = egui::Popup::context_menu(&hit);
                    let keys = self.menu.filter(|m| m.0 == row && !hit.secondary_clicked());
                    let new = keys.is_some_and(|m| m.1);
                    if keys.is_some() {
                        menu = menu.at_position(pos2(x, y));
                    }
                    if new {
                        menu = menu.open_memory(egui::SetOpenCommand::Bool(true));
                    }
                    let shown = menu.show(|ui| {
                        ui.set_min_width(170.0);
                        for (i, (label, p)) in self.picks().into_iter().enumerate() {
                            let button = ui.button(label);
                            if new && i == 0 {
                                button.request_focus();
                            }
                            if button.clicked() {
                                pick = Some(p);
                                ui.close();
                            }
                        }
                    });
                    if self.menu.is_some_and(|m| m.0 == row) {
                        self.menu = keys.filter(|_| shown.is_some()).map(|_| (row, false));
                    }
                }
            });
            offset = shown.state.clamped_offset().y;
            ui.data_mut(|d| d.insert_temp(kept, offset));
        });
        if let Some((id, at, from)) = pull {
            self.pull(ui, id, at, from);
            ui.ctx().request_repaint();
        }
        // Again, because the mouse wheel may have moved the list.
        self.stretch(body, offset);
        self.draw_band(ui, body, offset);
        if let Some(row) = click {
            let (ctrl, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
            self.select(row, ctrl && !drag, shift && !drag);
            ui.memory_mut(|m| m.stop_text_input());
        }
        if let Some(id) = open {
            self.activate(id, act);
        }
        if let Some(pick) = pick {
            self.run(pick, act);
        }
        if drag {
            *act = Some(Act::Take { drag: true });
        }
    }

    /// What to unpack, and where the result lands, to open one file. An archive in parts brings all of them.
    pub fn peek(&self, id: usize, into: &Path) -> (PathBuf, Selection) {
        let skip = self.tree.trail(id).len() - 1;
        let node = &self.tree.nodes[id];
        let key = |name: &str| Format::first_part(Path::new(name)).to_string_lossy().to_lowercase();
        let mut names = HashSet::from([self.tree.path(id)]);
        if Format::is_known(Path::new(&node.name)) {
            let set = key(&node.name);
            let others = self.tree.nodes[node.parent].children.iter().copied();
            let others = others.filter(|&i| !self.tree.nodes[i].is_dir && !self.tree.nodes[i].blocked);
            names.extend(others.filter(|&i| key(&self.tree.nodes[i].name) == set).map(|i| self.tree.path(i)));
        }
        (into.join(&node.name), Selection { names, skip })
    }

    /// What `selection` has at its top: names, and whether each is a folder. Not what is blocked: such a
    /// name can point anywhere on the PC, and these become files.
    pub fn tops(&self, selection: &Selection) -> HashMap<String, bool> {
        let mut tops = HashMap::new();
        for id in self.selected.iter() {
            let trail = self.tree.trail(*id);
            if let Some(&top) = trail.get(selection.skip).filter(|&&top| !self.tree.nodes[top].blocked) {
                tops.insert(self.tree.nodes[top].name.clone(), self.tree.nodes[top].is_dir);
            }
        }
        tops
    }

    /// Whether the archive has something else with the same name right beside this. A file is handed over by its
    /// name, so nobody could say which of them comes out.
    pub fn twin(&self, id: usize) -> bool {
        let node = &self.tree.nodes[id];
        let beside = self.tree.nodes[node.parent].children.iter().filter(|&&i| i != id).map(|&i| &self.tree.nodes[i]);
        !self.on_disk && beside.into_iter().any(|n| !n.blocked && n.name == node.name)
    }

    /// Whether the archive has something else with the same name as one of `tops`. Both would come out.
    pub fn twice(&self, selection: &Selection) -> bool {
        let top = |id: &usize| self.tree.trail(*id).get(selection.skip).copied();
        let tops: HashSet<usize> = self.selected.iter().filter_map(top).collect();
        let folders: HashSet<usize> = tops.iter().map(|&t| self.tree.nodes[t].parent).collect();
        let wanted: HashSet<&str> = tops.iter().map(|&t| self.tree.nodes[t].name.as_str()).collect();
        let there = folders.iter().flat_map(|&f| &self.tree.nodes[f].children).map(|&i| &self.tree.nodes[i]);
        there.filter(|n| !n.blocked && wanted.contains(n.name.as_str())).count() > wanted.len()
    }
}

/// A line in a right-click menu. `keys` does the same without the menu.
pub fn menu_item<T>(ui: &mut Ui, label: &str, keys: &str, picked: &mut Option<T>, what: T) {
    ui.set_min_width(170.0);
    if ui.add(egui::Button::new(label).shortcut_text(words::keys(keys))).clicked() {
        *picked = Some(what);
        ui.close();
    }
}

fn background(p: &Painter, rect: Rect, chosen: bool, hover: bool, focus: bool) {
    let rect = rect.shrink2(vec2(0.0, 1.0));
    if chosen || hover {
        p.rect_filled(rect, 7.0, if chosen { theme().accent_soft } else { theme().surface });
    }
    if focus {
        p.rect_stroke(rect, 7.0, Stroke::new(1.0, theme().accent_ink), StrokeKind::Inside);
    }
}

fn chevron(p: &Painter, c: egui::Pos2, open: bool) {
    let turn = |x: f32, y: f32| if open { c + vec2(-y, x) } else { c + vec2(x, y) };
    p.line(vec![turn(-1.5, -3.5), turn(2.0, 0.0), turn(-1.5, 3.5)], Stroke::new(1.4, theme().muted));
}

fn folder_icon(p: &Painter, c: egui::Pos2, s: f32) {
    let color = mix(theme().paper, theme().chest, if theme().dark { 0.28 } else { 0.6 });
    p.rect_filled(Rect::from_min_size(c + vec2(-8.0, -6.5) * s, vec2(7.5, 4.0) * s), 1.5, mix(color, theme().bg, 0.25));
    p.rect_filled(Rect::from_min_size(c + vec2(-8.0, -4.5) * s, vec2(16.0, 11.0) * s), 2.0, color);
}

fn file_icon(p: &Painter, c: egui::Pos2) {
    let page = Rect::from_center_size(c, vec2(12.0, 16.0));
    p.rect_filled(page, 2.0, mix(theme().bg, theme().paper, 0.2));
    p.rect_stroke(page, 2.0, Stroke::new(1.0, theme().faint), StrokeKind::Inside);
    for y in [-2.5, 0.5, 3.5] {
        p.hline(c.x - 3.0..=c.x + 3.0, c.y + y, Stroke::new(1.0, theme().muted));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// In the narrowest window, a selected zip can still be unpacked and deleted.
    #[test]
    fn delete_fits_in_a_narrow_window() {
        let entry =
            EntryInfo { name: "a.zip".into(), size: 1, packed: None, modified: None, is_dir: false, encrypted: false };
        let mut b = Browser::folder(PathBuf::from("C:\\Downloads"), Tree::new(&[entry]));
        b.selected = HashSet::from([1]).into();
        let labels: Vec<_> = fitting(b.buttons(), 560.0 - 60.0 - 64.0 - 130.0).iter().map(|b| b.label).collect();
        assert!(labels.contains(&"Extract") && labels.contains(&"Delete (Del)"), "{labels:?}");
        b.path = PathBuf::new();
        assert!(!b.picks().iter().any(|p| p.0 == "Delete" || p.0 == "Rename"), "never a drive");
    }

    /// A zip with `../evil` in it: dragging everything out must not touch that name.
    #[test]
    fn blocked_names_are_never_dragged_out() {
        let entry = |name: &str| EntryInfo {
            name: name.into(),
            size: 1,
            packed: None,
            modified: None,
            is_dir: false,
            encrypted: false,
        };
        let mut b = Browser::folder(
            PathBuf::new(),
            Tree::new(&[entry("good.txt"), entry("../evil"), entry("C:/evil"), entry("//host/evil")]),
        );
        *b.selected = (1..b.tree.nodes.len()).collect();
        let tops = b.tops(&Selection { names: HashSet::new(), skip: 0 });
        assert_eq!(tops.into_keys().collect::<Vec<_>>(), ["good.txt"]);
    }

    /// The list without a window: mouse and keys go in, the selection comes out.
    struct Hands {
        ctx: egui::Context,
        b: Browser,
        time: f64,
        act: Option<Act>,
        /// The next frame comes by itself.
        again: bool,
    }

    /// On a short name, and beside it.
    const NAME: f32 = 60.0;
    const BESIDE: f32 = 400.0;

    #[test]
    fn names_that_are_there_twice() {
        let entry = |name: &str| EntryInfo {
            name: name.into(),
            size: 1,
            packed: None,
            modified: None,
            is_dir: false,
            encrypted: false,
        };
        // `tar` adds a newer version of a file behind the old one.
        let tree = Tree::new(&["notes.txt", "a/b.txt", "a/c.txt", "b.txt", "notes.txt"].map(entry));
        let mut b = Browser::folder(PathBuf::from("C:\\Made up"), tree);
        for (id, twice) in
            (1..b.tree.nodes.len()).map(|id| (id, b.tree.nodes[id].name == "notes.txt")).collect::<Vec<_>>()
        {
            b.selected = HashSet::from([id]).into();
            let skip = b.tree.trail(id).len() - 1;
            assert_eq!(b.twice(&Selection { names: HashSet::new(), skip }), twice, "{id}");
        }
    }

    impl Hands {
        fn new(files: usize) -> Hands {
            let entry = |i| EntryInfo {
                name: format!("{i}.txt"),
                size: 1,
                packed: None,
                modified: None,
                is_dir: false,
                encrypted: false,
            };
            let ctx = egui::Context::default();
            install(&ctx, 0);
            let b = Browser::folder(PathBuf::from("C:\\Made up"), Tree::flat((0..files).map(entry).collect()));
            let mut hands = Hands { ctx, b, time: 0.0, act: None, again: false };
            hands.frame(vec![]);
            hands.frame(vec![]);
            hands
        }
        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 1.0 / 60.0;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 600.0)));
            let input = egui::RawInput { screen_rect, time: Some(self.time), events, ..Default::default() };
            let (b, act) = (&mut self.b, &mut self.act);
            let mut out = self.ctx.run_ui(input, |ui| *act = b.ui(ui, true).or(act.take()));
            out.textures_delta.clear();
            self.again = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero();
        }
        fn hold(&mut self, modifiers: egui::Modifiers) {
            self.frame(vec![egui::Event::ModifiersChanged(modifiers)]);
        }
        fn button(&mut self, pos: Pos2, pressed: bool) {
            let modifiers = self.ctx.input(|i| i.modifiers);
            let button = PointerButton::Primary;
            self.frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton { pos, button, pressed, modifiers },
            ]);
        }
        fn to(&mut self, pos: Pos2) {
            self.frame(vec![egui::Event::PointerMoved(pos)]);
        }
        fn pull(&mut self, from: Pos2, to: Pos2) {
            self.time += 1.0;
            self.to(from);
            self.button(from, true);
            self.to(from + (to - from) * 0.5);
            self.to(to);
        }
        fn drag(&mut self, from: Pos2, to: Pos2) {
            self.pull(from, to);
            self.button(to, false);
        }
        fn click(&mut self, at: Pos2) {
            self.time += 1.0;
            self.to(at);
            self.button(at, true);
            self.button(at, false);
        }
        fn key(&mut self, key: Key) {
            let modifiers = self.ctx.input(|i| i.modifiers);
            self.frame(vec![egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }]);
        }
        fn selected(&self) -> Vec<usize> {
            let mut rows: Vec<_> =
                (0..self.b.rows.len()).filter(|&r| self.b.selected.contains(&self.b.rows[r])).collect();
            rows.sort();
            rows
        }
    }

    /// The middle of a row, with the list at its top.
    fn at(x: f32, row: usize) -> Pos2 {
        pos2(x, 64.0 + 44.0 + 28.0 + (row as f32 + 0.5) * ROW)
    }

    #[test]
    fn a_rectangle_selects() {
        let mut h = Hands::new(6);
        h.pull(at(BESIDE, 1), at(NAME, 3));
        assert_eq!(h.selected(), [1, 2, 3], "already before the button is up");
        h.button(at(NAME, 2), false);
        assert_eq!(h.selected(), [1, 2], "where it was let go counts");
        h.to(at(NAME, 5));
        assert_eq!(h.selected(), [1, 2]);
        // From the empty space below the list, and from the edge beside it.
        h.drag(at(NAME, 9), at(BESIDE, 4));
        assert_eq!(h.selected(), [4, 5]);
        h.drag(at(3.0, 0), at(NAME, 1));
        assert_eq!(h.selected(), [0, 1]);
        assert!(h.act.is_none());
        // Shift and the arrow keys go on from its end.
        h.hold(egui::Modifiers::SHIFT);
        h.key(Key::ArrowDown);
        assert_eq!(h.selected(), [0, 1, 2]);
    }

    #[test]
    fn ctrl_and_shift_keep_what_was_selected() {
        let mut h = Hands::new(8);
        h.drag(at(BESIDE, 0), at(BESIDE, 2));
        h.hold(egui::Modifiers::SHIFT);
        h.drag(at(BESIDE, 5), at(BESIDE, 6));
        assert_eq!(h.selected(), [0, 1, 2, 5, 6]);
        h.hold(egui::Modifiers::CTRL | egui::Modifiers::COMMAND);
        h.pull(at(BESIDE, 2), at(BESIDE, 5));
        assert_eq!(h.selected(), [0, 1, 3, 4, 6], "also from a selected row");
        // Ctrl up first, then the mouse.
        h.hold(egui::Modifiers::NONE);
        h.button(at(BESIDE, 5), false);
        assert_eq!(h.selected(), [0, 1, 3, 4, 6]);
        assert!(h.act.is_none());
    }

    #[test]
    fn files_are_still_dragged_by_their_name() {
        let mut h = Hands::new(6);
        h.drag(at(NAME, 2), at(NAME, 4));
        assert_eq!(h.selected(), [2]);
        assert!(matches!(h.act.take(), Some(Act::Take { drag: true })));
        // A whole selection, from anywhere on it.
        h.drag(at(BESIDE, 3), at(BESIDE, 5));
        h.drag(at(BESIDE, 4), at(BESIDE, 0));
        assert_eq!(h.selected(), [3, 4, 5]);
        assert!(matches!(h.act.take(), Some(Act::Take { drag: true })));
    }

    #[test]
    fn clicks_still_work() {
        let mut h = Hands::new(6);
        h.click(at(BESIDE, 3));
        assert_eq!(h.selected(), [3], "beside the name too");
        h.hold(egui::Modifiers::CTRL | egui::Modifiers::COMMAND);
        h.click(at(BESIDE, 9));
        assert_eq!(h.selected(), [3]);
        h.hold(egui::Modifiers::NONE);
        h.click(at(BESIDE, 9));
        assert!(h.selected().is_empty(), "a click on nothing");
        h.click(at(BESIDE, 1));
        h.button(at(BESIDE, 1), true);
        h.button(at(BESIDE, 1), false);
        assert!(matches!(h.act, Some(Act::Visit(_))), "a double click opens");
    }

    #[test]
    fn esc_puts_the_selection_back() {
        let mut h = Hands::new(6);
        h.b.search = "txt".into();
        h.b.stale = true;
        h.click(at(BESIDE, 4));
        h.pull(at(BESIDE, 0), at(BESIDE, 2));
        assert_eq!(h.selected(), [0, 1, 2]);
        h.key(Key::Escape);
        assert_eq!((h.selected(), h.b.search.as_str()), (vec![4], "txt"));
        h.to(at(BESIDE, 5));
        h.button(at(BESIDE, 5), false);
        assert_eq!(h.selected(), [4], "until the next press");
        h.key(Key::ArrowDown);
        assert_eq!(h.selected(), [5], "the keyboard goes on from there");
    }

    /// Sorting and clearing the search move the files. What the keyboard does next still starts at the same one.
    #[test]
    fn the_keyboard_follows_its_file() {
        let mut h = Hands::new(5);
        // The biggest first: 0.txt, which is on top, goes to the end.
        (0..5).for_each(|i| h.b.tree.nodes[i + 1].size = 10 + i as u64);
        h.click(at(NAME, 0));
        let head = pos2(1000.0 - 8.0 - 170.0 - 12.0, 64.0 + 44.0 + 14.0);
        h.click(head);
        h.frame(vec![]);
        assert_eq!((h.b.sort, h.selected()), (Sort::Size, vec![4]));
        h.hold(egui::Modifiers::SHIFT);
        h.click(at(NAME, 3));
        assert_eq!(h.selected(), [3, 4], "the first file and its neighbour");
        h.hold(egui::Modifiers::NONE);
        h.click(at(NAME, 4));
        h.click(head);
        h.frame(vec![]);
        assert_eq!(h.b.step(1).map(|id| h.b.tree.nodes[id].name.as_str()), Some("1.txt"), "in quick look too");

        let mut h = Hands::new(5);
        h.b.search = "3".into();
        h.b.stale = true;
        h.click(at(BESIDE, 0));
        h.key(Key::Escape);
        h.key(Key::ArrowDown);
        assert_eq!(h.selected(), [3]);
    }

    #[test]
    fn a_changed_selection_is_added_up_again() {
        let mut b = Hands::new(3).b;
        (1..4).for_each(|i| b.tree.nodes[i].size = i as u64);
        *b.selected = HashSet::from([1, 2]);
        assert_eq!((b.total(), b.total(), b.all_archives()), (3, 3, false));
        b.selected.insert(3);
        assert_eq!(b.total(), 6);
        b.selected.clear();
        assert_eq!((b.total(), b.all_archives()), (0, false));
    }

    /// An archive that was changed is read again, and the next of the results is still there.
    #[test]
    fn a_changed_archive_keeps_its_order_and_search() {
        let entry = |name: &str| EntryInfo {
            name: name.into(),
            size: 1,
            packed: None,
            modified: None,
            is_dir: false,
            encrypted: false,
        };
        let read = |names: &[&str]| {
            let entries = names.iter().map(|n| entry(n)).collect();
            let listing = Listing { format: Format::Zip, instant: true, editable: true, entries };
            Browser::new(PathBuf::from("C:\\made up.zip"), listing, ExtractOptions::default())
        };
        let mut old = read(&["sub/1.tmp", "sub/2.tmp", "sub/b.txt"]);
        old.go(1);
        (old.search, old.sort, old.reverse) = (".tmp".into(), Sort::Modified, true);
        for back in ["", "sub"] {
            let mut new = read(&["sub/2.tmp", "sub/b.txt"]);
            new.look_like(&old);
            new.back(back);
            assert_eq!((new.search.as_str(), new.sort, new.reverse), (".tmp", Sort::Modified, true), "{back}");
            assert_eq!(new.folder, usize::from(!back.is_empty()));
        }
        let mut other = Browser::folder(PathBuf::from("C:\\other"), Tree::new(&[]));
        other.look_like(&old);
        assert!(other.search.is_empty());
    }

    #[test]
    fn an_empty_folder_is_fine() {
        let mut h = Hands::new(0);
        h.drag(at(NAME, 1), at(BESIDE, 4));
        h.click(at(NAME, 1));
        assert!(h.selected().is_empty() && h.act.is_none());
    }

    /// Past the edge the list moves by itself, and the rows that are out of sight stay selected.
    #[test]
    fn scrolls_through_a_long_list() {
        let mut h = Hands::new(50_000);
        h.pull(at(BESIDE, 3), pos2(BESIDE, 900.0));
        assert!(h.again, "keeps going while the mouse is still");
        // Windows says this when the mouse leaves the window.
        h.frame(vec![egui::Event::PointerGone]);
        let start = std::time::Instant::now();
        for _ in 0..600 {
            h.frame(vec![]);
        }
        println!("{:?} a frame", start.elapsed() / 600);
        let far = h.selected();
        assert!(far.len() > 1000, "{} rows", far.len());
        assert_eq!(far, (3..3 + far.len()).collect::<Vec<_>>());
        // Back over the list it rests, and the wheel still works.
        h.to(at(BESIDE, 5));
        let resting = h.selected().len();
        h.frame(vec![]);
        (0..60).for_each(|_| h.frame(vec![]));
        assert_eq!((h.selected().len(), h.again), (resting, false), "nothing is drawn for nothing");
        assert!(resting < far.len() && resting > 1000);
        for _ in 0..1200 {
            h.to(pos2(BESIDE, -300.0));
        }
        assert_eq!(h.selected(), [0, 1, 2, 3], "all the way up, past where it began");
        h.button(pos2(BESIDE, -300.0), false);
        assert_eq!(h.selected(), [0, 1, 2, 3]);
    }
}
