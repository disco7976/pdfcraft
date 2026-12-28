//! Added text drawn through the per-character fallback chain (spec §2.4, §2.5, §2.12): the item's
//! font first, then the bundled Inter face for Latin, Greek and Cyrillic, then the faces the
//! resolver offers for what is left (Han). Each run is shown with its own font: the chosen font's
//! codes, the bundled face embedded whole, or a subset of the face written for this item. A CJK
//! fallback run is raised (`Ts`) and sized (`Tf`) by [`Placement`], as the editor will show it.
//!
//! Arabic, Hebrew and Thai keep their shaped path; this one draws everything else that the item's
//! font alone can't.

use std::collections::BTreeMap;
use std::sync::Arc;

use pdfcraft_fonts::chain::{
    Chain, ChainRequest, FaceResolver, FaceSlot, GlyphSubstitution, Primary, SubstReason, clusters, is_cjk_punctuation, is_han,
};
use pdfcraft_fonts::subset::{EmbeddedSubset, FaceGlyphs, SubsetRole, embed_subset};
use pdfcraft_fonts::{CjkClass, Coverage, FaceData, HanRegion, Placement, VMetrics, pdf::Metrics};

use super::draw::{DrawnItem, placed, standard_font};
use super::layout::{latin_width, norm};
use super::types::{AddedText, Family};
use super::{Dict, Document, EditError, Object, literal, n, win_ansi};

/// The item's chosen font.
pub(super) enum Chosen {
    /// The standard font of the item's family, under this page resource name (WinAnsi).
    Standard { resource: String },
    /// A font of the page, drawn with its own codes (a source font, or one embedded whole), and
    /// its program when it has one.
    Resource { resource: String, metrics: Box<Metrics>, face: Option<Arc<FaceData>> },
    /// A face the page names by key (a placeholder), subset for the item; `None` when this
    /// computer doesn't have it.
    Face(Option<Arc<FaceData>>),
}

/// What an item is drawn with: its chosen font, that font's name for reports, the resolver
/// offering fallbacks, and the page (for reports).
pub(super) struct ChainedDraw<'a> {
    pub chosen: Chosen,
    pub wanted: String,
    pub faces: &'a dyn FaceResolver,
    pub page: usize,
}

/// How one face of the chain is shown.
enum Shown {
    /// The standard font: WinAnsi bytes.
    Standard { resource: String },
    /// A font with codes of its own: the chosen page font, or a bundled face embedded whole.
    Codes { resource: String, metrics: Box<Metrics> },
    /// A face of the chain subset for this item, as the chosen face or as a fallback.
    Subset { fallback: bool },
}

/// Vertical metrics of the standard fonts' families, from their published ascenders and
/// descenders, for placing a fallback in a line of one.
fn standard_metrics(family: Family) -> VMetrics {
    let (ascender, descender) = match family {
        Family::Helvetica => (718, -207),
        Family::Times => (683, -217),
        Family::Courier => (629, -157),
    };
    VMetrics {
        units_per_em: 1000,
        ascender,
        descender,
        line_gap: 0,
        win_ascent: 0,
        win_descent: 0,
        cap_height: None,
        ideo_bottom: descender,
        ideo_top: ascender,
    }
}

/// The chain for `t` in `chosen`: the chosen font, then Inter, then the resolver's faces for the
/// chosen font's style.
pub(super) fn chain_for(t: &AddedText, chosen: &Chosen, faces: &dyn FaceResolver) -> Chain {
    let chars = || t.text.chars().filter(|c| !matches!(c, '\n' | '\r'));
    let (primary, face) = match chosen {
        Chosen::Standard { .. } => {
            (Primary::Embedded(Arc::new(Coverage::from_chars(chars().filter(|c| pdfcraft_fonts::win_ansi_encodable(*c))))), None)
        }
        Chosen::Resource { metrics, face, .. } => {
            let mut buf = [0u8; 4];
            let drawn: Vec<char> = chars().filter(|c| metrics.encode(c.encode_utf8(&mut buf)).is_some()).collect();
            (Primary::Embedded(Arc::new(Coverage::from_chars(drawn))), face.clone())
        }
        Chosen::Face(Some(f)) => (Primary::Face(f.clone()), Some(f.clone())),
        Chosen::Face(None) => (Primary::Unavailable, None),
    };
    let class = match (chosen, &face) {
        (_, Some(f)) => f.class,
        (Chosen::Standard { .. }, _) => pdfcraft_fonts::class::class_of_standard_font(t.family.base_font(t.bold, t.italic)),
        _ => CjkClass::Sans,
    };
    let region = face.as_ref().and_then(|f| f.han_region()).unwrap_or(HanRegion::Hant);
    let bold = t.bold || face.as_ref().is_some_and(|f| f.weight >= 600);
    let mut fallbacks: Vec<Arc<FaceData>> = Vec::new();
    for f in pdfcraft_fonts::inter_face(bold).into_iter().chain(faces.candidates(&ChainRequest { class, bold, region })) {
        if !fallbacks.iter().any(|o| Arc::ptr_eq(o, &f) || (o.postscript == f.postscript && o.index == f.index)) {
            fallbacks.push(f);
        }
    }
    Chain { primary: Some(primary), fallbacks }
}

/// The fallback chain of text in a standard font of `family`, for writers other than Add text
/// (headers, footers and watermarks): the same faces, runs and placement Add text has.
pub(crate) struct StandardChain {
    chain: Chain,
    primary: VMetrics,
}

impl StandardChain {
    /// The chain for `text`: every line drawn with it.
    pub(crate) fn new(text: &str, family: Family, faces: &dyn FaceResolver) -> Self {
        let t = AddedText { text: text.to_owned(), family, ..Default::default() };
        Self { chain: chain_for(&t, &Chosen::Standard { resource: String::new() }, faces), primary: standard_metrics(family) }
    }

    /// `line` split into runs, each with the slot that draws it ([`FaceSlot::Primary`] is the
    /// standard font, [`FaceSlot::None`] no face).
    pub(crate) fn runs<'t>(&self, line: &'t str) -> Vec<(FaceSlot, &'t str)> {
        pdfcraft_fonts::segment(line, &self.chain).into_iter().filter_map(|s| Some((s.face, line.get(s.range)?))).collect()
    }

    pub(crate) fn face(&self, slot: FaceSlot) -> Option<&Arc<FaceData>> {
        self.chain.face(slot)
    }

    /// Where a run of `slot` sits in a line of the standard font.
    pub(crate) fn placement(&self, slot: FaceSlot) -> Placement {
        slot_placement(&self.chain, slot, Some(self.primary), false)
    }
}

/// Whether a bundled face is embedded whole (as before the chain: an openly licensed font of
/// at most 16 MiB) rather than subset. The bundled Traditional Chinese face (15 MB) is always
/// subset: whole, a few characters would add all of it to the file.
fn whole(face: &FaceData) -> bool {
    let hant = pdfcraft_fonts::document_hant_font().is_some_and(|h| std::ptr::eq(h.bytes.as_ptr(), face.bytes.as_ref().as_ptr()));
    face.origin == pdfcraft_fonts::FaceOrigin::Bundled && face.index == 0 && !hant && pdfcraft_fonts::embedding::validate(face.bytes.as_ref()).is_ok()
}

/// Wide characters: a line may break before and after each of them.
fn wide(c: char) -> bool {
    is_han(c) || matches!(c, '\u{3040}'..='\u{30FF}' | '\u{AC00}'..='\u{D7AF}') || is_cjk_punctuation(c)
}

/// CJK punctuation a line may not start with.
fn closing(c: char) -> bool {
    matches!(c, '，' | '。' | '、' | '：' | '；' | '！' | '？' | '」' | '』' | '）' | '》' | '〉' | '】' | '〕' | '．' | '・' | 'ー' | '々')
}

/// CJK punctuation a line may not end with.
fn opening(c: char) -> bool {
    matches!(c, '「' | '『' | '（' | '《' | '〈' | '【' | '〔')
}

/// Combining marks and joiners: never a line's start.
fn mark(c: char) -> bool {
    pdfcraft_fonts::chain::is_default_ignorable(c) || matches!(c, '\u{0300}'..='\u{036F}' | '\u{1AB0}'..='\u{1AFF}' | '\u{20D0}'..='\u{20FF}')
}

/// The lines of paragraph `para` within `width`, `widths` holding each cluster's advance by its
/// byte offset: breaks at spaces (dropped there) and around wide characters, never before
/// closing or after opening CJK punctuation. A unit wider than a line gets a line of its own.
pub(super) fn wrap(para: &str, widths: &BTreeMap<usize, f64>, width: f64) -> Vec<String> {
    // Units a line never splits, as byte ranges.
    let mut units: Vec<(usize, usize)> = Vec::new();
    let (mut space_before, mut glue) = (false, false);
    for (at, c) in para.char_indices() {
        let end = at + c.len_utf8();
        if c == ' ' {
            space_before = true;
            glue = false;
            continue;
        }
        let prev = units.last().and_then(|&(_, e)| para.get(..e)).and_then(|s| s.chars().next_back());
        let joins = prev.is_some_and(|p| !space_before && (glue || closing(c) || mark(c) || !(wide(c) || wide(p))));
        match units.last_mut() {
            Some(u) if joins => u.1 = end,
            _ => units.push((at, end)),
        }
        space_before = false;
        glue = opening(c);
    }
    let w = |a: usize, b: usize| widths.range(a..b).map(|(_, w)| w).sum::<f64>();
    let mut lines = Vec::new();
    let (mut start, mut end, mut used) = (0usize, 0usize, 0.0);
    for (a, b) in units {
        // The spaces before the unit and the unit.
        let add = w(end, b);
        if end > 0 && used + add > width {
            lines.push(para.get(start..end).unwrap_or_default().to_string());
            start = a;
            used = w(a, b);
        } else {
            used += add;
        }
        end = b;
    }
    lines.push(para.get(start..).unwrap_or_default().to_string());
    lines
}

const HEX_DIGITS: &[u8; 16] = b"0123456789ABCDEF";

fn hex(out: &mut Vec<u8>, bytes: &[u8]) {
    out.push(b'<');
    for &b in bytes {
        out.push(HEX_DIGITS[(b >> 4) as usize]);
        out.push(HEX_DIGITS[(b & 0x0F) as usize]);
    }
    out.push(b'>');
}

/// Copy the page's own fonts this writer names into `fonts`, so a new one takes a free name or
/// an identical one is reused, and none replaces a font the page already has under that name.
pub(super) fn seed_own_fonts(fonts: &mut Dict, taken: &Dict) {
    for (key, value) in taken.iter().filter(|(key, _)| key.starts_with(b"PCFull") || key.starts_with(b"PCSub") || key.starts_with(b"PCFb")) {
        fonts.set(key.to_vec(), value.clone());
    }
}

/// The first character of `text` (lines split at `\n`) that no face of `chain` draws.
pub(super) fn first_undrawn(text: &str, chain: &Chain) -> Option<char> {
    text.split('\n').find_map(|line| {
        pdfcraft_fonts::segment(line, chain)
            .into_iter()
            .find(|s| s.face == FaceSlot::None)
            .and_then(|s| line.get(s.range).and_then(|t| t.chars().next()))
    })
}

/// The faces of the chain an item uses, how each is shown, and its runs' advances and codes.
struct Shaper<'a> {
    t: &'a AddedText,
    chain: &'a Chain,
    shown: BTreeMap<FaceSlot, Shown>,
    glyphs: BTreeMap<FaceSlot, FaceGlyphs<'a>>,
    /// The chosen font's vertical metrics, and whether it draws Han.
    primary: Option<VMetrics>,
    primary_cjk: bool,
    subsets: BTreeMap<FaceSlot, EmbeddedSubset>,
}

/// Where a run of `slot` sits in a line of the chosen font (`primary`, its vertical metrics, and
/// whether it draws Han): a CJK fallback is centred and sized on it (spec §2.12), anything else
/// stays as it is. The writer raises (`Ts`) and sizes (`Tf`) each run by it, and the editor shows
/// the run the same way ([`added_text_runs`](super::added_text_runs)).
fn slot_placement(chain: &Chain, slot: FaceSlot, primary: Option<VMetrics>, primary_cjk: bool) -> Placement {
    match (slot, chain.face(slot), primary) {
        (FaceSlot::Fallback(_), Some(f), Some(p)) if f.is_cjk() => Placement::fallback(&p, primary_cjk, &f.metrics),
        _ => Placement::NONE,
    }
}

/// The chosen font's face (when it has a program), its vertical metrics, and whether it draws
/// Han: what fallbacks are placed against.
fn primary_of(t: &AddedText, chosen: &Chosen) -> (Option<Arc<FaceData>>, Option<VMetrics>, bool) {
    let face = match chosen {
        Chosen::Resource { face, .. } | Chosen::Face(face) => face.clone(),
        Chosen::Standard { .. } => None,
    };
    let metrics = match chosen {
        Chosen::Standard { .. } => Some(standard_metrics(t.family)),
        _ => face.as_ref().map(|f| f.metrics),
    };
    let cjk = face.as_ref().is_some_and(|f| f.is_cjk());
    (face, metrics, cjk)
}

/// The name a chosen page font `dict` is reported by in substitutions: the family of the face a
/// placeholder names (else its PostScript name), or the font's `/BaseFont` without a subset tag.
pub(super) fn wanted_name(doc: &Document, dict: &Dict) -> String {
    if let Some(key) = pdfcraft_fonts::subset::read_face_key(doc, dict) {
        return if key.family.is_empty() { key.postscript } else { key.family };
    }
    let base = pdfcraft_fonts::pdf::base_font_name(doc, dict);
    base.rsplit('+').next().unwrap_or_default().to_owned()
}

/// The face of the page font `dict`'s own program, if it embeds one this can read.
pub(super) fn program_face(doc: &Document, dict: &Dict) -> Option<Arc<FaceData>> {
    pdfcraft_fonts::pdf::embedded_sfnt(doc, dict)
        .and_then(|b| FaceData::read(pdfcraft_fonts::FaceBytes::Shared(b.into()), 0, pdfcraft_fonts::FaceOrigin::DocumentSubset).ok())
        .map(Arc::new)
}

/// What the item `t` is chosen in, among the page's fonts `taken`: a face the page names by key
/// (found among `faces`), a page font, or the standard font. `None` when its font resource is not
/// on the page.
pub(super) fn chosen_of(doc: &Document, taken: &Dict, t: &AddedText, faces: &dyn FaceResolver, program: ProgramFace<'_>) -> Option<Chosen> {
    let Some(resource) = &t.font_resource else { return Some(Chosen::Standard { resource: String::new() }) };
    let dict = doc.resolve(taken.get(resource.as_bytes())?).as_dict().cloned()?;
    if let Some(key) = pdfcraft_fonts::subset::read_face_key(doc, &dict) {
        return Some(Chosen::Face(faces.by_key(&key)));
    }
    let metrics = Metrics::from_dict(doc, &dict);
    let face = program(resource, &mut || program_face(doc, &dict));
    Some(Chosen::Resource { resource: resource.clone(), metrics: Box::new(metrics), face })
}

/// How the face of a page font's own program is found: given the resource name and the read
/// ([`program_face`], which decompresses and parses the program), a caller may answer from a
/// cache instead of reading it again.
pub type ProgramFace<'a> = &'a mut dyn FnMut(&str, &mut dyn FnMut() -> Option<Arc<FaceData>>) -> Option<Arc<FaceData>>;

/// Read the program every time: no cache.
pub(super) fn read_program(_: &str, read: &mut dyn FnMut() -> Option<Arc<FaceData>>) -> Option<Arc<FaceData>> {
    read()
}

/// A run of added text as the writer draws it: `range` in bytes of the item's text (paragraphs
/// split at `\n`, which belongs to no run), the slot of the chain and its face (`None` for the
/// standard font, a page font without a program, or [`FaceSlot::None`]), and where it sits.
#[derive(Clone, Debug)]
pub struct AddedRun {
    pub range: std::ops::Range<usize>,
    pub slot: FaceSlot,
    pub face: Option<Arc<FaceData>>,
    pub placement: Placement,
    /// Why the run isn't drawn with the chosen font; `None` when it is, or with no chosen font.
    pub why: Option<SubstReason>,
}

/// The runs of `t` in `chosen`, through the chain [`draw_chained`] draws it with: the same
/// segmenter and the same placement, so the editor shows what is saved. Reads no file.
pub(super) fn runs_of(t: &AddedText, chosen: &Chosen, faces: &dyn FaceResolver) -> Vec<AddedRun> {
    let chain = chain_for(t, chosen, faces);
    let (face, primary, primary_cjk) = primary_of(t, chosen);
    let mut out = Vec::new();
    let mut at = 0usize;
    for para in t.text.split('\n') {
        for s in pdfcraft_fonts::segment(para, &chain) {
            let face = if s.face == FaceSlot::Primary { face.clone() } else { chain.face(s.face).cloned() };
            let placement = slot_placement(&chain, s.face, primary, primary_cjk);
            out.push(AddedRun { range: at + s.range.start..at + s.range.end, slot: s.face, face, placement, why: s.why });
        }
        at += para.len() + 1;
    }
    out
}

impl Shaper<'_> {
    /// Where a run of `slot` sits: a CJK fallback is centred and sized on the chosen font.
    fn placement(&self, slot: FaceSlot) -> Placement {
        slot_placement(self.chain, slot, self.primary, self.primary_cjk)
    }

    /// A cluster's advance in its face, with the character spacing after each glyph.
    fn advance(&self, slot: FaceSlot, cluster: &str) -> f64 {
        let (t, size) = (self.t, self.placement(slot).size(self.t.size));
        match self.shown.get(&slot) {
            Some(Shown::Standard { .. }) => latin_width(t, cluster),
            Some(Shown::Codes { metrics, .. }) => metrics.encode(cluster).map_or(0.0, |e| {
                let codes = metrics.codes(&e);
                codes.iter().map(|(c, _)| metrics.width(*c) * size).sum::<f64>() + t.char_spacing * codes.len() as f64
            }),
            Some(Shown::Subset { .. }) => self.glyphs.get(&slot).map_or(0.0, |g| {
                let ids = g.cluster(cluster);
                ids.iter().map(|(id, _)| g.advance(*id) * size).sum::<f64>() + t.char_spacing * ids.len() as f64
            }),
            None => 0.0,
        }
    }

    fn run_width(&self, slot: FaceSlot, text: &str) -> f64 {
        clusters(text).map(|(_, c)| self.advance(slot, c)).sum()
    }

    /// The bytes that show `cluster` in `slot`'s font.
    fn code(&self, slot: FaceSlot, cluster: &str) -> Vec<u8> {
        match self.shown.get(&slot) {
            Some(Shown::Standard { .. }) => win_ansi(cluster),
            Some(Shown::Codes { metrics, .. }) => metrics.encode(cluster).unwrap_or_default(),
            _ => match (self.glyphs.get(&slot), self.subsets.get(&slot)) {
                (Some(g), Some(sub)) => g.cluster(cluster).iter().filter_map(|(id, _)| sub.code(*id)).flatten().collect(),
                _ => Vec::new(),
            },
        }
    }

    /// The page resource of `slot`'s font.
    fn resource(&self, slot: FaceSlot) -> Option<&str> {
        match (self.shown.get(&slot), self.subsets.get(&slot)) {
            (Some(Shown::Standard { resource } | Shown::Codes { resource, .. }), _) => Some(resource),
            (Some(Shown::Subset { .. }), Some(sub)) => Some(&sub.resource),
            _ => None,
        }
    }

    /// Show `runs` from `pen` on the baseline `y`, `tw` added after each space; `rise` is the
    /// text rise in effect, kept up to date.
    fn show_line(&self, out: &mut Vec<u8>, runs: &[(String, FaceSlot)], mut pen: f64, y: f64, tw: f64, rise: &mut f64) {
        for (text, slot) in runs {
            let Some(resource) = self.resource(*slot) else { continue };
            let p = self.placement(*slot);
            let size = p.size(self.t.size);
            out.extend(format!("/{resource} {} Tf ", n(size)).bytes());
            if p.rise(self.t.size) != *rise {
                *rise = p.rise(self.t.size);
                out.extend(format!("{} Ts ", n(*rise)).bytes());
            }
            out.extend(format!("1 0 0 1 {} {} Tm [", n(pen), n(y)).bytes());
            // Word spacing as a shift after each space: `Tw` moves only the single-byte code 32.
            let shift = if size > 0.0 { -tw * 1000.0 / size } else { 0.0 };
            let standard = matches!(self.shown.get(slot), Some(Shown::Standard { .. }));
            let flush = |out: &mut Vec<u8>, buf: &mut Vec<u8>| {
                if !buf.is_empty() {
                    if standard {
                        out.extend(literal(buf));
                    } else {
                        hex(out, buf);
                    }
                    buf.clear();
                }
            };
            let mut buf = Vec::new();
            for (_, cluster) in clusters(text) {
                buf.extend(self.code(*slot, cluster));
                if cluster == " " && tw != 0.0 {
                    flush(out, &mut buf);
                    out.extend(format!(" {} ", n(shift)).bytes());
                }
            }
            flush(out, &mut buf);
            out.extend_from_slice(b"] TJ\n");
            pen += self.run_width(*slot, text) + tw * text.matches(' ').count() as f64;
        }
    }
}

/// How each face `segmented` uses is shown: the chosen font as it is, a bundled face embedded
/// whole into `fonts` (once), any other face as a subset written later.
fn show_faces(
    doc: &mut Document,
    fonts: &mut Dict,
    chain: &Chain,
    chosen: &Chosen,
    slots: impl Iterator<Item = FaceSlot>,
) -> Result<BTreeMap<FaceSlot, Shown>, EditError> {
    let mut shown: BTreeMap<FaceSlot, Shown> = BTreeMap::new();
    for slot in slots {
        if shown.contains_key(&slot) {
            continue;
        }
        let s = match (slot, chosen) {
            (FaceSlot::Primary, Chosen::Standard { resource }) => Shown::Standard { resource: resource.clone() },
            (FaceSlot::Primary, Chosen::Resource { resource, metrics, .. }) => Shown::Codes { resource: resource.clone(), metrics: metrics.clone() },
            (FaceSlot::Primary, Chosen::Face(Some(_))) => Shown::Subset { fallback: false },
            (FaceSlot::Fallback(i), _) => {
                let Some(f) = chain.fallbacks.get(i) else { continue };
                if whole(f) {
                    let resource = pdfcraft_fonts::embedding::embed(doc, fonts, f.bytes.as_ref(), &f.family).map_err(EditError::Invalid)?;
                    let font =
                        fonts.reference(resource.as_bytes()).ok_or_else(|| EditError::Invalid("the bundled face could not be added".into()))?;
                    let dict = doc.dict(&Object::Ref(font)).ok_or_else(|| EditError::Invalid("the bundled face could not be read".into()))?;
                    Shown::Codes { metrics: Box::new(Metrics::from_dict(doc, &dict)), resource }
                } else {
                    Shown::Subset { fallback: true }
                }
            }
            _ => continue,
        };
        shown.insert(slot, s);
    }
    Ok(shown)
}

/// Draw `t` through the chain: `out` holds the item's opening `q … cm`.
pub(super) fn draw_chained(doc: &mut Document, t: &AddedText, taken: &Dict, with: ChainedDraw, mut out: Vec<u8>) -> Result<DrawnItem, EditError> {
    let ChainedDraw { chosen, wanted, faces, page } = with;
    let chain = chain_for(t, &chosen, faces);
    if let Some(c) = first_undrawn(&t.text.replace('\r', ""), &chain) {
        return Err(crate::undrawable(c));
    }
    let why = chain.reason().unwrap_or(SubstReason::MissingGlyph);
    let mut fonts = Dict::new();
    seed_own_fonts(&mut fonts, taken);
    let paragraphs: Vec<String> = t.text.split('\n').map(|p| p.replace('\r', "")).collect();
    let segmented: Vec<_> = paragraphs.iter().map(|p| pdfcraft_fonts::segment(p, &chain)).collect();
    let shown = show_faces(doc, &mut fonts, &chain, &chosen, segmented.iter().flatten().map(|s| s.face))?;
    let glyphs = shown
        .keys()
        .filter(|k| matches!(shown.get(k), Some(Shown::Subset { .. })))
        .filter_map(|k| Some((*k, FaceGlyphs::new(chain.face(*k)?)?)))
        .collect();
    let (_, primary, primary_cjk) = primary_of(t, &chosen);
    let mut shaper = Shaper { t, chain: &chain, shown, glyphs, primary, primary_cjk, subsets: BTreeMap::new() };
    // Lines: each paragraph wrapped by the advances of the faces that draw it.
    let width = (t.rect[2] - t.rect[0]).abs().max(t.size);
    let mut lines: Vec<(String, usize)> = Vec::new();
    for (p, (para, segments)) in paragraphs.iter().zip(&segmented).enumerate() {
        let mut widths = BTreeMap::new();
        for s in segments {
            for (at, cluster) in clusters(para.get(s.range.clone()).unwrap_or_default()) {
                widths.insert(s.range.start + at, shaper.advance(s.face, cluster));
            }
        }
        lines.extend(wrap(para, &widths, width).into_iter().map(|l| (l, p)));
    }
    // The runs of each line, and the glyphs each subset needs, then the subsets.
    let laid: Vec<Vec<(String, FaceSlot)>> = lines
        .iter()
        .map(|(line, _)| {
            pdfcraft_fonts::segment(line, &chain).into_iter().map(|s| (line.get(s.range).unwrap_or_default().to_string(), s.face)).collect()
        })
        .collect();
    let mut needed: BTreeMap<FaceSlot, Vec<(u16, String)>> = BTreeMap::new();
    for (text, slot) in laid.iter().flatten() {
        if let Some(g) = shaper.glyphs.get(slot) {
            needed.entry(*slot).or_default().extend(g.cluster(text));
        }
    }
    for (slot, mut ids) in needed {
        let (Some(Shown::Subset { fallback }), Some(face)) = (shaper.shown.get(&slot), chain.face(slot)) else { continue };
        ids.sort_by_key(|(g, _)| *g);
        ids.dedup_by_key(|(g, _)| *g);
        let role = if *fallback { SubsetRole::Fallback { wanted: &wanted, why } } else { SubsetRole::Selected };
        shaper.subsets.insert(slot, embed_subset(doc, &mut fonts, face, &ids, role).map_err(EditError::Invalid)?);
    }
    // Draw: one text object, each run placed where the pen is.
    let norm_r = norm(t.rect);
    let r = [norm_r[0], norm_r[3] - lines.len().max(1) as f64 * t.size * 1.2, norm_r[2], norm_r[3]];
    let line_paragraphs: Vec<usize> = lines.iter().map(|(_, p)| *p).collect();
    out.extend(format!("BT {}\n", t.fill_op()).bytes());
    if t.char_spacing != 0.0 {
        out.extend(format!("{} Tc\n", n(t.char_spacing)).bytes());
    }
    let mut rise = 0.0;
    for (i, ((line, _), runs)) in lines.iter().zip(&laid).enumerate() {
        let logical: String = line.encode_utf16().map(|u| format!("{u:04X}")).collect();
        out.extend(format!("/Span <</ActualText <FEFF{logical}>>> BDC\n").bytes());
        let w: f64 = runs.iter().map(|(text, slot)| shaper.run_width(*slot, text)).sum();
        let (x, tw) = placed(t, r, &line_paragraphs, i, w, line.matches(' ').count(), false);
        shaper.show_line(&mut out, runs, x, r[3] - (i as f64 * 1.2 + 0.95) * t.size, tw, &mut rise);
        out.extend_from_slice(b"EMC\n");
    }
    if rise != 0.0 {
        out.extend_from_slice(b"0 Ts\n");
    }
    out.extend_from_slice(b"ET\nQ\n");
    // The chosen font's own resource stays the page's; the standard font is added when new.
    match &chosen {
        Chosen::Standard { resource } if !taken.contains(resource.as_bytes()) => {
            fonts.set(resource.clone().into_bytes(), Object::Dict(standard_font(t)))
        }
        Chosen::Resource { resource, .. } => {
            if let Some(o) = taken.get(resource.as_bytes()) {
                fonts.set(resource.clone().into_bytes(), o.clone());
            }
        }
        _ => {}
    }
    let recorded = substitutions(&laid, &chain, &wanted, why, page);
    let substitutions = if matches!(chosen, Chosen::Standard { .. }) { Vec::new() } else { recorded.clone() };
    let mut res = Dict::new();
    res.set(b"Font".to_vec(), Object::Dict(fonts));
    Ok(DrawnItem { stream: out, resources: res, custom_rect: Some(r), substitutions, recorded })
}

/// What `laid` draws with another face than the chosen one, a face at a time.
fn substitutions(laid: &[Vec<(String, FaceSlot)>], chain: &Chain, wanted: &str, why: SubstReason, page: usize) -> Vec<GlyphSubstitution> {
    let mut out: Vec<GlyphSubstitution> = Vec::new();
    for (text, slot) in laid.iter().flatten().filter(|(_, s)| *s != FaceSlot::Primary) {
        let Some(face) = chain.face(*slot) else { continue };
        let at = match out.iter().position(|s| s.used == *face.family) {
            Some(at) => at,
            None => {
                out.push(GlyphSubstitution { page, wanted: wanted.to_string(), used: face.family.to_string(), chars: String::new(), why });
                out.len() - 1
            }
        };
        if let Some(entry) = out.get_mut(at) {
            for c in text.chars().filter(|c| !c.is_whitespace() && !pdfcraft_fonts::chain::is_default_ignorable(*c)) {
                if !entry.chars.contains(c) {
                    entry.chars.push(c);
                }
            }
        }
    }
    out.retain(|s| !s.chars.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn widths(para: &str, each: f64) -> BTreeMap<usize, f64> {
        para.char_indices().map(|(at, _)| (at, each)).collect()
    }

    #[test]
    fn chinese_wraps_between_characters_but_not_before_closing_punctuation() {
        let para = "中文字體測試，好";
        let lines = wrap(para, &widths(para, 10.0), 55.0);
        assert!(lines.len() > 1 && lines.concat() == para, "{lines:?}");
        assert!(lines.iter().all(|l| !l.starts_with('，')), "{lines:?}");
        // Latin words still break at spaces, which go at the break.
        let latin = "aaa bbb ccc";
        assert_eq!(wrap(latin, &widths(latin, 10.0), 75.0), ["aaa bbb", "ccc"]);
        assert_eq!(wrap("", &BTreeMap::new(), 10.0), [""]);
        let long = "abcdefghij";
        assert_eq!(wrap(long, &widths(long, 10.0), 30.0), [long], "a word wider than a line has a line of its own");
    }
}
