//! Help ▸ About: the framework's hosted About dialog over the app's info and the baked credits.

use craft::behavior::IconId;
use craft::ui::patterns::form_dialogs::{AboutImage, AboutInfo, AboutLink, AboutTab, HostedAbout};

use crate::PdfCraftApp;

/// The app icon, drawn by the framework through its SVG picture (assets/app-icon/README.md).
const MARK: &[u8] = include_bytes!("../../../../assets/app-icon/sxpdf.svg");

/// The address of the About window's Copy button. The framework's link row reports an activated link's
/// address and the app acts on it; this one is no web address, so it is never opened.
const COPY_LINK: &str = "pdfcraft:copy-version-info";

/// The copyright notice of the upstream project, as its LICENSE-MIT and NOTICE state it.
const UPSTREAM_COPYRIGHT: &str = "Copyright (c) 2026 ArtCraft Team and the PdfCraft contributors.";

/// What the About tab says under the name: what the app is, the project it is based on, and the licence
/// notices (the full texts, and every bundled asset's attribution, travel with the app as LICENSE-MIT,
/// LICENSE-APACHE, NOTICE and ATTRIBUTION.md; the Contributors tab lists the people).
fn blurb() -> String {
    use pdfcraft_engine::{PRODUCT_NAME, UPSTREAM_NAME, UPSTREAM_URL};
    [
        tl!("An open-source PDF application written in Rust.").to_owned(),
        crate::i18n::fmt(tl!("Based on the open-source project {name} ({url})."), &[("name", UPSTREAM_NAME), ("url", UPSTREAM_URL)]),
        UPSTREAM_COPYRIGHT.to_owned(),
        crate::i18n::fmt(tl!("Changes copyright (c) the {product} contributors."), &[("product", PRODUCT_NAME)]),
        tl!("Licensed under the MIT License or the Apache License, Version 2.0, at your option (LICENSE-MIT, LICENSE-APACHE); third-party notices are in NOTICE and ATTRIBUTION.md.").to_owned(),
    ]
    .join(" ")
}

/// What the About tab shows: the app's name, mark, blurb and version, then the source and upstream links
/// with the Copy version info action after them. `version` is the one the running app gives for itself, so
/// the tab shows the version that Copy version info copies.
fn info(version: Option<&str>) -> AboutInfo {
    let info = AboutInfo::new(pdfcraft_engine::PRODUCT_NAME, blurb(), pdfcraft_engine::build_info::version_reported(version))
        .mark(AboutImage::svg(pdfcraft_engine::PRODUCT_NAME, MARK))
        .built_with("Rendering: hayro (bootstrap) · UI: egui · Icons: Lucide (ISC) · Fonts: Inter, JetBrains Mono, Dancing Script (OFL)");
    let upstream =
        AboutLink::new(crate::i18n::fmt(tl!("Based on {name}"), &[("name", pdfcraft_engine::UPSTREAM_NAME)]), pdfcraft_engine::links::UPSTREAM)
            .icon(IconId::new("code-xml"));
    let copy = AboutLink::new(tl!("Copy version info").to_string(), COPY_LINK).icon(IconId::new("copy"));
    info.links(
        pdfcraft_engine::links::LINKS
            .iter()
            .map(|l| AboutLink::new(tl!(l.label).to_string(), l.url).icon(IconId::new(l.icon)))
            .chain([upstream, copy]),
    )
}

impl PdfCraftApp {
    /// Opens the About window on `tab` (Help ▸ About, `help.about`).
    pub(crate) fn open_about(&mut self, tab: AboutTab) {
        crate::dialogs::host::open(self, HostedAbout::new(info(self.build_version.as_deref()), crate::credits_data::credits()).tab(tab));
    }

    /// Opens the link the user activated in the About window, the way the `help.*` link commands do.
    pub(crate) fn about_pass(&mut self, _ctx: &egui::Context) {
        let Some(url) = self.dialogs.get_mut::<HostedAbout>().and_then(HostedAbout::take_link) else {
            return;
        };
        if url == COPY_LINK {
            self.copy_about_text();
        } else {
            self.open_url(&url);
        }
    }

    /// Puts the version, build, machine and renderer on the clipboard and says so.
    fn copy_about_text(&mut self) {
        let text = pdfcraft_engine::build_info::about_text_here(
            self.build_version.as_deref(),
            self.build_commit.as_deref(),
            self.build_date.as_deref(),
            self.renderer.as_deref(),
        );
        self.cancel_text_copies();
        if self.put_text(&text) {
            self.notify_tr("Copied the version info");
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use craft::host::queue::{JobQueue, Priority, QueueOptions};
    use craft::host::{ManualJobs, Wake};
    use craft::platform::clipboard::{Clipboard, EventClipboard};

    use super::PdfCraftApp;

    #[test]
    fn about_links_keep_their_icons_and_destinations() {
        let info = super::info(None);
        assert_eq!(info.links.len(), pdfcraft_engine::links::LINKS.len() + 2);
        for (shown, expected) in info.links.iter().zip(pdfcraft_engine::links::LINKS) {
            assert_eq!(shown.url, expected.url);
            assert_eq!(shown.icon, Some(craft::behavior::IconId::new(expected.icon)));
        }
        assert!(info.links.iter().any(|l| l.url == pdfcraft_engine::UPSTREAM_URL), "the upstream project is linked");
    }

    /// The fork's licence obligations: the About tab names the upstream project with its address and
    /// keeps its copyright and licence notice, while the app's own name is the product's.
    #[test]
    fn about_credits_the_upstream_project_and_its_licence() {
        let info = super::info(None);
        let blurb = info.blurb.as_str();
        let credit = format!("Based on the open-source project {} ({})", pdfcraft_engine::UPSTREAM_NAME, pdfcraft_engine::UPSTREAM_URL);
        assert!(blurb.contains(&credit), "{blurb}");
        assert!(blurb.contains(super::UPSTREAM_COPYRIGHT), "{blurb}");
        assert!(blurb.contains("MIT License") && blurb.contains("Apache License, Version 2.0"), "{blurb}");
        assert_eq!(info.app_name.as_str(), pdfcraft_engine::PRODUCT_NAME);
    }

    #[test]
    fn about_copy_keeps_the_report_when_an_older_document_copy_finishes() {
        for finished in [false, true] {
            let recorded = Arc::new(Mutex::new(Vec::new()));
            let writes = recorded.clone();
            let mut app = PdfCraftApp::for_unit_tests();
            app.clipboard = Clipboard::new(EventClipboard::new(
                || 0,
                move |flavors| {
                    writes.lock().unwrap().push(flavors[0].data.clone());
                    Ok(0)
                },
            ));
            app.create_blank();
            app.text_copies = JobQueue::new(Arc::new(ManualJobs::new()), Wake::none(), QueueOptions::default());
            let id = app.views[0].id;
            app.text_copies.submit(id, Priority::BACKGROUND, |_| "Older document text".into());
            if finished {
                assert!(app.text_copies.finish(std::time::Duration::from_secs(1)));
            }
            app.copy_about_text();
            assert!(app.text_copies.finish(std::time::Duration::from_secs(1)));
            app.drain_text_copies(&egui::Context::default());
            let writes = recorded.lock().unwrap();
            assert_eq!(writes.len(), 1);
            assert!(std::str::from_utf8(&writes[0]).unwrap().starts_with(&format!("{} ", pdfcraft_engine::PRODUCT_NAME)));
        }
    }
}
