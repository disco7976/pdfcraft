//! Added text in a chosen face, with Chinese the face lacks drawn by fallback subsets, through the
//! session: register, add, notices, save, reopen and render.
use pdfcraft_cos::{Dict, Document};
use pdfcraft_edit::AddedText;
use pdfcraft_engine::{Edit, EditNotice, Session};
use pdfcraft_fonts::testing::{INTER, inter_as_han, with_fs_type};
use pdfcraft_fonts::{ChainRequest, FaceBytes, FaceData, FaceKey, FaceOrigin, FaceResolver, SubstReason};
use pdfcraft_render::{PageRenderer, RenderRequest};
use std::sync::Arc;

/// Fallbacks offered as if installed: the stand-in Han face only.
struct Installed(Vec<Arc<FaceData>>);

impl FaceResolver for Installed {
    fn candidates(&self, _: &ChainRequest) -> Vec<Arc<FaceData>> {
        self.0.clone()
    }
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>> {
        self.0.iter().find(|f| *f.postscript == *key.postscript && f.index == key.index).cloned()
    }
}

fn han() -> Arc<FaceData> {
    let mut face = FaceData::read(FaceBytes::Shared(inter_as_han(INTER).unwrap().into()), 0, FaceOrigin::Installed).unwrap();
    face.postscript = "TestHan-Regular".into();
    face.family = "TestHan".into();
    Arc::new(face)
}

fn pixels(bytes: Arc<Vec<u8>>) -> Vec<u8> {
    let mut renderer = PageRenderer::new(bytes, Default::default());
    let p = renderer.render(RenderRequest { page: 0, scale: 1.0, ..Default::default() });
    assert!(p.error.is_none(), "{:?}", p.error);
    p.rgba.to_vec()
}

/// A session with the Han fallback offered and a blank page open.
fn session() -> (Session, pdfcraft_engine::DocId) {
    let mut s = Session::new();
    s.set_fallback_faces(Arc::new(Installed(vec![han()])));
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    (s, id)
}

/// Load `font` as the user's choice, register it on page 0 and add `text` in it; the notices.
fn add_in(s: &mut Session, id: pdfcraft_engine::DocId, font: Vec<u8>, text: &str) -> Vec<EditNotice> {
    let key = s.load_text_face(Arc::from(font), 0, FaceOrigin::UserFile).unwrap();
    s.apply(id, Edit::RegisterTextFace { page: 0, key: key.clone() }).unwrap();
    let resource = s.get(id).unwrap().text_face_resource(0, &key).expect("the face is on the page");
    let t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: text.into(), size: 18.0, font_resource: Some(resource), ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: t }).unwrap();
    s.get(id).unwrap().edit_notices.clone()
}

/// Every font on the reopened page 0, by resource name.
fn page_fonts(bytes: Arc<Vec<u8>>) -> (Document, Vec<(String, Dict)>) {
    let doc = Document::open(bytes).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].dict.clone();
    let res = doc.resolve(page.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap()).as_dict().unwrap().clone();
    let list = fonts.iter().map(|(k, v)| (String::from_utf8_lossy(k).into_owned(), doc.resolve(v).as_dict().unwrap().clone())).collect();
    (doc, list)
}

fn substitutions(notices: &[EditNotice]) -> Vec<&pdfcraft_fonts::GlyphSubstitution> {
    notices
        .iter()
        .filter_map(|n| match n {
            EditNotice::Substituted(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[test]
fn chinese_after_a_latin_only_face_is_drawn_from_a_fallback_and_survives_save_and_reopen() {
    let (mut s, id) = session();
    let blank = pixels(s.get(id).unwrap().display.clone());
    let notices = add_in(&mut s, id, INTER.to_vec(), "ABC中文");
    let subs = substitutions(&notices);
    assert_eq!(subs.len(), 1, "{notices:?}");
    assert_eq!((subs[0].used.as_str(), subs[0].chars.as_str(), subs[0].why), ("TestHan", "中文", SubstReason::MissingGlyph));
    assert!(notices.iter().any(|n| n.to_string().contains("中文")), "the notice names the characters");
    let saved = s.save_bytes(id).unwrap();
    let (doc, fonts) = page_fonts(saved.clone());
    let fallback = fonts.iter().find(|(k, _)| k.starts_with("PCFb")).map(|(_, f)| f).expect("a fallback font");
    assert_eq!(pdfcraft_fonts::subset::read_fallback(&doc, fallback).map(|(_, why)| why), Some(SubstReason::MissingGlyph));
    assert!(pdfcraft_fonts::pdf::embedded_sfnt(&doc, fallback).is_some(), "the fallback's glyphs are embedded");
    let re = s.open("saved.pdf", None, saved, None).unwrap();
    let shown = pixels(s.get(re).unwrap().display.clone());
    assert_ne!(shown, blank, "the reopened text is drawn");
    assert_eq!(shown, pixels(s.get(id).unwrap().display.clone()), "and as it was before saving");
    let text: String = s.get(re).unwrap().text_lines(0).iter().map(|l| l.text.clone()).collect();
    assert!(text.contains("ABC中文"), "the text reads back as typed: {text:?}");
}

#[test]
fn a_face_whose_licence_forbids_embedding_is_never_in_the_saved_file() {
    let (mut s, id) = session();
    let restricted = with_fs_type(INTER, 0x0002).unwrap();
    let notices = add_in(&mut s, id, restricted, "Hello");
    let subs = substitutions(&notices);
    assert!(!subs.is_empty() && subs.iter().all(|s| s.why == SubstReason::EmbeddingRestricted), "{notices:?}");
    let (doc, fonts) = page_fonts(s.save_bytes(id).unwrap());
    let programs: Vec<FaceData> = fonts
        .iter()
        .filter_map(|(_, f)| pdfcraft_fonts::pdf::embedded_sfnt(&doc, f))
        .map(|b| FaceData::read(FaceBytes::Shared(b.into()), 0, FaceOrigin::DocumentSubset).unwrap())
        .collect();
    assert!(!programs.is_empty(), "the text is drawn with a fallback");
    assert!(programs.iter().all(FaceData::embeddable), "no embedded program is the restricted face");
}

#[test]
fn a_preview_and_print_face_is_subset_and_no_substitution_is_said() {
    let (mut s, id) = session();
    let notices = add_in(&mut s, id, with_fs_type(INTER, 0x0004).unwrap(), "Hello");
    assert!(substitutions(&notices).is_empty(), "{notices:?}");
    let (doc, fonts) = page_fonts(s.save_bytes(id).unwrap());
    let embedded: Vec<&Dict> = fonts
        .iter()
        .filter(|(k, _)| k.starts_with("PCSub"))
        .map(|(_, f)| f)
        .filter(|f| pdfcraft_fonts::pdf::embedded_sfnt(&doc, f).is_some())
        .collect();
    assert_eq!(embedded.len(), 1, "the chosen face is embedded once");
    let program = pdfcraft_fonts::pdf::embedded_sfnt(&doc, embedded[0]).unwrap();
    assert!(program.len() * 10 < INTER.len(), "as a subset: {} bytes", program.len());
}

#[test]
fn a_face_that_is_not_loaded_is_refused_by_name() {
    let (mut s, id) = session();
    let mut key = s.load_text_face(Arc::from(INTER), 0, FaceOrigin::UserFile).unwrap();
    key.postscript = "Missing-Regular".into();
    key.digest = [7; 16];
    assert!(s.apply(id, Edit::RegisterTextFace { page: 0, key }).is_err());
}

#[test]
fn the_bundled_faces_answer_without_reading_any_file() {
    let mut s = Session::new();
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    let before = pdfcraft_engine::text_fonts::io_on_this_thread();
    let t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "Note 中文".into(), size: 18.0, ..Default::default() };
    // Whether or not a bundled CJK face draws it, no installed font is looked at.
    let _ = s.apply(id, Edit::AddText { page: 0, text: t });
    assert_eq!(pdfcraft_engine::text_fonts::io_on_this_thread(), before);
}

#[test]
fn edit_text_draws_traditional_characters_the_page_font_lacks_from_the_session_s_faces() {
    for paragraph in [false, true] {
        let (mut s, id) = session();
        s.set_text_language("zh-TW");
        let t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "ab".into(), size: 18.0, ..Default::default() };
        s.apply(id, Edit::AddText { page: 0, text: t }).unwrap();
        let saved = s.save_bytes(id).unwrap();
        let re = s.open("saved.pdf", None, saved, None).unwrap();
        let edit = if paragraph {
            Edit::EditTextBlock { page: 0, block: 0, text: "ab嘅喆堃".into(), style: Default::default() }
        } else {
            Edit::EditTextLine { page: 0, line: 0, text: "ab嘅喆堃".into() }
        };
        s.apply(re, edit).unwrap();
        let notices = s.get(re).unwrap().edit_notices.clone();
        let subs = substitutions(&notices);
        let han = subs.iter().find(|s| s.used == "TestHan").unwrap_or_else(|| panic!("{notices:?}"));
        assert_eq!((han.chars.as_str(), han.why), ("嘅喆堃", SubstReason::MissingGlyph));
        let (doc, fonts) = page_fonts(s.save_bytes(re).unwrap());
        let fallback = fonts
            .iter()
            .find(|(k, _)| k.starts_with("PCHan"))
            .map(|(_, f)| f)
            .unwrap_or_else(|| panic!("{:?}", fonts.iter().map(|(k, _)| k).collect::<Vec<_>>()));
        assert!(fallback.get(b"PCFallbackFor").is_some(), "the Type 3 font says what it stands in for");
        let text: String = pdfcraft_edit::text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.clone()).collect();
        assert!(text.contains("ab嘅喆堃"), "the text reads back as typed: {text:?}");
    }
}

/// The report the badge counts is read from the fonts the edits wrote: the same entries the edits
/// said, and the same after saving and reopening, in Add text and in Edit text alike.
#[test]
fn the_substitution_report_is_rebuilt_from_the_saved_file() {
    let (mut s, id) = session();
    assert!(s.get(id).unwrap().font_substitutions().is_empty(), "a new page has none");
    let notices = add_in(&mut s, id, INTER.to_vec(), "ABC中文");
    let said = substitutions(&notices);
    let report = s.get(id).unwrap().font_substitutions();
    let han = report.iter().find(|r| r.used == "TestHan").unwrap_or_else(|| panic!("{report:?}"));
    let told = said.iter().find(|r| r.used == "TestHan").unwrap();
    assert_eq!((han.page, &han.wanted, han.why), (told.page, &told.wanted, told.why), "the report names what the edit said");
    assert!(han.chars.contains('中') && han.chars.contains('文') && !han.chars.contains('A'), "{han:?}");
    let count = s.get(id).unwrap().substituted_chars();
    assert!(count >= 2, "{count}");

    let reopened = s.open("saved.pdf", None, s.save_bytes(id).unwrap(), None).unwrap();
    let again = s.get(reopened).unwrap().font_substitutions();
    assert_eq!(*again, *report, "the report survives saving and reopening");
    assert_eq!(s.get(reopened).unwrap().substituted_chars(), count);

    // Undo takes the text away, and the report with it.
    s.undo(id).unwrap();
    assert!(s.get(id).unwrap().font_substitutions().iter().all(|r| r.used != "TestHan"), "{:?}", s.get(id).unwrap().font_substitutions());
}

/// Coverage of text in a loaded face: what it draws, what a fallback draws and why, and what no
/// face draws, without a document.
#[test]
fn coverage_says_which_face_draws_each_run() {
    let (s, _) = session();
    let key = s.load_text_face(Arc::from(INTER.to_vec()), 0, FaceOrigin::UserFile).unwrap();
    let runs = s.text_font_coverage("AB中\u{10FFFD}", Some(&key.postscript), false).unwrap();
    let text = "AB中\u{10FFFD}";
    let of = |c: char| runs.iter().find(|r| text[r.range.clone()].contains(c)).unwrap_or_else(|| panic!("{runs:?}"));
    assert_eq!(of('A').slot, pdfcraft_fonts::FaceSlot::Primary);
    assert_eq!(of('A').why, None);
    let han = of('中');
    assert!(matches!(han.slot, pdfcraft_fonts::FaceSlot::Fallback(_)), "{han:?}");
    assert_eq!((han.face.as_ref().map(|f| f.family.to_string()), han.why), (Some("TestHan".into()), Some(SubstReason::MissingGlyph)));
    assert_eq!(of('\u{10FFFD}').slot, pdfcraft_fonts::FaceSlot::None, "a private-use character no face has");
    assert!(s.text_font_coverage("x", Some("NoSuchFont-Regular"), false).is_err(), "an unknown font is refused by name");
    let standard = s.text_font_coverage("AB中", None, false).unwrap();
    assert!(standard.iter().any(|r| matches!(r.slot, pdfcraft_fonts::FaceSlot::Fallback(_))), "the standard font draws no Han: {standard:?}");
}

/// Chinese in the standard font is drawn by a fallback without a word (the user didn't pick the
/// font for its glyphs), but the report the badge counts still lists it.
#[test]
fn a_standard_font_s_fallback_is_reported_but_not_said() {
    let (mut s, id) = session();
    let t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "AB中文".into(), size: 18.0, ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: t }).unwrap();
    assert!(substitutions(&s.get(id).unwrap().edit_notices).is_empty(), "nothing is said");
    let report = s.get(id).unwrap().font_substitutions();
    let han = report.iter().find(|r| r.used == "TestHan").unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!((han.wanted.as_str(), han.chars.as_str()), ("Helvetica", "中文"));
}

/// With the bundled faces alone (no installed font: automation, the browser,
/// `PDFCRAFT_SYSTEM_FONTS=0`), the bundled Traditional Chinese face draws the Traditional and
/// Hong Kong characters, in Add text and in Edit text, and they are saved, drawn and read back.
#[test]
fn the_bundled_traditional_chinese_face_draws_what_no_installed_font_does() {
    let Some(hant) = pdfcraft_fonts::document_hant_font() else {
        eprintln!(
            "skipping the_bundled_traditional_chinese_face_draws_what_no_installed_font_does: no Hant face bundled (set SXPDF_HANT_FONT to run it)"
        );
        return;
    };
    // Reported by its family name: the Chinese one the face gives (Add text) or the build input's.
    let local = pdfcraft_fonts::bundled_face(hant).family.clone();
    let is_hant = |used: &str| used == hant.family || used == &*local;
    let mut s = Session::new();
    s.set_text_language("zh-TW");
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    let empty = pixels(s.get(id).unwrap().display.clone());
    let t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "AB嘅喆堃".into(), size: 18.0, ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: t }).unwrap();
    let report = s.get(id).unwrap().font_substitutions();
    let added = report.iter().find(|r| is_hant(&r.used)).unwrap_or_else(|| panic!("{report:?}"));
    assert!("嘅喆堃".chars().all(|c| added.chars.contains(c)), "{added:?}");
    let saved = s.save_bytes(id).unwrap();
    assert!(saved.len() * 20 < hant.bytes.len(), "the face is subset, not embedded whole: {} bytes", saved.len());
    let (doc, fonts) = page_fonts(saved.clone());
    let fallback = fonts.iter().find(|(k, _)| k.starts_with("PCFb")).map(|(_, f)| f).expect("a fallback font");
    // Source Han Sans has CFF outlines, whose subset is a bare CFF program (no sfnt around it).
    let cff = || {
        let descendant = doc.dict(doc.resolve(fallback.get(b"DescendantFonts")?).as_array()?.first()?)?;
        let descriptor = doc.dict(descendant.get(b"FontDescriptor")?)?;
        let program = doc.resolve(descriptor.get(b"FontFile3")?);
        let pdfcraft_cos::Object::Stream(program) = program.as_ref() else { return None };
        (program.dict.name(b"Subtype") == Some(b"CIDFontType0C"))
            .then(|| pdfcraft_cos::DecodeBudget::new(usize::MAX, 0).decode_stages_within(&doc, program, 16 << 20).ok())?
    };
    let embedded = pdfcraft_fonts::pdf::embedded_sfnt(&doc, fallback).or_else(cff);
    assert!(embedded.is_some_and(|program| program.len() > 100), "the fallback's glyphs are embedded");

    let re = s.open("saved.pdf", None, saved, None).unwrap();
    assert_ne!(pixels(s.get(re).unwrap().display.clone()), empty, "the reopened text is drawn");
    s.apply(re, Edit::EditTextLine { page: 0, line: 0, text: "AB嘅喆堃說".into() }).unwrap();
    let notices = s.get(re).unwrap().edit_notices.clone();
    let report = s.get(re).unwrap().font_substitutions();
    let edited = report.iter().find(|r| is_hant(&r.used) && r.chars.contains('說')).unwrap_or_else(|| panic!("{report:?} {notices:?}"));
    assert_eq!(edited.why, SubstReason::MissingGlyph);
    let (doc, fonts) = page_fonts(s.save_bytes(re).unwrap());
    // The Type 3 font Edit text drew them with is the bundled face's, marked as a stand-in.
    let drawn_from = |f: &Dict| doc.dict(f.get(b"FontDescriptor")?).and_then(|d| d.name(b"FontName").map(|n| n.to_vec()));
    let postscript = pdfcraft_fonts::bundled_face(hant).postscript.clone();
    let type3 = fonts.iter().find(|(_, f)| drawn_from(f).is_some_and(|n| n == postscript.as_bytes())).map(|(_, f)| f);
    assert!(type3.is_some_and(|f| f.get(b"PCFallbackFor").is_some()), "{:?}", fonts.iter().map(|(k, _)| k).collect::<Vec<_>>());
    let text: String = pdfcraft_edit::text::text_lines(&doc, 0).unwrap().iter().map(|l| l.text.clone()).collect();
    assert!(text.contains("AB嘅喆堃說"), "the text reads back as typed: {text:?}");
}
