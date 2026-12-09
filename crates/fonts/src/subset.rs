//! Subset embedding of a face (spec §2.5): only the glyphs a text uses, as a CID font of its own.
//!
//! The program is cut by `subsetter` (TrueType and CFF outlines, a face of a collection
//! included), which numbers the kept glyphs from 0 and makes CFF programs CID-keyed with CID =
//! glyph. So the PDF font is Identity: a `CIDFontType2` with `/FontFile2` and `/CIDToGIDMap
//! /Identity`, or a `CIDFontType0` with `/FontFile3 /CIDFontType0C`, shown through `Identity-H`.
//! `/W` and `/ToUnicode` come from the wire builders whole embedding uses.
//!
//! The `/BaseFont` tag (`ABCDEF+`) comes from a digest of the program and its Unicode map, so the
//! same glyphs of the same face give the same font, and an identical resource already on the page
//! is reused rather than written again.

use std::collections::BTreeMap;

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};
use skrifa::{
    FontRef, GlyphId, MetadataProvider,
    charmap::{Charmap, MapVariant},
    instance::{LocationRef, Size},
    metrics::GlyphMetrics,
    raw::TableProvider,
};

use crate::chain::{SubstReason, is_default_ignorable};
use crate::face::{FaceData, FaceKey};
use craft_pdf::fonts::wire::{
    CidMapping, FontDescriptorSpec, build_cid_font_dict, build_font_descriptor, build_to_unicode_cmap, build_type0_font_dict,
};

/// The resource name prefix of a subset of the chosen face.
pub const SELECTED_PREFIX: &str = "PCSub";
/// The resource name prefix of a subset of a fallback face.
pub const FALLBACK_PREFIX: &str = "PCFb";

/// The most glyphs one subset takes: two-byte codes, less `.notdef`.
pub const MAX_SUBSET_GLYPHS: usize = 65_534;

/// The glyphs and advances of one face, for laying text out in it.
pub struct FaceGlyphs<'a> {
    charmap: Charmap<'a>,
    advances: GlyphMetrics<'a>,
    units_per_em: f64,
    glyph_count: u32,
}

impl<'a> FaceGlyphs<'a> {
    /// `None` when the face can't be read (it was read before, so only for a damaged face).
    pub fn new(face: &'a FaceData) -> Option<Self> {
        let font = FontRef::from_index(face.bytes.as_ref(), face.index).ok()?;
        let loc = LocationRef::default();
        let units_per_em = f64::from(font.head().ok()?.units_per_em()).max(1.0);
        let glyph_count = u32::from(font.maxp().ok()?.num_glyphs());
        Some(Self { charmap: font.charmap(), advances: font.glyph_metrics(Size::unscaled(), loc), units_per_em, glyph_count })
    }

    /// The glyphs that draw `cluster`, each with the text it stands for: one per character the
    /// face maps, a variation sequence as one glyph when the face has it (else as its base).
    /// Characters the face doesn't map (a mark it lacks, a joiner) draw nothing.
    pub fn cluster(&self, cluster: &str) -> Vec<(u16, String)> {
        let mut out = Vec::new();
        let mut chars = cluster.chars().peekable();
        while let Some(c) = chars.next() {
            if is_default_ignorable(c) {
                continue;
            }
            let mut text = c.to_string();
            let mut gid = self.charmap.map(c);
            if let Some(&vs) = chars.peek().filter(|v| is_default_ignorable(**v))
                && let Some(MapVariant::Variant(g)) = self.charmap.map_variant(c, vs)
            {
                gid = Some(g);
                text.push(vs);
                chars.next();
            }
            if let Some(g) = gid.and_then(|g| u16::try_from(g.to_u32()).ok()).filter(|&g| g != 0 && u32::from(g) < self.glyph_count) {
                out.push((g, text));
            }
        }
        out
    }

    /// The advance of `gid` in ems.
    pub fn advance(&self, gid: u16) -> f64 {
        f64::from(self.advances.advance_width(GlyphId::new(u32::from(gid))).unwrap_or(0.0)) / self.units_per_em
    }

    /// The advance of `text` in ems.
    pub fn width(&self, text: &str) -> f64 {
        self.cluster(text).iter().map(|(g, _)| self.advance(*g)).sum()
    }
}

/// What a subset is in its document.
#[derive(Clone, Copy, Debug)]
pub enum SubsetRole<'a> {
    /// The face the user chose.
    Selected,
    /// A face drawing what the chosen font `wanted` doesn't, for `why`: the font dictionary
    /// records both (`/PCFallbackFor`, `/PCFallbackWhy`), so a report can be rebuilt on reopening.
    Fallback { wanted: &'a str, why: SubstReason },
}

/// A subset in a document: its resource name, and the CID of each source glyph it has.
#[derive(Clone, Debug, PartialEq)]
pub struct EmbeddedSubset {
    pub resource: String,
    pub base_font: String,
    pub cids: BTreeMap<u16, u16>,
}

impl EmbeddedSubset {
    /// The two-byte code of source glyph `gid`; `None` when the subset doesn't have it.
    pub fn code(&self, gid: u16) -> Option<[u8; 2]> {
        self.cids.get(&gid).map(|c| c.to_be_bytes())
    }
}

/// Why `face` may not be subset into a document; `None` when it may.
fn refusal(face: &FaceData) -> Option<&'static str> {
    if !face.permission.embeddable() {
        return Some("this font's licence doesn't allow embedding it in a PDF");
    }
    if face.permission.no_subsetting {
        return Some("this font's licence allows embedding it only whole");
    }
    None
}

/// Subset `glyphs` (source glyph ids, each with the text it stands for) of `face` into `doc`,
/// under a new `PCSub<n>` (selected) or `PCFb<n>` (fallback) resource in `fonts`, or
/// the resource of `fonts` that already is this subset. Refused for a face whose embedding
/// permission forbids it, before the document is changed.
pub fn embed_subset(
    doc: &mut Document,
    fonts: &mut Dict,
    face: &FaceData,
    glyphs: &[(u16, String)],
    role: SubsetRole,
) -> Result<EmbeddedSubset, String> {
    if let Some(why) = refusal(face) {
        return Err(why.into());
    }
    if glyphs.len() > MAX_SUBSET_GLYPHS {
        return Err("the text uses too many glyphs of one font".into());
    }
    let bytes = face.bytes.as_ref();
    let font = FontRef::from_index(bytes, face.index).map_err(|e| e.to_string())?;
    let glyph_count = u32::from(font.maxp().map_err(|e| e.to_string())?.num_glyphs());
    if glyphs.iter().any(|(g, _)| *g == 0 || u32::from(*g) >= glyph_count) {
        return Err("the font has no such glyph".into());
    }
    // Sorted, so the same glyphs always get the same CIDs.
    let mut sorted: Vec<u16> = glyphs.iter().map(|(g, _)| *g).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let remapper = subsetter::GlyphRemapper::new_from_glyphs_sorted(&sorted);
    let subset = subsetter::subset(bytes, face.index, &remapper).map_err(|e| format!("the font could not be subset: {e}"))?;
    let out = FontRef::new(&subset).map_err(|e| format!("the subset font could not be read: {e}"))?;
    let cff = out.table_data(skrifa::Tag::new(b"CFF ")).map(|t| t.as_bytes().to_vec());
    let program = cff.clone().unwrap_or_else(|| subset.clone());

    let loc = LocationRef::default();
    let m = font.metrics(Size::unscaled(), loc);
    let scale = 1000.0 / f64::from(m.units_per_em.max(1));
    let advances = font.glyph_metrics(Size::unscaled(), loc);
    let mut cids = BTreeMap::new();
    let mut widths = BTreeMap::new();
    let mut texts: BTreeMap<u16, &str> = BTreeMap::new();
    for (gid, text) in glyphs {
        let cid = remapper.get(*gid).ok_or("the subset lost a glyph")?;
        cids.insert(*gid, cid);
        let width = f64::from(advances.advance_width(GlyphId::new(u32::from(*gid))).unwrap_or(0.0)) * scale;
        widths.insert(cid, if width.is_finite() { width.clamp(0.0, 16_000.0) } else { 0.0 });
        texts.entry(cid).or_insert(text.as_str());
    }
    let mappings: Vec<CidMapping> =
        texts.iter().map(|(&cid, &unicode)| CidMapping { cid, glyph: cid, width: widths.get(&cid).copied().unwrap_or(0.0), unicode }).collect();
    let to_unicode = build_to_unicode_cmap(&mappings);

    let mut identity = crate::digest::digest(&program).to_vec();
    identity.extend_from_slice(&crate::digest::digest(to_unicode.as_bytes()));
    identity.extend_from_slice(face.postscript.as_bytes());
    match role {
        SubsetRole::Selected => identity.extend_from_slice(b"\0selected"),
        SubsetRole::Fallback { wanted, why } => {
            identity.extend_from_slice(b"\0fallback\0");
            identity.extend_from_slice(wanted.as_bytes());
            identity.extend_from_slice(why.name().as_bytes());
        }
    }
    let digest = crate::digest::digest(&identity);
    let tag: String = digest.iter().take(6).map(|b| char::from(b'A' + b % 26)).collect();
    let postscript: String = face.postscript.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(96).collect();
    let base_font = format!("{tag}+{}", if postscript.is_empty() { "Font" } else { &postscript });
    let prefix = match role {
        SubsetRole::Fallback { .. } => FALLBACK_PREFIX,
        SubsetRole::Selected => SELECTED_PREFIX,
    };
    let key = crate::digest::hex(&digest);
    if let Some(resource) = same_subset(doc, fonts, prefix, &key) {
        return Ok(EmbeddedSubset { resource, base_font, cids });
    }

    let mut program_dict = Dict::new();
    if cff.is_some() {
        program_dict.set(b"Subtype".to_vec(), Object::name("CIDFontType0C"));
    } else {
        program_dict.set(b"Length1".to_vec(), Object::Int(program.len() as i64));
    }
    let program_ref = Object::Ref(doc.add(Object::Stream(Stream::flate(program_dict, &program))));
    let bounds = m.bounds.map_or([0.0, f64::from(m.descent), 1000.0, f64::from(m.ascent)], |b| [b.x_min, b.y_min, b.x_max, b.y_max].map(f64::from));
    let descriptor = build_font_descriptor(&FontDescriptorSpec {
        font_name: &base_font,
        family: &face.family,
        italic_angle: f64::from(m.italic_angle),
        ascent: f64::from(m.ascent) * scale,
        descent: f64::from(m.descent) * scale,
        cap_height: f64::from(m.cap_height.unwrap_or(m.ascent)) * scale,
        bbox: bounds.map(|v| v * scale),
        cff: cff.is_some(),
        program: program_ref,
    });
    let descriptor = Object::Ref(doc.add(Object::Dict(descriptor)));
    // The per-CID `/W` the builder writes for CFF fonts is the one an Identity font needs (CID =
    // glyph of the subset). A TrueType subset is the same font with an identity glyph map.
    let mut cid = build_cid_font_dict(doc, &base_font, descriptor, true, widths, Vec::new(), Vec::new());
    if cff.is_none() {
        cid.set(b"Subtype".to_vec(), Object::name("CIDFontType2"));
        cid.set(b"CIDToGIDMap".to_vec(), Object::name("Identity"));
    }
    let descendant = Object::Ref(doc.add(Object::Dict(cid)));
    let mut top = build_type0_font_dict(doc, &base_font, descendant, None, to_unicode.into_bytes());
    top.set(b"PCSubset".to_vec(), Object::String(PdfString::literal(key.into_bytes())));
    match role {
        SubsetRole::Selected => {}
        SubsetRole::Fallback { wanted, why } => {
            top.set(b"PCFallbackFor".to_vec(), Object::String(PdfString::text(wanted)));
            top.set(b"PCFallbackWhy".to_vec(), Object::name(why.name()));
        }
    }
    let resource = free_name(fonts, prefix);
    fonts.set(resource.as_bytes().to_vec(), Object::Ref(doc.add(Object::Dict(top))));
    Ok(EmbeddedSubset { resource, base_font, cids })
}

/// The chosen face's stand-in on a page: a `PCSub<n>` composite font that names the face by
/// its key (`/PCFace`) and embeds no outlines, so a text can choose the face before anything is
/// drawn with it, drawing finds the face again on this computer, and a face whose licence forbids
/// embedding can be chosen without any of it entering the document. Nothing is shown with it:
/// drawing writes subsets of their own. One placeholder a face per page.
pub fn placeholder(doc: &mut Document, fonts: &mut Dict, face: &FaceData, key: &FaceKey) -> Result<String, String> {
    if let Some(existing) = fonts.iter().find_map(|(name, f)| {
        let d = doc.dict(f)?;
        (name.starts_with(SELECTED_PREFIX.as_bytes()) && read_face_key(doc, &d).as_ref() == Some(key))
            .then(|| String::from_utf8_lossy(name).into_owned())
    }) {
        return Ok(existing);
    }
    let postscript: String = face.postscript.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).take(96).collect();
    let name = if postscript.is_empty() { "Font".to_string() } else { postscript };
    let m = FontRef::from_index(face.bytes.as_ref(), face.index).map_err(|e| e.to_string())?.metrics(Size::unscaled(), LocationRef::default());
    let scale = 1000.0 / f64::from(m.units_per_em.max(1));
    let mut descriptor = build_font_descriptor(&FontDescriptorSpec {
        font_name: &name,
        family: &face.family,
        italic_angle: f64::from(m.italic_angle),
        ascent: f64::from(m.ascent) * scale,
        descent: f64::from(m.descent) * scale,
        cap_height: f64::from(m.cap_height.unwrap_or(m.ascent)) * scale,
        bbox: m
            .bounds
            .map_or([0.0, f64::from(m.descent), 1000.0, f64::from(m.ascent)], |b| [b.x_min, b.y_min, b.x_max, b.y_max].map(f64::from))
            .map(|v| v * scale),
        cff: false,
        program: Object::Null,
    });
    descriptor.remove(b"FontFile2");
    let descriptor = Object::Ref(doc.add(Object::Dict(descriptor)));
    let mut cid = build_cid_font_dict(doc, &name, descriptor, true, BTreeMap::new(), Vec::new(), Vec::new());
    cid.set(b"Subtype".to_vec(), Object::name("CIDFontType2"));
    cid.set(b"CIDToGIDMap".to_vec(), Object::name("Identity"));
    let descendant = Object::Ref(doc.add(Object::Dict(cid)));
    let mut top = build_type0_font_dict(doc, &name, descendant, None, build_to_unicode_cmap(&[]).into_bytes());
    top.set(b"PCFace".to_vec(), Object::Dict(face_key_dict(key)));
    let resource = free_name(fonts, SELECTED_PREFIX);
    fonts.set(resource.as_bytes().to_vec(), Object::Ref(doc.add(Object::Dict(top))));
    Ok(resource)
}

/// `key` as a `/PCFace` dictionary.
fn face_key_dict(key: &FaceKey) -> Dict {
    let mut d = Dict::new();
    d.set(b"PostScript".to_vec(), Object::String(PdfString::text(&key.postscript)));
    d.set(b"Family".to_vec(), Object::String(PdfString::text(&key.family)));
    d.set(b"Index".to_vec(), Object::Int(i64::from(key.index)));
    d.set(b"Digest".to_vec(), Object::String(PdfString::literal(crate::digest::hex(&key.digest).into_bytes())));
    d
}

/// The face key a placeholder font dictionary names (`/PCFace`); `None` for any other font.
pub fn read_face_key(doc: &Document, font: &Dict) -> Option<FaceKey> {
    let d = doc.dict(font.get(b"PCFace")?)?;
    let text = |k: &[u8]| d.get(k).and_then(|o| doc.resolve(o).as_string().map(|s| s.to_text())).filter(|s| !s.is_empty() && s.len() <= 256);
    Some(FaceKey {
        postscript: text(b"PostScript")?,
        family: text(b"Family").unwrap_or_default(),
        index: u32::try_from(d.int(b"Index")?).ok()?,
        digest: crate::digest::from_hex(&text(b"Digest")?)?,
    })
}

/// The font a fallback font dictionary stands in for and why (`/PCFallbackFor`, `/PCFallbackWhy`).
pub fn read_fallback(doc: &Document, font: &Dict) -> Option<(String, SubstReason)> {
    let wanted = doc.resolve(font.get(b"PCFallbackFor")?).as_string()?.to_text();
    let why = SubstReason::from_name(std::str::from_utf8(font.name(b"PCFallbackWhy")?).ok()?)?;
    Some((wanted, why))
}

/// The first free resource name `prefix<n>` in `fonts`.
fn free_name(fonts: &Dict, prefix: &str) -> String {
    let mut n = 0usize;
    while fonts.contains(format!("{prefix}{n}").as_bytes()) {
        n = n.saturating_add(1);
    }
    format!("{prefix}{n}")
}

/// A `prefix` resource of `fonts` that is already the subset `key` names (and not a placeholder).
fn same_subset(doc: &Document, fonts: &Dict, prefix: &str, key: &str) -> Option<String> {
    fonts.iter().filter(|(name, _)| name.starts_with(prefix.as_bytes())).take(4096).find_map(|(name, f)| {
        let d = doc.dict(f)?;
        let same = d.get(b"PCFace").is_none()
            && d.get(b"PCSubset").and_then(|s| doc.resolve(s).as_string().map(|s| s.bytes == key.as_bytes())) == Some(true);
        same.then(|| String::from_utf8_lossy(name).into_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::{FaceBytes, FaceOrigin};
    use crate::pdf::Metrics;
    use crate::test_fonts::{INTER, INTER_MEDIUM, ttc};
    use std::sync::Arc;

    fn face(bytes: Vec<u8>, index: u32) -> FaceData {
        FaceData::read(FaceBytes::Shared(Arc::from(bytes)), index, FaceOrigin::Installed).unwrap()
    }

    /// `text` subset from `face` into a new page font, its codes, and the font's metrics read back.
    fn embed(doc: &mut Document, fonts: &mut Dict, face: &FaceData, text: &str, role: SubsetRole) -> (EmbeddedSubset, Vec<u8>) {
        let glyphs = FaceGlyphs::new(face).unwrap();
        let used: Vec<(u16, String)> = text.chars().flat_map(|c| glyphs.cluster(&c.to_string())).collect();
        let sub = embed_subset(doc, fonts, face, &used, role).unwrap();
        let codes = used.iter().flat_map(|(g, _)| sub.code(*g).unwrap()).collect();
        (sub, codes)
    }

    fn metrics(doc: &Document, fonts: &Dict, resource: &str) -> Metrics {
        Metrics::from_dict(doc, &doc.dict(fonts.get(resource.as_bytes()).unwrap()).unwrap())
    }

    #[test]
    fn a_subset_decodes_to_its_text_and_is_smaller_than_the_font() {
        let inter = face(INTER.to_vec(), 0);
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        let text = "Hello, Wörld";
        let (sub, codes) = embed(&mut doc, &mut fonts, &inter, text, SubsetRole::Selected);
        assert!(sub.resource.starts_with(SELECTED_PREFIX) && sub.base_font.ends_with("+Inter-Regular"), "{sub:?}");
        let m = metrics(&doc, &fonts, &sub.resource);
        assert_eq!(m.decode(&codes), text, "the codes read back as the text");
        assert_eq!(m.encode(text), Some(codes.clone()), "and the text encodes to the same codes");
        let font = doc.dict(fonts.get(sub.resource.as_bytes()).unwrap()).unwrap();
        let program = crate::pdf::embedded_sfnt(&doc, &font).unwrap();
        assert!(program.len() * 10 < INTER.len(), "{} of {}", program.len(), INTER.len());
        let parsed = FontRef::new(&program).unwrap();
        assert!(parsed.maxp().unwrap().num_glyphs() < 32);
        // Its widths are the face's.
        let w = m.codes(&codes).iter().map(|(c, _)| m.width(*c)).sum::<f64>();
        assert!((w - FaceGlyphs::new(&inter).unwrap().width(text)).abs() < 1e-3, "{w}");
    }

    #[test]
    fn the_same_glyphs_reuse_the_resource_and_others_get_their_own() {
        let inter = face(INTER.to_vec(), 0);
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        let (a, _) = embed(&mut doc, &mut fonts, &inter, "abc", SubsetRole::Selected);
        let objects = doc.scan_objects().count();
        let (b, _) = embed(&mut doc, &mut fonts, &inter, "cab", SubsetRole::Selected);
        assert_eq!(a, b, "the same glyphs, in any order, are the same subset");
        assert_eq!(doc.scan_objects().count(), objects, "nothing new is written");
        let (c, _) = embed(&mut doc, &mut fonts, &inter, "abd", SubsetRole::Selected);
        assert_ne!(a.resource, c.resource);
        assert_ne!(a.base_font, c.base_font, "the tag follows the glyphs");
        let why = SubstReason::MissingGlyph;
        let (d, _) = embed(&mut doc, &mut fonts, &inter, "abc", SubsetRole::Fallback { wanted: "DFKai-SB", why });
        assert!(d.resource.starts_with(FALLBACK_PREFIX));
        let font = doc.dict(fonts.get(d.resource.as_bytes()).unwrap()).unwrap();
        assert_eq!(read_fallback(&doc, &font), Some(("DFKai-SB".to_string(), why)));
        // Deterministic across documents.
        let mut other = Document::new_empty();
        let (again, _) = embed(&mut other, &mut Dict::new(), &inter, "abc", SubsetRole::Selected);
        assert_eq!(again.base_font, a.base_font);
    }

    #[test]
    fn the_second_face_of_a_collection_is_subset_from_its_own_outlines() {
        let collection = ttc(&[INTER, INTER_MEDIUM]);
        let medium = face(collection.clone(), 1);
        let regular = face(collection, 0);
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        let (sub, codes) = embed(&mut doc, &mut fonts, &medium, "Wow", SubsetRole::Selected);
        assert!(sub.base_font.ends_with("+Inter-Medium"), "{sub:?}");
        assert_eq!(metrics(&doc, &fonts, &sub.resource).decode(&codes), "Wow");
        let font = doc.dict(fonts.get(sub.resource.as_bytes()).unwrap()).unwrap();
        let program = crate::pdf::embedded_sfnt(&doc, &font).unwrap();
        let w = |f: &FaceData| FaceGlyphs::new(f).unwrap().width("Wow");
        let parsed = FontRef::new(&program).unwrap();
        let drawn = parsed.glyph_metrics(Size::unscaled(), LocationRef::default());
        let units = f64::from(parsed.head().unwrap().units_per_em());
        let got: f64 =
            codes.chunks(2).map(|c| f64::from(drawn.advance_width(GlyphId::new(u32::from(u16::from_be_bytes([c[0], c[1]])))).unwrap()) / units).sum();
        assert!((got - w(&medium)).abs() < 1e-6 && (got - w(&regular)).abs() > 1e-3, "{got} {} {}", w(&medium), w(&regular));
    }

    #[test]
    fn a_placeholder_names_its_face_and_faces_that_forbid_it_are_refused() {
        let inter = face(INTER.to_vec(), 0);
        let key = FaceKey::of(&inter);
        let mut doc = Document::new_empty();
        let mut fonts = Dict::new();
        let name = placeholder(&mut doc, &mut fonts, &inter, &key).unwrap();
        assert_eq!(placeholder(&mut doc, &mut fonts, &inter, &key).unwrap(), name, "one placeholder a face");
        let font = doc.dict(fonts.get(name.as_bytes()).unwrap()).unwrap();
        assert_eq!(read_face_key(&doc, &font), Some(key));
        assert!(crate::pdf::embedded_sfnt(&doc, &font).is_none(), "a placeholder embeds no outlines");
        // A face that may not be embedded can still be chosen: nothing of it is written.
        let restricted = face(crate::testing::with_fs_type(INTER, 0x0002).unwrap(), 0);
        let mut other = Dict::new();
        let kept = placeholder(&mut doc, &mut other, &restricted, &FaceKey::of(&restricted)).unwrap();
        assert!(crate::pdf::embedded_sfnt(&doc, &doc.dict(other.get(kept.as_bytes()).unwrap()).unwrap()).is_none());
        // A subset of the same face is never the placeholder.
        let (sub, _) = embed(&mut doc, &mut fonts, &inter, "A", SubsetRole::Selected);
        assert_ne!(sub.resource, name);
        for fs in [0x0002, 0x0200, 0x0100] {
            let refused = face(crate::testing::with_fs_type(INTER, fs).unwrap(), 0);
            let before = doc.scan_objects().count();
            assert!(embed_subset(&mut doc, &mut fonts, &refused, &[(36, "A".into())], SubsetRole::Selected).is_err(), "{fs:#06x}");
            assert_eq!(doc.scan_objects().count(), before, "nothing written for {fs:#06x}");
        }
        let preview = face(crate::testing::with_fs_type(INTER, 0x0004).unwrap(), 0);
        assert!(embed_subset(&mut doc, &mut fonts, &preview, &[(36, "A".into())], SubsetRole::Selected).is_ok(), "preview and print may be subset");
        assert!(embed_subset(&mut doc, &mut fonts, &inter, &[(u16::MAX, "A".into())], SubsetRole::Selected).is_err());
    }

    #[test]
    fn a_variation_sequence_the_face_lacks_draws_its_base() {
        let inter = face(INTER.to_vec(), 0);
        let glyphs = FaceGlyphs::new(&inter).unwrap();
        assert_eq!(glyphs.cluster("A\u{FE00}"), glyphs.cluster("A"));
        assert!(glyphs.cluster("中").is_empty() && glyphs.cluster("\u{200D}").is_empty());
    }
}
