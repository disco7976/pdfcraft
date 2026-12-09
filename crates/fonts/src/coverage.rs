//! Which characters a face can really draw: its `cmap` without the mappings that would print a
//! box or nothing.
//!
//! A `cmap` entry is a promise, not a glyph. Older Big5-era CJK fonts map characters they lack to
//! a blank glyph or to a copy of `.notdef`, and embedding trusts the mapping, so the PDF shows a
//! box. [`Coverage`] keeps a character only when it maps to a glyph other than 0 and, for Han, Kana
//! and Hangul, only when that glyph has an outline and the outline is not `.notdef`'s.

use std::collections::BTreeMap;

use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    instance::{LocationRef, Size},
    outline::{DrawSettings, pen::PathElement},
    raw::TableProvider,
};

/// The characters a face draws: 256-character pages, each a bitmap.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Coverage {
    /// The page numbers (`char >> 8`) that have a character, ascending.
    pages: Vec<u32>,
    /// One bitmap per page, bit `c & 0xFF` set for each character the face draws.
    bits: Vec<[u64; 4]>,
}

/// The most `cmap` mappings read from one face: one per Unicode scalar value. A hostile format 12
/// table can repeat groups, so the walk stops there whatever the table says.
const MAX_MAPPINGS: usize = 0x11_0000;

impl Coverage {
    /// Whether the face draws `c`.
    pub fn has(&self, c: char) -> bool {
        let c = u32::from(c);
        self.pages
            .binary_search(&(c >> 8))
            .ok()
            .and_then(|i| self.bits.get(i))
            .is_some_and(|page| page.get(((c & 0xFF) >> 6) as usize).is_some_and(|word| word & (1 << (c & 0x3F)) != 0))
    }

    /// Whether the face draws no character at all.
    pub fn is_empty(&self) -> bool {
        self.pages.is_empty()
    }

    /// How many characters the face draws.
    pub fn len(&self) -> usize {
        self.bits.iter().flatten().map(|w| w.count_ones() as usize).sum()
    }

    /// The coverage of `font`: what its Unicode `cmap` maps, less glyph 0, and for Han, Kana and
    /// Hangul less glyphs without an outline and glyphs drawn like `.notdef`. Each glyph is
    /// examined once however many characters map to it, so the work is bounded by the glyph count
    /// (at most 65,535). A face with no readable `cmap` covers nothing.
    pub fn from_font(font: &FontRef) -> Self {
        Self::build(font, checks_outline)
    }

    /// The coverage of exactly `chars`: what a font the caller has checked otherwise draws (a
    /// standard font's encoding, or a document font's codes).
    pub fn from_chars(chars: impl IntoIterator<Item = char>) -> Self {
        let mut pages: BTreeMap<u32, [u64; 4]> = BTreeMap::new();
        for c in chars {
            let cp = u32::from(c);
            if let Some(word) = pages.entry(cp >> 8).or_default().get_mut(((cp & 0xFF) >> 6) as usize) {
                *word |= 1 << (cp & 0x3F);
            }
        }
        let (pages, bits) = pages.into_iter().unzip();
        Self { pages, bits }
    }

    /// [`Coverage::from_font`] of face `index` of `bytes` (a single font or a collection), refused
    /// when its `cmap` table is longer than `max_cmap` bytes or the face can't be read.
    pub fn of_face(bytes: &[u8], index: u32, max_cmap: usize) -> Result<Self, String> {
        let font = FontRef::from_index(bytes, index).map_err(|e| e.to_string())?;
        let cmap = font.table_data(skrifa::Tag::new(b"cmap")).ok_or("the font has no cmap table")?;
        if cmap.len() > max_cmap {
            return Err("the font's cmap table is too large".into());
        }
        Ok(Self::from_font(&font))
    }

    /// [`Coverage::from_font`], checking the outline of the characters `check` selects.
    fn build(font: &FontRef, check: impl Fn(char) -> bool) -> Self {
        let mut outlines = Outlines::new(font);
        let mut pages: BTreeMap<u32, [u64; 4]> = BTreeMap::new();
        for (cp, gid) in font.charmap().mappings().take(MAX_MAPPINGS) {
            let Some(c) = char::from_u32(cp) else { continue };
            if gid.to_u32() == 0 || (check(c) && !outlines.drawn(gid)) {
                continue;
            }
            let page = pages.entry(cp >> 8).or_default();
            if let Some(word) = page.get_mut(((cp & 0xFF) >> 6) as usize) {
                *word |= 1 << (cp & 0x3F);
            }
        }
        let (pages, bits) = pages.into_iter().unzip();
        Self { pages, bits }
    }
}

/// Han, Kana and Hangul: the scripts whose blank or `.notdef`-like glyphs mark a character the
/// font lacks. Elsewhere a blank glyph can be meant (spaces, format and combining characters),
/// and the Hangul fillers are blank by design.
fn checks_outline(c: char) -> bool {
    matches!(c,
        '\u{2E80}'..='\u{2FDF}' // CJK radicals, Kangxi radicals
        | '\u{3005}'..='\u{3007}' | '\u{3021}'..='\u{3029}' | '\u{3038}'..='\u{303B}' // Han in CJK symbols
        | '\u{3041}'..='\u{30FF}' // Hiragana, Katakana
        | '\u{3131}'..='\u{3163}' | '\u{3165}'..='\u{318E}' // Hangul compatibility jamo, less the filler
        | '\u{31F0}'..='\u{31FF}' // Katakana phonetic extensions
        | '\u{3400}'..='\u{4DBF}' // CJK extension A
        | '\u{4E00}'..='\u{9FFF}' // CJK unified ideographs
        | '\u{1100}'..='\u{115E}' | '\u{1161}'..='\u{11FF}' // Hangul jamo, less the fillers
        | '\u{A960}'..='\u{A97F}' | '\u{AC00}'..='\u{D7FF}' // Hangul extension A, syllables, extension B
        | '\u{F900}'..='\u{FAFF}' // CJK compatibility ideographs
        | '\u{FF66}'..='\u{FF9F}' // half-width Katakana
        | '\u{FFA1}'..='\u{FFDC}' // half-width Hangul, less the filler
        | '\u{1B000}'..='\u{1B16F}' // Kana supplement and extensions
        | '\u{20000}'..='\u{3FFFF}' // supplementary ideographic planes
    )
}

/// Each glyph's verdict, read once: whether it has an outline that is not `.notdef`'s.
struct Outlines<'a> {
    font: &'a FontRef<'a>,
    /// TrueType outlines: `loca` and `glyf` compared as bytes.
    glyf: Option<(skrifa::raw::tables::loca::Loca<'a>, &'a [u8])>,
    /// `.notdef`'s outline: its `glyf` bytes, or its drawn path for CFF.
    notdef_glyf: Option<&'a [u8]>,
    notdef_path: Vec<PathElement>,
    /// Per glyph: 0 not read yet, 1 drawn, 2 blank or `.notdef`.
    known: Vec<u8>,
}

impl<'a> Outlines<'a> {
    fn new(font: &'a FontRef<'a>) -> Self {
        let glyf = font.loca(None).ok().zip(font.glyf().ok().map(|g| g.offset_data().as_bytes()));
        let count = font.maxp().map(|m| usize::from(m.num_glyphs())).unwrap_or(0);
        let mut outlines = Self { font, glyf, notdef_glyf: None, notdef_path: Vec::new(), known: vec![0; count] };
        match outlines.glyf {
            Some(_) => outlines.notdef_glyf = outlines.glyf_bytes(GlyphId::NOTDEF).filter(|b| !blank_glyf(b)),
            None => outlines.notdef_path = outlines.path(GlyphId::NOTDEF).unwrap_or_default(),
        }
        outlines
    }

    /// The `glyf` data of `gid`; `None` when `loca` points outside the table.
    fn glyf_bytes(&self, gid: GlyphId) -> Option<&'a [u8]> {
        let (loca, glyf) = self.glyf.as_ref()?;
        let i = usize::try_from(gid.to_u32()).ok()?;
        let (start, end) = (loca.get_raw(i)?, loca.get_raw(i.checked_add(1)?)?);
        glyf.get(usize::try_from(start).ok()?..usize::try_from(end).ok()?)
    }

    /// The drawn path of `gid` (CFF faces); `None` when it can't be drawn.
    fn path(&self, gid: GlyphId) -> Option<Vec<PathElement>> {
        let glyph = self.font.outline_glyphs().get(gid)?;
        let mut path = Vec::new();
        glyph.draw(DrawSettings::unhinted(Size::unscaled(), LocationRef::default()), &mut path).ok()?;
        Some(path)
    }

    /// Whether `gid` has an outline that is not `.notdef`'s.
    fn drawn(&mut self, gid: GlyphId) -> bool {
        let Some(i) = usize::try_from(gid.to_u32()).ok().filter(|&i| i < self.known.len()) else { return false };
        if let Some(&known) = self.known.get(i).filter(|&&k| k != 0) {
            return known == 1;
        }
        let drawn = if self.glyf.is_some() {
            self.glyf_bytes(gid).is_some_and(|b| !blank_glyf(b) && Some(b) != self.notdef_glyf)
        } else {
            self.path(gid).is_some_and(|p| !p.is_empty() && p != self.notdef_path)
        };
        if let Some(k) = self.known.get_mut(i) {
            *k = if drawn { 1 } else { 2 };
        }
        drawn
    }
}

/// A `glyf` entry with nothing to draw: no data, or a simple glyph of zero contours.
fn blank_glyf(bytes: &[u8]) -> bool {
    bytes.len() < 10 || matches!(bytes, [0, 0, ..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fonts::{INTER, table};

    #[test]
    fn a_face_is_read_only_within_its_cmap_limit() {
        let (_, cmap_len) = table(INTER, b"cmap");
        let whole = Coverage::of_face(INTER, 0, cmap_len).unwrap();
        assert_eq!(whole, Coverage::from_font(&FontRef::new(INTER).unwrap()));
        assert!(Coverage::of_face(INTER, 0, cmap_len - 1).is_err());
        assert!(Coverage::of_face(INTER, 1, usize::MAX).is_err() && Coverage::of_face(b"", 0, usize::MAX).is_err());
    }

    #[test]
    fn coverage_matches_the_charmap_where_no_outline_is_checked() {
        let font = FontRef::new(INTER).unwrap();
        let coverage = Coverage::from_font(&font);
        let charmap = font.charmap();
        let mut drawn = 0;
        for c in (0..=0x10FFFF).filter_map(char::from_u32) {
            let mapped = charmap.map(c).is_some_and(|g| g.to_u32() != 0);
            assert_eq!(coverage.has(c), mapped, "{c:?} (U+{:04X})", u32::from(c));
            drawn += usize::from(mapped);
        }
        assert!(drawn > 1000, "Inter draws more than a thousand characters");
        assert_eq!(coverage.len(), drawn);
        assert!(!coverage.has('中') && !coverage.has('\u{10FFFF}'));
    }

    /// Inter with `loca` edited: `blank`'s glyph made empty, and `alike`'s pointed at `.notdef`'s
    /// data. Returns the font and both glyphs.
    fn edited_inter(blank: char, alike: char) -> (Vec<u8>, u32, u32) {
        let font = FontRef::new(INTER).unwrap();
        let long = font.head().unwrap().index_to_loc_format() == 1;
        let (a, b) = (font.charmap().map(blank).unwrap().to_u32() as usize, font.charmap().map(alike).unwrap().to_u32() as usize);
        let mut bytes = INTER.to_vec();
        let (loca, _) = table(&bytes, b"loca");
        let size = if long { 4 } else { 2 };
        let entry = |bytes: &[u8], i: usize| bytes[loca + size * i..loca + size * (i + 1)].to_vec();
        let (start_a, notdef_start, notdef_end) = (entry(&bytes, a), entry(&bytes, 0), entry(&bytes, 1));
        bytes[loca + size * (a + 1)..loca + size * (a + 2)].copy_from_slice(&start_a);
        bytes[loca + size * b..loca + size * (b + 1)].copy_from_slice(&notdef_start);
        bytes[loca + size * (b + 1)..loca + size * (b + 2)].copy_from_slice(&notdef_end);
        (bytes, a as u32, b as u32)
    }

    #[test]
    fn blank_and_notdef_like_glyphs_are_not_coverage_where_checked() {
        let (bytes, a, b) = edited_inter('A', 'O');
        let font = FontRef::new(&bytes).unwrap();
        let letters = Coverage::build(&font, |c| c.is_ascii_uppercase());
        assert!(!letters.has('A'), "an empty outline is not a glyph");
        assert!(!letters.has('O'), "a copy of .notdef is not a glyph");
        // The other capitals keep theirs, except the neighbours whose `loca` entries the edit moved.
        let moved = |c: char| [a + 1, b - 1, b + 1].contains(&font.charmap().map(c).unwrap().to_u32());
        assert!(('B'..='Z').filter(|&c| c != 'O' && !moved(c)).all(|c| letters.has(c)));
        // Outside Han, Kana and Hangul the mapping is trusted: a Latin blank glyph may be meant.
        let default = Coverage::from_font(&font);
        assert!(default.has('A') && default.has('O'));
        assert!(letters.len() < default.len());
    }

    #[test]
    fn han_kana_and_hangul_are_checked_and_their_fillers_are_not() {
        for c in ['中', '說', 'あ', 'ア', 'ｱ', '한', '𠀋', '々'] {
            assert!(checks_outline(c), "{c:?}");
        }
        for c in ['A', ' ', '\u{3000}', '，', '\u{3164}', '\u{FFA0}', '\u{115F}', '\u{1160}', '\u{FE00}'] {
            assert!(!checks_outline(c), "{c:?}");
        }
    }

    #[test]
    fn an_unreadable_face_covers_nothing() {
        let mut bytes = INTER.to_vec();
        let (cmap, _) = table(&bytes, b"cmap");
        bytes[cmap..cmap + 4].copy_from_slice(&[0xFF; 4]);
        let font = FontRef::new(&bytes).unwrap();
        assert!(Coverage::from_font(&font).is_empty());
        assert!(Coverage::default().is_empty() && !Coverage::default().has('A'));
    }
}
