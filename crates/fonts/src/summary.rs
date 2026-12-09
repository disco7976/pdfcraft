//! What a font index keeps about one face, read from the few tables an index reads (`name`,
//! `OS/2`, `head`, `maxp`, `hhea`, optionally `BASE`) without its outlines or `cmap`, and
//! [`write_sfnt`], which puts tables read separately back into one font for [`FaceSummary::read`].
//!
//! Pure functions over bytes: reading the tables from a file is the caller's (crates/engine).

use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};

use crate::class::{CjkClass, classify};
use crate::permission::EmbedPermission;
use crate::vmetrics::VMetrics;

/// The tables [`FaceSummary::read`] uses, in the order an index should give up the optional one
/// last: `BASE` only refines the ideographic baselines.
pub const SUMMARY_TABLES: [&[u8; 4]; 6] = [b"head", b"hhea", b"maxp", b"OS/2", b"name", b"BASE"];

/// A face as an index lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceSummary {
    /// The English (else first) family name.
    pub family: String,
    /// The family name in Traditional Chinese when the face has one, else [`Self::family`].
    pub family_local: String,
    pub postscript: String,
    /// The English (else first) subfamily name (`Regular`, `Bold Italic`); empty without one.
    pub style: String,
    /// OS/2 `usWeightClass` (400 without one).
    pub weight: u16,
    /// OS/2 `fsSelection` bit 0 or `head` `macStyle` bit 1.
    pub italic: bool,
    pub class: CjkClass,
    /// OS/2 `fsType`; `None` without a readable OS/2 table.
    pub fs_type: Option<u16>,
    pub permission: EmbedPermission,
    /// OS/2 `ulCodePageRange1` bit 31: a symbol font.
    pub symbol: bool,
    /// OS/2 `ulCodePageRange1` and `2` (zero when absent).
    pub code_pages: [u32; 2],
    /// OS/2 `ulUnicodeRange1` to `4`.
    pub unicode_ranges: [u32; 4],
    pub metrics: VMetrics,
}

/// The longest name kept, in bytes; a longer record is not used.
const MAX_NAME_LEN: usize = 128;

impl FaceSummary {
    /// The summary of `font`. Fails without a family name or a valid `head` (units per em); every
    /// other table may be missing or damaged.
    pub fn read(font: &FontRef) -> Result<Self, String> {
        let (family, postscript) = crate::embedding::face_names(font)?;
        let family_local = crate::face::localized(font, StringId::FAMILY_NAME).unwrap_or_else(|| family.clone());
        let style = english_or_first(font, StringId::SUBFAMILY_NAME).unwrap_or_default();
        let metrics = VMetrics::read(font).ok_or("the font has no valid units per em")?;
        let os2 = font.os2().ok();
        let code_pages = os2.as_ref().map_or([0; 2], |t| [t.ul_code_page_range_1().unwrap_or(0), t.ul_code_page_range_2().unwrap_or(0)]);
        let unicode_ranges =
            os2.as_ref().map_or([0; 4], |t| [t.ul_unicode_range_1(), t.ul_unicode_range_2(), t.ul_unicode_range_3(), t.ul_unicode_range_4()]);
        let italic = os2.as_ref().is_some_and(|t| t.fs_selection().bits() & 1 != 0) || font.head().is_ok_and(|h| h.mac_style().bits() & 2 != 0);
        Ok(Self {
            family,
            family_local,
            postscript,
            style,
            weight: os2.as_ref().map_or(400, |t| t.us_weight_class()),
            italic,
            class: classify(font),
            fs_type: os2.as_ref().map(|t| t.fs_type()),
            permission: EmbedPermission::of(font),
            symbol: code_pages[0] & (1 << 31) != 0,
            code_pages,
            unicode_ranges,
            metrics,
        })
    }
}

/// The number of faces in a font file: 1 for a single font, the collection's count (at most
/// `max`) for a `.ttc`/`.otc`, 0 for anything else.
pub fn face_count(bytes: &[u8], max: u32) -> u32 {
    match skrifa::raw::FileRef::new(bytes) {
        Ok(skrifa::raw::FileRef::Font(_)) => 1,
        Ok(skrifa::raw::FileRef::Collection(c)) => c.len().min(max),
        Err(_) => 0,
    }
}

/// [`FaceSummary::read`] of face `index` of a single font or a collection.
pub fn summary_of(bytes: &[u8], index: u32) -> Result<FaceSummary, String> {
    FaceSummary::read(&FontRef::from_index(bytes, index).map_err(|e| e.to_string())?)
}

/// `id`'s English record, else its first, when it is not empty and at most [`MAX_NAME_LEN`] bytes.
fn english_or_first(font: &FontRef, id: StringId) -> Option<String> {
    font.localized_strings(id)
        .find(|s| s.language() == Some("en"))
        .or_else(|| font.localized_strings(id).next())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty() && s.len() <= MAX_NAME_LEN)
}

/// A single sfnt of `tables` (each a tag and its bytes), as if placed `base` bytes into its file
/// (the table offsets count from the file's start, as in a collection). Tables are sorted by tag
/// and 4-byte aligned; checksums are zero, which no reader here checks. `None` when the font
/// would not fit the 32-bit offsets of the format or has more than 65,535 tables.
pub fn write_sfnt(version: [u8; 4], tables: &[([u8; 4], &[u8])], base: u32) -> Option<Vec<u8>> {
    let mut tables = tables.to_vec();
    tables.sort_by_key(|(tag, _)| *tag);
    let count = u16::try_from(tables.len()).ok()?;
    let directory = 12 + 16 * usize::from(count);
    let mut out = Vec::with_capacity(directory + tables.iter().map(|(_, b)| b.len() + 3).sum::<usize>());
    out.extend_from_slice(&version);
    out.extend_from_slice(&count.to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut at = directory;
    for (tag, bytes) in &tables {
        let offset = u32::try_from(at).ok()?.checked_add(base)?;
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&offset.to_be_bytes());
        out.extend_from_slice(&u32::try_from(bytes.len()).ok()?.to_be_bytes());
        at = at.checked_add(bytes.len())?.checked_next_multiple_of(4)?;
    }
    for (_, bytes) in &tables {
        out.extend_from_slice(bytes);
        out.resize(out.len().next_multiple_of(4), 0);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fonts::{INTER, INTER_MEDIUM, tables};

    /// Inter with only the tables an index reads.
    fn summary_tables(font: &[u8]) -> Vec<u8> {
        let all = tables(font);
        let kept: Vec<_> = all.iter().filter(|(t, _)| SUMMARY_TABLES.contains(&t)).map(|(t, b)| (*t, b.as_slice())).collect();
        write_sfnt(font[0..4].try_into().unwrap(), &kept, 0).unwrap()
    }

    #[test]
    fn the_index_tables_alone_give_the_same_face_as_the_whole_font() {
        let whole = FaceSummary::read(&FontRef::new(INTER).unwrap()).unwrap();
        let sparse = summary_tables(INTER);
        assert!(sparse.len() < INTER.len() / 4, "no outlines, no cmap");
        assert_eq!(FaceSummary::read(&FontRef::new(&sparse).unwrap()).unwrap(), whole);
        assert_eq!(whole.family, whole.family_local, "Inter has no Traditional Chinese name");
        assert!(!whole.italic && !whole.symbol && whole.permission.editable());
        let medium = FaceSummary::read(&FontRef::new(&summary_tables(INTER_MEDIUM)).unwrap()).unwrap();
        assert!(medium.weight > whole.weight && medium.postscript != whole.postscript);
    }

    #[test]
    fn faces_are_counted_in_a_collection_up_to_a_limit() {
        let collection = crate::test_fonts::ttc(&[INTER, INTER_MEDIUM]);
        assert_eq!(face_count(INTER, 32), 1);
        assert_eq!((face_count(&collection, 32), face_count(&collection, 1)), (2, 1));
        assert_eq!(face_count(b"not a font", 32), 0);
        assert!(summary_of(&collection, 1).unwrap().weight > summary_of(&collection, 0).unwrap().weight);
        assert!(summary_of(&collection, 2).is_err());
    }

    #[test]
    fn a_face_without_names_or_head_has_no_summary() {
        let all = tables(INTER);
        for missing in [b"name", b"head"] {
            let kept: Vec<_> = all.iter().filter(|(t, _)| t != missing).map(|(t, b)| (*t, b.as_slice())).collect();
            let font = write_sfnt(INTER[0..4].try_into().unwrap(), &kept, 0).unwrap();
            assert!(FaceSummary::read(&FontRef::new(&font).unwrap()).is_err(), "{missing:?}");
        }
    }

    #[test]
    fn written_tables_sit_at_their_offsets_from_the_base() {
        let font = write_sfnt(*b"\0\x01\0\0", &[(*b"zzzz", b"abc"), (*b"aaaa", b"defgh")], 100).unwrap();
        let first_offset = u32::from_be_bytes(font[20..24].try_into().unwrap()) as usize;
        assert_eq!(&font[12..16], b"aaaa", "sorted by tag");
        assert_eq!(&font[first_offset - 100..first_offset - 100 + 5], b"defgh");
        assert_eq!(font.len() % 4, 0);
    }
}
