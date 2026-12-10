//! The interface fonts with and without the optional craft-fonts build input (`CRAFT_FONTS_DIR`).
//! Installed-face search and its order are the framework's `OnDemandFonts`; these tests guard
//! PdfCraft's own catalogs against its `UiFonts` input.

use egui::epaint::text::{FontDefinitions, Fonts, TextOptions};
use egui::{Color32, FontFamily, FontId};
use pdfcraft_ui_egui::fonts::ui_fonts;
use pdfcraft_ui_egui::i18n::Lang;

const JAPANESE: &str = "日本語の文字";
const CHINESE: &str = "简体中文欢迎";
const ARABIC: &str = "واحد اثنين";
const TELUGU: &str = "తెలుగు ఫైల్";
const DEVANAGARI: &str = "हिंदी पाठ सम्पादन";

/// The embedded craft-i18n catalogs `code` reads (the shared one and PdfCraft's), one text; empty
/// in a build without them.
fn catalog(code: &str) -> String {
    Lang::from_code(code).map(|l| l.catalog_texts().collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

/// The interface stack for the language `code` (English when it is not embedded), as one set of
/// definitions: each family's chain, including the faces asked after the system fonts.
fn definitions(code: &str) -> FontDefinitions {
    // The OS locale orders the Han faces of a language that has no region of its own (English).
    crate::support::english_system();
    ui_fonts(Lang::from_code(code).unwrap_or(Lang::EN)).stack().flat_definitions()
}

fn families() -> Vec<FontId> {
    vec![FontId::proportional(13.0), FontId::monospace(13.0)]
}

/// The bundled faces, with no craft-fonts and no installed system face: text symbols must keep
/// working with `PDFCRAFT_SYSTEM_FONTS=0`.
#[test]
fn bundled_monochrome_symbols_have_glyphs() {
    let mut fonts = Fonts::new(TextOptions::default(), definitions("en"));
    for id in families() {
        for text in ["✔", "▲", "▼"] {
            assert!(fonts.has_glyphs(&id, text), "{id:?} lacks {text} in the interface stack");
        }
    }
}

/// Lays `text` out in every interface family and returns each galley's width.
fn layout_widths(fonts: &mut Fonts, text: &str) -> Vec<f32> {
    let mut view = fonts.with_pixels_per_point(2.0);
    families().into_iter().map(|id| view.layout_no_wrap(text.to_owned(), id, Color32::BLACK).size().x).collect()
}

/// Built with craft-fonts, Japanese text renders with real glyphs (no tofu) in every family,
/// from a craft-fonts face placed after the app's own fonts.
#[test]
fn japanese_ui_text_uses_craft_fonts() {
    if pdfcraft_fonts::ui_japanese_fonts().is_empty() {
        eprintln!("skipping japanese_ui_text_uses_craft_fonts: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
        return;
    }
    let defs = definitions("ja");
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let stack = &defs.families[&family];
        let first_jp = stack.iter().position(|n| n.starts_with("BIZ UDPGothic")).expect("BIZ UDPGothic is a fallback");
        let app_name = if family == FontFamily::Proportional { "Inter" } else { "JetBrainsMono" };
        let own = stack.iter().position(|n| n == app_name).expect("the app's own font");
        assert!(own < first_jp, "{family:?}: {stack:?}");
        assert!(pdfcraft_fonts::ui_japanese_fonts().iter().any(|face| face.name() == stack[first_jp]), "{stack:?}");
        for fallback in ["Hack", "emoji-monochrome", "Ubuntu-Light", "egui-icons"] {
            if let Some(index) = stack.iter().position(|name| name == fallback) {
                assert!(first_jp < index, "{family:?}: {stack:?}");
            }
        }
    }
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in families() {
        assert!(fonts.has_glyphs(&id, JAPANESE), "{id:?} lacks {JAPANESE}");
    }
    // Real glyphs are about a full em wide each; tofu boxes and missing glyphs are not.
    for w in layout_widths(&mut fonts, JAPANESE) {
        assert!(w > 13.0 * 0.8 * JAPANESE.chars().count() as f32, "{w}");
    }
}

/// Chinese mode orders the CJK fallback with the `Hans` group first, so one line never
/// mixes faces with different vertical metrics. Without a `Hans` face in the build input the
/// order part still holds; glyph coverage follows the craft-fonts checkout.
#[test]
fn chinese_ui_text_prefers_the_chinese_face() {
    if pdfcraft_fonts::ui_chinese_fonts().is_empty() {
        eprintln!("skipping chinese_ui_text_prefers_the_chinese_face: no Hans face bundled (set CRAFT_FONTS_DIR with a Chinese face to run it)");
        return;
    }
    let defs = definitions("zh-hans");
    let hans: Vec<String> = pdfcraft_fonts::ui_chinese_fonts().iter().map(|f| f.name()).collect();
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let stack = &defs.families[&family];
        let first_zh = stack.iter().position(|n| hans.iter().any(|h| h == n)).expect("a Hans face is a fallback");
        let first_ja = stack.iter().position(|n| n.starts_with("BIZ UDPGothic")).expect("BIZ UDPGothic is a fallback");
        let own = stack.iter().position(|n| n == "Inter" || n == "JetBrainsMono").expect("the app's own font");
        assert!(own < first_zh && first_zh < first_ja, "{family:?}: {stack:?}");
    }
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in families() {
        assert!(fonts.has_glyphs(&id, CHINESE), "{id:?} lacks {CHINESE}");
    }
    for w in layout_widths(&mut fonts, CHINESE) {
        assert!(w > 13.0 * 0.8 * CHINESE.chars().count() as f32, "{w}");
    }
}

/// The weighted families the editors show bold text in (`semibold`, `medium`) draw the CJK the
/// proportional family draws, so bold Chinese typed on a page is never boxes in the editor. Without
/// a CJK face in the build (no craft-fonts, and installed faces come on demand) there is none to
/// compare: the families then share the on-demand faces, which egui adds to every family.
#[test]
fn weighted_families_draw_the_cjk_the_proportional_family_draws() {
    let mut compared = 0;
    for code in ["zh-hant", "zh-hans", "ja", "en"] {
        let mut fonts = Fonts::new(TextOptions::default(), definitions(code));
        for text in [TRADITIONAL, CHINESE, JAPANESE] {
            if !fonts.has_glyphs(&FontId::proportional(13.0), text) {
                continue;
            }
            compared += 1;
            for family in ["semibold", "medium"] {
                let id = FontId::new(13.0, FontFamily::Name(family.into()));
                assert!(fonts.has_glyphs(&id, text), "{code}: {family} lacks {text} the proportional family draws");
            }
        }
    }
    if compared == 0 {
        eprintln!("skipping weighted_families_draw_the_cjk_the_proportional_family_draws: no CJK face bundled (set CRAFT_FONTS_DIR to run it)");
    }
}

const TRADITIONAL: &str = "繁體中文說嘅";

/// The weighted families the editors use, and the proportional one.
fn text_families() -> Vec<FontId> {
    ["semibold", "medium"].into_iter().map(|f| FontId::new(13.0, FontFamily::Name(f.into()))).chain([FontId::proportional(13.0)]).collect()
}

/// With the bundled Traditional Chinese face, Traditional Chinese text has real glyphs in the
/// proportional, `semibold` and `medium` families with no installed font (as with
/// `PDFCRAFT_SYSTEM_FONTS=0`): in the stack itself, leading the Han faces, when the interface is
/// Traditional Chinese, and as the last layer egui asks otherwise, which the stack does not hold,
/// so nothing parses the face before a character needs it.
#[test]
fn traditional_chinese_draws_in_every_family_from_the_bundled_face() {
    let Some(hant) = pdfcraft_fonts::document_hant_font() else {
        eprintln!("skipping traditional_chinese_draws_in_every_family_from_the_bundled_face: no Hant face bundled (set SXPDF_HANT_FONT to run it)");
        return;
    };
    let name = hant.name();
    let defs = definitions("zh-hant");
    let chain = &defs.families[&FontFamily::Proportional];
    let first_han = chain.iter().position(|n| n == &name || pdfcraft_fonts::CRAFT_FONTS.iter().any(|f| f.is_cjk() && f.name() == *n));
    assert_eq!(first_han.map(|i| chain[i].as_str()), Some(name.as_str()), "the Hant face leads the Han faces: {chain:?}");
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in text_families() {
        assert!(fonts.has_glyphs(&id, TRADITIONAL), "zh-hant: {id:?} lacks {TRADITIONAL}");
    }
    for code in ["en", "ja", "zh-hans"] {
        let defs = definitions(code);
        assert!(!defs.font_data.contains_key(&name), "{code}: the stack holds the Hant face, so egui parses it at start-up");
        let provider = pdfcraft_ui_egui::fonts::bundled_hant_provider().expect("the build has the face");
        let mut fonts = Fonts::new(TextOptions::default(), defs).with_font_providers(vec![provider]);
        for id in text_families() {
            assert!(fonts.has_glyphs(&id, TRADITIONAL), "{code}: {id:?} lacks {TRADITIONAL}");
        }
        assert!(fonts.has_glyphs(&FontId::proportional(13.0), "PdfCraft"));
    }
}

/// Non-CJK interface scripts without app faces lead the proportional family for their metrics;
/// monospace keeps its Latin/code face first. In both cases the script and app face must exist.
fn assert_script_order(defs: &FontDefinitions, script_is_interface_language: bool, is_script_face: impl Fn(&str) -> bool) {
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let stack = &defs.families[&family];
        let first = stack.iter().position(|name| is_script_face(name)).expect("a craft-fonts script face");
        let app_name = if family == FontFamily::Proportional { "Inter" } else { "JetBrainsMono" };
        let app = stack.iter().position(|name| name == app_name).expect("the app's own font");
        if script_is_interface_language && family == FontFamily::Proportional {
            assert!(first < app, "{family:?}: {stack:?}");
        } else {
            assert!(app < first, "{family:?}: {stack:?}");
        }
    }
}

/// Built with a craft-fonts Arabic face, Arabic text has real glyphs in every family.
#[test]
fn arabic_ui_text_uses_craft_fonts() {
    let arabic: Vec<String> = pdfcraft_fonts::ui_arabic_fonts().iter().map(|f| f.name()).collect();
    if arabic.is_empty() {
        eprintln!("skipping arabic_ui_text_uses_craft_fonts: no Arab face bundled (set CRAFT_FONTS_DIR with an Arabic face to run it)");
        return;
    }
    let defs = definitions("ar");
    assert_script_order(&defs, Lang::from_code("ar").is_some(), |name| arabic.iter().any(|face| face == name));
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in families() {
        assert!(fonts.has_glyphs(&id, ARABIC), "{id:?} lacks {ARABIC}");
    }
}

/// Built with a craft-fonts Telugu face, Telugu text has real glyphs in every family, from a
/// Telugu face, and is shaped: the conjunct క్ష is narrower than క్
/// and ష held apart by a zero-width non-joiner.
#[test]
fn telugu_ui_text_uses_craft_fonts() {
    let telugu: Vec<String> = pdfcraft_fonts::CRAFT_FONTS.iter().filter(|f| f.has_script("Telu")).map(|f| f.name()).collect();
    if telugu.is_empty() {
        eprintln!("skipping telugu_ui_text_uses_craft_fonts: no Telu face bundled (set CRAFT_FONTS_DIR with a Telugu face to run it)");
        return;
    }
    let defs = definitions("te");
    assert_script_order(&defs, Lang::from_code("te").is_some(), |name| telugu.iter().any(|face| face == name));
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in families() {
        assert!(fonts.has_glyphs(&id, TELUGU), "{id:?} lacks {TELUGU}");
    }
    let joined = layout_widths(&mut fonts, "క్ష");
    let apart = layout_widths(&mut fonts, "క్\u{200c}ష");
    for (j, a) in joined.iter().zip(&apart) {
        assert!(j < a, "క్ష is one conjunct, narrower than క్‌ష: {j} vs {a}");
    }
}

/// Built with craft-fonts, Hindi text renders with real glyphs (no tofu) in every family: a
/// `Deva` face is in the configured stack. Without craft-fonts it is the installed
/// face's job (the framework's on-demand search), and the web build has neither.
#[test]
fn devanagari_ui_text_uses_craft_fonts() {
    if pdfcraft_fonts::ui_devanagari_fonts().is_empty() {
        eprintln!("skipping devanagari_ui_text_uses_craft_fonts: built without craft-fonts (set CRAFT_FONTS_DIR to run it)");
        return;
    }
    let defs = definitions("hi");
    assert_script_order(&defs, Lang::from_code("hi").is_some(), |name| pdfcraft_fonts::ui_devanagari_fonts().iter().any(|face| face.name() == name));
    let mut fonts = Fonts::new(TextOptions::default(), defs);
    for id in families() {
        assert!(fonts.has_glyphs(&id, DEVANAGARI), "{id:?} lacks {DEVANAGARI}");
    }
    assert!(layout_widths(&mut fonts, DEVANAGARI).iter().all(|w| w.is_finite() && *w > 0.0));
}

/// Without craft-fonts the interface fonts still install and lay out any text (Japanese falls
/// back to egui's replacement glyph) without panicking; Latin text is unaffected.
#[test]
fn ui_fonts_work_without_craft_fonts() {
    let mut fonts = Fonts::new(TextOptions::default(), definitions("en"));
    for id in families() {
        assert!(fonts.has_glyphs(&id, "PdfCraft"), "{id:?}");
        assert_eq!(fonts.has_glyphs(&id, JAPANESE), !pdfcraft_fonts::ui_japanese_fonts().is_empty(), "{id:?}");
    }
    assert!(layout_widths(&mut fonts, JAPANESE).iter().all(|w| w.is_finite() && *w > 0.0));
    assert!(layout_widths(&mut fonts, "PdfCraft").iter().all(|w| *w > 20.0));
    let ctx = egui::Context::default();
    ui_fonts(Lang::EN).install(&ctx);
}

/// Latin- and Cyrillic-script catalogs (Czech, Brazilian Portuguese, German, Spanish, French, Russian, Bulgarian, Kazakh, Hungarian, Ukrainian, Italian, Slovene, Lithuanian, Greek, Turkish, Indonesian, Vietnamese, Albanian, Catalan) are drawn entirely by the app's own faces
/// (Inter, JetBrains Mono with Inter fallback): no letter falls through to egui's defaults or a CJK fallback. (egui's
/// `has_glyphs` can't answer this: with only the primary face it is also the replacement face.)
#[test]
fn primary_ui_fonts_cover_latin_and_cyrillic_catalogs() {
    if crate::support::skip_without_catalogs("primary_ui_fonts_cover_latin_and_cyrillic_catalogs") {
        return;
    }
    use skrifa::MetadataProvider as _;
    let defs = definitions("en");
    assert_eq!(&defs.families[&FontFamily::Monospace][..2], ["JetBrainsMono", "Inter"]);
    let fallback = &defs.font_data["Inter"];
    let fallback_font = skrifa::FontRef::from_index(fallback.font.as_ref().as_ref(), fallback.index).unwrap();
    let fallback_charmap = fallback_font.charmap();
    for (code, catalog) in [
        ("cs", &catalog("cs")),
        ("el", &catalog("el")),
        ("pt-br", &catalog("pt-br")),
        ("de", &catalog("de")),
        ("es", &catalog("es")),
        ("fr", &catalog("fr")),
        ("ru", &catalog("ru")),
        ("kk", &catalog("kk")),
        ("bg", &catalog("bg")),
        ("hu", &catalog("hu")),
        ("uk", &catalog("uk")),
        ("it", &catalog("it")),
        ("tr", &catalog("tr")),
        ("sl", &catalog("sl")),
        ("lt", &catalog("lt")),
        ("id", &catalog("id")),
        ("vi", &catalog("vi")),
        ("fi", &catalog("fi")),
        ("sq", &catalog("sq")),
        ("ca", &catalog("ca")),
        ("ro", &catalog("ro")),
        ("nb", &catalog("nb")),
    ] {
        // Vietnamese stacks its diacritics: the precomposed letters and the base letters they
        // combine with, including `đ` and the tone marks `ạ ả ấ ầ ẩ ẫ ậ ắ ằ ẳ ẵ ặ ế ề ể ễ ệ`.
        let mut text = String::from(
            "áčďéěíňóřšťúůýžÁČĎÉĚÍŇÓŘŠŤÚŮÝŽãõçâêôàÃÕÇÂÊÔÀñÑüÜäÄöÖőűßæøåÆØÅ„“¿¡«»…ґҐєЄіІїЇәғқңөұүһӘҒҚҢӨҰҮҺđĐạảấầẩẫậắằẳẵặếềểễệọỏốồổỗộớờởỡợụủứừửữựỳỵỷỹ",
        );
        for line in catalog.lines().filter(|l| !l.starts_with('#')) {
            let mut columns = line.split('\t').skip(1);
            if let (Some(source), Some(translation)) = (columns.next(), columns.next()) {
                // Every letter is checked. A symbol the row's English text has too (the menu path
                // arrow `▸`, say) is drawn however English draws it, so it is not this catalog's
                // to cover.
                text.extend(translation.chars().filter(|c| !c.is_whitespace() && (c.is_alphanumeric() || !source.contains(*c))));
            }
        }
        for name in ["Inter", "Inter-Medium", "Inter-SemiBold", "JetBrainsMono"] {
            let data = &defs.font_data[name];
            let font = skrifa::FontRef::from_index(data.font.as_ref().as_ref(), data.index).unwrap();
            let charmap = font.charmap();
            let mut missing: Vec<char> =
                text.chars().filter(|c| charmap.map(*c).is_none() && (name != "JetBrainsMono" || fallback_charmap.map(*c).is_none())).collect();
            missing.sort_unstable();
            missing.dedup();
            assert!(missing.is_empty(), "{code}: {name} lacks {missing:?}");
        }
    }
}
