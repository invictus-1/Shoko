// SPDX-License-Identifier: GPL-3.0-only
// Copyright (c) 2026 invictus-1. Additional terms under section 7: see ADDITIONAL-TERMS.md

//! Filename decoding. Old Japanese archives store CP932 (Shift-JIS) names with no label.
//! Always decode before splitting on `\`: the second byte of characters like ソ is 0x5C.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NameEncoding {
    #[default]
    Auto,
    Utf8,
    ShiftJis,
    Cp437,
}

const CP437_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// Picks one encoding for a whole archive from all its unlabelled names.
pub fn detect<'a>(names: impl Iterator<Item = &'a [u8]>) -> NameEncoding {
    let (mut utf8, mut sjis) = (true, true);
    let (mut japanese, mut doubtful) = (0u64, 0u64);
    for name in names.filter(|n| !n.is_ascii()) {
        utf8 = utf8 && std::str::from_utf8(name).is_ok();
        if sjis {
            let (text, bad) = encoding_rs::SHIFT_JIS.decode_without_bom_handling(name);
            sjis = !bad;
            for c in text.chars().filter(|c| !c.is_ascii()) {
                match c {
                    '\u{3040}'..='\u{30FF}' | '\u{4E00}'..='\u{9FFF}' | '々' => japanese += 1,
                    // Accented Western text misread as Shift-JIS lands on symbols and wide Latin.
                    _ => doubtful += 1,
                }
            }
        }
    }
    if utf8 {
        NameEncoding::Utf8
    } else if sjis && japanese > 0 && japanese >= doubtful {
        NameEncoding::ShiftJis
    } else {
        NameEncoding::Cp437
    }
}

pub fn decode(raw: &[u8], encoding: NameEncoding) -> String {
    let encoding = match encoding {
        NameEncoding::Auto => detect(std::iter::once(raw)),
        e => e,
    };
    match encoding {
        NameEncoding::ShiftJis => encoding_rs::SHIFT_JIS.decode_without_bom_handling(raw).0,
        NameEncoding::Cp437 => raw
            .iter()
            .map(|&b| if b < 128 { b as char } else { CP437_HIGH.chars().nth(b as usize - 128).unwrap_or('_') })
            .collect::<String>()
            .into(),
        _ => String::from_utf8_lossy(raw),
    }
    .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_encodings() {
        let sjis = |s: &str| encoding_rs::SHIFT_JIS.encode(s).0.into_owned();
        for s in ["ソフト/セーブデータ.dat", "東方紅魔郷.exe", "表示.txt"] {
            assert_eq!(decode(&sjis(s), NameEncoding::Auto), s);
        }
        assert_eq!(decode("日本語.txt".as_bytes(), NameEncoding::Auto), "日本語.txt");
        assert_eq!(decode(b"f\x81r.txt", NameEncoding::Auto), "für.txt");
        assert_eq!(decode(b"\x82lan.txt", NameEncoding::Auto), "élan.txt");
        assert_eq!(CP437_HIGH.chars().count(), 128);
    }
}
