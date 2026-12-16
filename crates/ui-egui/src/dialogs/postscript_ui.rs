//! Export a PDF ▸ PostScript / EPS: the pages as PostScript, or the current page as EPS to place
//! in another document. Each page is drawn as a picture at the chosen resolution, which the
//! dialog says before the person exports: text in the file can't be edited or searched.

use std::path::PathBuf;
use std::sync::mpsc;

use craft::host::{PickRequest, WriteIntent};
use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;

use crate::PdfCraftApp;

const KEY: &str = "export.ps";

/// An export drawing its pages off the UI thread, and where its file goes.
pub(crate) struct PostscriptTask {
    path: PathBuf,
    answer: mpsc::Receiver<Result<Vec<u8>, String>>,
}

fn params(count: usize, current: usize) -> Vec<Param> {
    let formats = vec![
        ("ps".to_string(), Label::from(tl!("PostScript (.ps), all chosen pages"))),
        ("eps".to_string(), Label::from(tl!("EPS (.eps), the current page"))),
    ];
    let resolutions = ["150", "300", "600"].map(|d| (d.to_string(), Label::from(crate::i18n::fmt(tl!("{dpi} dpi"), &[("dpi", d)])))).to_vec();
    vec![
        Param::new("format", tl!("Format"), ParamKind::radio(formats, Some("ps".into()))),
        Param::new("dpi", tl!("Resolution"), ParamKind::choice(resolutions, Some("300".into()))),
        PageRangeOptions::param("range", tl!("Pages"), count, current, PageRangeChoices::CurrentFromTo).enabled_when_in("format", ["ps"]),
        Param::read_only_text(
            "note",
            "",
            tl!("Each page becomes a picture at this resolution: it prints and places as it looks here, but its text can't be edited or searched in the PostScript file."),
        )
        .full_width(),
    ]
}

impl PdfCraftApp {
    pub(crate) fn open_postscript_export(&mut self, ctx: &egui::Context) {
        if !self.commit_form_typing(ctx) {
            return;
        }
        let Some((i, id)) = self.active_ids() else { return };
        if !self.may_copy(id) {
            return;
        }
        let count = self.session.get(id).map_or(0, |d| d.info.pages.len());
        let current = self.views[i].current();
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
            let eps = fields.text("format") == Some("eps");
            let pages = PageRangeOptions::value(fields, "range").unwrap_or_default().pages(count, current, &[]);
            ParamDialog::new(KEY, tl!("Export to PostScript"), params(count, current))
                .values(Bind::bound(fields))
                .ok_label(Label::from(tl!("Export")))
                .ok_enabled(eps || !pages.is_empty())
        });
        crate::dialogs::host::open(self, dialog);
    }

    pub(crate) fn postscript_pass(&mut self, ctx: &egui::Context) {
        self.postscript_answer(ctx);
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some((i, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let count = doc.info.pages.len();
        let current = self.views[i].current();
        let eps = result.fields.text("format") == Some("eps");
        let dpi: f64 = result.fields.text("dpi").and_then(|d| d.parse().ok()).unwrap_or(300.0);
        let pages = if eps { vec![current] } else { PageRangeOptions::value(&result.fields, "range").unwrap_or_default().pages(count, current, &[]) };
        if pages.is_empty() {
            return;
        }
        let stem = doc.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let ext = if eps { "eps" } else { "ps" };
        let source = doc.export_source();
        let title = doc.name.clone();
        let mut request = PickRequest::save("export.ps").title(tl!("Export")).filter(ext.to_uppercase(), &[ext]).file_name(format!("{stem}.{ext}"));
        if let Some(folder) = doc.path.as_deref().and_then(|p| std::path::Path::new(p).parent()) {
            request = request.default_directory(folder);
        }
        self.pick_file(request, None, move |app, ctx, picked| {
            let Some(path) = picked.first_path() else { return };
            let (source, pages, title) = (source.clone(), pages.clone(), title.clone());
            let answer = crate::dialogs::off_thread(ctx, move || {
                pdfcraft_engine::guard(|| pdfcraft_engine::export::Exporter::from_source(source).postscript(&pages, dpi, eps, &title))
                    .unwrap_or_else(|_| Err("the export stopped unexpectedly".into()))
            });
            app.postscript_task = Some(PostscriptTask { path, answer });
            app.notify_tr("Drawing the pages for PostScript…");
        });
    }

    fn postscript_answer(&mut self, ctx: &egui::Context) {
        let Some(task) = self.postscript_task.as_ref() else { return };
        let answer = match task.answer.try_recv() {
            Ok(a) => a,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("the export stopped unexpectedly".into()),
        };
        let Some(PostscriptTask { path, .. }) = self.postscript_task.take() else { return };
        let name = path.display().to_string();
        match answer.and_then(|bytes| self.host.files().write(&path, &bytes, WriteIntent::SaveAs).map(|_| ()).map_err(|e| e.to_string())) {
            Ok(()) => self.notify_fmt("Exported to {path}. Pages are pictures in it: its text can't be edited.", &[("path", &name)]),
            Err(e) => self.notify_fmt("Couldn't write {name}: {e}", &[("name", &name), ("e", &e)]),
        }
    }
}
