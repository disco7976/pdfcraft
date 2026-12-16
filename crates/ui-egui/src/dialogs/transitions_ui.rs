//! Organize pages ▸ Page transitions: the effect a page plays as it comes in during a full-screen
//! presentation, how long the effect takes, and whether the page turns by itself after some
//! seconds; for the pages chosen. "No transition" removes the effect.

use pdfcraft_engine::{Edit, Transition, TransitionSpec};

use craft::pages::ui::{PageRangeChoices, PageRangeOptions};
use craft::ui::contract::Bind;
use craft::ui::dialog::dialog_id;
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft::ui::runtime::env::Label;

use crate::PdfCraftApp;

/// The dialog's key.
const KEY: &str = "page.transitions";
/// The style that removes the transition.
const NONE: &str = "none";

/// The styles offered, by their PDF names, with their labels.
fn styles() -> Vec<(String, Label)> {
    [
        (NONE, tl!("No transition")),
        ("Fade", tl!("Fade")),
        ("Dissolve", tl!("Dissolve")),
        ("Wipe", tl!("Wipe")),
        ("Push", tl!("Push")),
        ("Cover", tl!("Cover")),
        ("Uncover", tl!("Uncover")),
        ("Fly", tl!("Fly")),
        ("Split", tl!("Split")),
        ("Blinds", tl!("Blinds")),
        ("Box", tl!("Box")),
        ("Glitter", tl!("Glitter")),
        ("R", tl!("Replace (no effect)")),
    ]
    .into_iter()
    .map(|(id, label)| (id.to_string(), label.into()))
    .collect()
}

/// The styles that move in a direction.
const DIRECTED: [&str; 6] = ["Wipe", "Push", "Cover", "Uncover", "Fly", "Glitter"];
/// The styles that run horizontally or vertically.
const DIMENSIONED: [&str; 2] = ["Split", "Blinds"];
/// The styles that run inward or outward.
const MOVING: [&str; 3] = ["Split", "Box", "Fly"];

/// The directions offered, by their degrees.
fn directions() -> Vec<(String, Label)> {
    [
        ("0", tl!("Left to right")),
        ("90", tl!("Bottom to top")),
        ("180", tl!("Right to left")),
        ("270", tl!("Top to bottom")),
        ("315", tl!("Top left to bottom right")),
    ]
    .into_iter()
    .map(|(id, label)| (id.to_string(), label.into()))
    .collect()
}

fn params(count: usize, current: usize) -> Vec<Param> {
    let pair = |a: (&str, &'static str), b: (&str, &'static str)| vec![(a.0.to_string(), Label::from(a.1)), (b.0.to_string(), Label::from(b.1))];
    vec![
        Param::new("style", tl!("Transition"), ParamKind::choice(styles(), Some("Fade".into()))),
        Param::new("direction", tl!("Direction"), ParamKind::choice(directions(), Some("0".into()))).enabled_when_in("style", DIRECTED),
        Param::new("dimension", tl!("Orientation"), ParamKind::radio(pair(("h", tl!("Horizontal")), ("v", tl!("Vertical"))), Some("h".into())))
            .enabled_when_in("style", DIMENSIONED),
        Param::new("motion", tl!("Motion"), ParamKind::radio(pair(("in", tl!("Inward")), ("out", tl!("Outward"))), Some("in".into())))
            .enabled_when_in("style", MOVING),
        Param::number("duration", tl!("Speed (seconds)"), 1.0, 0.1, 1).bounds(Some(0.1), Some(60.0)),
        Param::new("auto", tl!("Turn the page automatically"), ParamKind::bool(false)),
        Param::number("display", tl!("After (seconds)"), 5.0, 1.0, 1).bounds(Some(0.1), Some(3600.0)).enabled_when("auto", true),
        Param::read_only_text("note", "", tl!("Transitions play in full-screen presentation (View ▸ Full screen).")).full_width(),
        PageRangeOptions::param("range", tl!("Pages"), count, current, PageRangeChoices::CurrentFromTo),
    ]
}

/// What the dialog's values ask for; `None` when a value is out of range.
fn spec(fields: &DialogFields) -> Option<TransitionSpec> {
    let style = fields.text("style").unwrap_or(NONE);
    let transition = if style == NONE {
        None
    } else {
        let mut t = Transition::new(style);
        t.duration = fields.number("duration").filter(|d| d.is_finite() && *d > 0.0)? as f32;
        t.horizontal = fields.text("dimension") != Some("v");
        t.inward = fields.text("motion") != Some("out");
        t.direction = fields.text("direction").and_then(|d| d.parse().ok()).or(Some(0));
        Some(t)
    };
    let display =
        if fields.bool("auto").unwrap_or(false) { Some(fields.number("display").filter(|d| d.is_finite() && *d > 0.0)? as f32) } else { None };
    Some(TransitionSpec { transition, display })
}

impl PdfCraftApp {
    /// Opens Page transitions over the active document, set as the current page has them.
    pub(crate) fn open_page_transitions(&mut self, ctx: &egui::Context) {
        let Some((i, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        let count = doc.info.pages.len();
        let current = self.views[i].current();
        let mut fields = DialogFields::new();
        if let Some(t) = doc.info.transitions.iter().find(|t| t.page == current) {
            fields.set("style", t.style.map_or(NONE, pdfcraft_render::TransitionStyle::name).to_string());
            fields.set("duration", f64::from(t.duration));
            fields.set("dimension", if t.horizontal { "h" } else { "v" }.to_string());
            fields.set("motion", if t.inward { "in" } else { "out" }.to_string());
            fields.set("direction", t.direction.unwrap_or(0).to_string());
            fields.set("auto", t.display.is_some());
            if let Some(d) = t.display {
                fields.set("display", f64::from(d));
            }
        }
        let dialog = HostedParamDialog::new(ctx, KEY, fields, move |fields| {
            let pages = PageRangeOptions::value(fields, "range").unwrap_or_default().pages(count, current, &[]);
            let ready = !pages.is_empty() && spec(fields).is_some();
            ParamDialog::new(KEY, tl!("Page transitions"), params(count, current))
                .values(Bind::bound(fields))
                .ok_label(Label::from(tl!("Apply")))
                .ok_enabled(ready)
        });
        crate::dialogs::host::open(self, dialog);
    }

    /// Sets the transitions when the dialog was answered with Apply.
    pub(crate) fn page_transitions_pass(&mut self, ctx: &egui::Context) {
        let Some(answer) = self.dialogs.take_by_id::<HostedParamDialog>(dialog_id(KEY)) else { return };
        let Some(result) = answer.ok() else { return };
        let Some((i, id)) = self.active_ids() else { return };
        let count = self.session.get(id).map_or(0, |d| d.info.pages.len());
        let current = self.views[i].current();
        let pages = PageRangeOptions::value(&result.fields, "range").unwrap_or_default().pages(count, current, &[]);
        let Some(spec) = spec(&result.fields) else { return };
        if pages.is_empty() {
            return;
        }
        let n = pages.len().to_string();
        if self.apply_edit(ctx, Edit::SetTransition { pages, spec }) {
            self.notify_fmt("Page transitions set on {n} pages", &[("n", &n)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_transition_removes_the_effect_and_auto_turn_keeps_its_time() {
        let mut f = DialogFields::new();
        f.set("style", NONE.to_string());
        f.set("auto", true);
        f.set("display", 3.0);
        let s = spec(&f).expect("valid");
        assert!(s.transition.is_none());
        assert!(s.display.is_some_and(|d| d > 0.0));
    }

    #[test]
    fn a_chosen_style_carries_its_direction_and_a_zero_speed_is_refused() {
        let mut f = DialogFields::new();
        f.set("style", "Push".to_string());
        f.set("direction", "270".to_string());
        f.set("duration", 0.5);
        let s = spec(&f).expect("valid");
        assert_eq!(s.transition.as_ref().and_then(|t| t.direction), Some(270));
        assert!(s.display.is_none(), "without auto the page waits for the presenter");
        f.set("duration", 0.0);
        assert!(spec(&f).is_none());
    }
}
