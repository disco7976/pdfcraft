/// The product's name wherever the app names itself: window titles, About, messages, document
/// metadata (Producer, signature app, comment author). `crates/ui-egui/build.rs` includes this file
/// to put the same name into the translation catalogs. Internal identifiers (crate names,
/// `PDFCRAFT_*` variables, protocol names) keep the upstream spelling.
pub const PRODUCT_NAME: &str = "SXPDF";
/// The open-source project this product is based on, named only in that credit.
pub const UPSTREAM_NAME: &str = "PdfCraft";
