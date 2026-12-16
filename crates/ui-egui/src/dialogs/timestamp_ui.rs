//! Use a certificate ▸ Timestamp: ask the timestamp server the person names for a document
//! timestamp, which proves the file existed as it is now at that time, and save the stamped
//! copy. The server is asked off the UI thread; only the document's digest is sent, and no
//! server is asked until the person types one in.

use std::path::PathBuf;
use std::sync::Arc;

use craft::host::PickRequest;
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;
use pdfcraft_engine::DocId;

use pdfcraft_platform::tsa::valid_url;

use crate::{FilePurpose, PdfCraftApp};

/// The dialog's key; it also keeps the server typed last.
const KEY: &str = "sign.timestamp";

/// A timestamp being asked for: the document, where it goes, and the answer to come.
pub struct TimestampTask {
    doc: DocId,
    path: PathBuf,
    answer: std::sync::mpsc::Receiver<Result<Arc<Vec<u8>>, String>>,
}

fn params() -> Vec<Param> {
    vec![
        Param::new("url", tl!("Timestamp server"), ParamKind::text("")).hint(tl!("e.g. http://timestamp.example.com")).full_width(),
        Param::read_only_text(
            "note",
            "",
            tl!("Your certificate authority or IT department gives this address. Only a fingerprint of the document is sent, never its content. The stamped copy is saved as a new file."),
        )
        .full_width(),
    ]
}

impl PdfCraftApp {
    /// Opens Timestamp over the active document.
    pub(crate) fn open_timestamp(&mut self, ctx: &egui::Context) {
        if self.active_ids().is_none() {
            return;
        }
        if self.timestamp_task.is_some() {
            self.notify_tr("A timestamp is already being asked for.");
            return;
        }
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
            let ready = fields.text("url").is_some_and(valid_url);
            ParamDialog::new(KEY, tl!("Add a timestamp"), params())
                .values(Bind::bound(fields))
                .ok_label(Label::from(tl!("Add timestamp")))
                .ok_enabled(ready)
        });
        crate::dialogs::host::open(self, dialog);
    }

    /// The dialog's answer: choose where the stamped copy goes, then ask the server.
    pub(crate) fn timestamp_pass(&mut self, ctx: &egui::Context) {
        self.timestamp_answer(ctx);
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some(url) = result.fields.text("url").map(|u| u.trim().to_string()).filter(|u| valid_url(u)) else { return };
        let Some((_, doc)) = self.active_ids() else { return };
        let Some(d) = self.session.get(doc) else { return };
        let stem = d.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let folder = d.path.clone();
        let mut request = PickRequest::save(FilePurpose::SignedCopy.key()).file_name(format!("{stem}_timestamped.pdf")).filter("PDF", &["pdf"]);
        if let Some(parent) = folder.as_deref().and_then(|p| std::path::Path::new(p).parent()) {
            request = request.default_directory(parent);
        }
        let target = self.pick_target(Some(doc));
        self.pick_first(request, target, move |app: &mut Self, ctx: &egui::Context, path: PathBuf| app.start_timestamp(ctx, doc, url.clone(), path));
    }

    #[cfg(target_arch = "wasm32")]
    fn start_timestamp(&mut self, _ctx: &egui::Context, _doc: DocId, _url: String, _path: PathBuf) {
        self.notify_tr("Timestamps need the desktop app: the browser can't reach a timestamp server.");
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn start_timestamp(&mut self, ctx: &egui::Context, doc: DocId, url: String, path: PathBuf) {
        if !self.commit_typing_in(ctx, doc) {
            return;
        }
        let job = match self.session.timestamp_job(doc) {
            Ok(job) => job,
            Err(e) => return self.notify_fmt("Couldn't add a timestamp: {e}", &[("e", &e.to_string())]),
        };
        let (send, answer) = std::sync::mpsc::channel();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let ask = |request: &[u8]| pdfcraft_platform::tsa::query(&url, request);
            let out = pdfcraft_engine::guard(|| job.run(&pdfcraft_engine::TimestampTransport(&ask)).map_err(|e| e.to_string()))
                .unwrap_or_else(|_| Err("the timestamp stopped unexpectedly".into()));
            let _ = send.send(out);
            wake.request_repaint();
        });
        self.timestamp_task = Some(TimestampTask { doc, path, answer });
        self.notify_tr("Asking the timestamp server…");
    }

    /// Saves the stamped copy once the server has answered.
    fn timestamp_answer(&mut self, ctx: &egui::Context) {
        let Some(task) = self.timestamp_task.as_ref() else { return };
        let answer = match task.answer.try_recv() {
            Ok(a) => a,
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
                return;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the timestamp stopped unexpectedly".into()),
        };
        let Some(TimestampTask { doc, path, .. }) = self.timestamp_task.take() else { return };
        let saved = answer.and_then(|bytes| {
            self.session.check_save(doc, &bytes).map_err(|e| e.to_string())?;
            craft::atomic::atomic_write(&path, bytes.as_slice()).map_err(|e| format!("Could not save: {e}"))?;
            #[cfg(not(target_arch = "wasm32"))]
            self.watch.known_now(doc, &path);
            self.session.mark_signed(doc, bytes, Some(path.to_string_lossy().into_owned())).map_err(|e| e.to_string())
        });
        match saved {
            Ok(()) => {
                if let Some(view) = self.views.iter_mut().find(|v| v.id == doc) {
                    view.invalidate_content();
                }
                self.set_right(Some(crate::RightPanel::Signatures));
                self.notify_fmt("Timestamped and saved to {path}", &[("path", &path.display().to_string())]);
            }
            Err(e) => self.notify_fmt("Couldn't add a timestamp: {e}", &[("e", &e)]),
        }
    }
}
