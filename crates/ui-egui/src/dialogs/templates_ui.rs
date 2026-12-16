//! Organize pages ▸ Page templates: name the current page as a template, add a page made from a
//! template, show or hide a template, or delete one. Forms use templates to add pages (an
//! extra invoice sheet, say) and their scripts can do the same through `Template.spawn`.

use pdfcraft_engine::Edit;

use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;

use crate::PdfCraftApp;

/// The dialog's key.
const KEY: &str = "page.templates";

/// What the dialog does with its values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Act {
    /// Name the current page as a new template.
    Add,
    /// Add a page copied from the chosen template after the current page.
    Spawn,
    Show,
    Hide,
    Delete,
}

const ACTS: [(Act, &str); 5] = [(Act::Add, "add"), (Act::Spawn, "spawn"), (Act::Show, "show"), (Act::Hide, "hide"), (Act::Delete, "delete")];

fn act_of(id: &str) -> Option<Act> {
    ACTS.iter().find(|(_, k)| *k == id).map(|(a, _)| *a)
}

fn params(templates: &[pdfcraft_engine::PageTemplate], current: usize) -> Vec<Param> {
    let page = (current + 1).to_string();
    let acts: Vec<(String, Label)> = vec![
        ("add".into(), crate::i18n::fmt(tl!("Make page {n} a template"), &[("n", &page)]).into()),
        ("spawn".into(), tl!("Add a page from the template after this page").into()),
        ("show".into(), tl!("Show the template as a page").into()),
        ("hide".into(), tl!("Hide the template (keep it out of the pages)").into()),
        ("delete".into(), tl!("Delete the template").into()),
    ];
    let options: Vec<(String, Label)> = templates
        .iter()
        .map(|t| {
            let label = if t.hidden { crate::i18n::fmt(tl!("{name} (hidden)"), &[("name", &t.name)]) } else { t.name.clone() };
            (t.name.clone(), label.into())
        })
        .collect();
    let mut rows = vec![Param::new("act", tl!("Action"), ParamKind::radio(acts, Some(if templates.is_empty() { "add" } else { "spawn" }.into())))];
    rows.push(Param::new("name", tl!("New template name"), ParamKind::text("")).enabled_when("act", "add".to_string()));
    if options.is_empty() {
        rows.push(Param::read_only_text("none", "", tl!("This document has no page templates yet.")).full_width());
    } else {
        let first = options.first().map(|(k, _)| k.clone());
        rows.push(
            Param::new("template", tl!("Template"), ParamKind::choice(options, first))
                .enabled_when_in("act", ["spawn", "show", "hide", "delete"].map(str::to_string)),
        );
    }
    rows
}

/// The edit the values ask for, with the template it names; `None` when one is missing.
fn edit(fields: &DialogFields, templates: &[pdfcraft_engine::PageTemplate], current: usize) -> Option<Edit> {
    let act = act_of(fields.text("act")?)?;
    if act == Act::Add {
        let name = fields.text("name")?.trim();
        if name.is_empty() || templates.iter().any(|t| t.name == name) {
            return None;
        }
        return Some(Edit::AddTemplate { name: name.to_string(), page: current });
    }
    let name = fields.text("template").filter(|n| templates.iter().any(|t| t.name == *n))?.to_string();
    let hidden = templates.iter().find(|t| t.name == name).is_some_and(|t| t.hidden);
    Some(match act {
        Act::Spawn => Edit::SpawnTemplate { name, at: current + 1, rename: true },
        Act::Show if hidden => Edit::SetTemplateHidden { name, hidden: false },
        Act::Hide if !hidden => Edit::SetTemplateHidden { name, hidden: true },
        Act::Delete => Edit::DeleteTemplate { name },
        _ => return None,
    })
}

impl PdfCraftApp {
    /// Opens Page templates over the active document.
    pub(crate) fn open_page_templates(&mut self, ctx: &egui::Context) {
        let Some((i, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let templates = doc.templates();
        let current = self.views[i].current();
        let dialog = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
            let ready = edit(fields, &templates, current).is_some();
            ParamDialog::new(KEY, tl!("Page templates"), params(&templates, current))
                .values(Bind::bound(fields))
                .ok_label(Label::from(tl!("Apply")))
                .ok_enabled(ready)
        });
        crate::dialogs::host::open(self, dialog);
    }

    /// Carries out the dialog's action when it was answered with Apply.
    pub(crate) fn page_templates_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some((i, id)) = self.active_ids() else { return };
        let templates = self.session.get(id).map(|d| d.templates()).unwrap_or_default();
        let current = self.views[i].current();
        if let Some(e) = edit(&result.fields, &templates, current) {
            self.apply_edit(ctx, e);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(name: &str, hidden: bool) -> pdfcraft_engine::PageTemplate {
        pdfcraft_engine::PageTemplate { name: name.into(), hidden }
    }

    #[test]
    fn a_new_template_needs_a_free_name() {
        let list = [t("sheet", true)];
        let mut f = DialogFields::new();
        f.set("act", "add".to_string());
        f.set("name", "sheet".to_string());
        assert!(edit(&f, &list, 0).is_none(), "the name is taken");
        f.set("name", " extra ".to_string());
        assert!(matches!(edit(&f, &list, 2), Some(Edit::AddTemplate { name, page: 2 }) if name == "extra"));
    }

    #[test]
    fn showing_needs_a_hidden_template_and_a_spawned_page_follows_the_current_one() {
        let list = [t("sheet", true), t("cover", false)];
        let mut f = DialogFields::new();
        f.set("act", "show".to_string());
        f.set("template", "cover".to_string());
        assert!(edit(&f, &list, 0).is_none(), "already showing");
        f.set("act", "spawn".to_string());
        assert!(matches!(edit(&f, &list, 4), Some(Edit::SpawnTemplate { at: 5, .. })));
    }
}
