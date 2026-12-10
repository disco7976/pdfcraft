//! The style of a CJK face (sans, serif, kai, rounded) and the Han region it was drawn for, so a
//! fallback for a missing character can come from a face that looks like the one chosen.

use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};

/// The broad style of a CJK face.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CjkClass {
    /// Hei / Gothic: strokes of even width.
    Sans,
    /// Ming / Song / Mincho: thin horizontals with serifs.
    Serif,
    /// Kai and FangSong: brush-written.
    Kai,
    /// Yuan / Maru: rounded stroke ends.
    Round,
    Other,
}

/// The Han glyph forms a face was drawn for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HanRegion {
    /// Traditional Chinese (Taiwan, Hong Kong).
    Hant,
    /// Simplified Chinese.
    Hans,
    Jpan,
    Kore,
}

/// Name keywords per class, in the order the classes are tried: Kai first, since 仿宋 (FangSong,
/// a Kai-like style) contains 宋. Latin keywords match whole name tokens or a run of adjacent
/// tokens (`FangSong` is `fang` + `song`), never part of one, so `Flamingo` is not `ming`.
/// Vendor names need no rule of their own: `DFKaiShu` and `ARPL UMing` split into tokens and
/// 華康中圓體 and 文鼎粗黑 hold their class's character.
const KEYWORDS: [(CjkClass, &[&str]); 4] = [
    (CjkClass::Kai, &["楷", "kai", "kaiti", "dfkai", "biaukai", "仿宋", "fangsong"]),
    (CjkClass::Round, &["圓", "圆", "yuan", "round", "rounded", "maru", "huninn"]),
    (CjkClass::Serif, &["明", "宋", "ming", "mingliu", "mingti", "song", "songti", "sung", "simsun", "mincho", "serif"]),
    (CjkClass::Sans, &["黑", "hei", "heiti", "gothic", "sans", "jhenghei", "yahei"]),
];

/// The longest run of adjacent tokens a keyword is compared with (`Ming` `Li` `U`).
const MAX_JOINED_TOKENS: usize = 3;

/// The class the face names declare, or `None` when no name has a keyword.
pub fn class_from_names<S: AsRef<str>>(names: &[S]) -> Option<CjkClass> {
    let names: Vec<(&str, Vec<String>)> = names.iter().map(|n| (n.as_ref(), tokens(n.as_ref()))).collect();
    KEYWORDS.iter().find_map(|(class, words)| {
        let found = names.iter().any(|(name, tokens)| {
            words.iter().any(|w| {
                if w.is_ascii() {
                    // "Sans Serif" is a sans.
                    !(*w == "serif" && tokens.iter().any(|t| t == "sans")) && joined(tokens).any(|t| t == *w)
                } else {
                    name.contains(w)
                }
            })
        });
        found.then_some(*class)
    })
}

/// The ASCII words of `name`, lower-cased: split at anything not a letter or digit, between a
/// lower-case and an upper-case letter, before the last capital of a run followed by a lower-case
/// letter (`DFKai` is `DF` `Kai`), and between letters and digits.
fn tokens(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = name.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        if !c.is_ascii_alphanumeric() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some(&prev) = cur.chars().last().as_ref() {
            let next = chars.get(i + 1).copied().unwrap_or(' ');
            let boundary = (prev.is_ascii_lowercase() && c.is_ascii_uppercase())
                || (prev.is_ascii_uppercase() && c.is_ascii_uppercase() && next.is_ascii_lowercase())
                || (prev.is_ascii_digit() != c.is_ascii_digit());
            if boundary {
                out.push(std::mem::take(&mut cur));
            }
        }
        cur.push(c.to_ascii_lowercase());
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Every token and every run of up to [`MAX_JOINED_TOKENS`] adjacent tokens, joined.
fn joined(tokens: &[String]) -> impl Iterator<Item = String> + '_ {
    (0..tokens.len()).flat_map(move |i| (1..=MAX_JOINED_TOKENS).filter_map(move |n| tokens.get(i..i + n).map(|run| run.concat())))
}

/// The class OS/2 `sFamilyClass` declares: its high byte is the IBM class (1 to 5 and 7 serifs,
/// 8 sans serif, 10 scripts).
pub fn class_from_family_class(s_family_class: i16) -> Option<CjkClass> {
    match s_family_class.to_be_bytes()[0] {
        1..=5 | 7 => Some(CjkClass::Serif),
        8 => Some(CjkClass::Sans),
        10 => Some(CjkClass::Kai),
        _ => None,
    }
}

/// The class a PANOSE classification declares: for Latin Text (family type 2) its serif style
/// (11 to 13 sans, 14 flared and 15 rounded, 2 to 10 serifs); Latin Hand Written (3) is Kai.
pub fn class_from_panose(panose: &[u8]) -> Option<CjkClass> {
    match panose {
        [2, 11..=13, ..] => Some(CjkClass::Sans),
        [2, 14..=15, ..] => Some(CjkClass::Round),
        [2, 2..=10, ..] => Some(CjkClass::Serif),
        [3, ..] => Some(CjkClass::Kai),
        _ => None,
    }
}

/// Name-table text read from one face to classify it.
const MAX_NAME_BYTES: usize = 1 << 20;

/// The family, typographic family, full and PostScript names of `font` in every language, within
/// [`MAX_NAME_BYTES`] in all.
fn all_names(font: &FontRef) -> Vec<String> {
    let ids = [StringId::FAMILY_NAME, StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FULL_NAME, StringId::POSTSCRIPT_NAME];
    let mut left = MAX_NAME_BYTES;
    let mut out = Vec::new();
    for s in ids.iter().flat_map(|id| font.localized_strings(*id)) {
        let text = s.to_string();
        if text.len() > left {
            break;
        }
        left -= text.len().max(1).min(left);
        out.push(text);
    }
    out
}

/// The class of `font`: by its names, else its `sFamilyClass`, else its PANOSE, else Sans.
pub fn classify(font: &FontRef) -> CjkClass {
    let os2 = font.os2().ok();
    class_from_names(&all_names(font))
        .or_else(|| os2.as_ref().and_then(|t| class_from_family_class(t.s_family_class())))
        .or_else(|| os2.as_ref().and_then(|t| class_from_panose(t.panose_10())))
        .unwrap_or(CjkClass::Sans)
}

/// The class of a standard-14 font (Helvetica and Courier sans, Times serif), from its name.
pub fn class_of_standard_font(base_font: &str) -> CjkClass {
    if base_font.starts_with("Times") { CjkClass::Serif } else { CjkClass::Sans }
}

/// The region OS/2 `ulCodePageRange1` declares, from its Chinese, Japanese and Korean code page
/// bits: 20 Big5, 18 GB 2312, 17 Shift-JIS, 19 and 21 Korean. A pan-CJK face that sets several
/// counts as the first of Hant, Hans, Jpan, Kore; `None` when it sets none.
pub fn han_region(code_page_range_1: Option<u32>) -> Option<HanRegion> {
    let bits = code_page_range_1?;
    let set = |bit: u32| bits & (1 << bit) != 0;
    if set(20) {
        Some(HanRegion::Hant)
    } else if set(18) {
        Some(HanRegion::Hans)
    } else if set(17) {
        Some(HanRegion::Jpan)
    } else if set(19) || set(21) {
        Some(HanRegion::Kore)
    } else {
        None
    }
}

/// [`han_region`] of `font`'s OS/2 table.
pub fn face_han_region(font: &FontRef) -> Option<HanRegion> {
    han_region(font.os2().ok().and_then(|t| t.ul_code_page_range_1()))
}

/// [`han_region`] of the first face of the font program `bytes`; `None` when it can't be read.
pub fn han_region_of_program(bytes: &[u8]) -> Option<HanRegion> {
    FontRef::new(bytes).ok().and_then(|f| face_han_region(&f))
}

/// The Han region a BCP 47 language tag (a document's `/Lang`, the interface language) implies:
/// Traditional Chinese for `zh-Hant`, `zh-TW`, `zh-HK` and `zh-MO`, Simplified Chinese for other
/// Chinese, and Japanese and Korean for theirs. `None` for any other language.
pub fn han_region_of_language(tag: &str) -> Option<HanRegion> {
    let tag = tag.trim().to_ascii_lowercase().replace('_', "-");
    let mut parts = tag.split('-');
    match parts.next()? {
        "zh" | "yue" | "cmn" => {
            let rest: Vec<&str> = parts.collect();
            let hant = rest.iter().any(|p| matches!(*p, "hant" | "tw" | "hk" | "mo")) || tag.starts_with("yue");
            Some(if hant && !rest.contains(&"hans") { HanRegion::Hant } else { HanRegion::Hans })
        }
        "ja" => Some(HanRegion::Jpan),
        "ko" => Some(HanRegion::Kore),
        _ => None,
    }
}

/// The class a PDF font descriptor's `/Flags` declare: Script (bit 4) is Kai, Serif (bit 2) a
/// serif; `None` when neither is set.
pub fn class_from_descriptor_flags(flags: u32) -> Option<CjkClass> {
    if flags & (1 << 3) != 0 {
        Some(CjkClass::Kai)
    } else if flags & (1 << 1) != 0 {
        Some(CjkClass::Serif)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_classify_by_whole_tokens_and_chinese_characters() {
        let class = |n: &str| class_from_names(&[n]);
        assert_eq!(class("DFKai-SB"), Some(CjkClass::Kai));
        assert_eq!(class("標楷體"), Some(CjkClass::Kai));
        assert_eq!(class("BiauKai"), Some(CjkClass::Kai));
        assert_eq!(class("PMingLiU"), Some(CjkClass::Serif));
        assert_eq!(class("MingLiU_HKSCS-ExtB"), Some(CjkClass::Serif));
        assert_eq!(class("Microsoft JhengHei"), Some(CjkClass::Sans));
        assert_eq!(class("Microsoft JhengHei UI"), Some(CjkClass::Sans));
        assert_eq!(class("華康中圓體"), Some(CjkClass::Round));
        assert_eq!(class("DFYuanW7"), Some(CjkClass::Round));
        assert_eq!(class("文鼎粗黑"), Some(CjkClass::Sans));
        assert_eq!(class("AR PL UMing TW"), Some(CjkClass::Serif));
        assert_eq!(class("ARPLUKai"), Some(CjkClass::Kai));
        // 仿宋 holds 宋, FangSong holds song: both are Kai, which is tried first.
        assert_eq!(class("FangSong"), Some(CjkClass::Kai));
        assert_eq!(class("STFangsong"), Some(CjkClass::Kai));
        assert_eq!(class("仿宋"), Some(CjkClass::Kai));
        assert_eq!(class("新細明體"), Some(CjkClass::Serif));
        // A keyword inside a word is not the word.
        assert_eq!(class("Flamingo"), None);
        assert_eq!(class("Inter"), None);
        assert_eq!(class("Microsoft Sans Serif"), Some(CjkClass::Sans));
        assert_eq!(class("Noto Serif TC"), Some(CjkClass::Serif));
        assert_eq!(class_from_names::<&str>(&[]), None);
        // Any of the names may declare it.
        assert_eq!(class_from_names(&["DFP Font W5", "華康標楷體"]), Some(CjkClass::Kai));
    }

    #[test]
    fn family_class_and_panose_classify_when_names_do_not() {
        assert_eq!(class_from_family_class(0x0800), Some(CjkClass::Sans));
        assert_eq!(class_from_family_class(0x0105), Some(CjkClass::Serif));
        assert_eq!(class_from_family_class(0x0700), Some(CjkClass::Serif));
        assert_eq!(class_from_family_class(0x0A02), Some(CjkClass::Kai));
        assert_eq!(class_from_family_class(0x0000), None);
        assert_eq!(class_from_family_class(0x0600), None);
        assert_eq!(class_from_family_class(-1), None);
        assert_eq!(class_from_panose(&[2, 11, 6, 4, 2, 2, 2, 2, 2, 4]), Some(CjkClass::Sans));
        assert_eq!(class_from_panose(&[2, 15, 5, 0, 0, 0, 0, 0, 0, 0]), Some(CjkClass::Round));
        assert_eq!(class_from_panose(&[2, 2, 5, 0, 0, 0, 0, 0, 0, 0]), Some(CjkClass::Serif));
        assert_eq!(class_from_panose(&[3, 0, 0, 0, 0, 0, 0, 0, 0, 0]), Some(CjkClass::Kai));
        assert_eq!(class_from_panose(&[0; 10]), None);
        assert_eq!(class_from_panose(&[2, 1]), None, "any serif style");
        assert_eq!(class_from_panose(&[]), None);
    }

    #[test]
    fn a_face_without_a_declared_class_is_sans() {
        let font = FontRef::new(crate::test_fonts::INTER).unwrap();
        assert_eq!(classify(&font), CjkClass::Sans);
        assert_eq!(class_of_standard_font("Times-Bold"), CjkClass::Serif);
        assert_eq!(class_of_standard_font("Courier"), CjkClass::Sans);
    }

    #[test]
    fn languages_and_descriptor_flags_give_a_region_and_a_class() {
        for (tag, region) in [
            ("zh-TW", Some(HanRegion::Hant)),
            ("zh-Hant-HK", Some(HanRegion::Hant)),
            ("zh_hk", Some(HanRegion::Hant)),
            ("zh-CN", Some(HanRegion::Hans)),
            ("zh-Hans-HK", Some(HanRegion::Hans)),
            ("zh", Some(HanRegion::Hans)),
            ("ja-JP", Some(HanRegion::Jpan)),
            ("ko", Some(HanRegion::Kore)),
            ("en-US", None),
            ("", None),
        ] {
            assert_eq!(han_region_of_language(tag), region, "{tag}");
        }
        assert_eq!(class_from_descriptor_flags(2 | 32), Some(CjkClass::Serif));
        assert_eq!(class_from_descriptor_flags(8 | 2), Some(CjkClass::Kai));
        assert_eq!(class_from_descriptor_flags(32), None);
        assert_eq!(han_region_of_program(crate::test_fonts::INTER), None, "Inter declares no CJK code page");
        assert_eq!(han_region_of_program(b"junk"), None);
    }

    #[test]
    fn code_page_bits_give_the_han_region() {
        assert_eq!(han_region(Some(1 << 20)), Some(HanRegion::Hant));
        assert_eq!(han_region(Some(1 << 18)), Some(HanRegion::Hans));
        assert_eq!(han_region(Some(1 << 17)), Some(HanRegion::Jpan));
        assert_eq!(han_region(Some(1 << 19)), Some(HanRegion::Kore));
        assert_eq!(han_region(Some(1 << 21)), Some(HanRegion::Kore));
        assert_eq!(han_region(Some(1 << 17 | 1 << 18 | 1 << 20)), Some(HanRegion::Hant), "pan-CJK");
        assert_eq!(han_region(Some(1)), None, "Latin 1 only");
        assert_eq!(han_region(None), None);
    }
}
