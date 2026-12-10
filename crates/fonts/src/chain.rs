//! The per-character fallback chain: the chosen face, then faces that look like it, then the
//! bundled ones; and [`segment`], which splits text into runs each drawn by one face of the chain.
//!
//! One segmenter for every consumer: the PDF writer (Add text) and, later, the editor's preview,
//! so what is shown is what is saved. A face whose embedding permission forbids giving a document
//! its outlines (Restricted, Bitmap only, or no subsetting) is never a source, not even for the
//! preview.

use std::ops::Range;
use std::sync::{Arc, Mutex};

use unicode_segmentation::UnicodeSegmentation;

use crate::EmbeddedFace;
use crate::class::{CjkClass, HanRegion};
use crate::coverage::Coverage;
use crate::face::{FaceData, FaceKey};
use crate::permission::EmbedLevel;

/// What a fallback should look like: the chosen face's style class, weight and Han region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChainRequest {
    pub class: CjkClass,
    pub bold: bool,
    pub region: HanRegion,
}

/// Where the chain's fallback faces come from.
pub trait FaceResolver: Send + Sync {
    /// The faces to try after the chosen one, best first. Does no file I/O: a resolver answers
    /// from faces it has already loaded.
    fn candidates(&self, want: &ChainRequest) -> Vec<Arc<FaceData>>;
    /// The loaded face `key` names, if this resolver has it.
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>>;
}

/// The chosen font at the head of a [`Chain`].
#[derive(Clone, Debug)]
pub enum Primary {
    /// A face whose outlines are subset into the document: its permission decides whether it
    /// draws at all.
    Face(Arc<FaceData>),
    /// A font the document already has (a standard font, or a program embedded whole earlier):
    /// what it draws. Drawing with it writes no new outlines.
    Embedded(Arc<Coverage>),
    /// A face the document names that this computer doesn't have: it draws nothing new.
    Unavailable,
}

/// The faces a text is drawn with, tried in order for each character.
#[derive(Clone, Debug, Default)]
pub struct Chain {
    pub primary: Option<Primary>,
    pub fallbacks: Vec<Arc<FaceData>>,
}

/// Which face of a [`Chain`] draws a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FaceSlot {
    Primary,
    /// The fallback at this position in [`Chain::fallbacks`].
    Fallback(usize),
    /// No face of the chain draws it: the text can't be drawn, and the caller says which
    /// character rather than drawing a box.
    None,
}

/// Why a segment is not drawn with the chosen font.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SubstReason {
    /// The chosen font has no glyph for it.
    MissingGlyph,
    /// The chosen font's licence (OS/2 `fsType` Restricted) forbids embedding it.
    EmbeddingRestricted,
    /// The chosen font may only be embedded whole, and it isn't one that is.
    NoSubsetting,
    /// The chosen font may only embed bitmaps.
    BitmapOnly,
    /// The chosen font is a variable font.
    VariableFont,
    /// The chosen font's file is too large to read.
    TooLarge,
    /// The chosen font isn't installed on this computer.
    FontUnavailable,
}

impl SubstReason {
    const ALL: [Self; 7] = [
        Self::MissingGlyph,
        Self::EmbeddingRestricted,
        Self::NoSubsetting,
        Self::BitmapOnly,
        Self::VariableFont,
        Self::TooLarge,
        Self::FontUnavailable,
    ];

    /// The name the reason is written under in a document (`/PCFallbackWhy`) and in reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::MissingGlyph => "MissingGlyph",
            Self::EmbeddingRestricted => "EmbeddingRestricted",
            Self::NoSubsetting => "NoSubsetting",
            Self::BitmapOnly => "BitmapOnly",
            Self::VariableFont => "VariableFont",
            Self::TooLarge => "TooLarge",
            Self::FontUnavailable => "FontUnavailable",
        }
    }

    /// The reason [`SubstReason::name`] names.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.name() == name)
    }
}

/// A run of text drawn by one face: `range` is in bytes of the segmented text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment {
    pub range: Range<usize>,
    pub face: FaceSlot,
    /// Why the run is not in the chosen font; `None` when it is (or when the chain has no
    /// chosen font).
    pub why: Option<SubstReason>,
}

/// Characters drawn with another face than the one chosen, as a report lists them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphSubstitution {
    /// The page (0-based).
    pub page: usize,
    /// The chosen font's name.
    pub wanted: String,
    /// The face that drew them.
    pub used: String,
    /// The characters, each once, in the order they first appear.
    pub chars: String,
    pub why: SubstReason,
}

/// Why `face` may not give a document its outlines as a subset; `None` when it may.
pub fn source_refusal(face: &FaceData) -> Option<SubstReason> {
    match face.permission.level {
        EmbedLevel::Restricted => Some(SubstReason::EmbeddingRestricted),
        EmbedLevel::BitmapOnly => Some(SubstReason::BitmapOnly),
        _ if face.permission.no_subsetting => Some(SubstReason::NoSubsetting),
        _ => None,
    }
}

/// Characters that never decide a face: variation selectors and joiners. A face without an
/// ideographic variation sequence draws the base character, which is not a substitution.
pub fn is_default_ignorable(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}' | '\u{180B}'..='\u{180D}' | '\u{180F}' | '\u{200C}' | '\u{200D}')
}

/// Han ideographs (with the iteration and ideographic number marks).
pub fn is_han(c: char) -> bool {
    matches!(c,
        '\u{3005}'..='\u{3007}' | '\u{3021}'..='\u{3029}' | '\u{3038}'..='\u{303B}'
        | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}'
    )
}

/// CJK punctuation: the CJK symbols block, vertical and small forms, and the full-width forms
/// that are not letters or digits. It follows the face of the Han character before it.
pub fn is_cjk_punctuation(c: char) -> bool {
    match c {
        '\u{3000}'..='\u{303F}' => !is_han(c),
        '\u{FE10}'..='\u{FE1F}' | '\u{FE30}'..='\u{FE4F}' | '\u{FE50}'..='\u{FE6F}' => true,
        '\u{FF01}'..='\u{FF65}' => !matches!(c, '\u{FF10}'..='\u{FF19}' | '\u{FF21}'..='\u{FF3A}' | '\u{FF41}'..='\u{FF5A}'),
        _ => false,
    }
}

/// A space, ASCII punctuation or an ASCII digit: it stays with the face before it when that face
/// draws it.
fn sticky(c: char) -> bool {
    c == ' ' || c.is_ascii_punctuation() || c.is_ascii_digit()
}

/// The characters of a cluster a face must draw: all but the default-ignorable ones.
fn needed(cluster: &str) -> impl Iterator<Item = char> + '_ {
    cluster.chars().filter(|c| !is_default_ignorable(*c))
}

impl Chain {
    /// The coverage of `slot`; `None` for a slot that draws nothing.
    fn coverage(&self, slot: FaceSlot) -> Option<&Coverage> {
        match slot {
            FaceSlot::Primary => match self.primary.as_ref()? {
                Primary::Face(f) if source_refusal(f).is_none() => Some(&f.coverage),
                Primary::Embedded(c) => Some(c),
                _ => None,
            },
            FaceSlot::Fallback(i) => self.fallbacks.get(i).filter(|f| source_refusal(f).is_none()).map(|f| &*f.coverage),
            FaceSlot::None => None,
        }
    }

    /// Whether `slot` draws every character of `cluster` that decides a face.
    pub fn draws(&self, slot: FaceSlot, cluster: &str) -> bool {
        self.coverage(slot).is_some_and(|c| needed(cluster).all(|ch| c.has(ch)))
    }

    /// Why text not drawn with the chosen font isn't; `None` without a chosen font.
    pub fn reason(&self) -> Option<SubstReason> {
        match self.primary.as_ref()? {
            Primary::Face(f) => Some(source_refusal(f).unwrap_or(SubstReason::MissingGlyph)),
            Primary::Embedded(_) => Some(SubstReason::MissingGlyph),
            Primary::Unavailable => Some(SubstReason::FontUnavailable),
        }
    }

    /// The slots in the order they are tried.
    fn slots(&self) -> impl Iterator<Item = FaceSlot> + '_ {
        self.primary.iter().map(|_| FaceSlot::Primary).chain((0..self.fallbacks.len()).map(FaceSlot::Fallback))
    }

    /// The first slot that draws `cluster` whole, else the first that draws its first character
    /// (a combining mark then comes from that face, or is left out by it); `FaceSlot::None` when
    /// no face draws even that.
    fn first(&self, cluster: &str) -> FaceSlot {
        let base = needed(cluster).next().map(String::from).unwrap_or_default();
        self.slots().find(|&s| self.draws(s, cluster)).or_else(|| self.slots().find(|&s| self.draws(s, &base))).unwrap_or(FaceSlot::None)
    }

    /// The face a slot names, for reports.
    pub fn face(&self, slot: FaceSlot) -> Option<&Arc<FaceData>> {
        match slot {
            FaceSlot::Primary => match self.primary.as_ref()? {
                Primary::Face(f) => Some(f),
                _ => None,
            },
            FaceSlot::Fallback(i) => self.fallbacks.get(i),
            FaceSlot::None => None,
        }
    }
}

/// The grapheme clusters of `text`, each with its byte offset: the units [`segment`] never splits.
pub fn clusters(text: &str) -> impl Iterator<Item = (usize, &str)> {
    text.grapheme_indices(true)
}

/// `text` split into runs, each drawn by one face of `chain` (spec §2.4):
///
/// - Grapheme clusters are never split; variation selectors and combining marks follow their base.
/// - Each cluster goes to the first face of the chain that draws it and may give its outlines.
/// - A space, ASCII punctuation or digit stays with the run before it when that run's face draws
///   it; CJK punctuation follows the face of the last Han character when that face draws it.
/// - Neighbouring clusters of one face (and one reason) are one run.
/// - A cluster no face draws is a run of [`FaceSlot::None`].
pub fn segment(text: &str, chain: &Chain) -> Vec<Segment> {
    let reason = chain.reason();
    let why = |slot: FaceSlot| if slot == FaceSlot::Primary { None } else { reason };
    let mut out: Vec<Segment> = Vec::new();
    let mut last_han: Option<FaceSlot> = None;
    for (at, cluster) in text.grapheme_indices(true) {
        let first = cluster.chars().next().unwrap_or(' ');
        let previous = out.last().map(|s| s.face).filter(|&s| s != FaceSlot::None);
        let slot = match (previous, last_han) {
            (Some(p), _) if cluster.chars().count() == 1 && sticky(first) && chain.draws(p, cluster) => p,
            (_, Some(h)) if is_cjk_punctuation(first) && chain.draws(h, cluster) => h,
            _ => chain.first(cluster),
        };
        if is_han(first) {
            last_han = Some(slot).filter(|&s| s != FaceSlot::None);
        }
        let range = at..at + cluster.len();
        match out.last_mut() {
            Some(last) if last.face == slot && last.range.end == range.start => last.range.end = range.end,
            _ => out.push(Segment { range, face: slot, why: why(slot) }),
        }
    }
    out
}

/// The bundled faces only: the craft-fonts CJK faces and the Traditional Chinese face in this
/// build. For automation held to its folders, the browser build, `PDFCRAFT_SYSTEM_FONTS=0` and
/// tests: it never reads a file.
#[derive(Clone, Copy, Debug, Default)]
pub struct BundledOnly;

/// Each bundled face read once, by its address.
static BUNDLED: Mutex<Vec<(usize, Arc<FaceData>)>> = Mutex::new(Vec::new());

/// The chain's view of a bundled face, read on first use and kept.
pub fn bundled_face(face: &'static EmbeddedFace) -> Arc<FaceData> {
    let key = face as *const EmbeddedFace as usize;
    if let Some(found) = BUNDLED.lock().ok().and_then(|b| b.iter().find(|(k, _)| *k == key).map(|(_, f)| f.clone())) {
        return found;
    }
    let data = Arc::new(FaceData::from(face));
    if let Ok(mut b) = BUNDLED.lock() {
        b.push((key, data.clone()));
    }
    data
}

/// The bundled Inter face (SemiBold when `bold`): the Latin, Greek and Cyrillic fallback.
pub fn inter_face(bold: bool) -> Option<Arc<FaceData>> {
    crate::document_latin_fonts(bold).into_iter().next().map(bundled_face)
}

/// The bundled faces with Han characters, in the order `want` prefers them: the Traditional
/// Chinese face first for Traditional Chinese, Simplified Chinese first for it, else Japanese (as
/// Edit text does) then Simplified Chinese. The Traditional Chinese face, when the build has one,
/// ends every other order, for the characters only it has (嘅, 喆, 堃).
fn bundled_cjk(want: &ChainRequest) -> Vec<&'static EmbeddedFace> {
    let serif = matches!(want.class, CjkClass::Serif);
    let japanese = crate::document_japanese_fonts_for_style(serif, want.bold);
    let chinese = crate::ui_chinese_fonts();
    let hant = crate::document_hant_font();
    let ordered: Vec<&'static EmbeddedFace> = match want.region {
        HanRegion::Hant => hant.into_iter().chain(japanese).chain(chinese).collect(),
        HanRegion::Hans => chinese.into_iter().chain(japanese).chain(hant).collect(),
        _ => japanese.into_iter().chain(chinese).chain(hant).collect(),
    };
    let mut out: Vec<&'static EmbeddedFace> = Vec::new();
    for f in ordered {
        if !out.iter().any(|o| std::ptr::eq(*o, f)) {
            out.push(f);
        }
    }
    out
}

impl FaceResolver for BundledOnly {
    fn candidates(&self, want: &ChainRequest) -> Vec<Arc<FaceData>> {
        bundled_cjk(want).into_iter().map(bundled_face).collect()
    }

    /// A bundled face of that PostScript name and index (its bytes are the same wherever the
    /// build is, so the file digest is not compared).
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>> {
        let latin = crate::document_latin_fonts(false).into_iter().chain(crate::document_latin_fonts(true));
        crate::bundled_faces().chain(latin).filter(|f| f.index == key.index).map(bundled_face).find(|f| *f.postscript == *key.postscript)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::{FaceBytes, FaceOrigin};
    use crate::permission::EmbedPermission;
    use crate::testing::{INTER, inter_as_han};

    fn face(bytes: Vec<u8>) -> Arc<FaceData> {
        Arc::new(FaceData::read(FaceBytes::Shared(bytes.into()), 0, FaceOrigin::Installed).unwrap())
    }

    /// Inter as a Latin primary, and Inter with Han and CJK punctuation mapped as a fallback.
    fn latin_and_han() -> (Arc<FaceData>, Arc<FaceData>) {
        (face(INTER.to_vec()), face(inter_as_han(INTER).unwrap()))
    }

    fn runs<'a>(text: &'a str, chain: &Chain) -> Vec<(&'a str, FaceSlot, Option<SubstReason>)> {
        segment(text, chain).into_iter().map(|s| (&text[s.range], s.face, s.why)).collect()
    }

    #[test]
    fn chinese_after_latin_takes_the_fallback_with_its_punctuation_and_digits() {
        let (latin, han) = latin_and_han();
        let chain = Chain { primary: Some(Primary::Face(latin)), fallbacks: vec![han] };
        let fb = FaceSlot::Fallback(0);
        let missing = Some(SubstReason::MissingGlyph);
        assert_eq!(runs("ABC中文，123", &chain), [("ABC", FaceSlot::Primary, None), ("中文，123", fb, missing)]);
        // A space and a digit the fallback draws stay with it; Latin letters go back to the primary.
        assert_eq!(runs("中 1a", &chain), [("中 1", fb, missing), ("a", FaceSlot::Primary, None)]);
        // CJK punctuation after Latin text follows no Han character: the first face that draws it.
        assert_eq!(runs("A，", &chain), [("A", FaceSlot::Primary, None), ("，", fb, missing)]);
    }

    #[test]
    fn a_restricted_primary_draws_nothing_and_says_why() {
        let (_, han) = latin_and_han();
        let mut restricted = (*face(INTER.to_vec())).clone();
        restricted.permission = EmbedPermission { level: EmbedLevel::Restricted, no_subsetting: false };
        let inter = face(INTER.to_vec());
        let chain = Chain { primary: Some(Primary::Face(Arc::new(restricted))), fallbacks: vec![han, inter] };
        let why = Some(SubstReason::EmbeddingRestricted);
        // The Han face draws no Latin letters: they go to Inter, the Han to the Han face.
        assert_eq!(runs("Ab中", &chain), [("Ab", FaceSlot::Fallback(1), why), ("中", FaceSlot::Fallback(0), why)]);
        let mut whole = (*face(INTER.to_vec())).clone();
        whole.permission.no_subsetting = true;
        let chain = Chain { primary: Some(Primary::Face(Arc::new(whole))), fallbacks: vec![face(INTER.to_vec())] };
        assert_eq!(runs("A", &chain), [("A", FaceSlot::Fallback(0), Some(SubstReason::NoSubsetting))]);
        let chain = Chain { primary: Some(Primary::Unavailable), fallbacks: vec![face(INTER.to_vec())] };
        assert_eq!(runs("A", &chain), [("A", FaceSlot::Fallback(0), Some(SubstReason::FontUnavailable))]);
    }

    #[test]
    fn variation_selectors_and_marks_stay_with_their_base() {
        let (latin, han) = latin_and_han();
        let chain = Chain { primary: Some(Primary::Face(latin)), fallbacks: vec![han] };
        // An ideographic variation sequence the face lacks draws the base: not split, no box.
        let ivs = "中\u{E0100}文";
        assert_eq!(runs(ivs, &chain), [(ivs, FaceSlot::Fallback(0), Some(SubstReason::MissingGlyph))]);
        // A combining mark stays on its base's face.
        assert_eq!(runs("e\u{0301}x", &chain), [("e\u{0301}x", FaceSlot::Primary, None)]);
    }

    #[test]
    fn nothing_to_draw_with_is_a_segment_of_its_own_and_an_empty_chain_does_not_panic() {
        let (latin, _) = latin_and_han();
        let chain = Chain { primary: Some(Primary::Face(latin)), fallbacks: vec![] };
        let missing = Some(SubstReason::MissingGlyph);
        assert_eq!(runs("A中B", &chain), [("A", FaceSlot::Primary, None), ("中", FaceSlot::None, missing), ("B", FaceSlot::Primary, None)]);
        let empty = Chain::default();
        assert_eq!(runs("A 中", &empty), [("A 中", FaceSlot::None, None)]);
        assert!(segment("", &empty).is_empty());
        // Segments cover the text, in order, whatever it holds.
        let odd = "\u{0301}\u{FE0F} \u{200D}\n\t中\u{E0100}";
        let segs = segment(odd, &chain);
        assert_eq!(segs.first().map(|s| s.range.start), Some(0));
        assert_eq!(segs.last().map(|s| s.range.end), Some(odd.len()));
        assert!(segs.windows(2).all(|w| w[0].range.end == w[1].range.start));
    }

    #[test]
    fn an_embedded_font_draws_what_its_coverage_says() {
        let (_, han) = latin_and_han();
        let coverage = Arc::new(Coverage::from_chars("AB ".chars()));
        let chain = Chain { primary: Some(Primary::Embedded(coverage)), fallbacks: vec![han] };
        let runs = runs("AB 中C", &chain);
        assert_eq!(runs.len(), 3, "{runs:?}");
        assert_eq!(runs[2], ("C", FaceSlot::None, Some(SubstReason::MissingGlyph)));
    }

    #[test]
    fn reasons_round_trip_by_name() {
        for r in SubstReason::ALL {
            assert_eq!(SubstReason::from_name(r.name()), Some(r));
        }
        assert_eq!(SubstReason::from_name("Other"), None);
    }

    #[test]
    fn bundled_only_finds_inter_by_name() {
        let inter = inter_face(false).unwrap();
        let key = FaceKey::of(&inter);
        assert!(Arc::ptr_eq(&BundledOnly.by_key(&key).unwrap(), &inter));
        assert!(BundledOnly.by_key(&FaceKey { postscript: "Nope".into(), ..key }).is_none());
    }
}
