//! Tools ▸ Add search index: build, update or remove the index that lets Find read the pages that
//! hold a word first. The pages' text is read off the UI thread.

use std::sync::mpsc;

use craft::ui::contract::{Bind, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::FormDialog;
use craft::ui::sections::{DialogRole, FooterButton};
use egui::Ui;
use pdfcraft_engine::DocId;

use crate::PdfCraftApp;

#[derive(Clone, Debug, Default, PartialEq)]
struct NoFields;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Build,
    Remove,
}

/// Pages being read for an index, and the document state they were read from.
struct Building {
    doc: DocId,
    generation: u64,
    answer: mpsc::Receiver<Result<Vec<String>, String>>,
}

pub(crate) struct SearchIndexDialog {
    id: DialogId,
    status: String,
    has_index: bool,
    building: Option<Building>,
    action: Option<Action>,
}

impl PdfCraftApp {
    fn search_index_words(&self) -> (String, bool) {
        let Some(doc) = self.active_ids().and_then(|(_, id)| self.session.get(id)) else { return (String::new(), false) };
        match doc.search_index_status() {
            None => (tl!("This document has no search index.").to_string(), false),
            Some(s) if s.stale.is_empty() => {
                (crate::i18n::fmt(tl!("The search index covers all {n} pages."), &[("n", &doc.info.pages.len().to_string())]), true)
            }
            Some(s) => (
                crate::i18n::fmt(
                    tl!("The search index is out of date on {n} pages; Update brings it up to date."),
                    &[("n", &s.stale.len().to_string())],
                ),
                true,
            ),
        }
    }

    pub(crate) fn open_search_index(&mut self) {
        let (status, has_index) = self.search_index_words();
        let dialog = SearchIndexDialog { id: dialog_id("search.index"), status, has_index, building: None, action: None };
        crate::dialogs::host::open(self, dialog);
    }

    pub(crate) fn search_index_pass(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.get_mut::<SearchIndexDialog>() else { return };
        if let Some(b) = d.building.as_ref() {
            let texts = match b.answer.try_recv() {
                Ok(t) => t,
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => Err("the index stopped unexpectedly".into()),
            };
            let Some(Building { doc, generation, .. }) = d.building.take() else { return };
            let current = self.session.get(doc).map(|d| d.edit_generation());
            match texts {
                Ok(_) if current != Some(generation) => self.notify_tr("The document changed while its text was read; build the index again."),
                Ok(texts) => {
                    let edit = self.session.search_index_edit(texts);
                    if self.apply_edit(ctx, edit) {
                        self.notify_tr("Search index added. Save the document to keep it.");
                    }
                }
                Err(e) => self.notify_fmt("Couldn't build the search index: {e}", &[("e", &e)]),
            }
        } else {
            match d.action.take() {
                Some(Action::Build) => {
                    let Some((_, id)) = self.active_ids() else { return };
                    let Some(generation) = self.session.get(id).map(|d| d.edit_generation()) else { return };
                    let job = match self.session.search_index_job(id) {
                        Ok(j) => j,
                        Err(e) => return self.notify_fmt("Couldn't build the search index: {e}", &[("e", &e.to_string())]),
                    };
                    let answer = crate::dialogs::off_thread(ctx, move || {
                        pdfcraft_engine::guard(move || job.run()).map_err(|_| "the index stopped unexpectedly".to_string())
                    });
                    if let Some(d) = self.dialogs.get_mut::<SearchIndexDialog>() {
                        d.building = Some(Building { doc: id, generation, answer });
                    }
                    return;
                }
                Some(Action::Remove) => {
                    if self.apply_edit(ctx, pdfcraft_engine::Edit::RemoveSearchIndex) {
                        self.notify_tr("Search index removed. Save the document to keep the change.");
                    }
                }
                None => return,
            }
        }
        let (status, has_index) = self.search_index_words();
        if let Some(d) = self.dialogs.get_mut::<SearchIndexDialog>() {
            d.status = status;
            d.has_index = has_index;
        }
    }
}

impl StackDialog for SearchIndexDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut form = NoFields;
        let busy = self.building.is_some();
        let ok = if self.has_index { tl!("Update index") } else { tl!("Build index") };
        let extras = if self.has_index { vec![FooterButton::new(tl!("Remove index").to_string(), DialogRole::Other)] } else { Vec::new() };
        let (status, building) = (&self.status, busy);
        let out = FormDialog::new(tl!("Search index").to_string(), Bind::bound(&mut form))
            .ok_label(ok.to_string())
            .ok_enabled(!busy)
            .accept_stays_open(true)
            .cancel_label(tl!("Close").to_string())
            .alt_resets(false)
            .extra_buttons(extras)
            .show(ui, |ui, _, _| {
                Text::new(status.clone()).show(ui);
                Text::new(
                    tl!("The index keeps each page's text in the file, so Find reads the pages that hold your words first and shows their matches sooner in long documents. It adds a little to the file's size; other PDF readers ignore it.")
                        .to_string(),
                )
                .shade(Shade::Muted)
                .show(ui);
                if building {
                    Text::new(tl!("Reading the pages' text…").to_string()).shade(Shade::Muted).show(ui);
                }
                true
            });
        match out.picked {
            Some(0) if !busy => self.action = Some(Action::Build),
            Some(2) if !busy => self.action = Some(Action::Remove),
            _ => {}
        }
        if out.accepted.is_some() {
            if !busy {
                self.action = Some(Action::Build);
            }
            None
        } else {
            out.closed.map(|_| DialogResult::Cancel)
        }
    }
}
