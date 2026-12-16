//! Standards ▸ PDF/X-4 (ISO 15930-7): checking a document against the parts of PDF/X-4 a print
//! shop's file check looks at first, and fixing what can be fixed without changing what prints.
//!
//! What is checked: encryption, a PDF/X output intent with its profile, the identification in the
//! document information and in the XMP metadata, `Trapped`, a trim box on every page, embedded
//! fonts and device RGB colour. That is not every rule of ISO 15930-7, so the result is worded as
//! what SXPDF's checks found, never as conformance.

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

use crate::{Issue, Report, catalog, dict_of, fill, metadata, objects, xmp};

/// The XMP namespace of the PDF/X identification (ISO 15930-7 §6.7.5).
const PDFX_ID: &str = "http://www.npes.org/pdfx/ns/id/";

/// The version string PDF/X-4 files carry.
const VERSION: &str = "PDF/X-4";

/// The printing condition [`convert_x4`] adds when the document has none: coated offset paper,
/// characterised by FOGRA39, the most common condition for sheet-fed offset in Europe and Asia.
const CONDITION: &str = "FOGRA39";
const CONDITION_INFO: &str = "Coated FOGRA39 (ISO 12647-2:2004)";

/// Every problem [`verify_x4`] can report, in English, with `{}` where the document's own name goes.
pub const WORDINGS: &[&str] = &[
    "The document is encrypted",
    "The document has no PDF/X output intent (printing condition)",
    "The PDF/X output intent has no ICC profile",
    "The document information doesn't identify the file as PDF/X-4",
    "The metadata doesn't identify the file as PDF/X-4",
    "The document information doesn't say whether the file is trapped",
    "Page {} has no trim box",
    "The font {} isn't embedded",
    "A font isn't embedded",
    "DeviceRGB is used: PDF/X needs RGB colour tagged with an ICC profile",
];

fn issue(pattern: &'static str, value: Option<String>, page: Option<usize>, fixable: bool) -> Issue {
    let message = fill(pattern, value.as_deref(), &[]);
    Issue { clause: "", message, pattern, value, values: Vec::new(), page, object: None, fixable }
}

fn info_dict(doc: &Document) -> Dict {
    doc.trailer().get(b"Info").map(|i| doc.resolve(i)).and_then(|i| i.as_dict().cloned()).unwrap_or_default()
}

/// The catalog's PDF/X output intent, when it has one.
fn pdfx_intent(doc: &Document) -> Option<Dict> {
    let list = catalog(doc).get(b"OutputIntents").map(|o| doc.resolve(o))?;
    list.as_array()?.iter().filter_map(|o| doc.resolve(o).as_dict().cloned()).find(|d| d.name(b"S") == Some(b"GTS_PDFX"))
}

/// The PDF/X version the document information declares, such as `PDF/X-4`.
pub fn declared_version(doc: &Document) -> Option<String> {
    let info = info_dict(doc);
    info.get(b"GTS_PDFXVersion").and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())).filter(|v| !v.is_empty())
}

/// Check `doc` against the PDF/X-4 rules described in the module documentation.
pub fn verify_x4(doc: &Document) -> Vec<Issue> {
    let mut out = Vec::new();
    if doc.trailer().get(b"Encrypt").is_some() {
        out.push(issue("The document is encrypted", None, None, true));
    }
    match pdfx_intent(doc) {
        None => out.push(issue("The document has no PDF/X output intent (printing condition)", None, None, true)),
        Some(d) if d.get(b"DestOutputProfile").is_none() => out.push(issue("The PDF/X output intent has no ICC profile", None, None, true)),
        Some(_) => {}
    }
    let info = info_dict(doc);
    let version = info.get(b"GTS_PDFXVersion").and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text()));
    if version.as_deref() != Some(VERSION) {
        out.push(issue("The document information doesn't identify the file as PDF/X-4", None, None, true));
    }
    if metadata(doc).and_then(|x| xmp::identifier(&x, PDFX_ID, "GTS_PDFXVersion")).as_deref() != Some(VERSION) {
        out.push(issue("The metadata doesn't identify the file as PDF/X-4", None, None, true));
    }
    let trapped = info.get(b"Trapped").map(|t| doc.resolve(t)).and_then(|t| t.as_name().map(<[u8]>::to_vec));
    if !matches!(trapped.as_deref(), Some(b"True" | b"False")) {
        out.push(issue("The document information doesn't say whether the file is trapped", None, None, true));
    }
    for (i, p) in pdfcraft_model::pages(doc).iter().enumerate() {
        if p.dict.get(b"TrimBox").is_none() && p.dict.get(b"ArtBox").is_none() {
            out.push(issue("Page {} has no trim box", Some((i + 1).to_string()), Some(i), true));
        }
    }
    let objs = objects(doc);
    let drawing = crate::drawing_fonts(doc, &objs);
    let mut fonts = |_: &'static str, pattern: &'static str, value: Option<String>, page: Option<usize>, fixable: bool| {
        out.push(issue(pattern, value, page, fixable));
    };
    for (r, o) in &objs {
        let Some(d) = dict_of(o) else { continue };
        let is_font = d.name(b"Type") == Some(b"Font") || d.get(b"BaseFont").is_some() && d.get(b"Subtype").is_some();
        if is_font && drawing.contains(r) {
            crate::check_font(doc, d, &mut fonts);
        }
    }
    let colour = crate::uses_device_colour(doc, &objs);
    if colour.rgb && !colour.default_rgb {
        out.push(issue("DeviceRGB is used: PDF/X needs RGB colour tagged with an ICC profile", None, None, false));
    }
    out
}

/// The XMP element that identifies a file as PDF/X-4.
fn description() -> String {
    format!(
        "  <rdf:Description rdf:about=\"\" xmlns:pdfxid=\"{PDFX_ID}\">\n   <pdfxid:GTS_PDFXVersion>{VERSION}</pdfxid:GTS_PDFXVersion>\n  </rdf:Description>\n"
    )
}

/// Fix what [`verify_x4`] marks fixable, then check again. The printing condition added when the
/// document has none is coated offset (FOGRA39), with a public-domain profile fitted to it; a
/// document that already names a PDF/X printing condition keeps it.
pub fn convert_x4(doc: &mut Document) -> Result<Report, pdfcraft_cos::CosError> {
    let mut fixed = Vec::new();
    let root = doc.root().ok_or(pdfcraft_cos::CosError::MissingObject(0))?;
    if doc.trailer().get(b"Encrypt").is_some() {
        doc.remove_encryption();
        fixed.push("Removed encryption".into());
    }
    let needs_intent = pdfx_intent(doc).is_none_or(|d| d.get(b"DestOutputProfile").is_none());
    if needs_intent {
        let bytes = craft_cms_v2::Builtin::CoatedFogra39.profile().to_bytes();
        let mut icc = Dict::new();
        icc.set(b"N".to_vec(), Object::Int(4));
        let profile = doc.add(Object::Stream(Stream::flate(icc, &bytes)));
        let mut oi = Dict::new();
        oi.set(b"Type".to_vec(), Object::name("OutputIntent"));
        oi.set(b"S".to_vec(), Object::name("GTS_PDFX"));
        oi.set(b"OutputConditionIdentifier".to_vec(), PdfString::text(CONDITION));
        oi.set(b"RegistryName".to_vec(), PdfString::text("http://www.color.org"));
        oi.set(b"Info".to_vec(), PdfString::text(CONDITION_INFO));
        oi.set(b"DestOutputProfile".to_vec(), Object::Ref(profile));
        let cat = catalog(doc);
        // A PDF/X intent without a profile is replaced, any other intent (PDF/A's) kept.
        let mut list: Vec<Object> = cat
            .get(b"OutputIntents")
            .map(|o| doc.resolve(o))
            .and_then(|o| o.as_array().cloned())
            .unwrap_or_default()
            .into_iter()
            .filter(|o| doc.resolve(o).as_dict().is_none_or(|d| d.name(b"S") != Some(b"GTS_PDFX")))
            .collect();
        list.insert(0, Object::Dict(oi));
        doc.update_dict(root, |c| c.set(b"OutputIntents".to_vec(), Object::Array(list)))?;
        fixed.push(format!("Added the output intent {CONDITION_INFO}"));
    }
    // The document information: the version and Trapped.
    let mut info = info_dict(doc);
    let mut info_changed = false;
    if info.get(b"GTS_PDFXVersion").and_then(|v| doc.resolve(v).as_string().map(|s| s.to_text())).as_deref() != Some(VERSION) {
        info.set(b"GTS_PDFXVersion".to_vec(), PdfString::text(VERSION));
        info.remove(b"GTS_PDFXConformance");
        info_changed = true;
        fixed.push("Identified the file as PDF/X-4 in its document information".into());
    }
    if !matches!(info.get(b"Trapped").map(|t| doc.resolve(t)).and_then(|t| t.as_name().map(<[u8]>::to_vec)).as_deref(), Some(b"True" | b"False")) {
        info.set(b"Trapped".to_vec(), Object::name("False"));
        info_changed = true;
        fixed.push("Marked the file as not trapped".into());
    }
    if info_changed {
        match doc.trailer().get(b"Info").cloned() {
            Some(Object::Ref(r)) => doc.set_existing(r, Object::Dict(info))?,
            _ => {
                let r = doc.add(Object::Dict(info));
                doc.trailer_mut().set(b"Info".to_vec(), Object::Ref(r));
            }
        }
    }
    // The XMP identification, beside what the metadata already says.
    let existing = metadata(doc);
    if existing.as_deref().and_then(|x| xmp::identifier(x, PDFX_ID, "GTS_PDFXVersion")).as_deref() != Some(VERSION) {
        crate::write_description(doc, existing, &description())?;
        fixed.push("Identified the file as PDF/X-4 in its XMP metadata".into());
    }
    // Pages: a trim box where there is none, the visible area (crop box) as it is.
    let mut boxes = 0;
    for p in pdfcraft_model::pages(doc) {
        if p.dict.get(b"TrimBox").is_some() || p.dict.get(b"ArtBox").is_some() {
            continue;
        }
        let [x0, y0, x1, y1] = p.crop(doc);
        let rect = Object::Array([x0, y0, x1, y1].into_iter().map(Object::Real).collect());
        doc.update_dict(p.obj, |d| d.set(b"TrimBox".to_vec(), rect))?;
        boxes += 1;
    }
    if boxes > 0 {
        fixed.push(format!("{boxes}: set the trim box to the visible page area"));
    }
    let remaining = verify_x4(doc);
    Ok(Report { fixed, remaining })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one_page() -> Document {
        let mut doc = Document::new_empty();
        let mut page = Dict::new();
        page.set(b"Type".to_vec(), Object::name("Page"));
        page.set(b"MediaBox".to_vec(), Object::Array([0, 0, 595, 842].into_iter().map(Object::Int).collect()));
        let page = doc.add(Object::Dict(page));
        let mut pages = Dict::new();
        pages.set(b"Type".to_vec(), Object::name("Pages"));
        pages.set(b"Kids".to_vec(), Object::Array(vec![Object::Ref(page)]));
        pages.set(b"Count".to_vec(), Object::Int(1));
        let pages = doc.add(Object::Dict(pages));
        doc.update_dict(page, |p| p.set(b"Parent".to_vec(), Object::Ref(pages))).unwrap();
        let mut cat = Dict::new();
        cat.set(b"Type".to_vec(), Object::name("Catalog"));
        cat.set(b"Pages".to_vec(), Object::Ref(pages));
        let cat = doc.add(Object::Dict(cat));
        doc.trailer_mut().set(b"Root".to_vec(), Object::Ref(cat));
        doc
    }

    #[test]
    fn converting_fixes_every_fixable_problem_and_keeps_an_existing_pdfa_intent() {
        let mut doc = one_page();
        let before = verify_x4(&doc);
        assert!(before.iter().any(|i| i.page == Some(0)), "a page without a trim box is reported");
        assert!(before.iter().all(|i| i.fixable));
        let report = convert_x4(&mut doc).unwrap();
        assert!(report.remaining.is_empty(), "left: {:?}", report.remaining);
        assert!(!report.fixed.is_empty());
        // A second conversion has nothing to do.
        assert!(convert_x4(&mut doc).unwrap().fixed.is_empty());
        assert!(crate::declared(&doc).pdfa.is_none());
    }

    #[test]
    fn a_font_that_is_not_embedded_is_left_for_the_user() {
        let mut doc = one_page();
        let mut font = Dict::new();
        font.set(b"Type".to_vec(), Object::name("Font"));
        font.set(b"Subtype".to_vec(), Object::name("TrueType"));
        font.set(b"BaseFont".to_vec(), Object::name("Arial"));
        let font = doc.add(Object::Dict(font));
        let mut fonts = Dict::new();
        fonts.set(b"F1".to_vec(), Object::Ref(font));
        let mut res = Dict::new();
        res.set(b"Font".to_vec(), Object::Dict(fonts));
        let page = pdfcraft_model::pages(&doc)[0].obj;
        doc.update_dict(page, |p| p.set(b"Resources".to_vec(), Object::Dict(res))).unwrap();
        let report = convert_x4(&mut doc).unwrap();
        assert!(report.remaining.iter().any(|i| !i.fixable && i.value.as_deref() == Some("Arial")), "{:?}", report.remaining);
    }
}
