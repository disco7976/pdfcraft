//! The SX design language (翔笙藍) as `craft-ui` tokens: the theme file `theme/sx.json` for colours, and [`sizes`]
//! for corner radii, type and spacing. The one place the app's own look is defined; components read the tokens.
//!
//! Where the design language's token table and what `craft-ui` draws with a token differ, the component rules win:
//! `surface.sunken` is the inside of text fields and check boxes here, so it takes SX `surface` and not
//! `neutral_tint`, and `state.disabled_fill` keeps the panel colour, because disabled fields and buttons are empty
//! frames. The canvas, page overlays and data colours are outside the design language and keep the values the app had.

use std::sync::{Arc, LazyLock};

use craft::theme::{AppSizes, SizeValue, ThemeDef, builtins, format};

/// The SX theme file (`craft-design-theme` v1).
const SX: &[u8] = include_bytes!("theme/sx.json");

/// The SX theme. A file that doesn't parse is a build defect the test below catches; the app then keeps a built-in
/// theme rather than fail to start.
pub(crate) fn sx() -> Option<Arc<ThemeDef>> {
    static THEME: LazyLock<Option<Arc<ThemeDef>>> = LazyLock::new(|| match format::parse(SX) {
        Ok(file) => Some(Arc::new(file.theme)),
        Err(errors) => {
            for error in &errors.0 {
                log::error!("theme/sx.json: {error}");
            }
            builtins().first().cloned().map(Arc::new)
        }
    });
    THEME.clone()
}

/// The sizes over the framework's Comfortable set, in points. They go in the Comfortable section only, so Compact
/// keeps the framework's own tighter set. Control heights, body line heights and the row and inline gaps stay the
/// framework's and not SX's larger ones: a document editor shows far more controls at once than a utility, and at
/// 1366x768 SX's pushed buttons out of the navigation rail and made dialogs scroll.
const SIZES: &[(&str, f32)] = &[
    ("radius.window", 10.0),
    ("radius.control", 7.0),
    ("radius.button", 7.0),
    ("size.icon.sm", 16.0),
    ("space.gap.tight", 4.0),
    ("space.gap.item", 8.0),
    ("typography.caption.size", 12.0),
    ("typography.label.size", 13.0),
    ("typography.body_large.size", 15.0),
    ("typography.body_large.line_height", 22.0),
    ("typography.title.size", 15.0),
    ("typography.heading.size", 20.0),
    ("typography.heading.line_height", 28.0),
    ("typography.display.size", 28.0),
    ("typography.display.line_height", 36.0),
    ("typography.mono.size", 12.0),
];

/// The app's size overrides. One allocation for the process: the token cache compares it by identity.
pub(crate) fn sizes() -> Arc<AppSizes> {
    static VALUES: LazyLock<Arc<AppSizes>> = LazyLock::new(|| {
        let mut sizes = AppSizes::default();
        for &(path, value) in SIZES {
            sizes.comfortable.insert(path.into(), SizeValue::Number(value));
        }
        Arc::new(sizes)
    });
    Arc::clone(&VALUES)
}

#[cfg(test)]
mod tests {
    use craft::theme::{Appearance, ColorToken, Contrast, Mode, Resolved, Size, ThemeDef, format, resolve, resolve_sized};

    use super::*;

    fn appearances() -> impl Iterator<Item = Appearance> {
        [Mode::Light, Mode::Dark].into_iter().flat_map(|mode| {
            [Contrast::Standard, Contrast::High].map(|contrast| Appearance {
                mode,
                contrast,
                size: Size::Comfortable,
                text_size: Default::default(),
                reduced_motion: false,
            })
        })
    }

    fn file() -> ThemeDef {
        format::parse(SX).expect("theme/sx.json parses").theme
    }

    fn graphite(appearance: Appearance) -> Resolved {
        let app = craft::theme::AppId::parse("pdfcraft").expect("an app id");
        let theme = builtins().iter().find(|t| t.id.as_str() == "craft.graphite").expect("a built-in theme");
        resolve(theme, appearance, Some(&app))
    }

    /// White text belongs on the accent and the bad fill only (SX 3.3 rule 1), so the good and warn fills are the one
    /// pair that may miss: the app draws no text on them.
    #[test]
    fn every_text_and_focus_pair_has_its_contrast() {
        for appearance in appearances() {
            let failing: Vec<_> = resolve(&file(), appearance, None)
                .warnings
                .into_iter()
                .filter(|w| !(w.fg == ColorToken::TextOnStatus && ["status.good.", "status.warn."].iter().any(|p| w.bg.path().starts_with(p))))
                .collect();
            assert!(failing.is_empty(), "{appearance:?}: {failing:?}");
        }
    }

    /// The page and what tools draw over it are outside the design language.
    #[test]
    fn the_canvas_and_page_overlays_keep_their_colours() {
        for appearance in appearances().filter(|a| a.contrast == Contrast::Standard) {
            let (ours, before) = (resolve(&file(), appearance, None).tokens, graphite(appearance).tokens);
            let page = ["overlay.", "data.series.", "data.selection", "surface.canvas", "surface.shadow", "state.match", "state.text_selection"];
            for &token in ColorToken::ALL.iter().filter(|t| page.iter().any(|p| t.path().starts_with(p))) {
                assert_eq!(ours.color(token), before.color(token), "{} in {:?}", token.path(), appearance.mode);
            }
        }
    }

    /// A misspelt path is ignored by the resolver, so it would silently keep the framework's size.
    #[test]
    fn every_size_names_a_size_of_the_framework() {
        let sizes = sizes();
        assert_eq!(AppSizes::parse(sizes.to_json().as_bytes()).expect("the sizes are valid"), *sizes);
        for appearance in appearances() {
            assert_ne!(resolve_sized(&file(), appearance, None, &sizes).tokens, resolve(&file(), appearance, None).tokens);
        }
    }
}
