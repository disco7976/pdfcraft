/// An app on the default host with test services: no wake-ups, no autosave folder, the GitHub update
/// source, a fresh intake and an inline watch (as `tests/it/control.rs`' `new_app`).
pub fn new_app() -> pdfcraft_ui_egui::PdfCraftApp {
    use craft::host::{AppInfo, Host, Wake};
    use craft::platform::clipboard::{Clipboard, SystemClipboard};
    use craft::platform::open::FileIntake;
    use craft::platform::watch::FileWatch;
    // The tests find controls by their English labels, and the app follows the OS language while
    // `language` is Auto: read US English as the OS locale whatever the machine's is.
    assert!(pdfcraft_ui_egui::i18n::pin_system_locale("en-US"), "the system language was read before the test pinned it");
    let host = Host::builder(AppInfo { id: "pdfcraft", name: "PdfCraft", version: "test" }).build();
    let services = pdfcraft_ui_egui::AppServices::new(
        Wake::none(),
        Clipboard::new(SystemClipboard::new()),
        None,
        None,
        FileIntake::new(Wake::none()).0,
        FileWatch::new(Wake::none()).inline(),
    );
    pdfcraft_ui_egui::PdfCraftApp::with_host(std::sync::Arc::new(host), services)
}
