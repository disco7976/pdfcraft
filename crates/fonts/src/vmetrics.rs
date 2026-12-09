//! Vertical metrics of a face, and where a fallback segment sits on a line of the chosen face.
//!
//! Faces differ in em-box size, ascender and descender and in how large their ideographs are
//! drawn, so mixing them as they are makes Chinese characters jump up and down or change size
//! within a line. [`Placement`] is the one computation the screen and the PDF writer both use:
//! the fallback's size factor and its rise against the chosen face's baseline.

use skrifa::{FontRef, Tag, raw::TableProvider};

/// Vertical metrics in font units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VMetrics {
    pub units_per_em: u16,
    /// `hhea` ascender, descender (negative below the baseline) and line gap; the OS/2 typo
    /// values when `hhea` has none.
    pub ascender: i16,
    pub descender: i16,
    pub line_gap: i16,
    pub win_ascent: u16,
    pub win_descent: u16,
    pub cap_height: Option<i16>,
    /// Bottom and top of the ideographic em box: the `BASE` table's `ideo` and `idtp` baselines,
    /// else the OS/2 typo descender and ascender, else the descender and ascender.
    pub ideo_bottom: i16,
    pub ideo_top: i16,
}

/// The most a fallback segment is raised or lowered, in ems of the chosen face.
pub const MAX_RISE_EM: f64 = 0.15;
/// The range a CJK fallback is scaled within to match a CJK primary's ideographs.
pub const SCALE_RANGE: (f64, f64) = (0.9, 1.1);
/// The tallest a line grows for its fallback segments, as a multiple of the primary's line height.
pub const MAX_LINE_GROWTH: f64 = 1.25;

impl VMetrics {
    /// The metrics of `font`; `None` without a readable `head` (no units per em).
    pub fn read(font: &FontRef) -> Option<Self> {
        let units_per_em = font.head().ok()?.units_per_em();
        if units_per_em == 0 {
            return None;
        }
        let os2 = font.os2().ok();
        let typo = os2.as_ref().map(|t| (t.s_typo_ascender(), t.s_typo_descender(), t.s_typo_line_gap()));
        let hhea = font.hhea().ok().map(|h| (h.ascender().to_i16(), h.descender().to_i16(), h.line_gap().to_i16()));
        let (ascender, descender, line_gap) =
            hhea.filter(|&(a, d, _)| a != 0 || d != 0).or(typo).unwrap_or((i16::try_from(units_per_em).unwrap_or(i16::MAX), 0, 0));
        let (typo_ascender, typo_descender) = typo.filter(|&(a, d, _)| a > d).map_or((ascender, descender), |(a, d, _)| (a, d));
        let (ideo_bottom, ideo_top) = base_ideographic(font, units_per_em).unwrap_or((typo_descender, typo_ascender));
        Some(Self {
            units_per_em,
            ascender,
            descender,
            line_gap,
            win_ascent: os2.as_ref().map_or(0, |t| t.us_win_ascent()),
            win_descent: os2.as_ref().map_or(0, |t| t.us_win_descent()),
            cap_height: os2.as_ref().and_then(|t| t.s_cap_height()),
            ideo_bottom,
            ideo_top,
        })
    }

    fn em(&self, units: f64) -> f64 {
        units / f64::from(self.units_per_em.max(1))
    }

    /// The ideographic em box's height, in ems.
    pub fn ideographic_height(&self) -> f64 {
        self.em(f64::from(self.ideo_top) - f64::from(self.ideo_bottom))
    }

    /// The ideographic em box's centre above the baseline, in ems.
    pub fn ideographic_center(&self) -> f64 {
        self.em((f64::from(self.ideo_top) + f64::from(self.ideo_bottom)) / 2.0)
    }

    /// The centre between ascender and descender above the baseline, in ems: what a face without
    /// ideographs centres a fallback on.
    pub fn center(&self) -> f64 {
        self.em((f64::from(self.ascender) + f64::from(self.descender)) / 2.0)
    }

    /// Ascender to descender, in ems.
    pub fn extent(&self) -> f64 {
        self.em(f64::from(self.ascender) - f64::from(self.descender))
    }

    /// Ascender to descender plus line gap, in ems.
    pub fn line_height(&self) -> f64 {
        self.extent() + self.em(f64::from(self.line_gap.max(0)))
    }
}

/// The `BASE` table's horizontal `ideo` and `idtp` baselines for Han (or else the first script
/// listed), as (bottom, top). With only one of them the other is one em away. `None` without a
/// usable table, or when the box is not 0.5 to 2 ems tall.
fn base_ideographic(font: &FontRef, units_per_em: u16) -> Option<(i16, i16)> {
    let axis = font.base().ok()?.horiz_axis()?.ok()?;
    let tags = axis.base_tag_list()?.ok()?;
    let tags = tags.baseline_tags();
    let scripts = axis.base_script_list().ok()?;
    let records = scripts.base_script_records();
    let record = records.iter().find(|r| r.base_script_tag() == Tag::new(b"hani")).or_else(|| records.first())?;
    let values = record.base_script(scripts.offset_data()).ok()?.base_values()?.ok()?;
    let coord = |tag: &[u8; 4]| {
        let i = tags.iter().position(|t| t.get() == Tag::new(tag))?;
        values.base_coords().get(i).ok().map(|c| c.coordinate())
    };
    let em = i32::from(units_per_em);
    let (bottom, top) = match (coord(b"ideo"), coord(b"idtp")) {
        (Some(b), Some(t)) => (b, t),
        (Some(b), None) => (b, i16::try_from(i32::from(b) + em).ok()?),
        (None, Some(t)) => (i16::try_from(i32::from(t) - em).ok()?, t),
        (None, None) => return None,
    };
    let height = i32::from(top) - i32::from(bottom);
    (height * 2 >= em && height <= em * 2).then_some((bottom, top))
}

/// Where a fallback segment sits in a line of the primary face: its font size as a factor of the
/// primary's, and how far it is raised (PDF `Ts`), in ems of the primary's size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub scale: f64,
    pub rise_em: f64,
}

impl Placement {
    /// No change: the primary's own segments.
    pub const NONE: Self = Self { scale: 1.0, rise_em: 0.0 };

    /// A CJK fallback segment in a line of `primary`. The fallback's ideographic em box is
    /// centred on the primary's (on the primary's ideographic em box when `primary_cjk`, else
    /// between its ascender and descender), within [`MAX_RISE_EM`]. When the primary is CJK too
    /// the fallback is scaled so their ideographs are the same height, within [`SCALE_RANGE`]; a
    /// Latin primary leaves the fallback at its size.
    pub fn fallback(primary: &VMetrics, primary_cjk: bool, fallback: &VMetrics) -> Self {
        let height = fallback.ideographic_height();
        let scale = if primary_cjk && height > 0.0 {
            let ratio = primary.ideographic_height() / height;
            if ratio.is_finite() { ratio.clamp(SCALE_RANGE.0, SCALE_RANGE.1) } else { 1.0 }
        } else {
            1.0
        };
        let target = if primary_cjk { primary.ideographic_center() } else { primary.center() };
        let rise = target - scale * fallback.ideographic_center();
        let rise_em = if rise.is_finite() { rise.clamp(-MAX_RISE_EM, MAX_RISE_EM) } else { 0.0 };
        Self { scale, rise_em }
    }

    /// The font size of the segment, for a primary at `size`.
    pub fn size(&self, size: f64) -> f64 {
        self.scale * size
    }

    /// The rise for a primary at `size`, in the same unit (points for PDF `Ts`; the screen
    /// offsets the segment by the same amount, upwards).
    pub fn rise(&self, size: f64) -> f64 {
        self.rise_em * size
    }
}

/// A line's height in ems of the primary: the primary's own line height, or taller when a
/// fallback segment (`(metrics, placement)`) reaches further, but no more than
/// [`MAX_LINE_GROWTH`] times the primary's.
pub fn line_height(primary: &VMetrics, segments: &[(VMetrics, Placement)]) -> f64 {
    let own = primary.line_height();
    let tallest = segments.iter().map(|(m, p)| m.extent() * p.scale).filter(|h| h.is_finite()).fold(own, f64::max);
    tallest.min(own * MAX_LINE_GROWTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fonts::{INTER, with_table};

    fn metrics(upem: u16, ascender: i16, descender: i16, ideo: (i16, i16)) -> VMetrics {
        VMetrics {
            units_per_em: upem,
            ascender,
            descender,
            line_gap: 0,
            win_ascent: 0,
            win_descent: 0,
            cap_height: None,
            ideo_bottom: ideo.0,
            ideo_top: ideo.1,
        }
    }

    #[test]
    fn a_fallback_rises_onto_the_primarys_centre_within_bounds() {
        let primary = metrics(1000, 880, -120, (-120, 880));
        let same = metrics(2048, 1802, -246, (-246, 1802));
        let p = Placement::fallback(&primary, true, &same);
        assert!(p.rise_em.abs() < 0.01 && (p.scale - 1.0).abs() < 0.01, "{p:?}");
        // A fallback drawn low is raised, but no further than the bound.
        let low = metrics(1000, 800, -200, (-200, 800));
        let p = Placement::fallback(&primary, true, &low);
        assert!(p.rise_em > 0.0 && p.rise_em <= MAX_RISE_EM, "{p:?}");
        let very_low = metrics(1000, 0, -1000, (-1000, 0));
        assert_eq!(Placement::fallback(&primary, true, &very_low).rise_em, MAX_RISE_EM);
        let very_high = metrics(1000, 2000, 1000, (1000, 2000));
        assert_eq!(Placement::fallback(&primary, true, &very_high).rise_em, -MAX_RISE_EM);
        // The same input gives the same rise in points for the screen and for PDF `Ts`.
        let p = Placement::fallback(&primary, true, &low);
        assert_eq!(p.rise(12.0), p.rise_em * 12.0);
        assert!(p.rise(24.0) > p.rise(12.0));
    }

    #[test]
    fn a_cjk_fallback_is_scaled_to_a_cjk_primary_within_bounds_and_not_to_latin() {
        let primary = metrics(1000, 880, -120, (-120, 880));
        let smaller = metrics(1000, 880, -120, (-70, 880 - 70 - 50));
        let p = Placement::fallback(&primary, true, &smaller);
        assert!(p.scale > 1.0 && p.scale <= SCALE_RANGE.1, "{p:?}");
        let tiny = metrics(1000, 300, -100, (-100, 300));
        assert_eq!(Placement::fallback(&primary, true, &tiny).scale, SCALE_RANGE.1);
        let huge = metrics(1000, 1800, -200, (-200, 1800));
        assert_eq!(Placement::fallback(&primary, true, &huge).scale, SCALE_RANGE.0);
        assert_eq!(Placement::fallback(&primary, false, &tiny).scale, 1.0, "a Latin primary scales nothing");
        let degenerate = metrics(1000, 0, 0, (0, 0));
        let p = Placement::fallback(&primary, true, &degenerate);
        assert!(p.scale.is_finite() && p.rise_em.is_finite(), "{p:?}");
    }

    #[test]
    fn a_line_grows_for_a_tall_fallback_but_only_so_far() {
        let primary = metrics(1000, 800, -200, (-120, 880));
        let short = (metrics(1000, 700, -100, (-100, 900)), Placement::NONE);
        assert_eq!(line_height(&primary, &[short]), primary.line_height());
        let taller = (metrics(1000, 900, -250, (-100, 900)), Placement::NONE);
        let h = line_height(&primary, &[taller]);
        assert!(h > primary.line_height() && h <= primary.line_height() * MAX_LINE_GROWTH);
        let towering = (metrics(1000, 3000, -1000, (-100, 900)), Placement::NONE);
        assert_eq!(line_height(&primary, &[towering]), primary.line_height() * MAX_LINE_GROWTH);
    }

    /// A `BASE` table with horizontal `ideo` and `idtp` baselines for `hani`.
    fn base_table(ideo: i16, idtp: i16) -> Vec<u8> {
        let words = |words: &[u16]| words.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
        // Version 1.0, horizontal axis at 8, no vertical axis; the axis: tag list at 4, script list at 14.
        let mut t = words(&[1, 0, 8, 0, 4, 14, 2]);
        t.extend_from_slice(b"ideoidtp");
        t.extend(words(&[1]));
        t.extend_from_slice(b"hani");
        // Its BaseScript at 8 from the list: base values at 6, no min/max, no language systems;
        // the values: default baseline 0, two coordinates at 8 and 12, each in format 1.
        t.extend(words(&[8, 6, 0, 0, 0, 2, 8, 12, 1, ideo as u16, 1, idtp as u16]));
        t
    }

    #[test]
    fn the_base_table_sets_the_ideographic_em_box() {
        let plain = VMetrics::read(&FontRef::new(INTER).unwrap()).unwrap();
        let upem = plain.units_per_em as i16;
        let (ideo, idtp) = (-upem / 8 - 7, upem - upem / 8 - 7);
        let bytes = with_table(INTER, b"BASE", base_table(ideo, idtp));
        let based = VMetrics::read(&FontRef::new(&bytes).unwrap()).unwrap();
        assert_eq!((based.ideo_bottom, based.ideo_top), (ideo, idtp));
        assert_ne!((plain.ideo_bottom, plain.ideo_top), (ideo, idtp), "without BASE it comes from OS/2");
        assert!((based.ideographic_height() - 1.0).abs() < 1e-9);
        // A box far from one em is not believed.
        let bytes = with_table(INTER, b"BASE", base_table(0, upem * 3));
        let odd = VMetrics::read(&FontRef::new(&bytes).unwrap()).unwrap();
        assert_eq!((odd.ideo_bottom, odd.ideo_top), (plain.ideo_bottom, plain.ideo_top));
    }
}
