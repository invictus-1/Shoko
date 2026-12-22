// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! An archive's contents as folders. Names go through the same cleaning as when unpacking, so
//! what is shown is what will be written.

use shoko_core::{EntryInfo, sanitize::sanitize};
use std::collections::HashMap;

pub struct Node {
    pub name: String,
    pub parent: usize,
    pub children: Vec<usize>,
    pub is_dir: bool,
    /// Folders add up everything inside them.
    pub size: u64,
    pub files: u64,
    pub modified: String,
    /// The archive tried to place this outside the destination. It will not be unpacked.
    pub blocked: bool,
    pub encrypted: bool,
    /// There are folders right inside.
    pub folders: bool,
    /// The name in small letters, for searching.
    lower: String,
    /// Its place if everything were sorted by name.
    rank: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sort {
    Name,
    Size,
    Modified,
}

/// Node 0 is the archive itself.
pub struct Tree {
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn new(entries: &[EntryInfo]) -> Tree {
        let node = |name: &str, parent, is_dir| Node {
            name: name.to_owned(),
            parent,
            children: Vec::new(),
            is_dir,
            size: 0,
            files: 0,
            modified: String::new(),
            blocked: false,
            encrypted: false,
            folders: false,
            lower: String::new(),
            rank: 0,
        };
        let mut nodes = vec![node("", 0, true)];
        let mut folders: HashMap<(usize, String), usize> = HashMap::new();
        for e in entries {
            let (components, blocked) = match sanitize(&e.name) {
                Ok(path) => (path.components().to_vec(), false),
                Err(_) if e.is_dir => continue,
                Err(_) => (vec![e.name.chars().map(|c| if c.is_control() { '_' } else { c }).collect()], true),
            };
            let Some((last, parents)) = components.split_last() else { continue };
            let mut at = 0;
            let dirs = parents.iter().chain(e.is_dir.then_some(last));
            for name in dirs {
                at = *folders.entry((at, name.clone())).or_insert_with(|| {
                    nodes.push(node(name, at, true));
                    let id = nodes.len() - 1;
                    nodes[at].children.push(id);
                    id
                });
            }
            if e.is_dir {
                nodes[at].modified = e.modified_text();
                continue;
            }
            let id = nodes.len();
            let file = Node {
                size: e.size,
                files: 1,
                modified: e.modified_text(),
                blocked,
                encrypted: e.encrypted,
                ..node(last, at, false)
            };
            nodes.push(file);
            nodes[at].children.push(id);
        }
        // Children always come after their parent, so one backwards pass adds everything up.
        for i in (1..nodes.len()).rev() {
            let (size, files, parent) = (nodes[i].size, nodes[i].files, nodes[i].parent);
            nodes[parent].size = nodes[parent].size.saturating_add(size);
            nodes[parent].files += files;
        }
        Tree { nodes }.ready()
    }

    /// Works out once what searching and sorting need again and again.
    fn ready(mut self) -> Tree {
        let mut order: Vec<usize> = (0..self.nodes.len()).collect();
        order.sort_by_cached_key(|&i| natural(&self.nodes[i].name));
        for (rank, id) in order.into_iter().enumerate() {
            self.nodes[id].rank = rank as u32;
        }
        for id in 1..self.nodes.len() {
            let parent = self.nodes[id].parent;
            self.nodes[parent].folders |= self.nodes[id].is_dir;
            self.nodes[id].lower = self.nodes[id].name.to_lowercase();
        }
        self
    }

    /// The folders right inside this one, by name.
    pub fn folders(&self, id: usize) -> Vec<usize> {
        let mut folders = self.nodes[id].children.clone();
        folders.retain(|&c| self.nodes[c].is_dir);
        folders.sort_by_key(|&c| self.nodes[c].rank);
        folders
    }

    /// One folder on disk, without what is further down.
    pub fn flat(items: Vec<EntryInfo>) -> Tree {
        let mut tree = Tree::new(&[]);
        for e in items {
            let id = tree.nodes.len();
            tree.nodes[0].children.push(id);
            tree.nodes[0].size = tree.nodes[0].size.saturating_add(e.size);
            tree.nodes[0].files += u64::from(!e.is_dir);
            tree.nodes.push(Node {
                modified: e.modified_text(),
                name: e.name,
                parent: 0,
                children: Vec::new(),
                is_dir: e.is_dir,
                size: e.size,
                files: u64::from(!e.is_dir),
                blocked: false,
                encrypted: false,
                folders: false,
                lower: String::new(),
                rank: 0,
            });
        }
        tree.ready()
    }

    /// From the top folder down to `id`, without the root.
    pub fn trail(&self, mut id: usize) -> Vec<usize> {
        let mut trail = Vec::new();
        while id != 0 {
            trail.push(id);
            id = self.nodes[id].parent;
        }
        trail.reverse();
        trail
    }

    pub fn path(&self, id: usize) -> String {
        let names: Vec<_> = self.trail(id).into_iter().map(|n| self.nodes[n].name.as_str()).collect();
        names.join("/")
    }

    /// What to list: a folder's contents, or every match when searching.
    pub fn rows(&self, folder: usize, search: &str, sort: Sort, reverse: bool) -> Vec<usize> {
        let mut rows: Vec<usize> = if search.is_empty() {
            self.nodes[folder].children.clone()
        } else {
            let wanted = search.to_lowercase();
            (1..self.nodes.len()).filter(|&i| self.nodes[i].lower.contains(&wanted)).collect()
        };
        rows.sort_by_key(|&i| self.nodes[i].rank);
        match sort {
            Sort::Name => {}
            Sort::Size => rows.sort_by_key(|&i| self.nodes[i].size),
            Sort::Modified => rows.sort_by(|&a, &b| self.nodes[a].modified.cmp(&self.nodes[b].modified)),
        }
        if reverse {
            rows.reverse();
        }
        rows.sort_by_key(|&i| !self.nodes[i].is_dir);
        rows
    }
}

/// Sort key that puts "file 2" before "file 10", ignoring case.
fn natural(name: &str) -> String {
    let mut key = String::with_capacity(name.len() + 8);
    let mut digits = String::new();
    for c in name.chars().flat_map(char::to_lowercase).chain(['\0']) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            key.push_str(&format!("{:0>20}", digits.trim_start_matches('0')));
            digits.clear();
        }
        key.push(c);
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_folders_and_sorts_naturally() {
        let entry = |name: &str, size| EntryInfo {
            name: name.into(),
            size,
            packed: None,
            modified: None,
            is_dir: name.ends_with('/'),
            encrypted: false,
        };
        let tree = Tree::new(&[
            entry("a/file 10.txt", 5),
            entry("a/file 2.txt", 7),
            entry("a/", 0),
            entry("a/sub/x", 1),
            entry("../evil", 9),
        ]);
        let names = |rows: Vec<usize>| rows.into_iter().map(|i| tree.nodes[i].name.clone()).collect::<Vec<_>>();
        assert_eq!(names(tree.rows(0, "", Sort::Name, false)), ["a", "../evil"]);
        let a = tree.rows(0, "", Sort::Name, false)[0];
        assert_eq!((tree.nodes[a].size, tree.nodes[a].files), (13, 3));
        assert_eq!(names(tree.rows(a, "", Sort::Name, false)), ["sub", "file 2.txt", "file 10.txt"]);
        assert_eq!(names(tree.rows(0, "FILE", Sort::Size, true)), ["file 2.txt", "file 10.txt"]);
        assert!(tree.nodes[tree.rows(0, "evil", Sort::Name, false)[0]].blocked);
        assert_eq!((names(tree.folders(0)), names(tree.folders(a))), (vec!["a".into()], vec!["sub".into()]));
        let sub = tree.folders(a)[0];
        assert!(tree.nodes[0].folders && tree.nodes[a].folders && !tree.nodes[sub].folders);
    }

    /// Names that count as the same keep the order they have in the archive.
    #[test]
    fn the_ready_order_is_the_old_one() {
        let names = ["b", "A 10", "a 9", "a 010", "B", "a 10", "Ä", "ä 2", "", "a"];
        let item = |name: &&str| EntryInfo {
            name: name.to_string(),
            size: 1,
            packed: None,
            modified: None,
            is_dir: false,
            encrypted: false,
        };
        let tree = Tree::flat(names.iter().map(item).collect());
        let mut old: Vec<usize> = (1..=names.len()).collect();
        old.sort_by_cached_key(|&i| natural(names[i - 1]));
        assert_eq!(tree.rows(0, "", Sort::Name, false), old);
        old.retain(|&i| names[i - 1].to_lowercase().contains("ä"));
        assert_eq!(tree.rows(0, "Ä", Sort::Size, false), old);
    }
}
