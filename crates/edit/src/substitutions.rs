//! The substitution report of a document as it is saved (spec §2.9), read back on any computer
//! after saving and reopening: Add text keeps what each item drew with another face with the
//! item (`/PCSubstituted` on its stream: its fallback may be a bundled face embedded whole, which
//! other items share), and every other font PdfCraft wrote to draw what a page font couldn't
//! (Edit text's Type 3 fonts) carries `/PCFallbackFor` and `/PCFallbackWhy`.

use std::collections::HashSet;

use pdfcraft_cos::{Dict, Document, Object, PdfString};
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
        // Add text's fallback subsets are counted from the items, which say it whole.
        for (_, f) in fonts.iter().filter(|(name, _)| !name.starts_with(pdfcraft_fonts::subset::FALLBACK_PREFIX.as_bytes())) {
            let Some(font) = doc.dict(f) else { continue };
            let Some((wanted, why)) = pdfcraft_fonts::subset::read_fallback(doc, &font) else { continue };
            read += 1;
            if read > MAX_REPORTED_FONTS {
                return finish(out);
            }
            let used = face_family(doc, &font);
            let chars = Metrics::from_dict(doc, &font).mapped_text(MAX_CODES_PER_FONT);
            merge(&mut out, GlyphSubstitution { page, wanted, used, chars, why });
        }
    }
    for item in crate::list_added(doc) {
        let Some(stream) = doc.dict(&Object::Ref(item.obj)) else { continue };
        let Some(list) = stream.get(b"PCSubstituted").map(|l| doc.resolve(l)).and_then(|l| l.as_array().cloned()) else { continue };
        for entry in list.iter().take(MAX_REPORTED_FONTS) {
            let Some(d) = doc.dict(entry) else { continue };
            let text = |k: &[u8]| d.get(k).map(|o| doc.resolve(o)).and_then(|o| o.as_string().map(|s| s.to_text()));
            let why = d.name(b"Why").and_then(|w| std::str::from_utf8(w).ok()).and_then(pdfcraft_fonts::SubstReason::from_name);
            let (Some(wanted), Some(used), Some(chars), Some(why)) = (text(b"For"), text(b"Used"), text(b"Chars"), why) else { continue };
            read += 1;
            if read > MAX_REPORTED_FONTS {
                return finish(out);
            }
            merge(&mut out, GlyphSubstitution { page: item.page, wanted, used, chars, why });
        }
    }
    finish(out)
}

/// `subs` as an item's `/PCSubstituted` array: what [`font_substitutions`] reads back.
pub(crate) fn recorded(subs: &[GlyphSubstitution]) -> Object {
    Object::Array(
        subs.iter()
            .map(|s| {
                let mut d = Dict::new();
                d.set(b"For".to_vec(), Object::String(PdfString::text(&s.wanted)));
                d.set(b"Used".to_vec(), Object::String(PdfString::text(&s.used)));
                d.set(b"Chars".to_vec(), Object::String(PdfString::text(&s.chars)));
                d.set(b"Why".to_vec(), Object::name(s.why.name()));
                Object::Dict(d)
            })
            .collect(),
    )
}

/// Add `s` to the entry of its page, font wanted, face used and reason, each character once.
fn merge(out: &mut Vec<GlyphSubstitution>, s: GlyphSubstitution) {
    let at = match out.iter().position(|o| o.page == s.page && o.wanted == s.wanted && o.used == s.used && o.why == s.why) {
        Some(at) => at,
        None => {
            out.push(GlyphSubstitution { chars: String::new(), ..s.clone() });
            out.len() - 1
        }
    };
    if let Some(entry) = out.get_mut(at) {
        let mut have: HashSet<char> = entry.chars.chars().collect();
        for c in s.chars.chars().filter(|c| !c.is_whitespace() && !pdfcraft_fonts::chain::is_default_ignorable(*c)) {
            if have.insert(c) {
                entry.chars.push(c);
            }
        }
    }
}

/// The entries with characters, in page order.
fn finish(mut out: Vec<GlyphSubstitution>) -> Vec<GlyphSubstitution> {
    out.retain(|s| !s.chars.is_empty());
    out.sort_by_key(|s| s.page);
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
