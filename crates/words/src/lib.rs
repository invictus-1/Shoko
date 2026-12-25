// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! What Shoko says, in the language of whoever reads it. The English text is the key; a missing translation
//! stays English. `lang/*.json` hold the rest, `list.rs` finds every key in the code and checks them.
//!
//! In a key, `{n}` is a place to fill, and what follows `||` is a hint for translators that nobody sees.
//! Until `speak` is called everything is English, so the command line program always is.

#[cfg(test)]
mod list;

use std::collections::HashMap;
use std::fmt::{Display, Write};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    En,
    De,
    Es,
    Ru,
    Zh,
    Ja,
    Ko,
    /// Made up, for tests of the room: every text 40 % longer.
    #[cfg(any(test, feature = "test"))]
    Long,
}

impl Lang {
    /// As Settings lists them.
    pub const ALL: [Self; 7] = [Self::En, Self::De, Self::Es, Self::Ru, Self::Zh, Self::Ja, Self::Ko];

    pub fn tag(self) -> &'static str {
        match self {
            Self::En => "en",
            Self::De => "de",
            Self::Es => "es",
            Self::Ru => "ru",
            Self::Zh => "zh",
            Self::Ja => "ja",
            Self::Ko => "ko",
            #[cfg(any(test, feature = "test"))]
            Self::Long => "long",
        }
    }

    /// Its own name, the same in every language.
    pub fn name(self) -> &'static str {
        match self {
            Self::En => "English",
            Self::De => "Deutsch",
            Self::Es => "Español",
            Self::Ru => "Русский",
            Self::Zh => "中文",
            Self::Ja => "日本語",
            Self::Ko => "한국어",
            #[cfg(any(test, feature = "test"))]
            Self::Long => "Long",
        }
    }

    /// `de`, `de-AT` or `zh_Hans_CN`. None if Shoko doesn't speak it.
    pub fn from_tag(tag: &str) -> Option<Self> {
        let first = tag.split(['-', '_', '.']).next().unwrap_or("");
        Self::ALL.into_iter().find(|l| l.tag().eq_ignore_ascii_case(first))
    }

    /// The language Windows itself is shown in.
    pub fn of_the_system() -> Self {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            #[allow(unsafe_code)]
            // SAFETY: takes nothing and only gives back a number.
            unsafe extern "system" {
                safe fn GetUserDefaultUILanguage() -> u16;
            }
            Self::from_id(GetUserDefaultUILanguage())
        }
        #[cfg(not(windows))]
        {
            let set =
                ["LC_ALL", "LC_MESSAGES", "LANG"].iter().find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()));
            set.and_then(|v| Self::from_tag(&v)).unwrap_or(Self::En)
        }
    }

    #[cfg(any(windows, test))]
    fn from_id(id: u16) -> Self {
        // The lower ten bits are the language, the others where it's spoken.
        match id & 0x3ff {
            0x07 => Self::De,
            0x0a => Self::Es,
            0x19 => Self::Ru,
            0x04 => Self::Zh,
            0x11 => Self::Ja,
            0x12 => Self::Ko,
            _ => Self::En,
        }
    }

    /// The file with its texts, and of English the one with its two forms for counting.
    fn file(self) -> &'static str {
        match self {
            Self::En => include_str!("../../../lang/en.json"),
            Self::De => include_str!("../../../lang/de.json"),
            Self::Es => include_str!("../../../lang/es.json"),
            Self::Ru => include_str!("../../../lang/ru.json"),
            Self::Zh => include_str!("../../../lang/zh.json"),
            Self::Ja => include_str!("../../../lang/ja.json"),
            Self::Ko => include_str!("../../../lang/ko.json"),
            #[cfg(any(test, feature = "test"))]
            Self::Long => "{}",
        }
    }

    /// How many forms a counted thing has, and which one belongs to `n`.
    #[cfg(test)]
    fn forms(self) -> usize {
        match self {
            Self::Ru => 3,
            Self::Zh | Self::Ja | Self::Ko => 1,
            _ => 2,
        }
    }

    fn form(self, n: u64) -> usize {
        match self {
            Self::Ru if n % 10 == 1 && n % 100 != 11 => 0,
            Self::Ru if (2..=4).contains(&(n % 10)) && !(12..=14).contains(&(n % 100)) => 1,
            Self::Ru => 2,
            Self::Zh | Self::Ja | Self::Ko => 0,
            _ => (n != 1) as usize,
        }
    }
}

#[cfg(not(any(test, feature = "test")))]
mod now {
    use super::Lang;
    use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

    static NOW: AtomicU8 = AtomicU8::new(0);

    pub fn set(l: Lang) {
        NOW.store(l as u8, Relaxed);
    }

    pub fn lang() -> Lang {
        let n = NOW.load(Relaxed);
        Lang::ALL.into_iter().find(|l| *l as u8 == n).unwrap_or(Lang::En)
    }

    pub fn of_the_system() -> Lang {
        Lang::of_the_system()
    }
}

/// Tests run side by side, so each has its own. What this PC speaks is never asked.
#[cfg(any(test, feature = "test"))]
mod now {
    use super::Lang;
    use std::cell::Cell;

    thread_local!(static NOW: Cell<Lang> = const { Cell::new(Lang::En) });

    pub fn set(l: Lang) {
        NOW.set(l);
    }

    pub fn lang() -> Lang {
        NOW.get()
    }

    pub fn of_the_system() -> Lang {
        Lang::En
    }
}

pub use now::{lang, set};

/// The language that was chosen, or else the one of the system.
pub fn speak(chosen: Option<Lang>) {
    set(chosen.unwrap_or_else(now::of_the_system));
}

enum Said {
    One(String),
    Counted(Vec<String>),
}

type Table = HashMap<String, Said>;

/// Each read once, when its language is first used, and then kept.
static TABLES: [OnceLock<Table>; Lang::ALL.len()] = [const { OnceLock::new() }; Lang::ALL.len()];

fn table(l: Lang) -> Option<&'static Table> {
    Some(TABLES.get(l as usize)?.get_or_init(|| parse(l.file())))
}

/// The files are JSON, but only this much of it: one object, with a text or a list of texts for each key.
fn parse(file: &str) -> Table {
    let mut rest = file;
    let mut next = move || -> Option<Result<String, char>> {
        rest = rest.trim_start();
        let mut signs = rest.char_indices();
        let first = signs.next()?.1;
        if first != '"' {
            rest = &rest[first.len_utf8()..];
            return Some(Err(first));
        }
        let mut text = String::new();
        while let Some((at, c)) = signs.next() {
            match c {
                '"' => {
                    rest = &rest[at + 1..];
                    return Some(Ok(text));
                }
                '\\' => text.push(match signs.next()?.1 {
                    'n' => '\n',
                    c => c,
                }),
                c => text.push(c),
            }
        }
        None
    };
    let (mut table, mut key, mut list) = (Table::new(), None::<String>, None::<Vec<String>>);
    while let Some(piece) = next() {
        match (piece, &mut list) {
            (Ok(text), Some(list)) => list.push(text),
            (Ok(text), None) => match key.take() {
                Some(key) => _ = table.insert(key, Said::One(text)),
                None => key = Some(text),
            },
            (Err('['), _) => list = Some(Vec::new()),
            (Err(']'), _) => {
                if let (Some(key), Some(forms)) = (key.take(), list.take()) {
                    table.insert(key, Said::Counted(forms));
                }
            }
            _ => {}
        }
    }
    table
}

/// What is shown of a key in English.
fn plain(key: &str) -> &str {
    key.split_once("||").map_or(key, |(text, _)| text)
}

/// Marks a text that is translated later, where it's shown. So the list of all of them has it.
pub const fn key(text: &'static str) -> &'static str {
    text
}

pub fn tr(key: &'static str) -> &'static str {
    let l = lang();
    #[cfg(any(test, feature = "test"))]
    if l == Lang::Long {
        return long(plain(key));
    }
    if l == Lang::En {
        return plain(key);
    }
    match table(l).and_then(|t| t.get(key)) {
        Some(Said::One(text)) => text,
        _ => plain(key),
    }
}

/// `fill("Rename {name}", &[("name", &name)])`
pub fn fill(key: &'static str, with: &[(&str, &dyn Display)]) -> String {
    put(tr(key), with)
}

/// `count("{n} files", 3, &[])`: `{n}` is the number, written as the language does, and the form fits it.
pub fn count(key: &'static str, n: u64, with: &[(&str, &dyn Display)]) -> String {
    let l = lang();
    let from = |l: Lang| match table(l)?.get(key)? {
        Said::Counted(forms) => forms.get(l.form(n)).or(forms.last()).map(String::as_str),
        Said::One(text) => Some(text.as_str()),
    };
    let english = || from(Lang::En).unwrap_or_else(|| plain(key));
    #[cfg(any(test, feature = "test"))]
    let from = |l| if l == Lang::Long { Some(long(english())) } else { from(l) };
    let text = from(l).unwrap_or_else(english);
    let n = number(n);
    let mut all = with.to_vec();
    all.push(("n", &n));
    put(text, &all)
}

/// Fills the places of a text. What is put in is never looked at again, a file may be called `{n}`.
fn put(text: &str, with: &[(&str, &dyn Display)]) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut rest = text;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let place = rest.find('}').and_then(|end| Some((end, with.iter().find(|w| w.0 == &rest[1..end])?)));
        match place {
            Some((end, w)) => {
                let _ = write!(out, "{}", w.1);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `12,345`, `12.345` or `12 345`.
pub fn number(n: u64) -> String {
    let between = match lang() {
        Lang::De | Lang::Es => '.',
        // One that never breaks a line.
        Lang::Ru => '\u{a0}',
        _ => ',',
    };
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(between);
        }
        out.push(c);
    }
    out
}

/// `1.5` or `1,5`, with this many digits behind it.
pub fn decimal(n: f64, digits: usize) -> String {
    let text = format!("{n:.digits$}");
    if matches!(lang(), Lang::De | Lang::Es | Lang::Ru) { text.replace('.', ",") } else { text }
}

/// `2026-12-06 14:05` as the language writes it. Anything else stays as it is.
pub fn moment(iso: &str) -> String {
    let cut = |from: usize, to: usize| iso.get(from..to).filter(|p| p.bytes().all(|b| b.is_ascii_digit()));
    let (Some(y), Some(m), Some(d), Some(rest)) = (cut(0, 4), cut(5, 7), cut(8, 10), iso.get(10..)) else {
        return iso.to_owned();
    };
    match lang() {
        Lang::De | Lang::Ru => format!("{d}.{m}.{y}{rest}"),
        Lang::Es => format!("{d}/{m}/{y}{rest}"),
        Lang::Zh | Lang::Ja => format!("{y}/{m}/{d}{rest}"),
        _ => iso.to_owned(),
    }
}

/// A shortcut as the keys are called on that language's keyboard: Strg+C.
pub fn keys(shortcut: &str) -> String {
    let own = |k: &str| match k {
        "Ctrl" => tr("Ctrl||key").to_owned(),
        "Shift" => tr("Shift||key").to_owned(),
        "Enter" => tr("Enter||key").to_owned(),
        "Del" => tr("Del||key").to_owned(),
        "Space" => tr("Space||key").to_owned(),
        "Backspace" => tr("Backspace||key").to_owned(),
        k => k.to_owned(),
    };
    shortcut.split('+').map(own).collect::<Vec<_>>().join("+")
}

/// Everything Shoko can say in a language, for tests of the letters.
#[cfg(any(test, feature = "test"))]
pub fn texts(l: Lang) -> Vec<&'static str> {
    let all = table(l).into_iter().flat_map(|t| t.values());
    let forms = |s: &'static Said| match s {
        Said::One(text) => std::slice::from_ref(text),
        Said::Counted(forms) => forms,
    };
    all.flat_map(forms).map(String::as_str).collect()
}

/// Whole sentences, one after the other. Those left empty don't count.
pub fn sentences(all: &[&str]) -> String {
    let all: Vec<_> = all.iter().copied().filter(|s| !s.is_empty()).collect();
    all.join(if matches!(lang(), Lang::Zh | Lang::Ja) { "" } else { " " })
}

/// Made up: 40 % longer, with the places as they are.
#[cfg(any(test, feature = "test"))]
fn long(text: &'static str) -> &'static str {
    use std::sync::{Mutex, PoisonError};
    static MADE: Mutex<Option<HashMap<&'static str, &'static str>>> = Mutex::new(None);
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    made.get_or_insert_default().entry(text).or_insert_with(|| {
        let more = (text.chars().count() * 2).div_ceil(5);
        // In words of a usual length, and before the last sign, so it still ends like a sentence.
        let tail: String = "xxxxxx ".chars().cycle().take(more).collect();
        let cut = text.trim_end_matches(['.', '?', ':', '!']).len();
        Box::leak(format!("{}{}{}", &text[..cut], tail.trim_end(), &text[cut..]).into_boxed_str())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn languages_are_found() {
        for (tag, l) in [
            ("de-AT", Some(Lang::De)),
            ("zh-TW", Some(Lang::Zh)),
            ("zh_Hans_CN", Some(Lang::Zh)),
            ("KO", Some(Lang::Ko)),
            ("en-GB", Some(Lang::En)),
            ("pt-BR", None),
            ("", None),
            ("deu", None),
        ] {
            assert_eq!(Lang::from_tag(tag), l, "{tag}");
        }
        // As Windows numbers them: en-US, de-AT, es-MX, ru, zh-CN, zh-TW, ja, ko, pt-BR, fr.
        for (id, l) in [
            (0x0409, Lang::En),
            (0x0c07, Lang::De),
            (0x080a, Lang::Es),
            (0x0419, Lang::Ru),
            (0x0804, Lang::Zh),
            (0x0404, Lang::Zh),
            (0x0411, Lang::Ja),
            (0x0412, Lang::Ko),
            (0x0416, Lang::En),
            (0x040c, Lang::En),
        ] {
            assert_eq!(Lang::from_id(id), l, "{id:x}");
        }
        Lang::of_the_system();
    }

    #[test]
    fn russian_counts_by_the_last_digits() {
        let forms: Vec<_> = [1, 21, 101, 2, 4, 22, 0, 5, 11, 12, 14, 111, 112].map(|n| Lang::Ru.form(n)).into();
        assert_eq!(forms, [0, 0, 0, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2]);
        assert_eq!([0, 1, 2].map(|n| Lang::De.form(n)), [1, 0, 1]);
        assert_eq!([0, 1, 2].map(|n| Lang::Ja.form(n)), [0, 0, 0]);
    }

    #[test]
    fn places_are_filled_once() {
        assert_eq!(put("{a} of {b}, {c}", &[("a", &"{b}"), ("b", &2)]), "{b} of 2, {c}");
        assert_eq!(put("100 { {}", &[]), "100 { {}");
        assert_eq!(fill("Open||button", &[]), "Open");
        assert_eq!(count("{n} made-up things", 3000, &[]), "3,000 made-up things");
    }

    #[test]
    fn numbers_and_dates_look_like_the_language() {
        let all = |l| {
            set(l);
            [number(1_234_567), number(999), decimal(1.25, 1), moment("2026-12-06 14:05"), moment("")]
        };
        assert_eq!(all(Lang::En), ["1,234,567", "999", "1.2", "2026-12-06 14:05", ""]);
        assert_eq!(all(Lang::De), ["1.234.567", "999", "1,2", "06.12.2026 14:05", ""]);
        assert_eq!(all(Lang::Es)[3], "06/12/2026 14:05");
        assert_eq!(all(Lang::Ru)[0], "1\u{a0}234\u{a0}567");
        assert_eq!(all(Lang::Ja), ["1,234,567", "999", "1.2", "2026/12/06 14:05", ""]);
        set(Lang::De);
        assert_eq!([keys("Ctrl+Shift+N"), keys("Del"), keys("F2")], ["Strg+Umschalt+N", "Entf", "F2"]);
    }

    #[test]
    fn files_are_read() {
        let t = parse("{\n  \"a \\\"b\\\"\\n\": \"c, [d]: {n}\",\n  \"e\": [\"f\", \"g\"]\n}\n");
        assert!(t.len() == 2 && matches!(&t["a \"b\"\n"], Said::One(s) if s == "c, [d]: {n}"));
        assert!(matches!(&t["e"], Said::Counted(f) if f == &["f", "g"]));
        // A damaged one gives what it still has.
        assert!(parse("").is_empty() && parse("{\"a\": \"b\", \"c").len() == 1);
    }

    #[test]
    fn a_long_language_for_tests() {
        set(Lang::Long);
        let text = fill("Rename {name}.", &[("name", &"a")]);
        assert!(text.starts_with("Rename a") && text.ends_with("x.") && text.len() > 13, "{text}");
    }
}
