//! Measure ▸ Geospatial location: the map areas of the current page with the latitude and longitude
//! under the pointer, the distance between the last two places clicked, a search for a location,
//! and map coordinates for a page that has none (a scanned map, say).

use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::{Shade, Text};
use craft::ui::patterns::form_dialogs::{FormButtons, FormDialog};
use craft::ui::text::TextField;
use egui::Ui;
use pdfcraft_engine::measure::geo::{GeoArea, LatLon, distance_m};
use pdfcraft_engine::{DocId, Edit};

use crate::PdfCraftApp;

#[derive(Clone, Debug, Default, PartialEq)]
struct NoFields;

/// What the dialog asked the window to do in its next pass.
enum Ask {
    Find(LatLon),
    Mark { lower_left: LatLon, upper_right: LatLon },
}

pub(crate) struct GeoDialog {
    id: DialogId,
    doc: DocId,
    page: usize,
    generation: u64,
    areas: Vec<GeoArea>,
    /// The location under the pointer in the last pass, when it is over a map area.
    pointer: Option<LatLon>,
    /// The last two locations clicked on a map area, newest last.
    clicked: Vec<LatLon>,
    find: String,
    lower_left: String,
    upper_right: String,
    /// The outcome of the last search or marking, shown under it.
    note: Option<String>,
    ask: Option<Ask>,
}

/// Reads "25.0330, 121.5654" (latitude, longitude in decimal degrees; a space also separates them).
pub(crate) fn parse_lat_lon(s: &str) -> Option<LatLon> {
    let parts: Vec<f64> =
        s.split(|c: char| c == ',' || c.is_whitespace()).filter(|p| !p.is_empty()).map(str::parse).collect::<Result<_, _>>().ok()?;
    let [lat, lon] = parts.as_slice() else { return None };
    Some(LatLon { lat: *lat, lon: *lon }).filter(|l| l.is_valid())
}

fn show_lat_lon(l: LatLon) -> String {
    let ns = if l.lat >= 0.0 { tl!("N") } else { tl!("S") };
    let ew = if l.lon >= 0.0 { tl!("E") } else { tl!("W") };
    format!("{:.6}° {ns}, {:.6}° {ew}", l.lat.abs(), l.lon.abs())
}

fn show_distance(m: f64) -> String {
    if m >= 1000.0 { format!("{:.3} km", m / 1000.0) } else { format!("{m:.1} m") }
}

impl PdfCraftApp {
    pub(crate) fn open_geo(&mut self) {
        let Some((i, id)) = self.active_ids() else { return };
        let page = self.views[i].current();
        let Some(doc) = self.session.get(id) else { return };
        let areas = doc.geo_areas(page).unwrap_or_default();
        let dialog = GeoDialog {
            id: dialog_id("measure.geo"),
            doc: id,
            page,
            generation: doc.edit_generation(),
            areas,
            pointer: None,
            clicked: Vec::new(),
            find: String::new(),
            lower_left: String::new(),
            upper_right: String::new(),
            note: None,
            ask: None,
        };
        crate::dialogs::host::open(self, dialog);
    }

    pub(crate) fn geo_pass(&mut self, ctx: &egui::Context) {
        let Some(d) = self.dialogs.get_mut::<GeoDialog>() else { return };
        let (doc_id, ask) = (d.doc, d.ask.take());
        let Some(index) = self.views.iter().position(|v| v.id == doc_id) else { return };
        match ask {
            Some(Ask::Find(at)) => {
                let found = self.session.get(doc_id).map(|doc| doc.geo_find(at));
                let note = match found {
                    Some(Ok(Some((page, [x, y])))) => {
                        if let (Some(view), Some(doc)) = (self.views.get_mut(index), self.session.get(doc_id)) {
                            let dest = pdfcraft_render::DestView::Xyz { left: Some(x as f32), top: Some(y as f32), zoom: None };
                            view.go_to_dest(page, dest, &doc.info);
                        }
                        crate::i18n::fmt(tl!("Shown on page {p}."), &[("p", &(page + 1).to_string())])
                    }
                    Some(Ok(None)) => tl!("No map in this document shows that location.").to_string(),
                    Some(Err(e)) => e,
                    None => String::new(),
                };
                if let Some(d) = self.dialogs.get_mut::<GeoDialog>() {
                    d.note = Some(note);
                }
            }
            Some(Ask::Mark { lower_left, upper_right }) => {
                let page = self.views[index].current();
                let crop = self.session.get(doc_id).and_then(|doc| doc.info.pages.get(page)).map(|p| p.crop.map(f64::from));
                if let Some(c) = crop {
                    let bbox = [c[0].min(c[2]), c[1].min(c[3]), c[0].max(c[2]), c[1].max(c[3])];
                    let edit = Edit::Georeference { page, bbox, name: String::new(), lower_left, upper_right };
                    let done = self.apply_edit(ctx, edit);
                    if let Some(d) = self.dialogs.get_mut::<GeoDialog>() {
                        d.note = done.then(|| tl!("The page now has map coordinates.").to_string());
                    }
                }
            }
            None => {}
        }
        // The page shown and its areas, read again after an edit or a page turn.
        let page = self.views[index].current();
        let Some(doc) = self.session.get(doc_id) else { return };
        let Some(d) = self.dialogs.get_mut::<GeoDialog>() else { return };
        if doc.edit_generation() != d.generation || page != d.page {
            d.areas = doc.geo_areas(page).unwrap_or_default();
            d.generation = doc.edit_generation();
            d.page = page;
        }
        // The pointer and clicks over the pages themselves, not over this dialog.
        let view = &self.views[index];
        let (hover, click) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_clicked().then(|| i.pointer.interact_pos()).flatten()));
        let on_page = |pos: egui::Pos2| {
            let over_pages = ctx.layer_id_at(pos).is_some_and(|l| l.order == egui::Order::Background);
            over_pages.then(|| view.session.user_point_at(view.geometry(), &doc.info, pos)).flatten()
        };
        let locate = |pos: Option<egui::Pos2>| {
            let (p, at) = on_page(pos?)?;
            doc.geo_areas(p).ok()?.into_iter().find(|a| a.contains(at)).map(|a| a.locate(at))
        };
        d.pointer = locate(hover);
        if let Some(l) = locate(click) {
            d.clicked.push(l);
            if d.clicked.len() > 2 {
                d.clicked.remove(0);
            }
        }
        if d.pointer.is_some() {
            ctx.request_repaint();
        }
    }
}

impl StackDialog for GeoDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        self.id
    }

    fn show(&mut self, ui: &mut Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut form = NoFields;
        let GeoDialog { page, areas, pointer, clicked, find, lower_left, upper_right, note, ask, .. } = self;
        let out = FormDialog::new(tl!("Geospatial location").to_string(), Bind::bound(&mut form)).buttons(FormButtons::Close).alt_resets(false).show(
            ui,
            |ui, _, _| {
                if areas.is_empty() {
                    Text::new(crate::i18n::fmt(tl!("Page {p} has no map coordinates."), &[("p", &(*page + 1).to_string())])).show(ui);
                } else {
                    for a in areas.iter() {
                        let name = if a.name.is_empty() { tl!("Map area").to_string() } else { a.name.clone() };
                        let system = if a.system.is_empty() { tl!("unnamed coordinate system").to_string() } else { a.system.clone() };
                        Text::new(format!("{name} · {system}")).show(ui);
                        Text::new(crate::i18n::fmt(
                            tl!("From {sw} to {ne}"),
                            &[("sw", &show_lat_lon(a.corners[0])), ("ne", &show_lat_lon(a.corners[2]))],
                        ))
                        .shade(Shade::Muted)
                        .show(ui);
                    }
                    let here = pointer.map_or_else(|| tl!("Point at the map to see its location.").to_string(), show_lat_lon);
                    Text::new(crate::i18n::fmt(tl!("Under the pointer: {at}"), &[("at", &here)])).show(ui);
                    match clicked.as_slice() {
                        [a, b] => {
                            Text::new(crate::i18n::fmt(tl!("Last click: {at}"), &[("at", &show_lat_lon(*b))])).show(ui);
                            Text::new(crate::i18n::fmt(
                                tl!("Distance from the click before: {d} (great circle)"),
                                &[("d", &show_distance(distance_m(*a, *b)))],
                            ))
                            .show(ui);
                        }
                        [b] => {
                            Text::new(crate::i18n::fmt(tl!("Last click: {at}"), &[("at", &show_lat_lon(*b))])).show(ui);
                            Text::new(tl!("Click a second place to measure the distance between them.")).shade(Shade::Muted).show(ui);
                        }
                        _ => {
                            Text::new(tl!("Click two places on the map to measure the distance between them.")).shade(Shade::Muted).show(ui);
                        }
                    }
                }
                ui.separator();
                TextField::new(tl!("Find a location (latitude, longitude)"), Bind::bound(find)).show(ui);
                let target = parse_lat_lon(find);
                if Button::new(tl!("Find")).enabled(target.is_some()).show(ui).clicks > 0
                    && let Some(at) = target
                {
                    *ask = Some(Ask::Find(at));
                }
                ui.separator();
                Text::new(tl!("Set map coordinates for this page: the location of its lower left and upper right corners, north up (WGS 84)."))
                    .shade(Shade::Muted)
                    .show(ui);
                TextField::new(tl!("Lower left corner (latitude, longitude)"), Bind::bound(lower_left)).show(ui);
                TextField::new(tl!("Upper right corner (latitude, longitude)"), Bind::bound(upper_right)).show(ui);
                let corners = parse_lat_lon(lower_left).zip(parse_lat_lon(upper_right)).filter(|(s, n)| s.lat < n.lat && s.lon != n.lon);
                if Button::new(tl!("Set map coordinates")).enabled(corners.is_some()).show(ui).clicks > 0
                    && let Some((lower_left, upper_right)) = corners
                {
                    *ask = Some(Ask::Mark { lower_left, upper_right });
                }
                if let Some(n) = note {
                    Text::new(n.clone()).show(ui);
                }
                true
            },
        );
        out.closed.map(|_| DialogResult::Cancel)
    }
}

#[cfg(test)]
mod tests {
    use super::parse_lat_lon;

    #[test]
    fn locations_are_read_as_people_type_them() {
        assert!(parse_lat_lon("25.0330, 121.5654").is_some());
        assert!(parse_lat_lon("25.0330 121.5654").is_some());
        assert!(parse_lat_lon("95, 121").is_none());
        assert!(parse_lat_lon("25.0").is_none());
    }
}
