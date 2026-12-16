//! Print Production ▸ Output preview: one page separated into its plates, off the UI thread. Each
//! ink can be turned off to see the page without it; the dialog lists each ink's coverage and
//! marks where the inks together go past a total coverage limit.

use std::sync::{Arc, mpsc};

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::text::NumberField;
use egui::Ui;
use pdfcraft_engine::separations::{PREVIEW_DPI, Separations};

use crate::PdfCraftApp;

/// The total coverage most coated offset presses accept, in percent.
const DEFAULT_LIMIT: f64 = 300.0;
/// The longest side of the preview, in points.
const PREVIEW_SIDE: f32 = 420.0;

#[derive(Clone, Debug, PartialEq)]
struct Form {
    /// 1-based.
    page: Option<f64>,
    limit: Option<f64>,
}

impl Default for Form {
    fn default() -> Self {
        Form { page: Some(1.0), limit: Some(DEFAULT_LIMIT) }
    }
}

pub(crate) struct OutputPreviewDialog {
    id: DialogId,
    form: Form,
    pages: usize,
    /// Which page the shown separation is of, 1-based.
    shown_page: Option<usize>,
    separations: Option<Arc<Separations>>,
    enabled: Vec<bool>,
    texture: Option<egui::TextureHandle>,
    /// The enabled inks the texture shows.
    texture_for: Vec<bool>,
    pending: Option<mpsc::Receiver<Result<Separations, String>>>,
    error: Option<String>,
}

impl PdfCraftApp {
    pub(crate) fn open_output_preview(&mut self) {
        let Some((i, id)) = self.active_ids() else { return };
        let pages = self.session.get(id).map(|d| d.info.pages.len()).unwrap_or(0);
        let current = self.views.get(i).map(|v| v.current()).unwrap_or(0);
        let dialog = OutputPreviewDialog {
            id: dialog_id("prepress.output_preview"),
            form: Form { page: Some((current + 1) as f64), limit: Some(DEFAULT_LIMIT) },
            pages,
            shown_page: None,
            separations: None,
            enabled: Vec::new(),
            texture: None,
            texture_for: Vec::new(),
            pending: None,
            error: None,
        };
        crate::dialogs::host::open(self, dialog);
    }

    /// Starts separating the page the dialog asks for when it shows another, and takes in a finished separation.
    pub(crate) fn output_preview_pass(&mut self, ctx: &egui::Context) {
        let Some(id) = self.active_ids().map(|(_, id)| id) else { return };
        let Some(d) = self.dialogs.get_mut::<OutputPreviewDialog>() else { return };
        if let Some(rx) = &d.pending {
            match rx.try_recv() {
                Ok(Ok(s)) => {
                    d.enabled = vec![true; s.inks().len()];
                    d.separations = Some(Arc::new(s));
                    d.texture = None;
                    d.pending = None;
                    d.error = None;
                }
                Ok(Err(e)) => {
                    d.error = Some(e);
                    d.pending = None;
                }
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => {
                    d.error = Some(tl!("The page could not be separated").to_string());
                    d.pending = None;
                }
            }
        }
        let want = (d.form.page.unwrap_or(1.0).round().max(1.0) as usize).min(d.pages.max(1));
        if d.shown_page == Some(want) || d.pending.is_some() {
            return;
        }
        d.shown_page = Some(want);
        let source = match self.session.separation_source(id) {
            Ok(b) => b,
            Err(e) => {
                if let Some(d) = self.dialogs.get_mut::<OutputPreviewDialog>() {
                    d.error = Some(e.to_string());
                }
                return;
            }
        };
        let rx = crate::dialogs::off_thread(ctx, move || {
            pdfcraft_engine::guard(|| pdfcraft_engine::separations::separate(&source, want - 1, PREVIEW_DPI))
                .unwrap_or_else(|_| Err("the separation stopped unexpectedly".into()))
        });
        if let Some(d) = self.dialogs.get_mut::<OutputPreviewDialog>() {
            d.pending = Some(rx);
        }
    }
}

impl StackDialog for OutputPreviewDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let OutputPreviewDialog { form, pages, separations, enabled, texture, texture_for, pending, error, .. } = self;
        let pages = *pages;
        let out = FormDialog::new(tl!("Output preview").to_string(), Bind::bound(&mut *form))
            .buttons(craft::ui::patterns::form_dialogs::FormButtons::Close)
            .alt_resets(false)
            .show(ui, |ui, _, f| {
                NumberField::new(tl!("Page"), Bind::bound(&mut f.page)).range(1.0..=(pages.max(1) as f64)).step(1.0).show(ui);
                NumberField::new(tl!("Total ink limit (%)"), Bind::bound(&mut f.limit)).range(100.0..=400.0).step(10.0).show(ui);
                if let Some(e) = error.as_ref() {
                    Text::new(crate::i18n::fmt(tl!("The page could not be separated: {e}"), &[("e", e)])).show(ui);
                }
                if pending.is_some() {
                    Text::new(tl!("Separating…").to_string()).shade(Shade::Muted).show(ui);
                }
                let Some(s) = separations.as_ref() else { return true };
                Text::new(crate::i18n::fmt(tl!("Printing condition: {name}"), &[("name", &s.condition())])).shade(Shade::Muted).show(ui);
                let inks = s.inks();
                enabled.resize(inks.len(), true);
                for (on, ink) in enabled.iter_mut().zip(&inks) {
                    let kind = if ink.spot { tl!("spot") } else { tl!("process") };
                    let label = crate::i18n::fmt(
                        tl!("{ink} ({kind}): covers {area}% of the page, up to {max}%"),
                        &[("ink", &ink.name), ("kind", &kind), ("area", &format!("{:.1}", ink.area)), ("max", &format!("{:.0}", ink.max))],
                    );
                    Checkbox::new(Bind::bound(on)).label(label).show(ui);
                }
                let total = s.max_total(enabled);
                let limit = f.limit.unwrap_or(DEFAULT_LIMIT);
                let over = s.share_above(limit as f32, enabled);
                let line = crate::i18n::fmt(tl!("Highest total ink coverage: {total}%"), &[("total", &format!("{total:.0}"))]);
                Text::new(line).show(ui);
                if over > 0.0 {
                    Text::new(crate::i18n::fmt(
                        tl!("{share}% of the page is over the {limit}% limit"),
                        &[("share", &format!("{over:.1}")), ("limit", &format!("{limit:.0}"))],
                    ))
                    .show(ui);
                }
                if texture.is_none() || texture_for != enabled {
                    let rgb = s.composite(enabled);
                    let [w, h] = [s.plates.width as usize, s.plates.height as usize];
                    if w > 0 && h > 0 && rgb.len() == w * h * 3 {
                        let image = egui::ColorImage::from_rgb([w, h], &rgb);
                        *texture = Some(ui.ctx().load_texture("output-preview", image, egui::TextureOptions::LINEAR));
                        *texture_for = enabled.clone();
                    }
                }
                if let Some(t) = texture.as_ref() {
                    let size = t.size_vec2();
                    let scale = PREVIEW_SIDE / size.x.max(size.y).max(1.0);
                    let alt = crate::i18n::fmt(tl!("Page {p} as the checked inks print it"), &[("p", &format!("{:.0}", f.page.unwrap_or(1.0)))]);
                    ui.add(egui::Image::new((t.id(), size * scale)).alt_text(alt));
                }
                true
            });
        out.closed.map(|_| DialogResult::Cancel)
    }
}
