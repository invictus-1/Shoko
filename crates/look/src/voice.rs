// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What a screen reader is told. Most of Shoko is painted, and painted words are only a picture to it: `line`, `say`,
//! `centered` and `progress` tell them as well when they get the `Ui`, and stay silent when they get only a painter,
//! which is for words on something that has a name already. Without a reader none of this does anything.

use egui::accesskit::{Action, Live, Node, NodeId, Role};
use egui::{Event, FontFamily, FontId, FullOutput, Id, Painter, RawInput, Rect, Sense, Ui, WidgetInfo};
use std::collections::{HashMap, HashSet};

/// Something to write on: painted only, or told as well.
pub trait Ink {
    fn ink(&self) -> &Painter;
    fn words(&self, _rect: Rect, _text: &str, _font: &FontId) {}
    fn part(&self, _rect: Rect, _done: f32) {}
}

impl Ink for Painter {
    fn ink(&self) -> &Painter {
        self
    }
}

impl Ink for Ui {
    fn ink(&self) -> &Painter {
        self.painter()
    }
    fn words(&self, rect: Rect, text: &str, font: &FontId) {
        tell(self, rect, text, font, false);
    }
    fn part(&self, rect: Rect, done: f32) {
        if !listening(self) {
            return;
        }
        let name = said(self, |s| s.last.clone());
        let r = place(self, rect, "bar");
        r.widget_info(|| WidgetInfo::labeled(Role::ProgressIndicator, true, &name));
        self.ctx().accesskit_node_builder(r.id, |n| {
            n.set_min_numeric_value(0.0);
            n.set_max_numeric_value(100.0);
            n.set_numeric_value(f64::from((done.clamp(0.0, 1.0) * 100.0).floor()));
        });
    }
}

/// Words that are read out as soon as they are there, and when they change: results, faults, questions.
pub struct Loud<'a>(pub &'a Ui);

impl Ink for Loud<'_> {
    fn ink(&self) -> &Painter {
        self.0.painter()
    }
    fn words(&self, rect: Rect, text: &str, font: &FontId) {
        tell(self.0, rect, text, font, true);
    }
}

/// Words that say little without the name beside them, which is painted on its own.
pub struct Named<'a>(pub &'a Ui, pub &'a str);

impl Ink for Named<'_> {
    fn ink(&self) -> &Painter {
        self.0.painter()
    }
    fn words(&self, rect: Rect, text: &str, font: &FontId) {
        if !text.is_empty() {
            tell(self.0, rect, &format!("{}: {text}", self.1), font, false);
        }
    }
}

/// What this frame has told so far.
#[derive(Clone, Default)]
struct Said {
    /// How many there were in each part of the window: they are counted, so each keeps its number while its words change.
    many: HashMap<Id, u32>,
    last: String,
    /// The name of the choices that come next.
    group: String,
    /// The question or card that covers everything else, and whether it has its name.
    cover: Option<(Id, bool)>,
    /// Where the keyboard is, if no control has it.
    here: Option<Id>,
}

fn said<T>(ui: &Ui, with: impl FnOnce(&mut Said) -> T) -> T {
    ui.data_mut(|d| with(d.get_temp_mut_or_default(Id::NULL)))
}

/// Is there a screen reader, or anything else that asks what is in the window?
pub fn listening(ui: &Ui) -> bool {
    ui.ctx().has_accesskit_node(ui.unique_id())
}

/// A number for something that is only told. It takes no click and no key.
fn place(ui: &Ui, rect: Rect, what: &str) -> egui::Response {
    let scope = ui.unique_id();
    let n = said(ui, |s| {
        let n = s.many.entry(scope.with(what)).or_default();
        *n += 1;
        *n
    });
    ui.interact(rect, scope.with(("told", what, n)), Sense::hover())
}

fn tell(ui: &Ui, rect: Rect, text: &str, font: &FontId, loud: bool) {
    if text.trim().is_empty() || !listening(ui) {
        return;
    }
    let heading = font.size >= 15.0 && font.family != FontFamily::Proportional;
    let r = place(ui, rect, "words");
    let named = said(ui, |s| {
        s.last = text.to_owned();
        let name = s.cover.as_mut().filter(|c| heading && !c.1);
        name.map(|c| {
            c.1 = true;
            c.0
        })
    });
    r.widget_info(|| WidgetInfo::labeled(if heading { Role::Heading } else { Role::Label }, true, text));
    ui.ctx().accesskit_node_builder(r.id, |n| {
        if heading {
            n.set_level(if font.size >= 20.0 { 0 } else { 1 });
        }
        if loud {
            n.set_live(Live::Assertive);
        }
    });
    if let Some(cover) = named {
        ui.ctx().accesskit_node_builder(cover, |n| n.set_label(text));
    }
}

/// Words that come up over the window for a moment.
pub fn notice(ctx: &egui::Context, rect: Rect, text: &str) {
    ctx.accesskit_node_builder(Id::unique("notice words"), |n| {
        n.set_role(Role::Status);
        n.set_label(text);
        n.set_live(Live::Assertive);
        n.set_bounds(bounds(rect));
    });
}

fn bounds(r: Rect) -> egui::accesskit::Rect {
    let [x0, y0, x1, y1] = [r.min.x, r.min.y, r.max.x, r.max.y].map(f64::from);
    egui::accesskit::Rect { x0, y0, x1, y1 }
}

/// This covers the window: until it's gone, there is nothing else for a reader, and nothing else it can press.
/// The first heading in it is its name.
pub fn cover(ui: &Ui) {
    if listening(ui) {
        said(ui, |s| s.cover = Some((ui.unique_id(), false)));
        ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
            n.set_role(Role::Dialog);
            n.set_modal();
        });
    }
}

/// Without a control that has the keyboard, it's on this: the row the arrow keys are at.
pub fn here(ui: &Ui, id: Id) {
    said(ui, |s| s.here = Some(id));
}

/// What the next choices are about.
pub fn about(ui: &Ui, name: &str) {
    if listening(ui) {
        said(ui, |s| s.group = name.to_owned());
    }
}

/// The part of the window for some choices, which takes no room and has their name.
pub(crate) fn group(ui: &mut Ui, rect: Rect) -> Ui {
    let name = said(ui, |s| std::mem::take(&mut s.group));
    let part = ui.new_child(egui::UiBuilder::new().max_rect(rect).accessibility_role(Role::RadioGroup));
    ui.ctx().accesskit_node_builder(part.unique_id(), |n| {
        if !name.is_empty() {
            n.set_label(name);
        }
    });
    part
}

/// Says that the rows in this part are a list with so many of them, not only those that are seen.
pub fn list(ui: &Ui, role: Role, name: &str, many: usize) {
    ui.ctx().accesskit_node_builder(ui.unique_id(), |n| {
        n.set_role(role);
        n.set_label(name);
        n.set_size_of_set(many);
        if role == Role::ListBox {
            n.set_multiselectable();
        }
    });
}

/// One row of it: its place, and whether it's chosen.
pub fn row(ui: &Ui, r: &egui::Response, role: Role, at: usize, chosen: bool, name: &str) {
    r.widget_info(|| WidgetInfo::labeled(role, true, name));
    ui.ctx().accesskit_node_builder(r.id, |n| {
        n.set_position_in_set(at);
        n.set_selected(chosen);
    });
}

/// A row that can be opened to show what is under it. True when a reader asks for that, or for the opposite.
pub fn folds(ui: &Ui, r: &egui::Response, open: bool) -> bool {
    let action = if open { Action::Collapse } else { Action::Expand };
    ui.ctx().accesskit_node_builder(r.id, |n| {
        n.set_expanded(open);
        n.add_action(action);
    });
    ui.input(|i| i.has_accesskit_action_request(r.id, action))
}

/// Between the window and the reader: what is covered is neither told nor pressed.
#[derive(Default)]
pub struct Voice {
    /// All that was told last. `None` before a reader came.
    told: Option<HashSet<NodeId>>,
}

impl egui::Plugin for Voice {
    fn debug_name(&self) -> &'static str {
        "voice"
    }

    /// egui itself would press a button behind a question, which no mouse can.
    fn input_hook(&mut self, _: &egui::Context, input: &mut RawInput) {
        let told = self.told.as_ref();
        input.events.retain(|e| match e {
            Event::AccessKitActionRequest(r) => told.is_some_and(|t| t.contains(&r.target_node)),
            _ => true,
        });
    }

    fn on_begin_pass(&mut self, ui: &mut Ui) {
        said(ui, |s| *s = Said::default());
    }

    fn output_hook(&mut self, ctx: &egui::Context, output: &mut FullOutput) {
        let Some(update) = &mut output.platform_output.accesskit_update else { return };
        let Some(root) = update.tree.as_ref().map(|t| t.root) else { return };
        let said: Said = ctx.data(|d| d.get_temp(Id::NULL)).unwrap_or_default();
        let mut nodes: HashMap<NodeId, Node> = std::mem::take(&mut update.nodes).into_iter().collect();
        let cover = said.cover.map(|c| c.0.accesskit_id()).filter(|c| nodes.contains_key(c));
        if let Some(cover) = cover {
            // Its own menus, and what comes up for a moment, are beside it.
            let beside = |id: &NodeId| nodes.get(id).is_some_and(|n| n.live().is_some() || menu(&nodes, *id));
            let mut kids: Vec<NodeId> = nodes.get(&root).map_or(&[][..], Node::children).to_vec();
            kids.retain(|k| *k != cover && beside(k));
            kids.insert(0, cover);
            if let Some(n) = nodes.get_mut(&root) {
                n.set_children(kids);
            }
        }
        let (mut todo, mut told) = (vec![root], HashSet::new());
        while let Some(id) = todo.pop() {
            if told.insert(id)
                && let Some(n) = nodes.get(&id)
            {
                todo.extend(n.children());
            }
        }
        update.nodes = nodes.into_iter().filter(|(id, _)| told.contains(id)).collect();
        if !told.contains(&update.focus) || update.focus == root {
            let here = said.here.map(|h| h.accesskit_id()).filter(|h| cover.is_none() && told.contains(h));
            update.focus = cover.or(here).unwrap_or(root);
        }
        self.told = Some(told);
    }
}

fn menu(nodes: &HashMap<NodeId, Node>, id: NodeId) -> bool {
    let Some(n) = nodes.get(&id) else { return false };
    n.role() == Role::Menu || n.role() == Role::GenericContainer && n.children().iter().any(|k| menu(nodes, *k))
}
