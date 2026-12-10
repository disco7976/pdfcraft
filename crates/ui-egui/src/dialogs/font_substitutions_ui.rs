//! View ▸ Font substitutions…, which the status badge opens too: what the active document draws
//! with another face than the font chosen for it, page by page (spec §2.9). Read back from the
//! document's own fonts, so it lists the same after saving and reopening. Read-only.

use craft::ui::contract::{Bind, Show as _, ShowContainer as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::form::Field;
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use egui::Ui;
use pdfcraft_fonts::GlyphSubstitution;

use crate::PdfCraftApp;
use crate::font_notices::{list_row, reason_label};

/// The list, owned by the dialog host; its rows follow the active document.
pub(crate) struct FontSubstitutionsDialog {
    id: DialogId,
    rows: Vec<GlyphSubstitution>,
}

impl StackDialog for FontSubstitutionsDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let close = FooterButton::new(tl!("Close").to_string(), DialogRole::Cancel);
        let mut none = ();
        let rows = &self.rows;
        let out =
            FormDialog::new(tl!("Font substitutions").to_string(), Bind::bound(&mut none)).shaped(|d| d.buttons([close])).show(ui, |ui, _, _| {
                if rows.is_empty() {
                    Text::new(tl!("No text in this document uses a substitute font.").to_string()).show(ui);
                    return true;
                }
                Text::new(
                tl!("These characters are drawn with another font than the one chosen for them, because that font lacks them or may not be embedded.")
                    .to_string(),
            )
            .role(TypeRole::Caption)
            .shade(Shade::Muted)
            .show(ui);
                for s in rows {
                    let row = list_row(s);
                    let why = reason_label(s.why).to_string();
                    Field::new(row).value(why.clone()).show(ui, |ui, _| {
                        Text::new(why.clone()).show(ui);
                    });
                }
                true
            });
        out.closed.map(|_| DialogResult::Cancel)
    }
}

impl PdfCraftApp {
    /// Opens the list over the active document.
    pub(crate) fn open_font_substitutions(&mut self) {
        let rows = self.active_substitutions();
        crate::dialogs::host::open_over(self, FontSubstitutionsDialog { id: dialog_id("font-substitutions"), rows });
    }

    /// The active document's substitutions, page by page.
    fn active_substitutions(&self) -> Vec<GlyphSubstitution> {
        self.active_ids().and_then(|(_, id)| self.session.get(id)).map(|d| d.font_substitutions().to_vec()).unwrap_or_default()
    }

    /// Keeps the open list on the active document as it changes.
    pub(crate) fn font_substitutions_pass(&mut self) {
        if self.dialogs.get::<FontSubstitutionsDialog>().is_none() {
            return;
        }
        let rows = self.active_substitutions();
        if let Some(dialog) = self.dialogs.get_mut::<FontSubstitutionsDialog>()
            && dialog.rows != rows
        {
            dialog.rows = rows;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use craft::host::Wake;
    use egui_kittest::{Harness, kittest::Queryable};
    use pdfcraft_fonts::testing::{INTER, inter_as_han};
    use pdfcraft_fonts::{ChainRequest, FaceBytes, FaceData, FaceKey, FaceOrigin, FaceResolver};

    use super::*;

    /// Fallbacks offered as if installed.
    struct Installed(Vec<Arc<FaceData>>);

    impl FaceResolver for Installed {
        fn candidates(&self, _: &ChainRequest) -> Vec<Arc<FaceData>> {
            self.0.clone()
        }
        fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>> {
            self.0.iter().find(|f| *f.postscript == *key.postscript && f.index == key.index).cloned()
        }
    }

    /// A saved one-page file whose text in the user's Latin face has Chinese a stand-in Han
    /// fallback draws, and how many characters the fallback draws.
    fn saved_with_a_fallback() -> (Vec<u8>, usize) {
        let mut han = FaceData::read(FaceBytes::Shared(inter_as_han(INTER).unwrap().into()), 0, FaceOrigin::Installed).unwrap();
        han.postscript = "TestHan-Regular".into();
        han.family = "TestHan".into();
        let mut s = pdfcraft_engine::Session::new();
        s.set_fallback_faces(Arc::new(Installed(vec![Arc::new(han)])));
        let id = s.open("blank.pdf", None, s.create_blank(300.0, 200.0, 1).unwrap(), None).unwrap();
        let key = s.load_text_face(Arc::from(INTER), 0, FaceOrigin::UserFile).unwrap();
        s.apply(id, pdfcraft_engine::Edit::RegisterTextFace { page: 0, key: key.clone() }).unwrap();
        let resource = s.get(id).unwrap().text_face_resource(0, &key).unwrap();
        let text = pdfcraft_engine::AddedText {
            rect: [20.0, 120.0, 280.0, 180.0],
            text: "ABC中文".into(),
            size: 18.0,
            font_resource: Some(resource),
            ..Default::default()
        };
        s.apply(id, pdfcraft_engine::Edit::AddText { page: 0, text }).unwrap();
        let count = s.get(id).unwrap().substituted_chars();
        (s.save_bytes(id).unwrap().as_ref().clone(), count)
    }

    fn app() -> PdfCraftApp {
        let info = craft::host::AppInfo { id: "pdfcraft", name: "PdfCraft", version: env!("CARGO_PKG_VERSION") };
        let host = craft::host::Host::builder(info).build();
        let (intake, _) = craft::platform::open::FileIntake::new(Wake::none());
        let clipboard = craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::EventClipboard::new(|| 0, |_| Ok(0)));
        let watch = craft::platform::watch::FileWatch::new(Wake::none());
        let services = crate::AppServices::new(Wake::none(), clipboard, None, None, intake, watch);
        PdfCraftApp::with_host(Arc::new(host), services)
    }

    /// A reopened file counts its substitutions in the badge, which is a focusable button whose
    /// name says the count in words and whose description says what it opens; it opens the list,
    /// page by page, with the reason in words.
    #[test]
    fn the_badge_counts_a_reopened_file_s_substitutions_and_opens_the_list() {
        let (bytes, count) = saved_with_a_fallback();
        assert!(count >= 2, "{count}");
        // The list names the substituted Chinese characters, and this container has no Chinese
        // interface font: they lay out as tofu here (production policy) rather than failing.
        let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).allow_missing_glyphs().build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = app();
            app.set_option(&cc.egui_ctx, "language", "en").unwrap();
            app.open_bytes(&cc.egui_ctx, "saved.pdf", None, bytes).unwrap();
            app
        });
        h.run_steps(2);
        assert_eq!(h.state().active_substituted_chars(), Some(count));
        let label = crate::font_notices::badge_label(count);
        assert_eq!(label, format!("Font substitutions: {count}"), "the count is in the name, not only in a colour");
        let badge = h.get_by_role_and_label(egui::accesskit::Role::Button, &label);
        use egui_kittest::kittest::NodeT as _;
        let node = badge.accesskit_node();
        assert_eq!(node.description().as_deref(), Some(crate::font_notices::badge_tooltip(count).as_str()));
        badge.focus();
        h.run_steps(1);
        assert!(h.get_by_role_and_label(egui::accesskit::Role::Button, &label).accesskit_node().is_focused(), "the badge takes keyboard focus");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        let rows = &h.state().dialogs.get::<FontSubstitutionsDialog>().expect("the badge opens the list").rows;
        let han = rows.iter().find(|r| r.used.contains("TestHan")).unwrap_or_else(|| panic!("{rows:?}"));
        assert_eq!((han.page, han.why), (0, pdfcraft_fonts::SubstReason::MissingGlyph));
        let shown = list_row(han);
        let row = h.get_by_role_and_label(egui::accesskit::Role::Group, &shown);
        assert_eq!(row.value().as_deref(), Some(reason_label(han.why)), "each row says why in words");
    }

    /// Choosing Add text asks for the installed faces (read off the interface thread), before
    /// any box is open, so they are there by the time its text is applied.
    #[test]
    fn choosing_add_text_asks_for_the_installed_faces() {
        let mut h = Harness::builder().with_size(egui::vec2(1000.0, 700.0)).allow_missing_glyphs().build_eframe(move |cc| {
            crate::PdfCraftApp::install_runtime(&cc.egui_ctx);
            let mut app = app();
            app.open_bytes(&cc.egui_ctx, "blank.pdf", None, pdfcraft_engine::Session::new().create_blank(300.0, 200.0, 1).unwrap().to_vec()).unwrap();
            app
        });
        h.run_steps(1);
        assert!(!h.state().fallback_asked, "opening a document reads no font");
        h.state_mut().quick_tool = crate::QuickTool::AddText;
        h.run_steps(1);
        assert!(h.state().fallback_asked && h.state().views[0].session.content.draft.is_none());
    }

    /// Text applied while the installed faces were still being read is drawn with the bundled
    /// faces, and again with the installed ones once they come: the page and its substitution
    /// list then name the installed face.
    #[test]
    fn text_applied_before_the_installed_faces_came_is_drawn_with_them_once_they_do() {
        let mut han = FaceData::read(FaceBytes::Shared(inter_as_han(INTER).unwrap().into()), 0, FaceOrigin::Installed).unwrap();
        han.postscript = "TestHan-Regular".into();
        han.family = "TestHan".into();
        let ctx = egui::Context::default();
        let mut app = app();
        app.open_bytes(&ctx, "blank.pdf", None, pdfcraft_engine::Session::new().create_blank(300.0, 200.0, 1).unwrap().to_vec()).unwrap();
        // Asked for, as choosing Add text does, and not read yet.
        app.fallback_asked = true;
        app.session.expect_fallback_faces();
        let text = pdfcraft_engine::AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "中文".into(), size: 18.0, ..Default::default() };
        assert!(app.apply_edit(&ctx, pdfcraft_engine::Edit::AddText { page: 0, text }));
        let used = |app: &PdfCraftApp| app.active_substitutions().iter().map(|r| r.used.clone()).collect::<Vec<_>>();
        assert!(!used(&app).is_empty() && !used(&app).contains(&"TestHan".to_string()), "{:?}", used(&app));
        let installed: Arc<dyn FaceResolver> = Arc::new(Installed(vec![Arc::new(han)]));
        app.fallback_scan.submit((), craft::host::queue::Priority::BACKGROUND, move |_| Some(installed));
        assert!(app.fallback_scan.finish(std::time::Duration::from_secs(30)));
        app.take_fallback_faces(&ctx);
        assert_eq!(used(&app), ["TestHan"]);
    }

    /// A substitution toasts only for a font the user picked; one in a standard font PdfCraft
    /// chose is left to the badge.
    #[test]
    fn only_a_font_the_user_picked_is_toasted() {
        let mut app = PdfCraftApp::for_unit_tests();
        let doc = pdfcraft_engine::DocId(1);
        let s = GlyphSubstitution {
            page: 0,
            wanted: "Helvetica".into(),
            used: "Inter".into(),
            chars: "Ω".into(),
            why: pdfcraft_fonts::SubstReason::MissingGlyph,
        };
        app.notify_substitution(doc, &s, false, 0.0);
        assert!(app.font_notices.due(5.0).is_empty(), "the badge alone counts it");
        let picked = GlyphSubstitution { wanted: "Brand Sans".into(), ..s };
        app.notify_substitution(doc, &picked, true, 5.0);
        assert!(app.font_notices.due(5.3).is_empty(), "after the wait");
        assert_eq!(app.font_notices.due(5.7).len(), 1);
    }
}
