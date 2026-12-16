//! Export ▸ PostScript and EPS: pages as PostScript Level 3 programs, each page drawn as one
//! picture at the resolution the caller rendered it.
//!
//! The page becomes a picture, so its text can't be selected or edited in the PostScript and its
//! vector art is rasterised at that resolution; the export says so to the person. A picture keeps
//! every page looking as SXPDF draws it (fonts, transparency, shadings), which a PostScript
//! translation of the page's content would not without a full PDF-to-PostScript converter.
//!
//! Written from the PostScript Language Reference, third edition (the `image` operator with a
//! dictionary, the ASCII85Decode and FlateDecode filters), and the Document Structuring
//! Conventions 3.0 and EPSF 3.0 specifications (Adobe Technical Notes 5001 and 5002).

use std::fmt::Write as _;
use std::io::Write as _;

/// One page as a picture: its size in points and its pixels, RGB, row-major from the top.
pub struct PsPage {
    pub width_pt: f64,
    pub height_pt: f64,
    pub pixels_wide: u32,
    pub pixels_high: u32,
    pub rgb: Vec<u8>,
}

impl PsPage {
    fn check(&self) -> Result<(), String> {
        let expected = (self.pixels_wide as usize).checked_mul(self.pixels_high as usize).and_then(|n| n.checked_mul(3));
        if self.pixels_wide == 0 || self.pixels_high == 0 || expected != Some(self.rgb.len()) {
            return Err(format!("a {}×{} page picture is not {} bytes of RGB", self.pixels_wide, self.pixels_high, self.rgb.len()));
        }
        if !(self.width_pt.is_finite() && self.height_pt.is_finite() && self.width_pt > 0.0 && self.height_pt > 0.0) {
            return Err("a page has no size".into());
        }
        Ok(())
    }
}

/// A DSC text value: printable ASCII only, without the parentheses and backslashes that would
/// end or escape it.
fn dsc_text(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').filter(|c| !matches!(c, '(' | ')' | '\\')).take(200).collect()
}

/// The page's drawing: its picture scaled to the page, compressed and ASCII85-encoded in line.
fn page_body(out: &mut String, page: &PsPage) -> Result<(), String> {
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    z.write_all(&page.rgb).map_err(|e| e.to_string())?;
    let packed = z.finish().map_err(|e| e.to_string())?;
    let data = craft_eps::ascii85::encode(&packed);
    let _ = write!(
        out,
        "save\n/DeviceRGB setcolorspace\n{:.4} {:.4} scale\n<< /ImageType 1 /Width {w} /Height {h} /BitsPerComponent 8 /Decode [0 1 0 1 0 1] /ImageMatrix [{w} 0 0 -{h} 0 {h}] /DataSource currentfile /ASCII85Decode filter /FlateDecode filter >> image\n",
        page.width_pt,
        page.height_pt,
        w = page.pixels_wide,
        h = page.pixels_high,
    );
    // In lines of about 72 characters, none starting with `%`, ended by `~>`.
    out.push_str(&data);
    out.push('\n');
    out.push_str("restore\n");
    Ok(())
}

/// The pages as one PostScript document, each page its own size.
pub fn postscript(pages: &[PsPage], title: &str, creator: &str) -> Result<Vec<u8>, String> {
    if pages.is_empty() {
        return Err("no pages to export".into());
    }
    for p in pages {
        p.check()?;
    }
    let (w, h) = pages.iter().fold((0.0_f64, 0.0_f64), |(w, h), p| (w.max(p.width_pt), h.max(p.height_pt)));
    let mut out = String::new();
    let _ = write!(
        out,
        "%!PS-Adobe-3.0\n%%Title: ({})\n%%Creator: ({})\n%%LanguageLevel: 3\n%%Pages: {}\n%%BoundingBox: 0 0 {} {}\n%%DocumentData: Clean7Bit\n%%EndComments\n%%BeginProlog\n%%EndProlog\n",
        dsc_text(title),
        dsc_text(creator),
        pages.len(),
        w.ceil() as i64,
        h.ceil() as i64
    );
    for (i, p) in pages.iter().enumerate() {
        let _ = write!(
            out,
            "%%Page: {n} {n}\n%%PageBoundingBox: 0 0 {} {}\n%%BeginPageSetup\n<< /PageSize [{:.4} {:.4}] >> setpagedevice\n%%EndPageSetup\n",
            p.width_pt.ceil() as i64,
            p.height_pt.ceil() as i64,
            p.width_pt,
            p.height_pt,
            n = i + 1
        );
        page_body(&mut out, p)?;
        out.push_str("showpage\n");
    }
    out.push_str("%%Trailer\n%%EOF\n");
    Ok(out.into_bytes())
}

/// One page as Encapsulated PostScript, to place in another document: no `showpage` device
/// setup, its bounding box the page.
pub fn eps(page: &PsPage, title: &str, creator: &str) -> Result<Vec<u8>, String> {
    page.check()?;
    let mut out = String::new();
    let _ = write!(
        out,
        "%!PS-Adobe-3.0 EPSF-3.0\n%%Title: ({})\n%%Creator: ({})\n%%LanguageLevel: 3\n%%Pages: 1\n%%BoundingBox: 0 0 {} {}\n%%HiResBoundingBox: 0 0 {:.4} {:.4}\n%%DocumentData: Clean7Bit\n%%EndComments\n%%Page: 1 1\n",
        dsc_text(title),
        dsc_text(creator),
        page.width_pt.ceil() as i64,
        page.height_pt.ceil() as i64,
        page.width_pt,
        page.height_pt
    );
    page_body(&mut out, page)?;
    out.push_str("showpage\n%%Trailer\n%%EOF\n");
    Ok(out.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(w: f64, h: f64) -> PsPage {
        PsPage { width_pt: w, height_pt: h, pixels_wide: 4, pixels_high: 2, rgb: (0..24).map(|i| (i * 10) as u8).collect() }
    }

    #[test]
    fn eps_reads_back_as_eps_with_the_page_as_its_bounding_box() {
        let bytes = eps(&page(200.0, 100.5), "Report (draft)", "SXPDF").unwrap();
        assert!(craft_eps::is_eps(&bytes));
        let c = craft_eps::Comments::read(&bytes);
        assert_eq!(c.bounding_box, Some([0.0, 0.0, 200.0, 101.0]));
        assert_eq!(c.title.as_deref(), Some("Report draft"));
    }

    #[test]
    fn postscript_holds_every_page_and_its_picture_decodes_back() {
        let pages = [page(100.0, 100.0), page(300.0, 50.0)];
        let bytes = postscript(&pages, "t", "SXPDF").unwrap();
        assert!(!craft_eps::is_eps(&bytes) && craft_eps::sniff(&bytes).is_some());
        let text = String::from_utf8(bytes).unwrap();
        assert_eq!(text.matches("showpage").count(), 2);
        // The first picture's data, between `image` and `~>`, is the page's pixels.
        let start = text.find(">> image\n").unwrap() + ">> image\n".len();
        let end = text[start..].find("~>").unwrap() + start + 2;
        let ascii: Vec<u8> = text[start..end].bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        let packed = craft_eps::ascii85::decode(&ascii, 1 << 20).unwrap();
        let mut rgb = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::ZlibDecoder::new(&packed[..]), &mut rgb).unwrap();
        assert_eq!(rgb, pages[0].rgb);
    }

    #[test]
    fn a_picture_that_does_not_fit_its_size_is_refused() {
        let mut p = page(10.0, 10.0);
        p.rgb.pop();
        assert!(eps(&p, "", "").is_err());
    }
}
