//! Protect ▸ Encrypt with certificate, and opening a file encrypted that way.
//!
//! Encrypting: choose the recipients' certificate files, then save an encrypted copy that only
//! they can open, each with their own digital ID. Opening: a file encrypted for a certificate asks
//! for a digital ID file and its password, and opens a decrypted copy, which is said: saving it
//! writes a file without certificate security.

use std::sync::Arc;

use craft::host::{PickRequest, WriteIntent};
use craft::ui::buttons::Button;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::text::TextField;
use egui::Ui;
use pdfcraft_engine::DocId;
use pdfcraft_engine::sign::Certificate;

use crate::PdfCraftApp;

const CERTIFICATE_FILES: [&str; 6] = ["cer", "crt", "pem", "der", "p7b", "p7c"];

#[derive(Clone, Debug, Default, PartialEq)]
struct NoFields;

/// The recipients chosen, and which of them the file is encrypted for.
pub(crate) struct EncryptDialog {
    id: DialogId,
    doc: DocId,
    recipients: Vec<(Certificate, bool)>,
    add: bool,
    save: bool,
}

impl PdfCraftApp {
    /// Protect ▸ Encrypt with certificate: the recipients' certificate files first.
    pub(crate) fn open_certificate_encryption(&mut self, ctx: &egui::Context) {
        if !self.commit_form_typing(ctx) {
            return;
        }
        let Some((_, doc)) = self.active_ids() else { return };
        crate::dialogs::host::open(self, EncryptDialog { id: dialog_id("protect.certificate"), doc, recipients: Vec::new(), add: true, save: false });
    }

    fn pick_recipients(&mut self) {
        let request = PickRequest::open_many("protect.certificate")
            .title(tl!("Choose the recipients' certificates"))
            .filter(tl!("Certificates"), &CERTIFICATE_FILES);
        self.pick_file(request, None, |app, _, picked| {
            let files = match app.read_picked(picked) {
                Ok(f) => f,
                Err((name, e)) => return app.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &e)]),
            };
            let mut found = Vec::new();
            for (name, bytes) in files {
                match pdfcraft_engine::sign::x509::load_certificates(&bytes) {
                    Ok(certs) => found.extend(certs),
                    Err(e) => app.notify_fmt("Couldn't read {name}: {e}", &[("name", &name), ("e", &e.to_string())]),
                }
            }
            if let Some(d) = app.dialogs.get_mut::<EncryptDialog>() {
                for cert in found {
                    if !d.recipients.iter().any(|(c, _)| c.raw == cert.raw) {
                        d.recipients.push((cert, true));
                    }
                }
            }
        });
    }

    pub(crate) fn certificate_encryption_pass(&mut self, ctx: &egui::Context) {
        self.certificate_open_pass(ctx);
        let Some(d) = self.dialogs.get_mut::<EncryptDialog>() else { return };
        if std::mem::take(&mut d.add) {
            return self.pick_recipients();
        }
        if !std::mem::take(&mut d.save) {
            return;
        }
        let doc = d.doc;
        let chosen: Vec<Certificate> = d.recipients.iter().filter(|(_, on)| *on).map(|(c, _)| c.clone()).collect();
        let bytes = match self.session.certificate_encrypted_bytes(doc, &chosen) {
            Ok(b) => b,
            Err(e) => return self.notify_fmt("Couldn't encrypt: {e}", &[("e", &e.to_string())]),
        };
        self.dialogs.close_by_id(dialog_id("protect.certificate"));
        let Some(d) = self.session.get(doc) else { return };
        let stem = d.name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let mut request = PickRequest::save("protect.certificate.save")
            .title(tl!("Save the encrypted copy"))
            .filter("PDF", &["pdf"])
            .file_name(format!("{stem}_encrypted.pdf"));
        if let Some(folder) = d.path.as_deref().and_then(|p| std::path::Path::new(p).parent()) {
            request = request.default_directory(folder);
        }
        let n = chosen.len();
        self.pick_first(request, None, move |app, _, path| match app.host.files().write(&path, &bytes, WriteIntent::SaveAs) {
            Ok(_) => app.notify_fmt(
                "Saved {path}, encrypted for {n} recipients. Each opens it with their own digital ID.",
                &[("path", &path.display().to_string()), ("n", &n.to_string())],
            ),
            Err(e) => app.notify_fmt("Couldn't write {name}: {e}", &[("name", &path.display().to_string()), ("e", &e.to_string())]),
        });
    }
}

impl StackDialog for EncryptDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut form = NoFields;
        let any = self.recipients.iter().any(|(_, on)| *on);
        let EncryptDialog { recipients, add, .. } = self;
        let out = FormDialog::new(tl!("Encrypt with certificate").to_string(), Bind::bound(&mut form))
            .ok_label(tl!("Encrypt and save a copy…").to_string())
            .ok_enabled(any)
            .accept_stays_open(true)
            .alt_resets(false)
            .show(ui, |ui, _, _| {
                Text::new(tl!("Only the people you choose can open the copy, each with the digital ID that goes with their certificate. Include your own certificate to open it yourself.").to_string())
                    .shade(Shade::Muted)
                    .show(ui);
                if recipients.is_empty() {
                    Text::new(tl!("No recipients yet.").to_string()).show(ui);
                }
                for (cert, on) in recipients.iter_mut() {
                    let label = crate::i18n::fmt(tl!("{name} (issued by {issuer}, valid until {date})"), &[
                        ("name", &cert.display_name()),
                        ("issuer", &cert.issuer.display_name()),
                        ("date", &cert.not_after.to_pdf().chars().skip(2).take(8).collect::<String>()),
                    ]);
                    Checkbox::new(Bind::bound(on)).label(label).show(ui);
                }
                if Button::new(tl!("Add recipients…").to_string()).show(ui).clicks > 0 {
                    *add = true;
                }
                true
            });
        if out.accepted.is_some() || out.picked == Some(0) {
            self.save = any;
            return None;
        }
        out.closed.map(|_| DialogResult::Cancel)
    }
}

/// A file encrypted for a certificate, waiting for the digital ID that opens it.
pub(crate) struct OpenDialog {
    id: DialogId,
    name: String,
    bytes: Arc<Vec<u8>>,
    file: String,
    password: String,
    error: Option<String>,
    browse: bool,
    open: bool,
}

impl PdfCraftApp {
    /// Whether `bytes` are certificate-encrypted; when they are, asks for a digital ID to open them.
    pub(crate) fn offer_certificate_open(&mut self, name: &str, bytes: Arc<Vec<u8>>) -> bool {
        if !pdfcraft_engine::sign::pubsec::is_certificate_encrypted(&bytes) {
            return false;
        }
        let file = self
            .digital_ids
            .iter()
            .map(|d| d.path.clone())
            .find(|p| p.to_ascii_lowercase().ends_with(".p12") || p.to_ascii_lowercase().ends_with(".pfx"))
            .unwrap_or_default();
        let dialog = OpenDialog {
            id: dialog_id("open.certificate"),
            name: name.to_string(),
            bytes,
            file,
            password: String::new(),
            error: None,
            browse: false,
            open: false,
        };
        crate::dialogs::host::open(self, dialog);
        true
    }

    fn certificate_open_pass(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.get_mut::<OpenDialog>() else { return };
        if std::mem::take(&mut d.browse) {
            let request =
                PickRequest::open("open.certificate.id").title(tl!("Choose your digital ID")).filter(tl!("Digital ID files"), &["p12", "pfx"]);
            self.pick_first(request, None, |app, _, path| {
                if let Some(d) = app.dialogs.get_mut::<OpenDialog>() {
                    d.file = path.display().to_string();
                }
            });
            return;
        }
        if !std::mem::take(&mut d.open) {
            return;
        }
        let (file, password, bytes, name) = (d.file.clone(), d.password.clone(), d.bytes.clone(), d.name.clone());
        let opened = self
            .host
            .files()
            .read(std::path::Path::new(&file))
            .map_err(|e| e.to_string())
            .and_then(|p12| {
                pdfcraft_engine::sign::pkcs12::open(&p12, &password).map_err(|e| match e {
                    pdfcraft_engine::sign::SignError::WrongPassword => tl!("The password is incorrect.").to_string(),
                    e => e.to_string(),
                })
            })
            .and_then(|id| pdfcraft_engine::sign::pubsec::decrypt(&bytes, &id).map_err(|e| e.to_string()))
            .and_then(|plain| plain.ok_or_else(|| tl!("This digital ID isn't one the file was encrypted for.").to_string()));
        match opened {
            Ok(plain) => {
                self.dialogs.close_by_id(dialog_id("open.certificate"));
                match self.open_bytes(ctx, &name, None, plain) {
                    Ok(()) => self.notify_tr("Opened a decrypted copy. Saving it writes a file without certificate security."),
                    Err(e) => self.notify_fmt("Couldn't open {name}: {e}", &[("name", &name), ("e", &e)]),
                }
            }
            Err(e) => {
                if let Some(d) = self.dialogs.get_mut::<OpenDialog>() {
                    d.error = Some(e);
                }
            }
        }
    }
}

impl StackDialog for OpenDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut form = NoFields;
        let OpenDialog { name, file, password, error, browse, .. } = self;
        let ready = !file.is_empty();
        let out = FormDialog::new(tl!("Open with a digital ID").to_string(), Bind::bound(&mut form))
            .ok_label(tl!("Open").to_string())
            .ok_enabled(ready)
            .accept_stays_open(true)
            .alt_resets(false)
            .show(ui, |ui, _, _| {
                Text::new(crate::i18n::fmt(tl!("{name} is encrypted for certain certificates. Open it with your digital ID."), &[("name", name)]))
                    .show(ui);
                TextField::new(tl!("Digital ID file"), Bind::bound(file)).show(ui);
                if Button::new(tl!("Choose…").to_string()).show(ui).clicks > 0 {
                    *browse = true;
                }
                TextField::new(tl!("Digital ID password"), Bind::bound(password)).masked().show(ui);
                if let Some(e) = error.as_ref() {
                    Text::new(e.clone()).show(ui);
                }
                true
            });
        if out.accepted.is_some() || out.picked == Some(0) {
            self.open = ready;
            return None;
        }
        out.closed.map(|_| DialogResult::Cancel)
    }
}
