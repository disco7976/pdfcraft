//! Unicode embedding of an explicitly supplied, embeddable TrueType face, and the policies that
//! decide which faces a document may take: [`validate_bundled_input`] for the fonts we distribute
//! (the optional craft-fonts build input), [`validate_user_font`] for the user's own. Never a
//! system-interface fallback.

use std::collections::HashMap;

use pdfcraft_cos::{Dict, Document, ObjRef, Object};
use skrifa::{
    FontRef, MetadataProvider,
    instance::{LocationRef, Size},
    raw::TableProvider,
};

use crate::permission::{EmbedPermission, embed_permission};
use craft_pdf::fonts::wire::{
    CidMapping, FontDescriptorSpec, build_cid_encoding_cmap, build_cid_font_dict, build_font_descriptor, build_to_unicode_cmap,
    build_type0_font_dict, font_program_stream,
};

/// Compare PDF subset/PostScript names with the full face's family name.
pub fn face_key(name: &str) -> String {
    name.rsplit('+').next().unwrap_or(name).chars().filter(char::is_ascii_alphanumeric).flat_map(char::to_lowercase).collect()
}

/// Full, approved faces of the source family. This never silently selects another family.
pub fn matching_faces(name: &str) -> Vec<&'static crate::EmbeddedFace> {
    let key = face_key(name);
    crate::bundled_faces().filter(|f| face_key(f.family) == key || face_key(&f.name()) == key).collect()
}

/// Whether a complete font program can show every non-newline character.
pub fn covers(bytes: &[u8], text: &str) -> bool {
    FontRef::new(bytes).is_ok_and(|f| text.chars().all(|c| matches!(c, '\n' | '\r') || f.charmap().map(c).is_some_and(|g| g.to_u32() != 0)))
}

/// Names come from the program, never a caller's guessed family.
pub fn names(bytes: &[u8]) -> Result<(String, String), String> {
    validate(bytes)?;
    face_names(&FontRef::new(bytes).map_err(|e| e.to_string())?)
}

/// [`names`] of face `index` of a single font or a font collection, checked by [`validate_face`]
/// instead of [`validate`].
pub fn names_at(bytes: &[u8], index: u32) -> Result<(String, String), String> {
    validate_face(bytes, index)?;
    face_names(&FontRef::from_index(bytes, index).map_err(|e| e.to_string())?)
}

/// The English (else first) family and PostScript names of `f`.
pub(crate) fn face_names(f: &FontRef) -> Result<(String, String), String> {
    use skrifa::string::StringId;
    let family = english_or_first(f, StringId::FAMILY_NAME).ok_or("the font has no family name")?;
    let postscript = english_or_first(f, StringId::POSTSCRIPT_NAME).unwrap_or_else(|| family.replace(' ', ""));
    Ok((family, postscript))
}

/// `f`'s `id` name in English (a Windows `en-US` record or a Macintosh English one, then any
/// other English), else its first record, when that is not empty and at most 128 bytes. Records
/// are sorted by language ID, so a Windows font with names in Traditional Chinese (0x0404) lists
/// them before its US English ones (0x0409): the first record alone is not the English name.
pub(crate) fn english_or_first(f: &FontRef, id: skrifa::string::StringId) -> Option<String> {
    let english = |exact: bool| {
        f.localized_strings(id).find(|s| s.language().is_some_and(|l| if exact { l == "en-US" || l == "en" } else { l.starts_with("en-") }))
    };
    english(true)
        .or_else(|| english(false))
        .or_else(|| f.localized_strings(id).next())
        .map(|s| s.to_string())
        .filter(|s| !s.is_empty() && s.len() <= 128)
}

/// A font we distribute (craft-fonts, `assets/`) or, under [`FontPolicy::OpenOnly`], any font a
/// document takes. Require its own open-licence declaration; never turn a proprietary
/// system-interface fallback into an exported PDF font.
pub fn validate_bundled_input(bytes: &[u8]) -> Result<(), String> {
    let (family, _) = names(bytes)?;
    bundled_policy(&FontRef::new(bytes).map_err(|e| e.to_string())?, &family)
}

/// [`validate_bundled_input`] for face `index` of a single font or a `.ttc`/`.otc` collection:
/// a single font's face 0 is checked exactly as that function checks it; a collection's face by
/// [`validate_face`], the editable-embedding permission and the same licence policy.
pub fn validate_bundled_face(bytes: &[u8], index: u32) -> Result<(), String> {
    if index == 0 && FontRef::new(bytes).is_ok() {
        return validate_bundled_input(bytes);
    }
    let (family, _) = names_at(bytes, index)?;
    let font = FontRef::from_index(bytes, index).map_err(|e| e.to_string())?;
    if !crate::permission::EmbedPermission::of(&font).editable() {
        return Err("this font's embedding permissions prohibit editable outline embedding".into());
    }
    bundled_policy(&font, &family)
}

/// Which fonts on the user's computer (installed, loaded with Load font…, or imported through
/// automation) a document may take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FontPolicy {
    /// What the face's own OS/2 `fsType` permits, as other PDF editors decide; the user is
    /// responsible for holding a licence for the fonts they install.
    #[default]
    Permission,
    /// Only openly licensed fonts, as for the fonts we distribute ([`validate_bundled_input`]).
    OpenOnly,
}

impl FontPolicy {
    /// The environment variable that chooses the policy: `open-only` for [`FontPolicy::OpenOnly`].
    pub const ENV: &'static str = "PDFCRAFT_FONT_POLICY";

    /// The policy a value of [`FontPolicy::ENV`] chooses: `open-only` (any case, surrounding
    /// spaces ignored) for [`FontPolicy::OpenOnly`]; anything else, or nothing, for the default.
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            Some(v) if v.trim().eq_ignore_ascii_case("open-only") => Self::OpenOnly,
            _ => Self::Permission,
        }
    }

    /// The policy this process's environment chooses.
    pub fn current() -> Self {
        Self::parse(std::env::var(Self::ENV).ok().as_deref())
    }
}

/// Face `index` of a font on the user's computer (a single font or a `.ttc`/`.otc` collection),
/// under the [`FontPolicy::current`] policy: [`validate_user_font_with`].
pub fn validate_user_font(bytes: &[u8], index: u32) -> Result<EmbedPermission, String> {
    validate_user_font_with(bytes, index, FontPolicy::current())
}

/// Face `index` of a font on the user's computer, checked by `policy`: the structure checks of
/// [`validate_face`] and a family name, then the permission its OS/2 `fsType` declares. No licence
/// record, excluded-family or authorship check, which are the policy for fonts we distribute;
/// [`FontPolicy::OpenOnly`] adds them back ([`validate_bundled_face`]).
///
/// A face that may not be embedded (Restricted, Bitmap only) is not an error: it is returned
/// with that permission, so a list can show it and the caller can refuse to embed it.
pub fn validate_user_font_with(bytes: &[u8], index: u32, policy: FontPolicy) -> Result<EmbedPermission, String> {
    validate_face(bytes, index)?;
    let font = FontRef::from_index(bytes, index).map_err(|e| e.to_string())?;
    face_names(&font)?;
    if policy == FontPolicy::OpenOnly {
        validate_bundled_face(bytes, index)?;
    }
    Ok(EmbedPermission::of(&font))
}

/// Whether face `index` declares an open licence in its name table (OFL, Apache, Ubuntu,
/// Bitstream Vera or MIT), whoever made it: a user's font that does may still be embedded whole.
pub fn declares_open_licence(bytes: &[u8], index: u32) -> bool {
    FontRef::from_index(bytes, index).is_ok_and(|f| open_licence(&f))
}

/// Whether `f`'s name table declares an open licence; a scan that could not finish says no.
fn open_licence(f: &FontRef) -> bool {
    use skrifa::string::StringId;
    let licences = ["SIL OPEN FONT", "SIL Open Font", "Apache License", "Ubuntu Font Licence", "Bitstream Vera", "MIT License"];
    any_name_record(f, &[StringId::LICENSE_DESCRIPTION], |t| licences.iter().any(|l| t.contains(l))) == Some(true)
}

/// The one Adobe-authored family SXPDF distributes: the built-in Traditional Chinese face
/// (`SXPDF_HANT_FONT`), SIL OFL 1.1, chosen by the project owner and recorded in
/// `ATTRIBUTION.toml`.
const REVIEWED_ADOBE_FAMILY: &str = "Source Han Sans TC";

/// The asset policy for the fonts we distribute: no excluded family, nothing Adobe-authored
/// (except [`REVIEWED_ADOBE_FAMILY`]), and an open licence its name table declares.
fn bundled_policy(f: &FontRef, family: &str) -> Result<(), String> {
    use skrifa::string::StringId;
    let reviewed = family == REVIEWED_ADOBE_FAMILY;
    let key = face_key(family);
    if !reviewed && ["sourcehan", "sourceserif", "sourcesans", "notosanscjk", "notoserifcjk"].iter().any(|n| key.starts_with(n)) {
        return Err("this font family is excluded by the project's asset policy".into());
    }
    // An Adobe scan that could not finish fails closed, like a match.
    if !reviewed
        && any_name_record(f, &[StringId::COPYRIGHT_NOTICE, StringId::MANUFACTURER], |t| t.to_ascii_lowercase().contains("adobe")) != Some(false)
    {
        return Err("Adobe-authored font assets are excluded by the project's asset policy".into());
    }
    if !open_licence(f) {
        return Err("select an openly licensed font whose name table declares its licence (OFL, Apache, Ubuntu, Bitstream Vera or MIT)".into());
    }
    Ok(())
}

/// Name-table text one policy check reads in all.
const MAX_NAME_BYTES: usize = 1 << 20;

/// Whether `found` holds for any record of the name-table strings `ids`, read one at a time
/// within [`MAX_NAME_BYTES`] in all: `Some(true)` for a match, `Some(false)` when every record was
/// read and none matched, `None` when the allowance ran out first (a record that does not fit what
/// is left is not searched). The table can point many records at one large string, so the records
/// are never joined.
fn any_name_record(font: &FontRef, ids: &[skrifa::string::StringId], found: impl Fn(&str) -> bool) -> Option<bool> {
    let mut left = MAX_NAME_BYTES;
    for s in ids.iter().flat_map(|id| font.localized_strings(*id)) {
        let text = s.to_string();
        if text.len() > left {
            return None;
        }
        left -= text.len().max(1).min(left);
        if found(&text) {
            return Some(true);
        }
    }
    Some(false)
}

/// Whether OS/2 `fsType` allows embedding the outlines in a document that stays editable: how
/// several set bits resolve is [`embed_permission`]'s.
fn permits_editable_embedding(fs_type: u16) -> bool {
    embed_permission(Some(fs_type)).editable()
}

/// Validate before allocating any PDF objects, so an invalid font cannot partly mutate a doc.
pub fn validate(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > 16 << 20 {
        return Err("the selected font exceeds 16 MiB".into());
    }
    let font = FontRef::new(bytes).map_err(|_| "select a standalone TrueType/OpenType font (not a font collection)")?;
    if font.fvar().is_ok() {
        return Err("select a static instance of this variable font before embedding".into());
    }
    if (font.glyf().is_err() && font.cff().is_err()) || font.head().is_err() || font.hhea().is_err() || font.hmtx().is_err() {
        return Err("the selected font has no usable TrueType/CFF outlines and metrics".into());
    }
    if font.os2().is_ok_and(|t| !permits_editable_embedding(t.fs_type())) {
        return Err("this font's embedding permissions prohibit editable outline embedding".into());
    }
    let m = font.metrics(Size::unscaled(), LocationRef::default());
    if m.units_per_em == 0 || font.charmap().mappings().next().is_none() {
        return Err("the selected font has no Unicode mapping or valid units per em".into());
    }
    if font.charmap().mappings().take(65_535).count() >= 65_535 {
        return Err("the selected font has too many Unicode mappings for one PDF font".into());
    }
    if font.charmap().mappings().any(|(_, g)| g.to_u32() >= u32::from(m.glyph_count)) {
        return Err("the selected font maps Unicode to a glyph outside its program".into());
    }
    Ok(())
}

/// The most `cmap` mappings [`validate_face`] reads: one per Unicode scalar value.
const MAX_FACE_MAPPINGS: usize = 0x11_0000;

/// The structure checks of [`validate`] for face `index` of a single font or a `.ttc`/`.otc`
/// collection, for a face that is subset rather than embedded whole: no size limit, no limit on
/// the number of Unicode mappings, and no embedding-permission check (the caller reads
/// [`embed_permission`] and decides). A variable font is still refused.
pub fn validate_face(bytes: &[u8], index: u32) -> Result<(), String> {
    let font = FontRef::from_index(bytes, index).map_err(|_| "the file is not a TrueType/OpenType font or has no such face")?;
    if font.table_data(skrifa::Tag::new(b"fvar")).is_some() {
        return Err("select a static instance of this variable font before embedding".into());
    }
    let outlines = match font.glyf() {
        Ok(_) => font.loca(None).is_ok(),
        Err(_) => font.cff().is_ok(),
    };
    if !outlines || font.head().is_err() || font.hhea().is_err() || font.hmtx().is_err() || font.maxp().is_err() {
        return Err("the selected font has no usable TrueType/CFF outlines and metrics".into());
    }
    let m = font.metrics(Size::unscaled(), LocationRef::default());
    if m.units_per_em == 0 || font.charmap().mappings().next().is_none() {
        return Err("the selected font has no Unicode mapping or valid units per em".into());
    }
    if font.charmap().mappings().take(MAX_FACE_MAPPINGS).any(|(_, g)| g.to_u32() >= u32::from(m.glyph_count)) {
        return Err("the selected font maps Unicode to a glyph outside its program".into());
    }
    Ok(())
}

/// Embed the complete font once and provide separate CIDs for Unicode aliases. /ToUnicode,
/// /CIDToGIDMap and widths agree, including supplementary characters, so reopening needs no
/// installed font. Keeping the full program also lets subsequent edits add other glyphs.
pub fn embed(doc: &mut Document, fonts: &mut Dict, bytes: &[u8], family: &str) -> Result<String, String> {
    validate(bytes)?;
    let font = FontRef::new(bytes).map_err(|e| e.to_string())?;
    let mappings: Vec<_> = font
        .charmap()
        .mappings()
        .filter(|(_, gid)| gid.to_u32() > 0)
        .filter_map(|(cp, gid)| char::from_u32(cp).map(|c| (c.to_string(), gid)))
        .collect();
    embed_mapping(doc, fonts, bytes, family, &mappings)
}

/// Explicit glyph mapping for shaped text. A CID can represent a contextual glyph or a
/// ligature, while its ToUnicode retains the logical cluster. The full source program stays exact.
pub fn embed_mapping(
    doc: &mut Document,
    fonts: &mut Dict,
    bytes: &[u8],
    family: &str,
    mappings: &[(String, skrifa::GlyphId)],
) -> Result<String, String> {
    validate(bytes)?;
    if mappings.len() > 65_534 || mappings.iter().any(|(s, _)| s.len() > 4096) {
        return Err("shaped font mapping exceeds its budget".into());
    }
    let font = FontRef::new(bytes).map_err(|e| e.to_string())?;
    let cff = font.glyf().is_err();
    let loc = LocationRef::default();
    let m = font.metrics(Size::unscaled(), loc);
    let scale = 1000.0 / f64::from(m.units_per_em);
    let advances = font.glyph_metrics(Size::unscaled(), loc);
    let mut cff_widths = std::collections::BTreeMap::new();
    let mut gids = vec![0, 0];
    let mut widths = Vec::with_capacity(mappings.len());
    let mut cid_mappings = Vec::with_capacity(mappings.len());
    for (index, (unicode, gid)) in mappings.iter().enumerate() {
        let cid = u16::try_from(index.saturating_add(1)).map_err(|_| "font mapping limit")?;
        let glyph = u16::try_from(gid.to_u32()).map_err(|_| "font glyph limit")?;
        if glyph == 0 || u32::from(glyph) >= u32::from(m.glyph_count) {
            return Err("font contains an unavailable shaped glyph".into());
        }
        let width = advances.advance_width(*gid).unwrap_or(0.0) as f64 * scale;
        if !width.is_finite() || !(0.0..=16_000.0).contains(&width) {
            return Err("font contains an invalid advance".into());
        }
        gids.extend_from_slice(&glyph.to_be_bytes());
        widths.push(Object::Real(width));
        cff_widths.insert(glyph, width);
        cid_mappings.push(CidMapping { cid, glyph, width, unicode });
    }
    let cid_encoding = build_cid_encoding_cmap(&cid_mappings);
    let cmap = build_to_unicode_cmap(&cid_mappings);
    let name = family.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect::<String>();
    if name.is_empty() || name.len() > 128 {
        return Err("the font family name is invalid".into());
    }
    let glyph_map = if cff { cid_encoding.as_bytes() } else { gids.as_slice() };
    let mut programs = ProgramMatch::new(bytes);
    if let Some(resource) = same_resource(doc, fonts, &name, &mut programs, glyph_map, cmap.as_bytes()) {
        return Ok(resource);
    }
    let bounds = m.bounds.ok_or("font has no outline bounds")?;
    // Reuse the program another resource of this page already has, else one registered on another
    // page; source subset programs stay untouched.
    let program = existing_program(doc, fonts, &mut programs).unwrap_or_else(|| font_program_stream(doc, bytes, cff));
    let descriptor = build_font_descriptor(&FontDescriptorSpec {
        font_name: &name,
        family,
        italic_angle: f64::from(m.italic_angle),
        ascent: f64::from(m.ascent) * scale,
        descent: f64::from(m.descent) * scale,
        cap_height: f64::from(m.cap_height.unwrap_or(m.ascent)) * scale,
        bbox: [bounds.x_min, bounds.y_min, bounds.x_max, bounds.y_max].map(|v| f64::from(v) * scale),
        cff,
        program,
    });
    let desc = Object::Ref(doc.add(Object::Dict(descriptor)));
    let cid = build_cid_font_dict(doc, &name, desc, cff, cff_widths, gids, widths);
    let descendant = Object::Ref(doc.add(Object::Dict(cid)));
    let top = build_type0_font_dict(doc, &name, descendant, cff.then(|| cid_encoding.into_bytes()), cmap.into_bytes());
    let mut index = 0usize;
    while fonts.contains(format!("PCFull{index}").as_bytes()) {
        index = index.saturating_add(1);
    }
    let resource = format!("PCFull{index}");
    fonts.set(resource.as_bytes().to_vec(), Object::Ref(doc.add(Object::Dict(top))));
    Ok(resource)
}

/// Whether the stream `object` refers to decodes to `expected`.
fn stream_is(doc: &Document, object: Option<&Object>, expected: &[u8]) -> bool {
    object.is_some_and(|o| match doc.resolve(o).as_ref() {
        Object::Stream(s) => s.decoded_within(expected.len()).is_ok_and(|d| d == expected),
        _ => false,
    })
}

/// Full programs one embedding decodes at most while looking for its own. A real match passes
/// the cheap checks and decodes once; many candidates that pass them come from a hostile file.
const MAX_PROGRAM_DECODES: usize = 16;

/// Recognises the full program written for `bytes`: each candidate stream decodes at most once
/// and within `bytes.len()`, and at most [`MAX_PROGRAM_DECODES`] decode in all.
struct ProgramMatch<'a> {
    bytes: &'a [u8],
    known: HashMap<ObjRef, bool>,
    decodes: usize,
}

impl<'a> ProgramMatch<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, known: HashMap::new(), decodes: 0 }
    }

    /// Whether `r`, holding `object`, is the program.
    fn is(&mut self, doc: &Document, r: ObjRef, object: &Object) -> bool {
        if let Some(&known) = self.known.get(&r) {
            return known;
        }
        let found = match object {
            Object::Stream(s)
                if s.dict.get(b"PCFullFont").is_some()
                    && s.dict.get(b"Length1").and_then(|l| doc.resolve(l).as_int()) == i64::try_from(self.bytes.len()).ok()
                    && self.decodes < MAX_PROGRAM_DECODES =>
            {
                self.decodes = self.decodes.saturating_add(1);
                s.decoded_within(self.bytes.len()).is_ok_and(|data| data == self.bytes)
            }
            _ => false,
        };
        self.known.insert(r, found);
        found
    }

    /// Whether the resource's program is this one.
    fn written(&mut self, doc: &Document, w: &Written) -> bool {
        w.program.as_ref().is_some_and(|r| self.is(doc, r, &doc.get(r)))
    }
}

/// The program for `programs.bytes` that this page's `PCFull` resources, or else the first
/// objects of the document, already have.
fn existing_program(doc: &Document, fonts: &Dict, programs: &mut ProgramMatch) -> Option<Object> {
    written(doc, fonts)
        .find(|w| programs.written(doc, w))
        .map(|w| w.program)
        .or_else(|| doc.scan_objects().take(8192).find_map(|(r, o)| programs.is(doc, r, &o).then_some(Object::Ref(r))))
}

/// A `PCFull` resource that [`embed_mapping`] wrote.
struct Written {
    resource: String,
    top: Dict,
    cid: Dict,
    /// The reference to its full program.
    program: Object,
}

/// The `PCFull` resources in `fonts`, in order.
fn written<'a>(doc: &'a Document, fonts: &'a Dict) -> impl Iterator<Item = Written> + 'a {
    fonts.iter().filter(|(key, _)| key.starts_with(b"PCFull")).take(256).filter_map(move |(key, value)| {
        let top = doc.dict(value)?;
        let cid = doc.dict(doc.resolve(top.get(b"DescendantFonts")?).as_array()?.first()?)?;
        let descriptor = doc.dict(cid.get(b"FontDescriptor")?)?;
        let program = descriptor.get(b"FontFile2").or_else(|| descriptor.get(b"FontFile3")).filter(|p| matches!(p, Object::Ref(_)))?.clone();
        Some(Written { resource: String::from_utf8_lossy(key).into_owned(), top, cid, program })
    })
}

/// A resource in `fonts` that already is this embedding: the same font name, program, glyph map
/// and Unicode map. Editing the same text again reuses it instead of adding another copy.
fn same_resource(doc: &Document, fonts: &Dict, name: &str, programs: &mut ProgramMatch, glyph_map: &[u8], unicode: &[u8]) -> Option<String> {
    written(doc, fonts)
        .find(|w| {
            let glyphs = w.cid.get(b"CIDToGIDMap").or_else(|| w.top.get(b"Encoding"));
            w.top.name(b"BaseFont") == Some(name.as_bytes())
                && stream_is(doc, w.top.get(b"ToUnicode"), unicode)
                && stream_is(doc, glyphs, glyph_map)
                && programs.written(doc, w)
        })
        .map(|w| w.resource)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pdf::Metrics;
    use pdfcraft_cos::Stream;

    /// Offset of a table in an sfnt, from its table directory.
    fn table(bytes: &[u8], tag: &[u8; 4]) -> usize {
        let count = usize::from(u16::from_be_bytes([bytes[4], bytes[5]]));
        (0..count)
            .map(|i| 12 + 16 * i)
            .find(|&r| &bytes[r..r + 4] == tag)
            .map(|r| u32::from_be_bytes(bytes[r + 8..r + 12].try_into().unwrap()) as usize)
            .unwrap()
    }

    /// The bundled Inter with its OS/2 `fsType` replaced.
    fn inter_with_fs_type(fs_type: u16) -> Vec<u8> {
        let mut bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf").to_vec();
        let os2 = table(&bytes, b"OS/2");
        bytes[os2 + 8..os2 + 10].copy_from_slice(&fs_type.to_be_bytes());
        bytes
    }

    #[test]
    fn several_embedding_bits_resolve_to_the_least_restrictive() {
        // The TeX Gyre faces: Preview & Print and Editable.
        assert!(validate(&inter_with_fs_type(0x000C)).is_ok());
        assert!(validate(&inter_with_fs_type(0x000A)).is_ok(), "Editable over Restricted");
        assert!(validate(&inter_with_fs_type(0x0000)).is_ok(), "Installable");
        assert!(validate(&inter_with_fs_type(0x0008)).is_ok());
        assert!(validate(&inter_with_fs_type(0x0108)).is_ok(), "no subsetting: the full program is embedded anyway");
        for refused in [0x0002, 0x0004, 0x0006, 0x0208, 0x0200] {
            assert!(validate(&inter_with_fs_type(refused)).is_err(), "{refused:#06x}");
        }
    }

    #[test]
    fn a_face_is_validated_in_a_collection_and_past_the_whole_embedding_limits() {
        use crate::test_fonts::{INTER, INTER_MEDIUM, ttc, with_table};
        let collection = ttc(&[INTER, INTER_MEDIUM]);
        assert!(validate(&collection).is_err(), "a whole embedding still takes one font");
        assert!(validate_face(&collection, 0).is_ok() && validate_face(&collection, 1).is_ok());
        assert!(validate_face(&collection, 2).is_err());
        let (regular, medium) = (names_at(&collection, 0).unwrap(), names_at(&collection, 1).unwrap());
        assert_eq!(regular, names(INTER).unwrap(), "face 0 is the first font");
        assert_ne!(regular.1, medium.1);
        assert_eq!(names_at(INTER, 0), names(INTER));
        assert!(names_at(INTER, 1).is_err(), "a single font has face 0 only");
        // Past 16 MiB.
        let mut large = INTER.to_vec();
        large.resize((16 << 20) + 1, 0);
        assert!(validate(&large).is_err());
        assert!(validate_face(&large, 0).is_ok());
        // The permission is the caller's to read, not a structural fault.
        assert!(validate(&inter_with_fs_type(0x0002)).is_err());
        assert!(validate_face(&inter_with_fs_type(0x0002), 0).is_ok());
        // A variable font is refused, even with an `fvar` table nothing can parse.
        assert!(validate_face(&with_table(INTER, b"fvar", vec![0; 16]), 0).is_err());
    }

    #[test]
    fn a_collection_face_passes_the_licence_policy_a_single_font_would() {
        use crate::test_fonts::{INTER, INTER_MEDIUM, ttc};
        let collection = ttc(&[INTER, INTER_MEDIUM]);
        assert!(validate_bundled_input(&collection).is_err(), "a whole file is still one font");
        assert!(validate_bundled_face(&collection, 0).is_ok() && validate_bundled_face(&collection, 1).is_ok());
        assert!(validate_bundled_face(&collection, 2).is_err());
        assert_eq!(validate_bundled_face(INTER, 0), validate_bundled_input(INTER));
        let restricted = inter_with_fs_type(0x0002);
        assert!(validate_bundled_face(&ttc(&[INTER, &restricted]), 1).is_err(), "the face's own fsType is read");
        assert!(validate_bundled_face(&ttc(&[INTER, &restricted]), 0).is_ok());
    }

    #[test]
    fn a_users_font_is_judged_by_its_embedding_permission_alone() {
        use crate::test_fonts::{INTER, INTER_MEDIUM, ttc, without_open_licence};
        use crate::{EmbedLevel, permission::embed_permission};
        let proprietary = without_open_licence(INTER);
        assert!(validate_bundled_input(&proprietary).is_err(), "the distribution policy wants an open licence");
        assert!(!declares_open_licence(&proprietary, 0) && declares_open_licence(INTER, 0));
        assert_eq!(
            validate_user_font_with(&proprietary, 0, FontPolicy::Permission),
            Ok(embed_permission(FontRef::new(INTER).unwrap().os2().ok().map(|t| t.fs_type())))
        );
        // A face that may not be embedded is listed with its permission, not refused.
        let level = |fs| validate_user_font_with(&without_open_licence(&inter_with_fs_type(fs)), 0, FontPolicy::Permission).map(|p| p.level);
        assert_eq!(level(0x0002), Ok(EmbedLevel::Restricted));
        assert_eq!(level(0x0200), Ok(EmbedLevel::BitmapOnly));
        assert_eq!(level(0x0004), Ok(EmbedLevel::PreviewPrint));
        // Collection faces, and past the whole-embedding limits.
        let collection = ttc(&[&proprietary, INTER_MEDIUM]);
        assert!(validate_user_font_with(&collection, 0, FontPolicy::Permission).is_ok());
        assert!(validate_user_font_with(&collection, 1, FontPolicy::Permission).is_ok());
        assert!(validate_user_font_with(&collection, 2, FontPolicy::Permission).is_err());
        let mut large = proprietary.clone();
        large.resize((16 << 20) + 1, 0);
        assert!(validate_user_font_with(&large, 0, FontPolicy::Permission).is_ok());
        // Structure is still checked.
        assert!(validate_user_font_with(&crate::test_fonts::with_table(INTER, b"fvar", vec![0; 16]), 0, FontPolicy::Permission).is_err());
        assert!(validate_user_font_with(&INTER[..1000], 0, FontPolicy::Permission).is_err());
    }

    #[test]
    fn the_open_only_policy_applies_the_distribution_policy_to_a_users_font() {
        use crate::test_fonts::{INTER, INTER_MEDIUM, ttc, without_open_licence};
        let proprietary = without_open_licence(INTER);
        assert!(validate_user_font_with(&proprietary, 0, FontPolicy::OpenOnly).is_err());
        assert!(validate_user_font_with(&ttc(&[INTER, &proprietary]), 1, FontPolicy::OpenOnly).is_err());
        assert!(validate_user_font_with(&ttc(&[INTER, INTER_MEDIUM]), 1, FontPolicy::OpenOnly).is_ok());
        assert!(validate_user_font_with(INTER, 0, FontPolicy::OpenOnly).is_ok());
        assert!(validate_user_font_with(&inter_with_fs_type(0x0002), 0, FontPolicy::OpenOnly).is_err(), "it may not be embedded");
        assert_eq!(FontPolicy::parse(Some(" Open-Only ")), FontPolicy::OpenOnly);
        for other in [None, Some(""), Some("open"), Some("permission")] {
            assert_eq!(FontPolicy::parse(other), FontPolicy::Permission, "{other:?}");
        }
    }

    /// Every reader of a face, on one possibly hostile input: none may panic.
    fn read_everything(bytes: &[u8], index: u32) -> bool {
        let valid = validate_face(bytes, index).is_ok();
        let _ = names_at(bytes, index);
        let _ = validate_bundled_face(bytes, index);
        let _ = validate_user_font_with(bytes, index, FontPolicy::Permission);
        let _ = validate_user_font_with(bytes, index, FontPolicy::OpenOnly);
        if let Ok(font) = FontRef::from_index(bytes, index) {
            let _ = crate::FaceSummary::read(&font);
        }
        let _ = crate::FaceData::read(crate::FaceBytes::Shared(bytes.into()), index, crate::FaceOrigin::UserFile);
        if let Ok(font) = FontRef::from_index(bytes, index) {
            let _ = crate::Coverage::from_font(&font);
            let _ = crate::class::classify(&font);
            let _ = crate::class::face_han_region(&font);
            let _ = crate::VMetrics::read(&font);
            let _ = crate::EmbedPermission::of(&font);
        }
        valid
    }

    #[test]
    fn malformed_faces_are_refused_without_panicking() {
        use crate::test_fonts::{INTER, INTER_MEDIUM, record, table, ttc};
        let set_u32 = |bytes: &mut Vec<u8>, at: usize, v: u32| bytes[at..at + 4].copy_from_slice(&v.to_be_bytes());
        // Truncated, single and collection.
        let collection = ttc(&[INTER, INTER_MEDIUM]);
        for len in [0, 1, 4, 11, 12, 20, 27, 100, 1000] {
            assert!(!read_everything(&INTER[..len], 0), "{len} bytes");
            assert!(!read_everything(&collection[..len], 1), "{len} bytes of a collection");
        }
        for len in [INTER.len() / 4, INTER.len() / 2, INTER.len() - 1] {
            read_everything(&INTER[..len], 0);
            read_everything(&collection[..collection.len() - INTER.len() + len], 1);
        }
        // Each table moved to offset 0 or past the end, or made endless.
        let required = [b"cmap", b"glyf", b"head", b"hhea", b"hmtx", b"loca", b"maxp"];
        let count = usize::from(u16::from_be_bytes([INTER[4], INTER[5]]));
        for r in (0..count).map(|i| 12 + 16 * i) {
            let tag: [u8; 4] = INTER[r..r + 4].try_into().unwrap();
            for (field, value) in [(8, 0), (8, u32::MAX), (12, u32::MAX)] {
                let mut bytes = INTER.to_vec();
                set_u32(&mut bytes, r + field, value);
                let valid = read_everything(&bytes, 0);
                if required.contains(&&tag) && value == u32::MAX {
                    assert!(!valid, "{} at {field} = {value:#x}", String::from_utf8_lossy(&tag));
                }
            }
        }
        // A damaged OS/2 table grants nothing.
        let mut bytes = INTER.to_vec();
        let os2 = record(&bytes, b"OS/2").unwrap();
        set_u32(&mut bytes, os2 + 8, u32::MAX);
        assert!(!crate::EmbedPermission::of(&FontRef::new(&bytes).unwrap()).embeddable());
        // A collection claiming u32::MAX faces, and faces at offset 0 or past the end.
        let mut bytes = collection.clone();
        set_u32(&mut bytes, 8, u32::MAX);
        for index in [0, 1, 2, u32::MAX] {
            assert!(!read_everything(&bytes, index), "face {index} of u32::MAX");
        }
        for offset in [0, u32::MAX] {
            let mut bytes = collection.clone();
            set_u32(&mut bytes, 16, offset);
            assert!(!read_everything(&bytes, 1), "face at {offset:#x}");
            assert!(read_everything(&bytes, 0), "the other face is untouched");
        }
        // Overlapping tables: `cmap` pointed at `glyf`'s data.
        let mut bytes = INTER.to_vec();
        let (glyf, glyf_len) = table(&bytes, b"glyf");
        let cmap = record(&bytes, b"cmap").unwrap();
        set_u32(&mut bytes, cmap + 8, glyf as u32);
        set_u32(&mut bytes, cmap + 12, glyf_len as u32);
        read_everything(&bytes, 0);
    }

    #[test]
    fn full_unicode_embedding_keeps_outlines_advances_and_roundtrip_codes() {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        let name = embed(&mut doc, &mut fonts, bytes, "Inter").unwrap();
        let font = doc.dict(fonts.get(name.as_bytes()).unwrap()).unwrap();
        let m = Metrics::from_dict(&doc, &font);
        let text = "Aé ΩЖ €";
        let codes = m.encode(text).unwrap();
        assert_eq!(m.decode(&codes), text);
        assert_eq!(crate::pdf::embedded_sfnt(&doc, &font).unwrap(), bytes);
        let sfnt = FontRef::new(bytes).unwrap();
        for (ch, (code, _)) in text.chars().zip(m.codes(&codes)) {
            let gid = sfnt.charmap().map(ch).unwrap();
            let w = sfnt.glyph_metrics(Size::unscaled(), LocationRef::default()).advance_width(gid).unwrap() as f64
                / f64::from(sfnt.metrics(Size::unscaled(), LocationRef::default()).units_per_em);
            assert!((m.width(code) - w).abs() < 1e-8);
        }
        let before = doc.object_numbers().len();
        assert!(embed(&mut doc, &mut fonts, b"broken font", "Broken").is_err());
        assert!(embed_mapping(&mut doc, &mut fonts, bytes, "Inter", &[("X".into(), skrifa::GlyphId::new(65_535))]).is_err());
        assert_eq!(doc.object_numbers().len(), before);
        let programs = || doc.scan_objects().filter(|(_, o)| matches!(o.as_ref(), Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count();
        assert_eq!(programs(), 1);
        let mut second = Dict::new();
        embed(&mut doc, &mut second, bytes, "Inter").unwrap();
        assert_eq!(doc.scan_objects().filter(|(_, o)| matches!(o.as_ref(), Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count(), 1);
        assert_eq!(face_key("ABCDEF+Droid-Sans-Fallback"), face_key("Droid Sans Fallback"));
    }

    #[test]
    fn licence_policy_reads_name_records_one_at_a_time() {
        use skrifa::string::StringId;
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        assert!(validate_bundled_input(bytes).is_ok(), "an OFL font passes");
        let face = FontRef::new(bytes).unwrap();
        assert_eq!(any_name_record(&face, &[StringId::LICENSE_DESCRIPTION], |t| t.contains("SIL Open Font")), Some(true));
        assert_eq!(any_name_record(&face, &[StringId::LICENSE_DESCRIPTION], |_| false), Some(false));
        assert_eq!(any_name_record(&face, &[], |_| true), Some(false), "no ids, no records");
    }

    #[test]
    fn embedding_the_same_text_again_reuses_its_resource_and_program() {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        let face = FontRef::new(bytes).unwrap();
        let glyph = |c| face.charmap().map(c).unwrap();
        let programs = |doc: &Document| {
            doc.scan_objects().filter(|(_, o)| matches!(o.as_ref(), Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count()
        };
        // Objects before the program push it past the first 8192 that the document-wide search reads.
        let mut doc = Document::new_empty();
        for _ in 0..9000 {
            doc.add(Object::Null);
        }
        let mut fonts = Dict::new();
        let full = embed(&mut doc, &mut fonts, bytes, "Inter").unwrap();
        let objects = doc.scan_objects().count();
        assert_eq!(embed(&mut doc, &mut fonts, bytes, "Inter").unwrap(), full, "the same embedding is the same resource");
        let shaped = [("fi".to_string(), glyph('f')), ("é".to_string(), glyph('é'))];
        let first = embed_mapping(&mut doc, &mut fonts, bytes, "Inter", &shaped).unwrap();
        assert_ne!(first, full, "another mapping is another resource");
        assert_eq!(embed_mapping(&mut doc, &mut fonts, bytes, "Inter", &shaped).unwrap(), first);
        assert_eq!(embed_mapping(&mut doc, &mut fonts, bytes, "Inter", &shaped[..1]).map(|r| r != first), Ok(true), "a different mapping");
        assert_eq!(programs(&doc), 1, "one program for every mapping");
        assert_eq!(fonts.iter().count(), 3);
        assert!(doc.scan_objects().count() > objects);
        // Another writer may have compressed the streams since; the page still recognises them.
        for (r, o) in doc.scan_objects().collect::<Vec<_>>() {
            if let Object::Stream(st) = o.as_ref()
                && st.dict.get(b"Filter").is_none()
            {
                let data = st.decoded().unwrap();
                doc.set(r, Object::Stream(Stream::flate(st.dict.clone(), &data)));
            }
        }
        let objects = doc.scan_objects().count();
        assert_eq!(embed(&mut doc, &mut fonts, bytes, "Inter").unwrap(), full);
        assert_eq!(embed_mapping(&mut doc, &mut fonts, bytes, "Inter", &shaped).unwrap(), first);
        assert_eq!(doc.scan_objects().count(), objects, "nothing new is written");
        // A different program under the same name is not taken for this one.
        let other = include_bytes!("../../../assets/fonts/Inter-Medium.ttf");
        let mut more = fonts.clone();
        let medium = embed(&mut doc, &mut more, other, "Inter").unwrap();
        assert!(!fonts.contains(medium.as_bytes()), "{medium} is new");
        assert_eq!(programs(&doc), 2);
    }

    #[test]
    fn the_program_search_decodes_each_candidate_once_and_few_in_all() {
        let bytes = b"the program".as_slice();
        let decoy = |doc: &mut Document| {
            let mut d = Dict::new();
            d.set(b"PCFullFont".to_vec(), Object::Bool(true));
            d.set(b"Length1".to_vec(), Object::Int(bytes.len() as i64));
            doc.add(Object::Stream(Stream::flate(d, &[0; 4096])))
        };
        let resource = |doc: &mut Document, program: ObjRef| {
            let mut descriptor = Dict::new();
            descriptor.set(b"FontFile2".to_vec(), Object::Ref(program));
            let mut cid = Dict::new();
            cid.set(b"FontDescriptor".to_vec(), Object::Dict(descriptor));
            let mut top = Dict::new();
            top.set(b"DescendantFonts".to_vec(), Object::Array(vec![Object::Dict(cid)]));
            doc.add(Object::Dict(top))
        };
        // 200 resources sharing one decoy program decode it once.
        let mut doc = Document::new_empty();
        let shared = decoy(&mut doc);
        let mut fonts = Dict::new();
        for i in 0..200 {
            let r = resource(&mut doc, shared);
            fonts.set(format!("PCFull{i}").into_bytes(), Object::Ref(r));
        }
        let mut programs = ProgramMatch::new(bytes);
        assert_eq!(existing_program(&doc, &fonts, &mut programs), None);
        assert_eq!(programs.decodes, 1);
        // 100 distinct decoys decode a bounded number of times.
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        for i in 0..100 {
            let program = decoy(&mut doc);
            let r = resource(&mut doc, program);
            fonts.set(format!("PCFull{i}").into_bytes(), Object::Ref(r));
        }
        let mut programs = ProgramMatch::new(bytes);
        assert_eq!(existing_program(&doc, &fonts, &mut programs), None);
        assert_eq!(programs.decodes, MAX_PROGRAM_DECODES);
    }

    #[test]
    fn the_full_program_is_written_compressed_and_another_page_reuses_it() {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        let mut doc = Document::new_empty();
        let mut first = Dict::new();
        embed(&mut doc, &mut first, bytes, "Inter").unwrap();
        let program = || {
            doc.scan_objects()
                .find_map(|(_, o)| match o.as_ref() {
                    Object::Stream(s) if s.dict.get(b"PCFullFont").is_some() => Some(s.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let stream = program();
        assert_eq!(stream.dict.name(b"Filter"), Some(b"FlateDecode".as_slice()));
        assert!(stream.raw.len() < bytes.len(), "{} of {} bytes", stream.raw.len(), bytes.len());
        assert_eq!(stream.decoded().unwrap(), bytes);
        // Another page's resources don't have it, so it is found among the document's objects.
        let objects = doc.scan_objects().count();
        let mut second = Dict::new();
        embed(&mut doc, &mut second, bytes, "Inter").unwrap();
        let programs = doc.scan_objects().filter(|(_, o)| matches!(o.as_ref(), Object::Stream(s) if s.dict.get(b"PCFullFont").is_some())).count();
        assert_eq!(programs, 1, "one program for both pages");
        assert!(doc.scan_objects().count() > objects, "the second page gets its own resource");
    }

    #[test]
    fn custom_cmap_wire_builders_round_trip_through_metrics_across_chunks_and_surrogates() {
        let mut doc = Document::new_empty();
        let mut cff_widths = std::collections::BTreeMap::new();
        let mut entries: Vec<(u16, u16, f64, String)> =
            vec![(1, 301, 512.0, "A".into()), (2, 302, 625.0, "é".into()), (3, 303, 750.0, "fi".into()), (4, 304, 880.0, "𠀋".into())];
        // Exceed the 100-entry CMap chunk size so multi-block begincidchar/beginbfchar output is exercised.
        for i in 5..=125u16 {
            let ch = char::from_u32(0x4E00 + u32::from(i)).unwrap();
            entries.push((i, 300 + i, 500.0 + f64::from(i), ch.to_string()));
        }
        for &(_, glyph, width, _) in &entries {
            cff_widths.insert(glyph, width);
        }
        let cid_mappings: Vec<_> = entries
            .iter()
            .map(|(cid, glyph, width, unicode)| CidMapping { cid: *cid, glyph: *glyph, width: *width, unicode: unicode.as_str() })
            .collect();
        let cid_encoding = build_cid_encoding_cmap(&cid_mappings);
        let to_unicode = build_to_unicode_cmap(&cid_mappings);
        let program = font_program_stream(&mut doc, b"OTTO", true);
        let descriptor = build_font_descriptor(&FontDescriptorSpec {
            font_name: "CustomCffTest",
            family: "CustomCffTest",
            italic_angle: 0.0,
            ascent: 800.0,
            descent: -200.0,
            cap_height: 700.0,
            bbox: [0.0, -200.0, 1000.0, 800.0],
            cff: true,
            program,
        });
        let desc = Object::Ref(doc.add(Object::Dict(descriptor)));
        let cid = build_cid_font_dict(&mut doc, "CustomCffTest", desc, true, cff_widths, Vec::new(), Vec::new());
        let descendant = Object::Ref(doc.add(Object::Dict(cid)));
        let top = build_type0_font_dict(&mut doc, "CustomCffTest", descendant, Some(cid_encoding.into_bytes()), to_unicode.into_bytes());

        let m = Metrics::from_dict(&doc, &top);
        for &(cid_code, glyph, width, ref expected) in &entries {
            let code = u32::from(cid_code);
            let bytes = cid_code.to_be_bytes();
            assert_eq!(m.decode(&bytes), *expected, "cid {cid_code} ToUnicode");
            assert_eq!(m.cid(code), u32::from(glyph), "cid {cid_code} PCGlyphs mapping");
            assert!((m.width(code) - width / 1000.0).abs() < 1e-8, "cid {cid_code} width");
        }
    }
}
