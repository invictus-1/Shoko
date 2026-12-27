// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What a screen reader is told of the window, and that it can press nothing a mouse couldn't.

use super::*;
use egui::accesskit::{Action, ActionRequest, Live, Node, NodeId, Role, TreeId, TreeUpdate};

struct Told(TreeUpdate);

impl Told {
    /// Name, or the words of a text.
    fn name(n: &Node) -> &str {
        n.label().or(n.value()).unwrap_or_default()
    }
    fn find(&self, role: Role, name: &str) -> Option<&(NodeId, Node)> {
        self.0.nodes.iter().find(|(_, n)| n.role() == role && Told::name(n) == name)
    }
    fn get(&self, role: Role, name: &str) -> &(NodeId, Node) {
        let all = || self.0.nodes.iter().map(|(_, n)| (n.role(), Told::name(n))).collect::<Vec<_>>();
        self.find(role, name).unwrap_or_else(|| panic!("no {role:?} {name}: {:#?}", all()))
    }
    fn all(&self, role: Role) -> Vec<&Node> {
        self.0.nodes.iter().map(|n| &n.1).filter(|n| n.role() == role).collect()
    }
    fn loud(&self) -> Vec<&str> {
        self.0.nodes.iter().filter(|(_, n)| n.live() == Some(Live::Assertive)).map(|(_, n)| Told::name(n)).collect()
    }
    fn focus(&self) -> &Node {
        &self.0.nodes.iter().find(|n| n.0 == self.0.focus).unwrap().1
    }
}

impl Desk {
    fn told_after(&mut self, events: Vec<egui::Event>) -> Told {
        self.ctx.enable_accesskit();
        let input = egui::RawInput { events, ..self.input(false) };
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(input, |ui| {
            app.logic(ui.ctx(), frame);
            app.ui(ui, frame);
        });
        out.textures_delta.clear();
        let told = Told(out.platform_output.accesskit_update.unwrap());
        for (_, n) in &told.0.nodes {
            // Whatever Tab reaches has a name, and is of some kind.
            let fine = n.role() != Role::Unknown && !Told::name(n).is_empty();
            assert!(!n.supports_action(Action::Focus) || fine, "{n:?}");
        }
        told
    }
    /// Twice: an area takes one frame to find its size, and isn't seen in it.
    fn told(&mut self) -> Told {
        self.told_after(vec![]);
        self.told_after(vec![])
    }
    fn press(&mut self, target_node: NodeId, action: Action) -> Told {
        let request = ActionRequest { action, target_tree: TreeId::ROOT, target_node, data: None };
        self.told_after(vec![egui::Event::AccessKitActionRequest(request)]);
        self.told()
    }
}

#[test]
fn the_first_page_has_words_and_buttons() {
    let mut d = Desk::new(false);
    let t = d.told();
    assert!(!t.all(Role::Heading).is_empty() && !t.all(Role::Label).is_empty());
    let settings = t.get(Role::Button, tr("Settings")).0;
    let t = d.press(settings, Action::Click);
    assert!(d.app.page);
    t.get(Role::Heading, tr("Settings"));
    // Choices say what they are about, and which one it is.
    for name in [tr("Format"), tr("Aim for")] {
        let group = &t.get(Role::RadioGroup, name).1;
        let kids = group.children().iter().map(|k| &t.0.nodes.iter().find(|n| n.0 == *k).unwrap().1);
        assert_eq!(kids.filter(|n| n.toggled() == Some(egui::accesskit::Toggled::True)).count(), 1);
    }
}

#[test]
fn the_files_are_a_list() {
    let mut d = Desk::new(false);
    for name in ["a.txt", "b.txt", "c.txt"] {
        d.file(name);
    }
    std::fs::create_dir(d.dir.join("deep")).unwrap();
    d.open(d.dir.clone());
    let t = d.told();
    let list = t.all(Role::ListBox);
    assert!(list.len() == 1 && list[0].size_of_set() == Some(4) && list[0].is_multiselectable());
    let rows = t.all(Role::ListBoxOption);
    assert_eq!(rows.len(), 4);
    assert!(Told::name(rows[0]).contains("deep") || rows.iter().any(|r| Told::name(r).starts_with("deep, Folder")));
    let row = |t: &Told, name: &str| {
        let found = t.0.nodes.iter().find(|(_, n)| n.role() == Role::ListBoxOption && Told::name(n).starts_with(name));
        found.unwrap().clone()
    };
    let (b, node) = row(&t, "b.txt");
    assert_eq!(node.is_selected(), Some(false));
    // With its size and date, as they are painted.
    assert!(Told::name(&node).matches(", ").count() >= 2, "{}", Told::name(&node));
    let t = d.press(b, Action::Click);
    assert_eq!(row(&t, "b.txt").1.is_selected(), Some(true));
    // The keyboard is on that row, and goes along with the arrow keys.
    assert!(Told::name(t.focus()).starts_with("b.txt"));
    d.key(Key::ArrowDown);
    let t = d.told();
    assert!(Told::name(t.focus()).starts_with("c.txt") && t.focus().is_selected() == Some(true));
    assert_eq!(row(&t, "b.txt").1.is_selected(), Some(false));
}

/// No mouse reaches what is behind a question, and egui alone would let a reader press it.
#[test]
fn the_menu_key_opens_the_menu_of_a_file() {
    let mut d = Desk::new(false);
    for name in ["a.txt", "b.txt"] {
        d.file(name);
    }
    d.open(d.dir.clone());
    let key = |key, modifiers| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
    let menu = |t: &Told| t.find(Role::Button, tr("Show in File Explorer")).is_some();
    // Nothing is chosen yet, so there is no file it could be about.
    d.key(Key::Menu);
    assert!(!menu(&d.told()));
    for (k, modifiers) in [(Key::Menu, egui::Modifiers::NONE), (Key::F10, egui::Modifiers::SHIFT)] {
        d.key(Key::ArrowDown);
        let at = Told::name(d.told().focus()).to_owned();
        assert!(at.contains(".txt"), "{at}");
        d.told_after(vec![egui::Event::ModifiersChanged(modifiers), key(k, modifiers)]);
        let t = d.told();
        assert!(menu(&t), "{k:?}");
        assert_eq!(Told::name(t.focus()), tr("Open"));
        // The arrow keys belong to the menu, and Esc closes only that.
        d.told_after(vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE)]);
        d.key(Key::ArrowDown);
        assert_ne!(Told::name(d.told().focus()), tr("Open"));
        d.key(Key::Escape);
        let t = d.told();
        assert!(!menu(&t));
        assert_eq!((Told::name(t.focus()), t.focus().is_selected()), (at.as_str(), Some(true)));
    }
}

#[test]
fn a_question_covers_the_window() {
    let mut d = Desk::new(false);
    let t = d.told();
    let (settings, new) = (t.get(Role::Button, tr("Settings")).0, t.get(Role::Button, tr("New archive")).0);
    let t = d.press(new, Action::Click);
    assert!(d.app.dialog.is_some());
    let (id, dialog) = t.get(Role::Dialog, tr("New archive"));
    assert!(dialog.is_modal() && t.0.focus == *id);
    assert!(t.find(Role::Button, tr("Settings")).is_none());
    t.get(Role::TextInput, tr("Name"));
    let t = d.press(settings, Action::Click);
    assert!(!d.app.page && d.app.dialog.is_some());
    // Its own buttons work.
    let cancel = t.get(Role::Button, tr("Cancel")).0;
    let t = d.press(cancel, Action::Click);
    assert!(d.app.dialog.is_none());
    t.get(Role::Button, tr("Settings"));
}

/// A press that was meant for something that is gone by now does nothing.
#[test]
fn a_late_press_is_none() {
    let mut d = Desk::new(false);
    let settings = d.told().get(Role::Button, tr("Settings")).0;
    let new = Dialog::create(&d.app.settings, vec![]);
    d.app.dialog = Some(new);
    d.told();
    d.press(settings, Action::Click);
    assert!(!d.app.page);
}

#[test]
fn what_happens_is_read_out() {
    let mut d = Desk::new(false);
    d.told();
    d.app.say("Something is done");
    let t = d.told();
    assert!(t.loud().contains(&"Something is done"));
    // Also while a question is open.
    d.app.dialog = Some(Dialog::password("made up is locked".into(), true, Then::Look(0)));
    let t = d.told();
    let loud = t.loud();
    assert!(loud.contains(&"Something is done"));
    assert!(loud.contains(&tr("That password didn't work, or the archive is damaged.")), "{loud:?}");
    t.get(Role::Dialog, "made up is locked");
    d.app.dialog = None;
    // How a job went.
    let archive = d.dir.join("nothing.zip");
    d.app.start(d.extract(archive, Conflict::Skip));
    d.until("the job", |app| app.outcome.is_some());
    let title = d.app.outcome.as_ref().unwrap().0.title.clone();
    let t = d.told();
    assert!(t.loud().contains(&title.as_str()), "{:?}", t.loud());
    t.get(Role::Dialog, &title);
}

/// Without a reader nothing is kept for one.
#[test]
fn nothing_is_told_when_nobody_listens() {
    let mut d = Desk::new(false);
    let before = d.shapes(vec![]).len();
    let input = d.input(false);
    let (app, frame) = (&mut d.app, &mut d.frame);
    let mut out = d.ctx.run_ui(input, |ui| app.ui(ui, frame));
    out.textures_delta.clear();
    assert!(out.platform_output.accesskit_update.is_none());
    // And with one, the same is painted.
    d.told();
    assert_eq!(d.shapes(vec![]).len(), before);
}

/// Every page and question, one after the other: `told_after` looks at each.
#[test]
fn every_control_has_a_name() {
    let mut d = Desk::new(false);
    std::fs::create_dir_all(d.dir.join("deep/deeper")).unwrap();
    std::fs::write(d.dir.join("deep/deeper/b.txt"), "b").unwrap();
    let archive = d.zip("made up.zip", &[d.file("a.txt"), d.dir.join("deep")]);
    d.open(archive.clone());
    let t = d.told();
    // The folders beside the list open and close.
    t.get(Role::Tree, tr("Archive||the top folder in it"));
    let (deep, node) = t.get(Role::TreeItem, "deep").clone();
    let open = node.is_expanded().unwrap();
    let t = d.press(deep, if open { Action::Collapse } else { Action::Expand });
    assert_eq!(t.get(Role::TreeItem, "deep").1.is_expanded(), Some(!open));
    let new = Dialog::create(&d.app.settings, vec![archive.clone()]);
    let locked = Dialog::password("made up is locked".into(), false, Then::Look(0));
    for dialog in [new, locked] {
        d.app.dialog = Some(dialog);
        assert_eq!(d.told().all(Role::Dialog).len(), 1);
    }
    d.app.dialog = None;
    let ctx = d.ctx.clone();
    let a = d.app.browser.as_ref().unwrap().tree.nodes.iter().position(|n| n.name == "a.txt").unwrap();
    d.app.look(a, &ctx);
    d.until("the look", |app| app.preview.is_some());
    // The text comes a moment later, on a full PC more than a moment.
    let start = Instant::now();
    loop {
        let t = d.told();
        t.get(Role::Dialog, "a.txt");
        if t.0.nodes.iter().any(|(_, n)| n.role() == Role::MultilineTextInput && n.label() == Some("a.txt")) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "the text never came");
        std::thread::sleep(Duration::from_millis(5));
    }
    d.app.preview = None;
    d.app.page = true;
    d.told();
}

/// Without our copy of its Windows part a reader says typed letters twice. After an update of AccessKit cargo would leave
/// that copy out with no more than a warning.
#[test]
fn each_part_says_which_program_it_belongs_to() {
    let lock = include_str!("../../../Cargo.lock");
    let used = lock.split("[[package]]").find(|p| p.contains("name = \"accesskit_windows\"")).unwrap();
    assert!(!used.contains("source = "), "not the one in vendor: {used}");
    let copy = include_str!("../../../vendor/accesskit_windows/src/node.rs");
    assert!(copy.contains("UIA_ProcessIdPropertyId => {"));
}
