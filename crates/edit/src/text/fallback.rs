use super::HashSet;
use super::interp::{Shown, Ts};
use super::lines::page_dict;
use super::{
    Dict, Document, EditError, EmbeddedFace, GlyphError, HashMap, Metrics, Object, Op, PdfString, Stream, TextLine, japanese_glyph_from, parse,
};
use pdfcraft_fonts::chain::source_refusal;
use pdfcraft_fonts::{ChainRequest, CjkClass, FaceData, FaceResolver, GlyphSubstitution, HanRegion, SubstReason};
use std::cell::RefCell;
use std::sync::Arc;

/// Text → the runs that show it: each run's font resource name and the bytes shown in that font.
pub(super) type Encoder = Box<dyn Fn(&str) -> Option<Vec<Type3Run>>>;

/// One run a rewrite shows: bytes drawn in one generated font. `spacing` set (a variation
/// selector's run) shows at that character spacing: its empty glyph advances nothing, and the
/// spacing in force must not add to it either.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Type3Run {
    pub(super) name: String,
    pub(super) bytes: Vec<u8>,
    pub(super) spacing: Option<f64>,
}

/// A Unicode variation selector (U+FE00..U+FE0F): it picks a variant of the character before it
/// and has no glyph of its own. The Type 3 fallback gives it an empty zero-width glyph instead of
/// failing the edit on it.
pub(super) fn is_variation_selector(ch: char) -> bool {
    matches!(u32::from(ch), 0xFE00..=0xFE0F)
}

/// A variation selector's glyph procedure: nothing painted, zero advance.
const SELECTOR_GLYPH_PROC: &[u8] = b"0 0 0 0 0 0 d1\n";

fn is_win_ansi_char(c: char) -> bool {
    c == '\t' || pdfcraft_fonts::win_ansi_byte(c).is_some()
}

pub(crate) fn needs_type3(text: &str) -> bool {
    text.chars().any(|c| !is_win_ansi_char(c))
}

/// The `/Name` of the Type 3 fonts generated for Japanese text (from the bundled faces).
const JAPANESE_FONT_NAME: &str = "PCJapanese";

/// The `/Name` of the Type 3 fonts generated for Hebrew text.
const HEBREW_FONT_NAME: &str = "PCHebrew";

/// The `/Name` of the Type 3 fonts generated from the bundled Latin (Inter) face.
const LATIN_FONT_NAME: &str = "PCLatin";

/// The `/Name` of the Type 3 fonts generated from a face the resolver offered (an installed
/// Traditional Chinese face, say).
const HAN_FONT_NAME: &str = "PCHan";

/// Whether `font` is one of those generated fonts (Latin, Japanese, Han, Hebrew or Thai): a
/// replacement longer than one of them is split across several, which read back as one line (see
/// [`same_font`]).
pub(super) fn is_type3_fallback(font: &Dict) -> bool {
    font.name(b"Subtype") == Some(b"Type3")
        && font
            .name(b"Name")
            .is_some_and(|n| [JAPANESE_FONT_NAME, HEBREW_FONT_NAME, LATIN_FONT_NAME, HAN_FONT_NAME, "PCThai"].iter().any(|name| n == name.as_bytes()))
}

/// The bundled face `face` was read from, when it is one.
fn bundled_entry(face: &FaceData) -> Option<&'static EmbeddedFace> {
    if face.origin != pdfcraft_fonts::FaceOrigin::Bundled {
        return None;
    }
    let bytes = face.bytes.as_ref();
    let latin = pdfcraft_fonts::document_latin_fonts(false).into_iter().chain(pdfcraft_fonts::document_latin_fonts(true));
    pdfcraft_fonts::bundled_faces()
        .chain(latin)
        .find(|e| e.index == face.index && std::ptr::eq(e.bytes.as_ptr(), bytes.as_ptr()) && e.bytes.len() == bytes.len())
}

/// The family name a face is reported under ("BIZ UDPGothic", "Microsoft JhengHei").
pub(crate) fn face_family(face: &FaceData) -> Arc<str> {
    bundled_entry(face).map_or_else(|| face.family.clone(), |e| Arc::from(e.family))
}

/// The generated font's `/Name` and its resource prefix: Hebrew, the bundled Latin face, the
/// other bundled faces (the Japanese ones, and the Traditional Chinese one), or a face the
/// resolver offered.
fn fallback_names(face: &FaceData, hebrew: bool) -> (&'static str, &'static str) {
    if hebrew {
        (HEBREW_FONT_NAME, "PCHe")
    } else if bundled_entry(face).is_some_and(|e| e.family == "Inter")
        || (face.origin == pdfcraft_fonts::FaceOrigin::Bundled && face.family.starts_with("Inter"))
    {
        (LATIN_FONT_NAME, "PCLat")
    } else if face.origin == pdfcraft_fonts::FaceOrigin::Bundled {
        (JAPANESE_FONT_NAME, "PCJp")
    } else {
        (HAN_FONT_NAME, "PCHan")
    }
}

/// Drops the generated fallback fonts ([`is_type3_fallback`]) that nothing on `page` shows any more.
/// Each rewrite generates its own, with the outlines of every character it draws, so without this
/// an earlier rewrite's fonts stay in the page's resources and the file. Only a font dictionary the
/// page owns is changed (a rewrite gives the page its own), and nothing is dropped unless every
/// content stream that may name the page's fonts can be read: the page's own, and those of form
/// XObjects and Type 3 glyphs that have no resources of their own and so use the page's.
pub(super) fn drop_unused_fallback_fonts(doc: &mut Document, page: usize) {
    let Ok(p) = page_dict(doc, page) else { return };
    let Some(Object::Dict(mut resources)) = p.dict.get(b"Resources").cloned() else { return };
    let Some(mut fonts) = resources.get(b"Font").and_then(|f| doc.dict(f)) else { return };
    let generated: Vec<Vec<u8>> =
        fonts.iter().filter(|(_, f)| doc.dict(f).is_some_and(|d| is_type3_fallback(&d))).map(|(name, _)| name.clone()).collect();
    if generated.is_empty() {
        return;
    }
    let Some(shown) = fonts_shown(doc, &p.dict, &resources) else { return };
    let unused: Vec<&Vec<u8>> = generated.iter().filter(|name| !shown.contains(*name)).collect();
    if unused.is_empty() {
        return;
    }
    for name in unused {
        fonts.remove(name);
    }
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    // Nothing is lost if this fails: the fonts just stay.
    let _ = doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)));
}

/// The font resource names `Tf` selects in the page's content and in the content that uses the
/// page's resources (see [`drop_unused_fallback_fonts`]), or `None` if any of it can't be read.
fn fonts_shown(doc: &Document, page: &Dict, resources: &Dict) -> Option<std::collections::HashSet<Vec<u8>>> {
    let mut streams: Vec<Object> = match page.get(b"Contents") {
        None => Vec::new(),
        Some(c) => match &*doc.resolve(c) {
            Object::Array(a) => a.clone(),
            _ => vec![c.clone()],
        },
    };
    // Form XObjects without their own resources use the page's, however deeply they are nested
    // (ISO 32000-1 §7.8.3), so every form the page can reach is visited.
    let mut pending: Vec<Dict> = vec![resources.clone()];
    let mut seen = std::collections::HashSet::new();
    while let Some(res) = pending.pop() {
        for (_, x) in res.get(b"XObject").and_then(|x| doc.dict(x)).unwrap_or_default().iter() {
            let Some(r) = x.as_ref() else { continue };
            if !seen.insert(r) {
                continue;
            }
            if seen.len() > 4096 {
                return None;
            }
            let Object::Stream(s) = &*doc.get(r) else { continue };
            if s.dict.name(b"Subtype") != Some(b"Form") {
                continue;
            }
            match s.dict.get(b"Resources").and_then(|r| doc.dict(r)) {
                Some(own) => pending.push(own),
                None => streams.push(x.clone()),
            }
        }
    }
    // And so do Type 3 glyph procedures without their own (the generated fonts' are outlines only).
    for (_, f) in resources.get(b"Font").and_then(|f| doc.dict(f)).unwrap_or_default().iter() {
        if let Some(font) = doc.dict(f).filter(|d| d.name(b"Subtype") == Some(b"Type3") && !d.contains(b"Resources") && !is_type3_fallback(d)) {
            streams.extend(font.get(b"CharProcs").and_then(|c| doc.dict(c)).unwrap_or_default().iter().map(|(_, proc)| proc.clone()));
        }
    }
    let mut shown = std::collections::HashSet::new();
    for stream in streams {
        let Object::Stream(s) = &*doc.resolve(&stream) else { return None };
        // Strict: a stream only partly read might name a font in the part that wasn't.
        let data = s.decoded_strict().ok()?;
        for op in parse(&data).ops {
            if op.is("Tf")
                && let Some(name) = op.operands.first().and_then(|n| n.as_name())
            {
                shown.insert(name.to_vec());
            }
        }
    }
    Some(shown)
}

/// Whether run `s` may continue `line` font-wise: the same font, both inside the `/PCEdLine`
/// sequence of a replacement that set the words its font can't show in a substitute (#2378),
/// which reads back as the one line it replaced, so the next edit replaces all of it, or both
/// in generated fallback fonts: a replacement drawn from several faces is one line too.
pub(super) fn continues_font(line: &TextLine, s: &Shown) -> bool {
    same_font(line, &s.font, &s.base_font, s.face.as_deref())
        || (s.edited.is_some() && line.edited == s.edited)
        || (line.face.is_some() && s.face.is_some())
}

/// A line that began with a substitute run takes the source font of a later run, so the next
/// replacement starts from the line's own font again.
pub(super) fn adopt_source_font(line: &mut TextLine, s: &Shown) {
    if line.edited.is_some() && line.font.starts_with("PCEd") && !s.font.starts_with(b"PCEd") {
        line.font = String::from_utf8_lossy(&s.font).into_owned();
        line.base_font = s.base_font.clone();
        line.face = s.face.clone();
    }
}

/// Whether a run shown in `font` (a resource name), with `/BaseFont` `base_font` and the Japanese
/// or Hebrew fallback face it subsets, if any, continues `line`: the same font resource, another
/// resource for the same font (a writer may split one font into several subsets, #3661), or
/// another subset of the same face.
pub(crate) fn same_font(line: &TextLine, font: &[u8], base_font: &str, face: Option<&str>) -> bool {
    line.font.as_bytes() == font || same_base_font(&line.base_font, base_font) || (line.face.is_some() && line.face.as_deref() == face)
}

/// Whether a run painted with `ts` continues `line` as it is painted: a line is rewritten in the
/// state of its first run, so a `Tr`, stroke colour or line width that changes partway starts
/// another run (see [`TextState::paint_ops`]; the `gs` parameters are compared as [`Paint`]).
/// The stroke colour, width, dash and cap only count for text that is stroked, so a rule drawn
/// between two words doesn't split their line. They are compared as values, wherever they were
/// set: two ExtGStates with the same settings under other names still continue a line.
///
/// Only the visible modes (`Tr` 0–2) that `paint_ops` restates are compared: a line that goes on
/// as invisible or clipping text stays one line, which the clipping refusal reads whole (#3447).
pub(super) fn same_paint(line: &TextLine, ts: &Ts) -> bool {
    let a = &line.origin.state;
    let visible = |m: i64| (0..=2).contains(&m);
    let same_mode = a.render_mode == ts.render_mode || !visible(a.render_mode) || !visible(ts.render_mode);
    let stroked = matches!((a.render_mode, ts.render_mode), (1 | 2, 1 | 2));
    let outline = a.stroke == ts.stroke && a.line_width == ts.line_width && a.dash == ts.dash && a.line_cap == ts.line_cap;
    same_mode && (!stroked || outline)
}

/// Whether two `/BaseFont` names name the same font: a subset's six-letter tag and `+` prefix do
/// not change the font (ISO 32000-2 §9.6.4), so `ABCDEF+Arial` and `GHIJKL+Arial` are one font.
/// A name that is missing, or only a tag (`ABCDEF+`), names no font and matches nothing.
pub(crate) fn same_base_font(a: &str, b: &str) -> bool {
    let (a, b) = (strip_subset_tag(a), strip_subset_tag(b));
    !a.is_empty() && a == b
}

/// `ABCDEF+Arial` → `Arial`. A name without a subset tag is returned unchanged.
pub fn strip_subset_tag(name: &str) -> &str {
    let bytes = name.as_bytes();
    let is_tag = bytes.get(6) == Some(&b'+') && bytes.get(..6).is_some_and(|tag| tag.iter().all(u8::is_ascii_uppercase));
    if is_tag { name.get(7..).unwrap_or(name) } else { name }
}

pub(crate) fn source_family(base_font: &str) -> crate::added::Family {
    let name = base_font.to_ascii_lowercase();
    if ["courier", "mono", "consolas", "menlo", "monaco", "lucida console"].iter().any(|s| name.contains(s)) {
        crate::added::Family::Courier
    } else if !name.contains("sans")
        && ["times", "serif", "roman", "mincho", "cambria", "georgia", "palatino", "garamond"].iter().any(|s| name.contains(s))
    {
        crate::added::Family::Times
    } else {
        crate::added::Family::Helvetica
    }
}

pub(crate) const MAX_TYPE3_GLYPHS: usize = 240;

/// Where Edit text takes the glyphs the paragraph's font lacks: the faces `faces` offers (the
/// installed ones on the desktop; [`BundledOnly`](pdfcraft_fonts::BundledOnly) elsewhere), and the
/// Han region of the interface language, which decides between Traditional Chinese faces and the
/// bundled Japanese ones when neither the font nor the document says.
#[derive(Clone, Copy)]
pub struct FallbackFaces<'a> {
    pub faces: &'a dyn FaceResolver,
    pub region: Option<HanRegion>,
}

impl FallbackFaces<'static> {
    /// The bundled faces only, with no interface language: what Edit text did before the chain.
    pub const BUNDLED: Self = Self { faces: &pdfcraft_fonts::BundledOnly, region: None };
}

/// One rewrite's fallback: the faces, the most glyphs one generated font holds, and what was drawn
/// with another face than the paragraph's font, for the caller to report.
pub(crate) struct Fallbacks<'a> {
    pub(crate) faces: FallbackFaces<'a>,
    pub(crate) max_glyphs: usize,
    pub(crate) page: usize,
    substitutions: RefCell<Vec<GlyphSubstitution>>,
}

impl<'a> Fallbacks<'a> {
    pub(crate) fn new(faces: FallbackFaces<'a>, page: usize, max_glyphs: usize) -> Self {
        Self { faces, max_glyphs, page, substitutions: RefCell::new(Vec::new()) }
    }

    /// The bundled faces only (tests lower `max_glyphs`).
    pub(crate) fn bundled(page: usize, max_glyphs: usize) -> Self {
        Self::new(FallbackFaces::BUNDLED, page, max_glyphs)
    }

    /// `ch`, wanted in `wanted`, was drawn with `used` because of `why`.
    pub(crate) fn record(&self, wanted: &str, used: &str, ch: char, why: SubstReason) {
        if ch.is_whitespace() || is_variation_selector(ch) {
            return;
        }
        let mut subs = self.substitutions.borrow_mut();
        match subs.iter_mut().find(|s| s.wanted == wanted && s.used == used && s.why == why) {
            Some(s) if s.chars.contains(ch) => {}
            Some(s) => s.chars.push(ch),
            None => subs.push(GlyphSubstitution { page: self.page, wanted: wanted.into(), used: used.into(), chars: ch.into(), why }),
        }
    }

    pub(crate) fn take(&self) -> Vec<GlyphSubstitution> {
        std::mem::take(&mut *self.substitutions.borrow_mut())
    }
}

/// What the fallback should look like and which Han glyph forms it should have (spec §2.3), from
/// the paragraph's font: its style class from its name (`MingLiU` is a serif), else its
/// descriptor's Serif or Script flag, else as the standard fonts are chosen for it (Times is a
/// serif); `family` (a standard family the edit asks for) overrides all of these. The region is
/// the one its embedded program declares, else the document's `/Lang`, else the interface
/// language's, else Japanese (the bundled faces, as before the chain).
pub(crate) fn chain_request(
    doc: &Document,
    fonts: &Dict,
    resource: &str,
    base_font: &str,
    bold: bool,
    family: Option<crate::added::Family>,
    interface: Option<HanRegion>,
) -> ChainRequest {
    let font = fonts.get(resource.as_bytes()).and_then(|f| doc.dict(f));
    let class = match family {
        Some(f) => pdfcraft_fonts::class::class_of_standard_font(f.base_font(false, false)),
        None => pdfcraft_fonts::class::class_from_names(&[strip_subset_tag(base_font)])
            .or_else(|| font.as_ref().and_then(|f| descriptor_flags(doc, f)).and_then(pdfcraft_fonts::class::class_from_descriptor_flags))
            .unwrap_or(if source_family(base_font) == crate::added::Family::Times { CjkClass::Serif } else { CjkClass::Sans }),
    };
    let region = font
        .as_ref()
        .and_then(|f| pdfcraft_fonts::pdf::embedded_sfnt(doc, f))
        .and_then(|bytes| pdfcraft_fonts::class::han_region_of_program(&bytes))
        .or_else(|| document_region(doc))
        .or(interface)
        .unwrap_or(HanRegion::Jpan);
    ChainRequest { class, bold, region }
}

/// The `/Flags` of a font's descriptor (its descendant's, for a composite font).
fn descriptor_flags(doc: &Document, font: &Dict) -> Option<u32> {
    let descriptor = font.get(b"FontDescriptor").and_then(|d| doc.dict(d)).or_else(|| {
        let descendant = doc.resolve(font.get(b"DescendantFonts")?).as_array()?.first().cloned()?;
        doc.dict(&descendant)?.get(b"FontDescriptor").and_then(|d| doc.dict(d))
    })?;
    descriptor.get(b"Flags").and_then(|v| doc.resolve(v).as_int()).and_then(|v| u32::try_from(v).ok())
}

/// The Han region of the document's language (its catalog's `/Lang`).
fn document_region(doc: &Document) -> Option<HanRegion> {
    let catalog = doc.root().and_then(|r| doc.get(r).as_dict().cloned())?;
    let lang = doc.resolve(catalog.get(b"Lang")?).as_string()?.to_text();
    pdfcraft_fonts::class::han_region_of_language(&lang)
}

/// The generated fonts for one replacement: one per run of at most `max_glyphs` unique characters
/// of one face, in order of first appearance.
#[derive(Clone)]
pub(crate) struct Type3Fallback {
    /// The family most of its glyphs come from ("Shippori Mincho", "Microsoft JhengHei").
    pub(crate) family: Arc<str>,
    /// The fonts' resource names in order; the first is `PCJp` (`PCLat` for the bundled Latin
    /// face, `PCHe` for Hebrew text, `PCHan` for a face the resolver offered).
    pub(crate) names: Vec<String>,
    /// Every unique character with its advance (em), in order of first appearance.
    pub(super) widths: Vec<(char, f64)>,
    /// Where each character is shown: the index of its font in `names`, and its code there.
    pub(crate) codes: HashMap<char, (usize, u8)>,
}

/// One glyph of a generated font: its code there, its character, its glyph procedure and advance.
pub(crate) struct Type3Glyph {
    pub(crate) code: u8,
    pub(crate) ch: char,
    pub(crate) path: Vec<u8>,
    pub(crate) width: f64,
}

fn pdf_num(v: f64) -> String {
    if v.fract() == 0.0 { format!("{v:.0}") } else { format!("{v:.4}").trim_end_matches('0').trim_end_matches('.').to_string() }
}

fn type3_path(face: &FaceData, ch: char) -> Result<(Vec<u8>, f64), EditError> {
    let glyph = japanese_glyph_from(face, ch).map_err(|e| match e {
        GlyphError::NoFont | GlyphError::Missing => no_font_for(ch),
        GlyphError::TooComplex => EditError::Invalid(format!("the {} fallback glyph U+{:04X} is too complex", face_family(face), ch as u32)),
    })?;
    let (dx, width) = proportional(ch, &glyph);
    let scale = 1000.0;
    // d1 is `wx wy llx lly urx ury` (ISO 32000-2 §9.6.4) with a box enclosing the glyph;
    // Acrobat draws a bullet in place of a glyph whose d1 is malformed.
    let b = if glyph.contours.is_empty() { [0.0; 4] } else { glyph.bbox };
    let mut out = format!(
        "{} 0 {} {} {} {} d1\n",
        pdf_num(width * scale),
        pdf_num(((b[0] + dx) * scale).floor()),
        pdf_num((b[1] * scale).floor()),
        pdf_num(((b[2] + dx) * scale).ceil()),
        pdf_num((b[3] * scale).ceil())
    )
    .into_bytes();
    for contour in glyph.contours {
        let Some(first) = contour.first() else { continue };
        out.extend_from_slice(format!("{} {} m\n", pdf_num((first[0] + dx) * scale), pdf_num(first[1] * scale)).as_bytes());
        for p in contour.iter().skip(1) {
            out.extend_from_slice(format!("{} {} l\n", pdf_num((p[0] + dx) * scale), pdf_num(p[1] * scale)).as_bytes());
        }
        out.extend_from_slice(b"h\n");
    }
    out.extend_from_slice(b"f\n");
    Ok((out, width))
}

/// Side bearing (em) given to a respaced glyph on each side.
const SIDE_BEARING: f64 = 0.05;

/// Shift and advance for a fallback glyph. Japanese faces draw Cyrillic and Greek full-width
/// (one em each, as in JIS X 0208) and have no proportional (`palt`) metrics for them, so a
/// word set that way reads as letter-spaced. Those letters get their ink width plus a side
/// bearing instead; everything else keeps the face's own advance.
fn proportional(ch: char, glyph: &pdfcraft_fonts::GlyphOutline) -> (f64, f64) {
    let respace = matches!(ch, '\u{0370}'..='\u{03FF}' | '\u{0400}'..='\u{052F}' | '\u{1F00}'..='\u{1FFF}');
    let ink = glyph.bbox[2] - glyph.bbox[0];
    if !respace || glyph.contours.is_empty() || !(ink > 0.0 && ink < glyph.width) {
        return (0.0, glyph.width);
    }
    (SIDE_BEARING - glyph.bbox[0], ink + 2.0 * SIDE_BEARING)
}

fn unicode_hex(ch: char) -> String {
    let mut units = [0u16; 2];
    let encoded = ch.encode_utf16(&mut units);
    encoded.iter().map(|u| format!("{u:04X}")).collect()
}

/// The outline of `ch` in `face`, a face that may simply lack the glyph: `None` then, so the
/// caller can try the next face (and report the character once none of them has it).
pub(crate) fn type3_glyph(face: &FaceData, ch: char) -> Result<Option<(Vec<u8>, f64)>, EditError> {
    match japanese_glyph_from(face, ch) {
        Err(GlyphError::Missing) => Ok(None),
        _ => type3_path(face, ch).map(Some),
    }
}

/// No face can draw `ch`: neither the paragraph's font nor any fallback. Said for the character,
/// whatever it is; choosing (or installing) a font that has it is what changes the answer. The
/// interface translates the wording with `{c}` and `{code}` in it ([`NO_FONT_FOR`]).
pub(crate) fn no_font_for(ch: char) -> EditError {
    EditError::Invalid(NO_FONT_FOR.replace("{c}", &ch.to_string()).replace("{code}", &format!("U+{:04X}", u32::from(ch))))
}

/// The refusal for a character no face draws, with `{c}` the character and `{code}` its code point.
pub const NO_FONT_FOR: &str = "No font on this computer can draw “{c}” ({code}). Choose a font that has it (Load font… or Installed fonts…).";

/// The first of `faces` (best match first) that has a glyph for every one of `chars`, else the first.
pub(crate) fn fallback_face<'a, T: ?Sized>(faces: &[&'a T], chars: &[char], has_glyph: impl Fn(&T, char) -> bool) -> Option<&'a T> {
    faces.iter().copied().find(|face| chars.iter().all(|ch| has_glyph(face, *ch))).or_else(|| faces.first().copied())
}

/// This build has no Hebrew face to draw replacement text with.
fn no_hebrew_font() -> EditError {
    EditError::Invalid(
        "this text needs PdfCraft's Hebrew fallback font (Noto Sans Hebrew), which this build doesn't include \
         (to build it in, set CRAFT_FONTS_DIR to a craft-fonts checkout that has it)"
            .into(),
    )
}

/// The faces a Type 3 replacement may draw `text` with, best first, and whether it is Hebrew text.
///
/// For Traditional Chinese ([`HanRegion::Hant`]) the resolver's faces come first (spec §2.3: the
/// installed faces of the wanted class, then any face drawn for Big5), then the bundled ones;
/// otherwise the bundled Japanese faces of the wanted style, as before the chain. The bundled
/// Latin face comes last, for the Latin, Greek and Cyrillic letters they lack (#2593: the
/// Japanese faces have no қ, ғ, ҳ, ә, ө, ү, ұ or һ). Text with Hebrew takes the Hebrew face first
/// (its Latin and digits too, so a line keeps one look). A face whose licence forbids giving a
/// document its outlines (Restricted, Bitmap only, no subsetting) is never one of them: Type 3
/// outlines are a subset of the face.
pub(crate) fn type3_faces(text: &str, request: &ChainRequest, resolver: &dyn FaceResolver) -> Result<(Vec<Arc<FaceData>>, bool), EditError> {
    let bundled = |faces: Vec<&'static EmbeddedFace>| faces.into_iter().map(pdfcraft_fonts::chain::bundled_face);
    let cjk: Vec<Arc<FaceData>> = if request.region == HanRegion::Hant {
        resolver.candidates(request).into_iter().chain(pdfcraft_fonts::BundledOnly.candidates(request)).collect()
    } else {
        bundled(pdfcraft_fonts::document_japanese_fonts_for_style(request.class == CjkClass::Serif, request.bold)).collect()
    };
    let latin = bundled(pdfcraft_fonts::document_latin_fonts(request.bold));
    let hebrew = text.chars().any(crate::bidi::is_hebrew);
    let mut ordered: Vec<Arc<FaceData>> = Vec::new();
    if hebrew {
        // Points are drawn on their letter with the font's positioning, which a one-glyph-per-
        // character Type 3 font can't do; refuse rather than print them beside the letter.
        if text.chars().any(crate::bidi::is_hebrew_mark) {
            return Err(EditError::Invalid("Hebrew points (niqqud) can't be written into a PDF yet; type the text without them".into()));
        }
        ordered.push(pdfcraft_fonts::document_hebrew_font(request.bold).map(pdfcraft_fonts::chain::bundled_face).ok_or_else(no_hebrew_font)?);
    }
    let mut out: Vec<Arc<FaceData>> = Vec::new();
    for face in ordered.into_iter().chain(cjk).chain(latin) {
        if source_refusal(&face).is_none() && !out.iter().any(|o| Arc::ptr_eq(o, &face) || (o.postscript == face.postscript && o.index == face.index))
        {
            out.push(face);
        }
    }
    Ok((out, hebrew))
}

/// What [`type3_plan`] gives: the faces in order, whether the text is Hebrew, its unique characters.
type Type3Plan = (Vec<Arc<FaceData>>, bool, Vec<char>);

/// The faces a Type 3 replacement of `text` draws from, in the order each character tries them,
/// whether it is Hebrew text, and its unique characters in order of first appearance: the faces
/// of [`type3_faces`], or the one face that has every character (Japanese text, any region but
/// Traditional Chinese, keeps one face then, as before the chain). Shared by the writer
/// ([`type3_font`]) and the editor's preview ([`editor_fallback_runs`]), so both pick one face.
fn type3_plan(text: &str, request: &ChainRequest, resolver: &dyn FaceResolver) -> Result<Type3Plan, EditError> {
    let (faces, hebrew) = type3_faces(text, request, resolver)?;
    // Each unique character once, in order of first appearance.
    let mut chars = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for ch in text.chars() {
        if seen.insert(ch) {
            chars.push(ch);
        }
    }
    // A variation selector has no outline anywhere: it takes a glyph slot of its own, in the font
    // of the character before it, so the face is chosen by the characters that have outlines.
    let named: Vec<char> = chars.iter().copied().filter(|ch| !is_variation_selector(*ch)).collect();
    if named.is_empty() {
        return Err(EditError::Invalid("replacement text is empty".into()));
    }
    let one_face = if hebrew || request.region == HanRegion::Hant {
        None
    } else {
        let refs: Vec<&Arc<FaceData>> = faces.iter().collect();
        fallback_face(&refs, &named, |face, ch| face.coverage.has(ch)).filter(|face| named.iter().all(|ch| face.coverage.has(*ch))).cloned()
    };
    let faces = match one_face {
        Some(face) => vec![face],
        None => faces,
    };
    Ok((faces, hebrew, chars))
}

/// A run of a paragraph's draft that Edit text draws with another face than the paragraph's font,
/// as the editor previews it: `range` is in bytes of the draft, `face` the face whose outlines the
/// rewrite copies (`None` when no face draws it, which Apply refuses).
#[derive(Clone, Debug)]
pub struct EditorFallbackRun {
    pub range: std::ops::Range<usize>,
    pub face: Option<Arc<FaceData>>,
}

/// The runs of `text`, typed in the page font `resource` (named `base_font`) of `page`, that
/// Edit text draws from fallback faces: the characters the font can't show, each from the face
/// the rewrite takes its Type 3 outline from ([`type3_plan`], the first face that has it). Text
/// the font shows whole, or that the standard fonts draw (WinAnsi only), has none. Reads no file:
/// the resolver answers from faces it has loaded.
pub fn editor_fallback_runs(
    doc: &Document,
    page: usize,
    resource: &str,
    base_font: &str,
    bold: bool,
    text: &str,
    faces: FallbackFaces,
) -> Vec<EditorFallbackRun> {
    let flat = text.replace('\n', " ");
    if !needs_type3(&flat) {
        return Vec::new();
    }
    let Ok(p) = page_dict(doc, page) else { return Vec::new() };
    let res = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()).unwrap_or_default();
    let fonts = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()).unwrap_or_default();
    let metrics = fonts.get(resource.as_bytes()).and_then(|f| doc.dict(f)).map(|d| Metrics::from_dict(doc, &d));
    let own = |ch: char| ch == '\n' || metrics.as_ref().is_some_and(|m| m.encode(&ch.to_string()).is_some());
    let missing: String = flat.chars().filter(|ch| !own(*ch)).collect();
    if missing.is_empty() {
        return Vec::new();
    }
    let request = chain_request(doc, &fonts, resource, base_font, bold, None, faces.region);
    let plan = type3_plan(&missing, &request, faces.faces).map(|(faces, ..)| faces).unwrap_or_default();
    let mut runs: Vec<EditorFallbackRun> = Vec::new();
    for (at, ch) in text.char_indices() {
        if own(ch) {
            continue;
        }
        let end = at + ch.len_utf8();
        // A variation selector stays with the character before it.
        let face = if is_variation_selector(ch) {
            runs.last().filter(|r| r.range.end == at).and_then(|r| r.face.clone())
        } else {
            plan.iter().find(|f| f.coverage.has(ch)).cloned()
        };
        match runs.last_mut() {
            Some(last) if last.range.end == at && same_face(&last.face, &face) => last.range.end = end,
            _ => runs.push(EditorFallbackRun { range: at..end, face }),
        }
    }
    runs
}

fn same_face(a: &Option<Arc<FaceData>>, b: &Option<Arc<FaceData>>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || (a.postscript == b.postscript && a.index == b.index),
        (None, None) => true,
        _ => false,
    }
}

/// The face of `faces` that draws `ch`: the first that has it, its outline read. `None` when none has it.
fn first_drawing(faces: &[Arc<FaceData>], ch: char) -> Result<Option<(usize, Vec<u8>, f64)>, EditError> {
    for (i, face) in faces.iter().enumerate().filter(|(_, f)| f.coverage.has(ch)) {
        if let Some((path, width)) = type3_glyph(face, ch)? {
            return Ok(Some((i, path, width)));
        }
    }
    Ok(None)
}

/// The Type 3 fonts that draw `text` (the characters of the paragraph its font lacks) in the
/// faces [`type3_faces`] offers for `request`, written into `fonts_res`, and each character drawn
/// recorded in `fallbacks` as wanted in `wanted`.
///
/// Each character takes the first face that has it, and each face's characters go to fonts of
/// their own. Japanese text (any region but Traditional Chinese) keeps one face when one face has
/// them all, as before the chain. Hebrew text is labelled with the Hebrew face throughout. Every
/// outline is read before the document is touched, so a character no face draws leaves it as it was.
pub(super) fn type3_font(
    doc: &mut Document,
    fonts_res: &mut Dict,
    text: &str,
    request: &ChainRequest,
    wanted: &str,
    fallbacks: &Fallbacks,
) -> Result<Type3Fallback, EditError> {
    let (faces, hebrew, chars) = type3_plan(text, request, fallbacks.faces.faces)?;
    let per_font = fallbacks.max_glyphs.clamp(1, MAX_TYPE3_GLYPHS);
    // Each face's glyphs, in order of first use; the face of the last character drawn.
    let mut groups: Vec<(usize, Vec<Type3Glyph>)> = Vec::new();
    let mut last = None;
    for ch in chars {
        let (face, path, width) = if is_variation_selector(ch) {
            (last.unwrap_or(0), SELECTOR_GLYPH_PROC.to_vec(), 0.0)
        } else {
            first_drawing(&faces, ch)?.ok_or_else(|| no_font_for(ch))?
        };
        last = Some(face);
        if let Some(drew) = faces.get(face) {
            fallbacks.record(wanted, &face_family(drew), ch, SubstReason::MissingGlyph);
        }
        // Hebrew text keeps one run of fonts, labelled with the Hebrew face whichever face drew a
        // character; other text gets fonts of their own for each face.
        let face = if hebrew { 0 } else { face };
        let at = match groups.iter().position(|(f, _)| *f == face) {
            Some(at) => at,
            None => {
                groups.push((face, Vec::new()));
                groups.len() - 1
            }
        };
        let Some((_, glyphs)) = groups.get_mut(at) else { continue };
        let code = u8::try_from((glyphs.len() % per_font).saturating_add(1))
            .map_err(|_| EditError::Invalid("replacement text has too many unique characters".into()))?;
        glyphs.push(Type3Glyph { code, ch, path, width });
    }
    let mut out = Type3Fallback { family: Arc::from(""), names: Vec::new(), widths: Vec::new(), codes: HashMap::new() };
    let mut most = 0;
    for (i, glyphs) in groups {
        let Some(face) = faces.get(i) else { continue };
        if glyphs.len() > most {
            most = glyphs.len();
            out.family = face_family(face);
        }
        let written = write_type3_glyphs(doc, fonts_res, face, hebrew, glyphs, per_font, Some((wanted, SubstReason::MissingGlyph)));
        let offset = out.names.len();
        out.names.extend(written.names);
        out.widths.extend(written.widths);
        out.codes.extend(written.codes.into_iter().map(|(ch, (font, code))| (ch, (font + offset, code))));
    }
    let order: HashMap<char, usize> = text.chars().rev().enumerate().map(|(i, c)| (c, usize::MAX - i)).collect();
    out.widths.sort_by_key(|(ch, _)| order.get(ch).copied().unwrap_or(usize::MAX));
    Ok(out)
}

/// Write already validated outlines; callers can prepare every face before adding any objects.
/// `fallback_for` (the font wanted and why it wasn't used) is recorded on each font
/// (`/PCFallbackFor`, `/PCFallbackWhy`), so a report can be rebuilt on reopening.
pub(crate) fn write_type3_glyphs(
    doc: &mut Document,
    fonts_res: &mut Dict,
    face: &FaceData,
    hebrew: bool,
    glyphs: Vec<Type3Glyph>,
    per_font: usize,
    fallback_for: Option<(&str, SubstReason)>,
) -> Type3Fallback {
    let per_font = per_font.clamp(1, MAX_TYPE3_GLYPHS);
    let mut codes = HashMap::with_capacity(glyphs.len());
    let mut widths = Vec::with_capacity(glyphs.len());
    let mut names = Vec::new();
    let mut glyphs = glyphs.into_iter();
    loop {
        let group: Vec<Type3Glyph> = glyphs.by_ref().take(per_font).collect();
        if group.is_empty() {
            break;
        }
        for glyph in &group {
            codes.insert(glyph.ch, (names.len(), glyph.code));
            widths.push((glyph.ch, glyph.width));
        }
        names.push(add_type3_font(doc, fonts_res, face, hebrew, group, fallback_for));
    }
    Type3Fallback { family: face_family(face), names, widths, codes }
}

/// Adds one generated font whose codes 1 to `glyphs.len()` show `glyphs`, and returns its resource
/// name (`PCLat`, `PCJp`, then `PCJp1`, ...; `PCHe`, ... for Hebrew text; `PCHan`, ... for a face
/// the resolver offered). Nothing here can fail: the outlines were read already.
pub(super) fn add_type3_font(
    doc: &mut Document,
    fonts_res: &mut Dict,
    face: &FaceData,
    hebrew: bool,
    glyphs: Vec<Type3Glyph>,
    fallback_for: Option<(&str, SubstReason)>,
) -> String {
    let last_char = glyphs.len();
    let mut charprocs = Dict::new();
    let mut widths = Vec::with_capacity(last_char);
    let mut differences = vec![Object::Int(1)];
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapType 2 def\n1 begincodespacerange\n<01> <FF>\nendcodespacerange\n",
    );
    cmap.push_str(&format!("{last_char} beginbfchar\n"));
    for glyph in glyphs {
        let glyph_name = format!("g{:02X}", glyph.code);
        let mut pd = Dict::new();
        pd.set(b"Length".to_vec(), glyph.path.len() as i64);
        let proc_ref = doc.add(Object::Stream(Stream::from_raw(pd, glyph.path)));
        charprocs.set(glyph_name.as_bytes().to_vec(), Object::Ref(proc_ref));
        differences.push(Object::name(&glyph_name));
        widths.push(Object::Real((glyph.width * 1000.0).round()));
        cmap.push_str(&format!("<{:02X}> <{}>\n", glyph.code, unicode_hex(glyph.ch)));
    }
    cmap.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let mut cmap_dict = Dict::new();
    cmap_dict.set(b"Length".to_vec(), cmap.len() as i64);
    let cmap_ref = doc.add(Object::Stream(Stream::from_raw(cmap_dict, cmap.into_bytes())));
    let mut encoding = Dict::new();
    encoding.set(b"Type".to_vec(), Object::name("Encoding"));
    encoding.set(b"Differences".to_vec(), Object::Array(differences));
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type3"));
    let (font_name, prefix) = fallback_names(face, hebrew);
    font.set(b"Name".to_vec(), Object::name(font_name));
    let bundled = bundled_entry(face);
    let family = face_family(face);
    // The face's own name: for a bundled face as it has always been written ("BIZUDPGothic-Regular").
    let face_name = bundled.map_or_else(|| face.postscript.to_string(), |e| format!("{}-{}", e.family, e.style)).replace(' ', "");
    let mut descriptor = Dict::new();
    descriptor.set(b"Type".to_vec(), Object::name("FontDescriptor"));
    descriptor.set(b"FontName".to_vec(), Object::name(&face_name));
    descriptor.set(b"FontFamily".to_vec(), Object::String(PdfString::text(&family)));
    let serif = face.class == CjkClass::Serif || family.contains("Mincho");
    descriptor.set(b"Flags".to_vec(), Object::Int(if serif { 6 } else { 4 }));
    descriptor.set(b"ItalicAngle".to_vec(), Object::Int(0));
    // PDF 1.7 tables 5.9 and 5.19: a Type 3 descriptor is indirect; Ascent/Descent may be omitted.
    font.set(b"FontDescriptor".to_vec(), Object::Ref(doc.add(Object::Dict(descriptor))));
    font.set(b"FontBBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(-300), Object::Int(1000), Object::Int(1000)]));
    font.set(
        b"FontMatrix".to_vec(),
        Object::Array(vec![Object::Real(0.001), Object::Int(0), Object::Int(0), Object::Real(0.001), Object::Int(0), Object::Int(0)]),
    );
    font.set(b"FirstChar".to_vec(), Object::Int(1));
    font.set(b"LastChar".to_vec(), Object::Int(last_char as i64));
    font.set(b"Widths".to_vec(), Object::Array(widths));
    font.set(b"Encoding".to_vec(), Object::Dict(encoding));
    font.set(b"CharProcs".to_vec(), Object::Dict(charprocs));
    font.set(b"ToUnicode".to_vec(), Object::Ref(cmap_ref));
    if let Some((wanted, why)) = fallback_for {
        font.set(b"PCFallbackFor".to_vec(), Object::String(PdfString::text(wanted)));
        font.set(b"PCFallbackWhy".to_vec(), Object::name(why.name()));
    }
    let name = unique_font_name(fonts_res, prefix);
    fonts_res.set(name.as_bytes().to_vec(), Object::Dict(font));
    name
}

/// A glyph's CharProc body at 1000 units per em, with a six-operand `d1` and its actual ink box.
pub(crate) fn glyph_path(glyph: &pdfcraft_fonts::GlyphOutline) -> Vec<u8> {
    let scale = 1000.0;
    let b = if glyph.contours.is_empty() { [0.0; 4] } else { glyph.bbox };
    let mut out = format!(
        "{} 0 {} {} {} {} d1\n",
        pdf_num(glyph.width * scale),
        pdf_num((b[0] * scale).floor()),
        pdf_num((b[1] * scale).floor()),
        pdf_num((b[2] * scale).ceil()),
        pdf_num((b[3] * scale).ceil())
    )
    .into_bytes();
    for contour in &glyph.contours {
        let Some(first) = contour.first() else { continue };
        out.extend_from_slice(format!("{} {} m\n", pdf_num(first[0] * scale), pdf_num(first[1] * scale)).as_bytes());
        for p in contour.iter().skip(1) {
            out.extend_from_slice(format!("{} {} l\n", pdf_num(p[0] * scale), pdf_num(p[1] * scale)).as_bytes());
        }
        out.extend_from_slice(b"h\n");
    }
    out.extend_from_slice(b"f\n");
    out
}

/// A resource name free in `fonts_res`: `base`, then `base1`, `base2`, … (a page that was
/// OCR'd twice keeps both layers' fonts distinct).
pub(crate) fn unique_font_name(fonts_res: &Dict, base: &str) -> String {
    let mut name = String::from(base);
    let mut suffix = 0usize;
    while fonts_res.contains(name.as_bytes()) {
        suffix = suffix.saturating_add(1);
        name = format!("{base}{suffix}");
    }
    name
}

/// The Type3 font dictionary for `(character, CharProc body, advance in em)` glyphs, codes from
/// 1: one CharProc per code, `/Differences` glyph names, real `/Widths`, and a `/ToUnicode` CMap
/// so the text extracts back (this is what makes the output Unicode-correct, not just visible).
pub(crate) fn type3_font_dict(doc: &mut Document, glyphs: &[(char, Vec<u8>, f64)]) -> Result<Dict, EditError> {
    let mut charprocs = Dict::new();
    let mut differences = vec![Object::Int(1)];
    let mut widths = Vec::with_capacity(glyphs.len());
    let mut cmap = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n/CMapType 2 def\n1 begincodespacerange\n<01> <FF>\nendcodespacerange\n",
    );
    cmap.push_str(&format!("{} beginbfchar\n", glyphs.len()));
    let mut codes = Vec::with_capacity(glyphs.len());
    for (i, (ch, path, width)) in glyphs.iter().enumerate() {
        let code = u8::try_from(i + 1).map_err(|_| EditError::Invalid("too many unique characters for one font".into()))?;
        let glyph_name = format!("g{code:02X}");
        let mut pd = Dict::new();
        pd.set(b"Length".to_vec(), path.len() as i64);
        let proc_ref = doc.add(Object::Stream(Stream::from_raw(pd, path.clone())));
        charprocs.set(glyph_name.as_bytes().to_vec(), Object::Ref(proc_ref));
        differences.push(Object::name(&glyph_name));
        widths.push(Object::Real((width * 1000.0).round()));
        cmap.push_str(&format!("<{code:02X}> <{}>\n", unicode_hex(*ch)));
        codes.push((*ch, code, *width));
    }
    cmap.push_str("endbfchar\nendcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    let mut cmap_dict = Dict::new();
    cmap_dict.set(b"Length".to_vec(), cmap.len() as i64);
    let cmap_ref = doc.add(Object::Stream(Stream::from_raw(cmap_dict, cmap.into_bytes())));
    let mut encoding = Dict::new();
    encoding.set(b"Type".to_vec(), Object::name("Encoding"));
    encoding.set(b"Differences".to_vec(), Object::Array(differences));
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type3"));
    font.set(b"Name".to_vec(), Object::name("PCFallback"));
    font.set(b"FontBBox".to_vec(), Object::Array(vec![Object::Int(0), Object::Int(-300), Object::Int(1000), Object::Int(1000)]));
    font.set(
        b"FontMatrix".to_vec(),
        Object::Array(vec![Object::Real(0.001), Object::Int(0), Object::Int(0), Object::Real(0.001), Object::Int(0), Object::Int(0)]),
    );
    font.set(b"FirstChar".to_vec(), Object::Int(1));
    font.set(b"LastChar".to_vec(), Object::Int(codes.len() as i64));
    font.set(b"Widths".to_vec(), Object::Array(widths));
    font.set(b"Encoding".to_vec(), Object::Dict(encoding));
    font.set(b"CharProcs".to_vec(), Object::Dict(charprocs));
    font.set(b"ToUnicode".to_vec(), Object::Ref(cmap_ref));
    Ok(font)
}

/// The runs that show `text` in the fallback: consecutive characters in one font form one run, so
/// a font is switched only where the text moves to another font. A variation selector forms its
/// own run, drawn at character spacing zero (see [`Type3Run`]). `None` if a character has no code.
pub(super) fn type3_encode(fallback: &Type3Fallback, text: &str) -> Option<Vec<Type3Run>> {
    let mut runs: Vec<(usize, Vec<u8>, Option<f64>)> = Vec::new();
    for ch in text.chars() {
        let (font, code) = *fallback.codes.get(&ch)?;
        if is_variation_selector(ch) {
            runs.push((font, vec![code], Some(0.0)));
            continue;
        }
        match runs.last_mut() {
            Some((last, bytes, None)) if *last == font => bytes.push(code),
            _ => runs.push((font, vec![code], None)),
        }
    }
    runs.into_iter().map(|(font, bytes, spacing)| Some(Type3Run { name: fallback.names.get(font)?.clone(), bytes, spacing })).collect()
}

/// Consecutive source/fallback runs, without allocating a list of input-derived runs.
pub(super) fn source_fallback_runs<'a>(mut text: &'a str, source_chars: Option<&'a HashSet<char>>) -> impl Iterator<Item = (bool, &'a str)> + 'a {
    std::iter::from_fn(move || {
        let first = text.chars().next()?;
        let source = source_chars.is_some_and(|chars| chars.contains(&first));
        let end = source_chars
            .and_then(|chars| text.char_indices().find(|(_, ch)| chars.contains(ch) != source).map(|(offset, _)| offset))
            .unwrap_or(text.len());
        // char_indices supplies UTF-8 boundaries; get also handles an invalid range safely.
        let run = text.get(..end)?;
        text = text.get(end..)?;
        Some((source, run))
    })
}

/// The source font's own TrueType/OpenType program, when the document embeds a complete one whose
/// licence allows editable embedding. A subset (an `ABCDEF+` name) is left out: a character can keep
/// its mapping there after the subsetter dropped its outline.
pub(crate) fn source_program(doc: &Document, fonts: &Dict, name: &str) -> Option<Vec<u8>> {
    let font = fonts.get(name.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned())?;
    let base = Metrics::from_dict(doc, &font).base_font;
    if base.split_once('+').is_some_and(|(tag, _)| tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase())) {
        return None;
    }
    let bytes = pdfcraft_fonts::pdf::embedded_sfnt(doc, &font)?;
    pdfcraft_fonts::embedding::validate(&bytes).is_ok().then_some(bytes)
}

/// Whether `text` has characters `line`'s font can't encode that its own program can draw.
pub(super) fn source_program_completes(doc: &Document, fonts: &Dict, line: &TextLine, text: &str) -> bool {
    let Some(metrics) = fonts.get(line.font.as_bytes()).and_then(|f| doc.resolve(f).as_dict().cloned()).map(|f| Metrics::from_dict(doc, &f)) else {
        return false;
    };
    let missing: String = text.chars().filter(|c| !c.is_whitespace() && !source_encodes(&metrics, &c.to_string())).collect();
    !missing.is_empty() && source_program(doc, fonts, &line.font).is_some_and(|bytes| pdfcraft_fonts::embedding::covers(&bytes, &missing))
}

/// A subset may contain all the letters but no space glyph: producers use another subset
/// or a positioning operator for spaces. Do the same instead of substituting the whole font.
pub(crate) fn source_encodes(metrics: &Metrics, text: &str) -> bool {
    text.split(' ').all(|word| metrics.encode(word).is_some())
}

#[cfg(test)]
thread_local! {
    /// How often [`source_space`] ran on this thread, for the test that pins it out of per-character loops.
    pub(crate) static SOURCE_SPACE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn source_space(doc: &Document, fonts: &Dict, metrics: &Metrics) -> f64 {
    #[cfg(test)]
    SOURCE_SPACE_CALLS.with(|c| c.set(c.get().saturating_add(1)));
    let width = |m: &Metrics| m.encode(" ").map(|b| m.codes(&b).iter().map(|(c, _)| m.width(*c)).sum::<f64>());
    if let Some(w) = width(metrics) {
        return w;
    }
    let family = metrics.base_font.rsplit('+').next().unwrap_or(&metrics.base_font);
    for (_, font) in fonts.iter() {
        if let Some(dict) = doc.resolve(font).as_dict() {
            let m = Metrics::from_dict(doc, dict);
            if m.base_font.rsplit('+').next() == Some(family)
                && let Some(w) = width(&m)
            {
                return w;
            }
        }
    }
    0.33
}

pub(crate) fn source_width(metrics: &Metrics, text: &str, size: f64, space: f64, char_spacing: f64, word_spacing: f64) -> f64 {
    if let Some(bytes) = metrics.encode(text) {
        // PDF word spacing applies only to single-byte code 32, even for a Unicode space.
        return metrics
            .codes(&bytes)
            .iter()
            .map(|(c, len)| metrics.width(*c) * size + char_spacing + if metrics.is_space(*c, *len) { word_spacing } else { 0.0 })
            .sum();
    }
    let words: f64 = text
        .split(' ')
        .filter_map(|w| metrics.encode(w))
        .map(|b| metrics.codes(&b).iter().map(|(c, _)| metrics.width(*c) * size + char_spacing).sum::<f64>())
        .sum();
    words + text.matches(' ').count() as f64 * (space * size + char_spacing + word_spacing)
}

#[cfg(test)]
thread_local! {
    static SOURCE_CHARACTER_MEASUREMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
/// Returns the number of source-character measurements on this thread and resets the counter.
pub(crate) fn take_source_character_measurements() -> usize {
    SOURCE_CHARACTER_MEASUREMENTS.with(|count| count.replace(0))
}

/// An actually encodable source character in the normalized `Tw = 0` drawing state.
pub(super) fn source_character_advance(metrics: &Metrics, ch: char, size: f64, char_spacing: f64) -> Option<f64> {
    #[cfg(test)]
    SOURCE_CHARACTER_MEASUREMENTS.with(|count| count.set(count.get().saturating_add(1)));
    let mut utf8 = [0; 4];
    let bytes = metrics.encode(ch.encode_utf8(&mut utf8))?;
    Some(metrics.codes(&bytes).iter().map(|(code, _)| metrics.width(*code) * size + char_spacing).sum())
}

pub(crate) fn source_show(metrics: &Metrics, text: &str, size: f64, space: f64, char_spacing: f64, word_spacing: f64) -> Result<Vec<Op>, EditError> {
    if let Some(bytes) = metrics.encode(text) {
        return Ok(vec![Op::new("Tj", vec![Object::String(PdfString::literal(bytes))])]);
    }
    let adjustment = -1000.0 * (space + (char_spacing + word_spacing) / size);
    if !adjustment.is_finite() {
        return Err(EditError::Invalid("the source font's space advance is invalid".into()));
    }
    let mut out = Vec::new();
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            out.push(Op::new("TJ", vec![Object::Array(vec![pdfcraft_content::num(adjustment)])]));
        }
        if !word.is_empty() {
            let bytes = metrics.encode(word).ok_or_else(|| EditError::Invalid("the source font cannot show the replacement text".into()))?;
            out.push(Op::new("Tj", vec![Object::String(PdfString::literal(bytes))]));
        }
    }
    if out.iter().any(|op| op.is("Tj")) {
        let logical = crate::bidi::to_logical(&if metrics.visual_order { crate::indic::to_logical(text) } else { text.to_owned() });
        let mut properties = Dict::new();
        properties.set(b"ActualText".to_vec(), Object::String(PdfString::text(&logical)));
        out.insert(0, Op::new("BDC", vec![Object::name("Span"), Object::Dict(properties)]));
        out.push(Op::new("EMC", Vec::new()));
    }
    Ok(out)
}

/// `text` split into runs of words `metrics` can show (`true`) and words it can't (`false`), in
/// order. A word is shown in one font, so a word with any character the font lacks goes to the
/// substitute whole rather than switching fonts letter by letter. Spaces join the run they are
/// in, since [`source_show`] draws spaces the font lacks with a displacement.
pub(super) fn source_runs(metrics: &Metrics, text: &str) -> Vec<(bool, String)> {
    let mut runs: Vec<(bool, String)> = Vec::new();
    // Spaces before the first word go with it: on their own they would make a run of the line's
    // font with nothing to show (review on #2955).
    let mut lead = String::new();
    for (i, word) in text.split(' ').enumerate() {
        let piece = if i == 0 { word.to_string() } else { format!(" {word}") };
        if runs.is_empty() && word.is_empty() {
            lead.push_str(&piece);
            continue;
        }
        let own = word.is_empty() || metrics.encode(word).is_some();
        match runs.last_mut() {
            Some((last, run)) if *last == own || word.is_empty() => run.push_str(&piece),
            _ => runs.push((own, std::mem::take(&mut lead) + &piece)),
        }
    }
    runs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn variation_selectors_show_an_empty_glyph_at_zero_spacing() {
        assert!(is_variation_selector('\u{FE0F}'));
        assert!(!is_variation_selector('\u{27A1}'));
        let fallback = Type3Fallback {
            family: "Inter".into(),
            names: vec!["PCLat".into()],
            widths: vec![('1', 0.556), ('\u{FE0F}', 0.0)],
            codes: [('1', (0, 1)), ('\u{FE0F}', (0, 2))].into_iter().collect(),
        };
        let runs = type3_encode(&fallback, "1\u{FE0F}").expect("the selector after a drawn base is kept, not an error");
        assert_eq!(runs.len(), 2, "the selector forms its own run");
        assert_eq!(runs[0], Type3Run { name: "PCLat".into(), bytes: vec![1], spacing: None });
        assert_eq!(runs[1], Type3Run { name: "PCLat".into(), bytes: vec![2], spacing: Some(0.0) }, "the selector draws at spacing zero");
        let runs = type3_encode(&fallback, "\u{FE0F}").expect("a lone selector keeps its empty glyph rather than failing");
        assert_eq!(runs, vec![Type3Run { name: "PCLat".into(), bytes: vec![2], spacing: Some(0.0) }]);
    }
}
