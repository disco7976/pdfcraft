//! Print Production ▸ Output preview: a page separated into the plates it prints on (the four
//! process inks and the spot inks it paints), each ink's coverage and the total ink coverage, and
//! the page as the enabled inks print it.
//!
//! The plates come from the document as it would be saved, so the preview shows what the file
//! holds, not what the editor shows over it.

use std::sync::Arc;

pub use craft_prepress as prepress;

use crate::{DocId, EditError, Session};

/// The resolution a preview separates at when the caller asks for none.
pub const PREVIEW_DPI: f32 = 72.0;

/// A page separated into plates, with the conversion its process colour went through.
pub struct Separations {
    pub plates: prepress::Plates,
    /// How the page's colour became the plates' process inks: its printing condition's profile
    /// when the document names one, else coated offset (FOGRA39).
    conversion: prepress::CmsConversion,
}

/// One ink's figures, in percent of the page.
#[derive(Clone, Debug, PartialEq)]
pub struct InkFigures {
    pub name: String,
    pub spot: bool,
    /// The share of the page the ink prints on.
    pub area: f32,
    /// The highest tint.
    pub max: f32,
}

impl Separations {
    /// The page as the enabled inks print it, sRGB, three bytes a pixel. `enabled` is indexed like
    /// [`Separations::inks`]; inks past its end print.
    pub fn composite(&self, enabled: &[bool]) -> Vec<u8> {
        self.plates.composite(enabled, &self.conversion)
    }

    /// Every ink of the page, process inks first.
    pub fn inks(&self) -> Vec<InkFigures> {
        let stats = self.plates.stats(&[]);
        self.plates
            .inks
            .iter()
            .zip(stats.inks.iter().copied().chain(std::iter::repeat(prepress::InkStats::default())))
            .map(|((_, ink), s)| InkFigures { name: ink.name().to_string(), spot: ink.is_spot(), area: s.area, max: s.max })
            .collect()
    }

    /// The highest total ink coverage of the enabled inks, in percent (400 is solid CMYK).
    pub fn max_total(&self, enabled: &[bool]) -> f32 {
        self.plates.stats(enabled).max_total
    }

    /// The share of the page, in percent, where the enabled inks add up to more than `limit` percent.
    pub fn share_above(&self, limit: f32, enabled: &[bool]) -> f32 {
        let above = self.plates.above(limit, enabled);
        let pixels = (above.width as usize).saturating_mul(above.height as usize).max(1);
        above.count as f32 * 100.0 / pixels as f32
    }

    /// The printing condition the process inks were separated for, in words.
    pub fn condition(&self) -> String {
        match &self.plates.conversion {
            prepress::Conversion::OutputIntent { profile, condition } => condition.clone().unwrap_or_else(|| profile.clone()),
            prepress::Conversion::Fallback { profile } => profile.clone(),
            _ => "DeviceCMYK".into(),
        }
    }
}

/// Separates page `page` (from 0) of `pdf` at `dpi`.
pub fn separate(pdf: &[u8], page: usize, dpi: f32) -> Result<Separations, String> {
    let opts = prepress::Options::default();
    let plates = prepress::plates(pdf, page, dpi, &opts).map_err(|e| e.to_string())?;
    let conversion = prepress::press_profile(pdf, page, &opts)
        .ok()
        .flatten()
        .and_then(|p| prepress::CmsConversion::from_profile(p).ok())
        .unwrap_or_else(prepress::CmsConversion::fogra39);
    Ok(Separations { plates, conversion })
}

impl Session {
    /// The bytes a separation reads: the document as it would be saved.
    pub fn separation_source(&self, id: DocId) -> Result<Arc<Vec<u8>>, EditError> {
        self.save_bytes(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 100 pt square page with its lower-left quarter in solid magenta.
    fn magenta_quarter() -> Vec<u8> {
        let content = "0 1 0 0 k 0 0 50 50 re f";
        format!(
            "%PDF-1.7\n\
             1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
             2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
             3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R >> endobj\n\
             4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
             trailer << /Root 1 0 R >>\n%%EOF",
            content.len()
        )
        .into_bytes()
    }

    #[test]
    fn only_the_ink_the_page_paints_has_coverage_and_turning_it_off_prints_white() {
        let s = separate(&magenta_quarter(), 0, 36.0).unwrap();
        let inks = s.inks();
        let area = |name: &str| inks.iter().find(|i| i.name == name).map(|i| i.area).unwrap_or_default();
        assert!(area("Magenta") > 0.0);
        assert!(area("Cyan") == 0.0 && area("Black") == 0.0);
        assert!(s.composite(&[]).iter().any(|b| *b < 255), "magenta shows");
        let off: Vec<bool> = inks.iter().map(|i| i.name != "Magenta").collect();
        assert!(s.composite(&off).iter().all(|b| *b == 255), "with magenta off nothing prints");
    }
}
