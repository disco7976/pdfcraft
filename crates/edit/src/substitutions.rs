//! The substitution report of a document as it is saved (spec §2.9): every font PdfCraft wrote to
//! draw what a chosen font couldn't carries `/PCFallbackFor` and `/PCFallbackWhy`, so the report
//! is read back from the pages' fonts, on any computer, after saving and reopening.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, Object};
use pdfcraft_fonts::GlyphSubstitution;
use pdfcraft_fonts::pdf::Metrics;

/// At most this many fallback fonts are read for one report, across all pages.
pub const MAX_REPORTED_FONTS: usize = 4096;

/// At most this many codes of one font's Unicode mapping are read.
const MAX_CODES_PER_FONT: usize = 8192;

/// What the pages draw with another face than the font chosen for it, one entry per page, font
/// wanted, face used and reason, in page order: the characters each fallback font has glyphs
/// for. Fonts without `/PCFallbackFor` are not substitutions PdfCraft made, and are left out.
pub fn font_substitutions(doc: &Document) -> Vec<GlyphSubstitution> {
    let mut out: Vec<GlyphSubstitution> = Vec::new();
    let mut read = 0usize;
    for (page, p) in crate::page_list(doc).into_iter().enumerate() {
        let Some(res) = p.dict.get(b"Resources").map(|r| doc.resolve(r)).and_then(|r| r.as_dict().cloned()) else { continue };
        let Some(fonts) = res.get(b"Font").map(|f| doc.resolve(f)).and_then(|f| f.as_dict().cloned()) else { continue };
        for (_, f) in fonts.iter() {
            let Some(font) = doc.dict(f) else { continue };
            let Some((wanted, why)) = pdfcraft_fonts::subset::read_fallback(doc, &font) else { continue };
            read += 1;
            if read > MAX_REPORTED_FONTS {
                return out;
            }
            let used = face_family(doc, &font);
            let chars = Metrics::from_dict(doc, &font).mapped_text(MAX_CODES_PER_FONT);
            let at = match out.iter().position(|s| s.page == page && s.wanted == wanted && s.used == used && s.why == why) {
                Some(at) => at,
                None => {
                    out.push(GlyphSubstitution { page, wanted, used, chars: String::new(), why });
                    out.len() - 1
                }
            };
            if let Some(entry) = out.get_mut(at) {
                let mut have: HashSet<char> = entry.chars.chars().collect();
                for c in chars.chars().filter(|c| !c.is_whitespace() && !pdfcraft_fonts::chain::is_default_ignorable(*c)) {
                    if have.insert(c) {
                        entry.chars.push(c);
                    }
                }
            }
        }
    }
    out.retain(|s| !s.chars.is_empty());
    out
}

/// The family of the face a fallback font was made from: its descriptor's `/FontFamily` (the
/// descendant's, for a composite font), else its `/BaseFont` without the subset tag.
fn face_family(doc: &Document, font: &Dict) -> String {
    let descriptor_of = |d: &Dict| d.get(b"FontDescriptor").and_then(|o| doc.dict(o));
    let descendant =
        font.get(b"DescendantFonts").map(|o| doc.resolve(o)).and_then(|a| a.as_array().and_then(|a| a.first().cloned())).and_then(|o| doc.dict(&o));
    let descriptor = descriptor_of(font).or_else(|| descendant.as_ref().and_then(descriptor_of));
    if let Some(family) = descriptor.and_then(|d| d.get(b"FontFamily").map(|o| doc.resolve(o))).and_then(|o| o.as_string().map(|s| s.to_text())) {
        let family = family.trim().to_string();
        if !family.is_empty() {
            return family;
        }
    }
    let base = font.get(b"BaseFont").and_then(Object::as_name).map(|n| String::from_utf8_lossy(n).into_owned()).unwrap_or_default();
    crate::strip_subset_tag(&base).to_string()
}
