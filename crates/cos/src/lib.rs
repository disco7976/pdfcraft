//! PDF object layer (`craft-pdf::cos`), and the product's name ([`PRODUCT_NAME`]).
pub use craft_pdf::cos::*;

mod product;
pub use product::{PRODUCT_NAME, UPSTREAM_NAME};
/// Where the upstream project ([`UPSTREAM_NAME`]) lives.
pub const UPSTREAM_URL: &str = "https://github.com/storytold/pdfcraft";
