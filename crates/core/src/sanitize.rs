// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! The single gate every archive path passes through before it can touch the disk.
//!
//! Paths that try to escape (`..`, absolute, drive, UNC) are rejected. Names that are merely
//! unusable or deceptive on Windows are made safe, and `altered` is set so the user is told.
//! Rules are identical on every platform.

use shoko_words::{key, tr};
use std::fmt;

const MAX_DEPTH: usize = 200;
const MAX_COMPONENT: usize = 255;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafePath {
    components: Vec<String>,
    pub altered: bool,
}

impl SafePath {
    /// Never empty. No component is empty, `.`, `..`, or contains a separator or colon.
    pub fn components(&self) -> &[String] {
        &self.components
    }

    /// Drops leading folders. `None` if nothing would be left.
    pub fn skip(mut self, folders: usize) -> Option<SafePath> {
        if folders >= self.components.len() {
            return None;
        }
        self.components.drain(..folders);
        Some(self)
    }
}

impl fmt::Display for SafePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.components.join("/"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathProblem {
    /// Names the destination itself (`./`). Harmless.
    Empty,
    Traversal,
    Absolute,
    Nul,
    TooDeep,
    TooLong,
}

impl fmt::Display for PathProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PathProblem::Empty => "empty path",
            PathProblem::Traversal => "tries to escape the destination with \"..\"",
            PathProblem::Absolute => "uses an absolute, drive or network path",
            PathProblem::Nul => "contains a NUL character",
            PathProblem::TooDeep => "is nested too deeply",
            PathProblem::TooLong => "has a name longer than 255 characters",
        })
    }
}

impl PathProblem {
    /// For the person: why something in an archive was not written.
    pub fn blocked(self) -> &'static str {
        tr(match self {
            PathProblem::Empty => key("blocked, the path is empty"),
            PathProblem::Traversal => key("blocked, the path tries to escape the destination with \"..\""),
            PathProblem::Absolute => key("blocked, the path uses an absolute, drive or network path"),
            PathProblem::Nul => key("blocked, the path contains a NUL character"),
            PathProblem::TooDeep => key("blocked, the path is nested too deeply"),
            PathProblem::TooLong => key("blocked, the path has a name longer than 255 characters"),
        })
    }
}

pub fn sanitize(raw: &str) -> Result<SafePath, PathProblem> {
    if raw.contains('\0') {
        return Err(PathProblem::Nul);
    }
    if raw.starts_with(['/', '\\']) {
        return Err(PathProblem::Absolute);
    }
    let mut components = Vec::new();
    let mut altered = false;
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part.trim() == ".." {
            return Err(PathProblem::Traversal);
        }
        let b = part.as_bytes();
        if components.is_empty() && b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
            return Err(PathProblem::Absolute);
        }
        let safe = safe_component(part);
        if safe.encode_utf16().count() > MAX_COMPONENT {
            return Err(PathProblem::TooLong);
        }
        altered |= safe != part;
        components.push(safe);
        if components.len() > MAX_DEPTH {
            return Err(PathProblem::TooDeep);
        }
    }
    if components.is_empty() { Err(PathProblem::Empty) } else { Ok(SafePath { components, altered }) }
}

fn safe_component(part: &str) -> String {
    let mut s: String = part.chars().map(|c| if is_forbidden(c) { '_' } else { c }).collect();
    // Windows silently strips trailing dots and spaces, which lets two names collide.
    let kept = s.trim_end_matches(['.', ' ']).len();
    if kept < s.len() {
        let n = s.len() - kept;
        s.truncate(kept);
        s.extend(std::iter::repeat_n('_', n));
    }
    if is_reserved(&s) {
        s.insert(0, '_');
    }
    s
}

fn is_forbidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*')
        // Text-direction overrides, used to make "exe.jpg" out of "gpj.exe".
        || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// Device names are reserved with any extension, and with spaces before the dot.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let Some(rest) = stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT")) else { return false };
    let mut chars = rest.chars();
    matches!((chars.next(), chars.next()), (Some('0'..='9' | '¹' | '²' | '³'), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_escapes() {
        use PathProblem::*;
        for (raw, want) in [
            ("../evil.txt", Traversal),
            ("..\\evil.txt", Traversal),
            ("a/../../evil", Traversal),
            ("a\\..\\..\\evil", Traversal),
            ("a/..", Traversal),
            ("a/.. /b", Traversal),
            ("a/ ../b", Traversal),
            ("..", Traversal),
            ("/etc/passwd", Absolute),
            ("\\Windows\\x", Absolute),
            ("//server/share/x", Absolute),
            ("\\\\server\\share\\x", Absolute),
            ("\\\\?\\C:\\x", Absolute),
            ("\\\\.\\PhysicalDrive0", Absolute),
            ("C:\\Windows\\x", Absolute),
            ("c:/x", Absolute),
            ("C:x", Absolute),
            ("./C:/x", Absolute),
            ("a\0.txt", Nul),
            ("", Empty),
            ("./", Empty),
        ] {
            assert_eq!(sanitize(raw), Err(want), "{raw:?}");
        }
        assert_eq!(sanitize(&"a/".repeat(500)), Err(TooDeep));
        assert_eq!(sanitize(&"a".repeat(256)), Err(TooLong));
    }

    #[test]
    fn neutralises_bad_names() {
        for (raw, want) in [
            ("file.txt:stream", "file.txt_stream"),
            ("a/b:$DATA", "a/b_$DATA"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("dir/COM1.log", "dir/_COM1.log"),
            ("LPT¹", "_LPT¹"),
            ("aux .c", "_aux .c"),
            ("conin$", "_conin$"),
            ("trail. .", "trail___"),
            ("...", "___"),
            ("what?*.txt", "what__.txt"),
            ("a\nb", "a_b"),
            ("photo\u{202E}gpj.exe", "photo_gpj.exe"),
            ("a\u{061C}b.txt", "a_b.txt"),
        ] {
            let p = sanitize(raw).unwrap();
            assert_eq!(p.to_string(), want, "{raw:?}");
            assert!(p.altered, "{raw:?}");
        }
    }

    #[test]
    fn leaves_good_names_alone() {
        for raw in [
            "a.txt",
            "dir/sub/a.txt",
            "..hidden",
            "a..b",
            ".gitignore",
            "COM10",
            "console",
            "ゲーム/セーブ.dat",
            "ソ.txt",
        ] {
            let p = sanitize(raw).unwrap();
            assert_eq!(p.to_string(), raw);
            assert!(!p.altered);
        }
        assert_eq!(sanitize("./a//b/./c/").unwrap().to_string(), "a/b/c");
        assert_eq!(sanitize("a\\b").unwrap().to_string(), "a/b");
    }
}
