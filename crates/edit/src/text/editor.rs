use super::blocks::{BlockStyle, TextBlock};
use super::fallback::Fallbacks;
use super::lines::{page_dict, text_lines};
use super::rewrite::rewrite_block_from;
use super::{DecodeBudget, Dict, Document, EditError, Object, TextLine, TextSession};

/// An embedded source font, a face the page names by key ([`register_text_face`]) or an approved
/// bundled document-font choice. Source bytes stay in memory and are never installed or copied
/// into another document.
#[derive(Clone, Debug)]
pub struct TextEditorFont {
    pub resource: String,
    pub face: String,
    /// The font program: the embedded one, or the file of the face the page names, as this
    /// computer has it (shared, not copied). Empty for a named face this computer doesn't have.
    pub bytes: std::sync::Arc<[u8]>,
    /// The face's index in a font collection (0 for a single font).
    pub index: u32,
    /// A face the page names by key (a placeholder resource) that this computer has.
    pub installed: bool,
    /// A selectable replacement, rather than a source/matching preview face. Merely listing
    /// this choice must not reload an open editor's font atlas.
    pub choice_only: bool,
}

/// Reserved document-font choice for explicitly replacing text with the bundled Thai face.
/// This is a selector, never a font resource written into a PDF.
const BUILTIN_THAI_FONT: &str = "builtin:thai";

pub(super) fn builtin_thai_choice(fonts: &Dict) -> String {
    let mut choice = BUILTIN_THAI_FONT.to_owned();
    while fonts.contains(choice.as_bytes()) {
        choice.push('_');
    }
    choice
}

pub fn text_editor_fonts(doc: &Document, page: usize) -> Result<Vec<TextEditorFont>, EditError> {
    text_editor_fonts_with(doc, page, &pdfcraft_fonts::BundledOnly)
}

/// [`text_editor_fonts`], with the faces the page names by key ([`register_text_face`]) found by
/// `faces`: reported with the bytes the resolver holds and `installed`, or, when this computer
/// doesn't have the face, without bytes. Bytes several faces share count once against the budget.
pub fn text_editor_fonts_with(doc: &Document, page: usize, faces: &dyn pdfcraft_fonts::FaceResolver) -> Result<Vec<TextEditorFont>, EditError> {
    let p = page_dict(doc, page)?;
    let resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut budget = 32_usize << 20;
    // Every program decoded counts, usable or not, so aliases of one program can't repeat the work.
    let mut decode = DecodeBudget::new(2 * budget, 0);
    let mut result = Vec::new();
    // The shared files already counted, by address.
    let mut counted: Vec<*const u8> = Vec::new();
    for (name, font) in fonts.iter().take(128) {
        let Some(font) = doc.dict(font) else { continue };
        let resource = String::from_utf8_lossy(name).into_owned();
        if let Some(key) = pdfcraft_fonts::subset::read_face_key(doc, &font) {
            let found = faces.by_key(&key);
            let face = found
                .as_ref()
                .map_or_else(|| if key.family.is_empty() { key.postscript.clone() } else { key.family.clone() }, |f| f.family.to_string());
            let (bytes, index): (std::sync::Arc<[u8]>, u32) = match found.as_ref().map(|f| (&f.bytes, f.index)) {
                Some((pdfcraft_fonts::FaceBytes::Shared(b), index)) => (b.clone(), index),
                Some((pdfcraft_fonts::FaceBytes::Static(b), index)) => (std::sync::Arc::from(*b), index),
                None => (std::sync::Arc::from(&[][..]), key.index),
            };
            let at = bytes.as_ptr();
            if !bytes.is_empty() && !counted.contains(&at) {
                if bytes.len() > budget {
                    continue;
                }
                budget -= bytes.len();
                counted.push(at);
            }
            result.push(TextEditorFont { resource, face, bytes, index, installed: found.is_some(), choice_only: false });
            continue;
        }
        let Some(bytes) = pdfcraft_fonts::pdf::embedded_sfnt_within(doc, &font, &mut decode) else { continue };
        if bytes.len() > budget {
            continue;
        }
        budget -= bytes.len();
        result.push(TextEditorFont {
            resource,
            face: pdfcraft_fonts::pdf::base_font_name(doc, &font).rsplit('+').next().unwrap_or_default().to_owned(),
            bytes: bytes.into(),
            index: 0,
            installed: false,
            choice_only: false,
        });
    }
    // The approved full face follows all source subsets in the editor's font stack. It can
    // display newly inserted glyphs before Apply without changing the source text's face.
    let source_faces: Vec<_> = result.iter().map(|p| p.face.clone()).collect();
    for face in source_faces {
        for full in pdfcraft_fonts::embedding::matching_faces(&face) {
            if full.bytes.len() > budget || result.iter().any(|p| p.resource == format!("PCApproved{}", full.name())) {
                continue;
            }
            budget -= full.bytes.len();
            result.push(TextEditorFont {
                resource: format!("PCApproved{}", full.name()),
                face: face.clone(),
                bytes: full.bytes.into(),
                index: 0,
                installed: false,
                choice_only: false,
            });
        }
    }
    // A missing source family must not make the bundled Thai replacement undiscoverable.
    // Offering it does not change the source; callers explicitly select this choice to replace it.
    if let Some(thai) = pdfcraft_fonts::document_thai_font()
        && thai.bytes.len() <= budget
    {
        result.push(TextEditorFont {
            resource: builtin_thai_choice(&fonts),
            face: thai.family.into(),
            bytes: thai.bytes.into(),
            index: 0,
            installed: false,
            choice_only: true,
        });
    }
    Ok(result)
}

/// Why [`register_text_font`] did not embed a font the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontRefusal {
    /// The face's OS/2 `fsType` forbids embedding its outlines (Restricted, or Bitmap only).
    EmbeddingNotAllowed,
    /// The face may only be embedded whole (`fsType` no subsetting), which only an openly
    /// licensed standalone font of at most 16 MiB is.
    NoSubsetting,
    /// The face may be embedded, but only as a subset, which isn't supported yet.
    SubsetOnly(SubsetOnly),
}

/// What keeps a font that may be embedded from being embedded whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubsetOnly {
    /// A face of a `.ttc`/`.otc` collection.
    Collection,
    /// A file over 16 MiB.
    TooLarge,
    /// A font whose name table declares no open licence.
    NotOpenlyLicensed,
    /// A face whose `fsType` allows embedding for preview and print only.
    PreviewPrint,
}

impl std::fmt::Display for FontRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::EmbeddingNotAllowed => "this font's licence doesn't allow embedding it in a PDF",
            Self::NoSubsetting => "this font's licence allows embedding it only whole, which only openly licensed fonts are",
            Self::SubsetOnly(SubsetOnly::Collection) => "embedding a face of a font collection (.ttc/.otc) isn't supported yet",
            Self::SubsetOnly(SubsetOnly::TooLarge) => "embedding a font larger than 16 MiB isn't supported yet",
            Self::SubsetOnly(SubsetOnly::NotOpenlyLicensed) => "embedding a font that isn't openly licensed isn't supported yet",
            Self::SubsetOnly(SubsetOnly::PreviewPrint) => "embedding a font licensed for preview and print only isn't supported yet",
        })
    }
}

/// The largest font embedded whole.
const MAX_WHOLE_FONT: usize = 16 << 20;

/// Whether a font the user chose (its first face, under the [`pdfcraft_fonts::embedding::FontPolicy`]
/// of the environment) can be embedded whole: `Err` with an [`EditError::Font`] when the policy
/// allows it but not whole, [`EditError::Invalid`] when the policy refuses it.
pub fn whole_font_check(bytes: &[u8]) -> Result<(), EditError> {
    use pdfcraft_fonts::embedding;
    let permission = embedding::validate_user_font(bytes, 0).map_err(EditError::Invalid)?;
    if !permission.embeddable() {
        return Err(EditError::Font(FontRefusal::EmbeddingNotAllowed));
    }
    let collection = bytes.starts_with(b"ttcf");
    let open = embedding::declares_open_licence(bytes, 0);
    if permission.no_subsetting && (collection || bytes.len() > MAX_WHOLE_FONT || !open) {
        return Err(EditError::Font(FontRefusal::NoSubsetting));
    }
    let subset_only = if collection {
        Some(SubsetOnly::Collection)
    } else if bytes.len() > MAX_WHOLE_FONT {
        Some(SubsetOnly::TooLarge)
    } else if !open {
        Some(SubsetOnly::NotOpenlyLicensed)
    } else if !permission.editable() {
        Some(SubsetOnly::PreviewPrint)
    } else {
        None
    };
    match subset_only {
        Some(why) => Err(EditError::Font(FontRefusal::SubsetOnly(why))),
        None => embedding::validate(bytes).map_err(EditError::Invalid),
    }
}

/// Load an explicit full face into this page's resources. Nothing on the page is replaced;
/// the new resource can complete matching source subsets or be chosen in a text style.
///
/// The font is the user's: [`pdfcraft_fonts::embedding::validate_user_font`] decides by its own
/// embedding permission. Only an openly licensed standalone font of at most 16 MiB is embedded
/// whole here; any other font the policy allows is refused with an [`EditError::Font`] that says
/// why ([`whole_font_check`]).
pub fn register_text_font(doc: &mut Document, page: usize, bytes: &[u8]) -> Result<String, EditError> {
    whole_font_check(bytes)?;
    let (_, postscript) = pdfcraft_fonts::embedding::names(bytes).map_err(EditError::Invalid)?;
    let p = page_dict(doc, page)?;
    let mut resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    let name = pdfcraft_fonts::embedding::embed(doc, &mut fonts, bytes, &postscript).map_err(EditError::Invalid)?;
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)))?;
    Ok(name)
}

/// Put `face` (named by `key`) on page `page` as a font a text can choose, without embedding any of
/// it yet: a placeholder resource (`PCSub<n>`, [`pdfcraft_fonts::subset::placeholder`]). Added text
/// set in it is drawn with subsets of the face written for each item, and what the face may not
/// give (its licence forbids embedding, or it lacks a character) comes from the fallback chain. A
/// face already on the page keeps its resource.
pub fn register_text_face(
    doc: &mut Document,
    page: usize,
    face: &pdfcraft_fonts::FaceData,
    key: &pdfcraft_fonts::FaceKey,
) -> Result<String, EditError> {
    let p = page_dict(doc, page)?;
    let mut resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let mut fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    let name = pdfcraft_fonts::subset::placeholder(doc, &mut fonts, face, key).map_err(EditError::Invalid)?;
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    doc.update_dict(p.obj, |d| d.set(b"Resources".to_vec(), Object::Dict(resources)))?;
    Ok(name)
}

/// The placeholder resource of the face `key` names on page `page` ([`register_text_face`]).
pub fn text_face_resource(doc: &Document, page: usize, key: &pdfcraft_fonts::FaceKey) -> Option<String> {
    let p = page_dict(doc, page).ok()?;
    let resources = p.dict.get(b"Resources").and_then(|o| doc.dict(o)).unwrap_or_default();
    let fonts = resources.get(b"Font").and_then(|o| doc.dict(o)).unwrap_or_default();
    fonts.iter().take(4096).find_map(|(name, f)| {
        let d = doc.dict(f)?;
        (pdfcraft_fonts::subset::read_face_key(doc, &d).as_ref() == Some(key)).then(|| String::from_utf8_lossy(name).into_owned())
    })
}

/// Read-only draft bounds, measured with the same PDF rewrite used by Apply/Save.
#[derive(Clone, Debug, PartialEq)]
pub struct TextEditLayout {
    pub source_rect: [f64; 4],
    pub draft_rect: Option<[f64; 4]>,
    pub overflow: bool,
}

pub fn text_edit_layout(doc: &Document, page: usize, block: usize, text: &str, style: &BlockStyle) -> Result<TextEditLayout, EditError> {
    TextSession::open(doc, page, block)?.layout(text, style)
}

/// [`text_edit_layout`] drawing what the paragraph's font lacks with `faces`, as Apply will.
pub fn text_edit_layout_with(
    doc: &Document,
    page: usize,
    block: usize,
    text: &str,
    style: &BlockStyle,
    faces: super::FallbackFaces,
) -> Result<TextEditLayout, EditError> {
    TextSession::open(doc, page, block)?.layout_with(text, style, faces)
}

/// A draft of paragraph `source` (number `block` among the lines of the page `fallbacks` is for)
/// laid out by the rewrite Apply runs, on a copy of `doc`.
pub(crate) fn layout_draft(
    doc: &Document,
    lines: &[TextLine],
    source: &TextBlock,
    block: usize,
    text: &str,
    style: &BlockStyle,
    fallbacks: &Fallbacks,
) -> Result<TextEditLayout, EditError> {
    if text == source.editor_text && *style == BlockStyle::default() {
        return Ok(TextEditLayout { source_rect: source.rect, draft_rect: Some(source.rect), overflow: false });
    }
    // Subtract the untouched runs by value, rather than by operator offsets: a rewrite may
    // split BT/ET or add font resources. A multiset also handles coincident repeated text.
    let key =
        |line: &TextLine| (line.text.clone(), line.font.clone(), line.rect.map(f64::to_bits), line.size.to_bits(), line.color.map(f64::to_bits));
    let mut untouched = std::collections::BTreeMap::new();
    for (index, line) in lines.iter().enumerate() {
        if !source.lines.contains(&index) {
            *untouched.entry(key(line)).or_insert(0_usize) += 1;
        }
    }
    let mut draft = doc.clone();
    let page = fallbacks.page;
    rewrite_block_from(&mut draft, page, lines.to_vec(), block, Some(text), style, fallbacks)?;
    let mut rect: Option<[f64; 4]> = None;
    for line in text_lines(&draft, page)? {
        if let Some(count) = untouched.get_mut(&key(&line))
            && *count > 0
        {
            *count -= 1;
            continue;
        }
        // Spaces typed after a row's last word are drawn but show nothing, so an upright row is
        // measured to the end of its last word: they don't make a draft overflow (#4199).
        let mut r = line.rect;
        if line.upright() && !line.ink.is_empty() {
            if crate::bidi::rtl_base(&line.text) {
                r[0] = r[0].max(line.ink.iter().map(|i| i[0]).fold(f64::INFINITY, f64::min));
            } else {
                r[2] = r[2].min(line.ink.iter().map(|i| i[2]).fold(f64::NEG_INFINITY, f64::max));
            }
        }
        rect = Some(rect.map_or(r, |a| [a[0].min(r[0]), a[1].min(r[1]), a[2].max(r[2]), a[3].max(r[3])]));
    }
    let overflow = rect
        .is_some_and(|r| r[0] < source.rect[0] - 0.5 || r[1] < source.rect[1] - 0.5 || r[2] > source.rect[2] + 0.5 || r[3] > source.rect[3] + 0.5);
    Ok(TextEditLayout { source_rect: source.rect, draft_rect: rect, overflow })
}
