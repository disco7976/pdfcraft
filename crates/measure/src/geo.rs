//! Geospatial viewports (ISO 32000-2 §12.10, geospatial features): a page area whose `/Measure`
//! has `/Subtype /GEO` maps its points to latitude and longitude. The map between them is fitted
//! from the registration points (`/GPTS` with `/LPTS`, or `/Bounds`) as an affine transform by
//! least squares, which matches the registration exactly for the usual three or four corner points
//! of a small area and is an approximation over a large one.

use pdfcraft_cos::{Dict, Document, Object, PdfString};
use serde::Serialize;

use crate::{MAX_VIEWPORTS, Point, Result, invalid, nums, page};

/// The most registration points read from one viewport.
const MAX_REGISTRATION: usize = 256;
/// Mean radius of the Earth in metres (IUGG), for great-circle distances.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// A latitude and longitude in degrees (north and east positive).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct LatLon {
    pub lat: f64,
    pub lon: f64,
}

impl LatLon {
    pub fn is_valid(self) -> bool {
        self.lat.is_finite() && self.lon.is_finite() && self.lat.abs() <= 90.0 && self.lon.abs() <= 180.0
    }
}

/// `[a, b, c, d, e, f]`: `out = (a·x + b·y + c, d·x + e·y + f)`.
type Affine = [f64; 6];

fn apply(m: &Affine, p: Point) -> Point {
    [m[0] * p[0] + m[1] * p[1] + m[2], m[3] * p[0] + m[4] * p[1] + m[5]]
}

fn invert(m: &Affine) -> Option<Affine> {
    let det = m[0] * m[4] - m[1] * m[3];
    if !det.is_finite() || det.abs() < 1e-18 {
        return None;
    }
    let (a, b, d, e) = (m[4] / det, -m[1] / det, -m[3] / det, m[0] / det);
    Some([a, b, -(a * m[2] + b * m[5]), d, e, -(d * m[2] + e * m[5])])
}

/// Solves the 3×3 system `m·x = v` by Cramer's rule.
fn solve3(m: [[f64; 3]; 3], v: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(m);
    if !d.is_finite() || d.abs() < 1e-24 {
        return None;
    }
    let mut out = [0.0; 3];
    for (col, slot) in out.iter_mut().enumerate() {
        let mut mc = m;
        for row in 0..3 {
            mc[row][col] = v[row];
        }
        *slot = det(mc) / d;
    }
    Some(out)
}

/// The affine map taking each `from` point to its `to` point, by least squares over three or more
/// pairs that are not all on one line.
fn fit(from: &[Point], to: &[Point]) -> Option<Affine> {
    if from.len() < 3 || from.len() != to.len() {
        return None;
    }
    // Centre the points so the normal equations stay well conditioned for page-sized numbers.
    let n = from.len() as f64;
    let cx = from.iter().map(|p| p[0]).sum::<f64>() / n;
    let cy = from.iter().map(|p| p[1]).sum::<f64>() / n;
    let mut m = [[0.0; 3]; 3];
    let (mut u, mut v) = ([0.0; 3], [0.0; 3]);
    for (p, q) in from.iter().zip(to) {
        let r = [p[0] - cx, p[1] - cy, 1.0];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += r[i] * r[j];
            }
            u[i] += r[i] * q[0];
            v[i] += r[i] * q[1];
        }
    }
    let a = solve3(m, u)?;
    let b = solve3(m, v)?;
    Some([a[0], a[1], a[2] - a[0] * cx - a[1] * cy, b[0], b[1], b[2] - b[0] * cx - b[1] * cy])
}

/// One geospatial area of a page.
#[derive(Clone, Debug, Serialize)]
pub struct GeoArea {
    /// The viewport's `/Name`, when it has one.
    pub name: String,
    /// The area in user space: `[x0, y0, x1, y1]`.
    pub bbox: [f64; 4],
    /// The coordinate system's name, from its WKT, or `EPSG:<code>`, or empty.
    pub system: String,
    /// The EPSG code of the coordinate system, when the file gives one.
    pub epsg: Option<i64>,
    /// The location of each corner of the area: lower left, upper left, upper right, lower right.
    pub corners: [LatLon; 4],
    #[serde(skip)]
    to_geo: Affine,
    #[serde(skip)]
    from_geo: Affine,
}

impl GeoArea {
    pub fn contains(&self, p: Point) -> bool {
        let b = self.bbox;
        p[0] >= b[0].min(b[2]) && p[0] <= b[0].max(b[2]) && p[1] >= b[1].min(b[3]) && p[1] <= b[1].max(b[3])
    }
    /// The location of a point of the page, in user space.
    pub fn locate(&self, p: Point) -> LatLon {
        let [lat, lon] = apply(&self.to_geo, p);
        LatLon { lat, lon }
    }
    /// The point of the page at a location, in user space; it can be outside the area.
    pub fn place(&self, at: LatLon) -> Point {
        apply(&self.from_geo, [at.lat, at.lon])
    }
}

/// The great-circle distance between two locations, in metres.
pub fn distance_m(a: LatLon, b: LatLon) -> f64 {
    let (p1, p2) = (a.lat.to_radians(), b.lat.to_radians());
    let dp = p2 - p1;
    let dl = (b.lon - a.lon).to_radians();
    let h = (dp / 2.0).sin().powi(2) + p1.cos() * p2.cos() * (dl / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin()
}

fn numbers(doc: &Document, o: Option<&Object>) -> Option<Vec<f64>> {
    let o = doc.resolve(o?);
    let a = o.as_array()?;
    if a.len() > MAX_REGISTRATION * 2 {
        return None;
    }
    let v: Option<Vec<f64>> = a.iter().map(|v| doc.resolve(v).as_f64()).collect();
    v.filter(|v| v.iter().all(|n| n.is_finite()))
}

fn pairs(v: &[f64]) -> Vec<Point> {
    v.chunks_exact(2).map(|c| [c[0], c[1]]).collect()
}

/// The name of a coordinate system from its WKT: the first quoted text, as in `GEOGCS["WGS 84", …]`.
fn wkt_name(wkt: &str) -> Option<String> {
    let start = wkt.find('"')? + 1;
    let len = wkt[start..].find('"')?;
    Some(wkt[start..start + len].to_string()).filter(|s| !s.is_empty())
}

/// Reads one viewport as a geospatial area; `None` when it is not one or cannot be used.
fn area(doc: &Document, viewport: &Dict) -> Option<GeoArea> {
    let bbox = numbers(doc, viewport.get(b"BBox")).filter(|b| b.len() == 4)?;
    let bbox = [bbox[0], bbox[1], bbox[2], bbox[3]];
    if bbox[2] == bbox[0] || bbox[3] == bbox[1] {
        return None;
    }
    let measure = doc.resolve(viewport.get(b"Measure")?);
    let m = measure.as_dict()?;
    if m.get(b"Subtype").map(|o| doc.resolve(o)).and_then(|o| o.as_name().map(<[u8]>::to_vec)).as_deref() != Some(b"GEO") {
        return None;
    }
    let geo = pairs(&numbers(doc, m.get(b"GPTS"))?);
    let bounds = numbers(doc, m.get(b"Bounds")).filter(|b| b.len() >= 6 && b.len() % 2 == 0);
    let unit_square = numbers(doc, m.get(b"LPTS")).or(bounds).unwrap_or_else(|| vec![0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0]);
    let unit_square = pairs(&unit_square);
    if geo.len() != unit_square.len() {
        return None;
    }
    // The registration points are fractions of the viewport's box, from its lower left corner.
    let (x0, y0) = (bbox[0].min(bbox[2]), bbox[1].min(bbox[3]));
    let (w, h) = ((bbox[2] - bbox[0]).abs(), (bbox[3] - bbox[1]).abs());
    let user: Vec<Point> = unit_square.iter().map(|p| [x0 + p[0] * w, y0 + p[1] * h]).collect();
    let to_geo = fit(&user, &geo)?;
    let from_geo = invert(&to_geo)?;
    let (mut system, mut epsg) = (String::new(), None);
    if let Some(gcs) = m.get(b"GCS").map(|o| doc.resolve(o)).and_then(|o| o.as_dict().cloned()) {
        epsg = gcs.get(b"EPSG").and_then(|o| doc.resolve(o).as_int());
        system = gcs
            .get(b"WKT")
            .and_then(|o| doc.resolve(o).as_string().map(PdfString::to_text))
            .and_then(|w| wkt_name(&w))
            .or_else(|| epsg.map(|c| format!("EPSG:{c}")))
            .unwrap_or_default();
    }
    let name = viewport.get(b"Name").and_then(|o| doc.resolve(o).as_string().map(PdfString::to_text)).unwrap_or_default();
    let corner = |p: Point| {
        let [lat, lon] = apply(&to_geo, p);
        LatLon { lat, lon }
    };
    let (x1, y1) = (x0 + w, y0 + h);
    let corners = [corner([x0, y0]), corner([x0, y1]), corner([x1, y1]), corner([x1, y0])];
    if !corners.iter().all(|c| c.lat.is_finite() && c.lon.is_finite()) {
        return None;
    }
    Some(GeoArea { name, bbox, system, epsg, corners, to_geo, from_geo })
}

/// The geospatial areas of a page, last drawn first (the one that wins where they overlap).
pub fn areas(doc: &Document, page_index: usize) -> Result<Vec<GeoArea>> {
    let p = page(doc, page_index)?;
    let Some(vp) = p.dict.get(b"VP") else { return Ok(Vec::new()) };
    let vp = doc.resolve(vp);
    let Some(list) = vp.as_array() else { return Ok(Vec::new()) };
    Ok(list.iter().rev().take(MAX_VIEWPORTS).filter_map(|v| doc.resolve(v).as_dict().and_then(|d| area(doc, d))).collect())
}

/// The location of a point of a page, from the last geospatial area that holds it.
pub fn locate(doc: &Document, page_index: usize, at: Point) -> Result<Option<LatLon>> {
    Ok(areas(doc, page_index)?.iter().find(|a| a.contains(at)).map(|a| a.locate(at)))
}

/// The first page and point, in user space, inside a geospatial area that covers `at`.
pub fn find(doc: &Document, at: LatLon) -> Result<Option<(usize, Point)>> {
    if !at.is_valid() {
        return Err(invalid("a latitude is between -90 and 90 degrees and a longitude between -180 and 180"));
    }
    for index in 0..pdfcraft_model::pages(doc).len() {
        for a in areas(doc, index)? {
            let p = a.place(at);
            if a.contains(p) {
                return Ok(Some((index, p)));
            }
        }
    }
    Ok(None)
}

/// The WKT of WGS 84, the system [`georeference`] writes.
const WGS84_WKT: &str =
    "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]],PRIMEM[\"Greenwich\",0],UNIT[\"degree\",0.0174532925199433]]";

/// Marks a rectangle of a page as a map whose lower left corner is at `lower_left` and whose upper
/// right corner is at `upper_right` (WGS 84, north up). Existing viewports are kept.
pub fn georeference(doc: &mut Document, page_index: usize, bbox: [f64; 4], name: &str, lower_left: LatLon, upper_right: LatLon) -> Result<()> {
    crate::check_points(&[[bbox[0], bbox[1]], [bbox[2], bbox[3]]])?;
    if bbox[2] <= bbox[0] || bbox[3] <= bbox[1] || name.len() > 256 {
        return Err(invalid("a map area needs a positive rectangle and a name of at most 256 bytes"));
    }
    if !lower_left.is_valid() || !upper_right.is_valid() || lower_left.lat >= upper_right.lat || lower_left.lon == upper_right.lon {
        return Err(invalid("the upper right corner must be north of the lower left one, at another longitude"));
    }
    let p = page(doc, page_index)?;
    let vp = p.dict.get(b"VP");
    let mut list = match vp {
        Some(o) => doc.resolve(o).as_array().cloned().ok_or_else(|| invalid("invalid page viewports"))?,
        None => Vec::new(),
    };
    if list.len() >= MAX_VIEWPORTS {
        return Err(invalid("page has too many measurement viewports"));
    }
    let (s, w, n, e) = (lower_left.lat, lower_left.lon, upper_right.lat, upper_right.lon);
    let mut gcs = Dict::new();
    gcs.set(b"Type".to_vec(), Object::name("GEOGCS"));
    gcs.set(b"EPSG".to_vec(), Object::Int(4326));
    gcs.set(b"WKT".to_vec(), PdfString::text(WGS84_WKT));
    let mut m = Dict::new();
    m.set(b"Type".to_vec(), Object::name("Measure"));
    m.set(b"Subtype".to_vec(), Object::name("GEO"));
    m.set(b"Bounds".to_vec(), nums([0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0]));
    // Corners in the order of /Bounds: lower left, upper left, upper right, lower right.
    m.set(b"GPTS".to_vec(), nums([s, w, n, w, n, e, s, e]));
    m.set(b"LPTS".to_vec(), nums([0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 0.0]));
    m.set(b"GCS".to_vec(), Object::Dict(gcs));
    m.set(b"PDU".to_vec(), Object::Array(vec![Object::name("KM"), Object::name("SQKM"), Object::name("DEG")]));
    let mut d = Dict::new();
    d.set(b"Type".to_vec(), Object::name("Viewport"));
    d.set(b"BBox".to_vec(), nums(bbox));
    if !name.is_empty() {
        d.set(b"Name".to_vec(), PdfString::text(name));
    }
    d.set(b"Measure".to_vec(), Object::Dict(m));
    list.push(Object::Dict(d));
    match vp.and_then(Object::as_ref) {
        Some(r) => doc.set(r, Object::Array(list)),
        None => doc.update_dict(p.obj, |d| d.set(b"VP".to_vec(), Object::Array(list))).map_err(|e| invalid(&e.to_string()))?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        let pdf = pdfcraft_testkit::Pdf::new()
            .obj("<< /Type /Catalog /Pages 2 0 R >>")
            .obj("<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 612 792] >>")
            .obj("<< /Type /Page /Parent 2 0 R >>");
        Document::open(std::sync::Arc::new(pdf.build())).expect("opens")
    }

    #[test]
    fn a_marked_map_area_maps_points_both_ways() {
        let mut d = doc();
        let (sw, ne) = (LatLon { lat: 25.0, lon: 121.4 }, LatLon { lat: 25.2, lon: 121.7 });
        georeference(&mut d, 0, [100.0, 100.0, 500.0, 700.0], "Taipei", sw, ne).expect("marks the area");
        let areas = areas(&d, 0).expect("reads the areas");
        let a = areas.first().expect("one area");
        let middle = a.locate([300.0, 400.0]);
        assert!(middle.lat > sw.lat && middle.lat < ne.lat && middle.lon > sw.lon && middle.lon < ne.lon);
        let back = a.place(middle);
        assert!((back[0] - 300.0).abs() < 1e-6 && (back[1] - 400.0).abs() < 1e-6);
        // North is up: a point higher on the page is further north.
        assert!(a.locate([300.0, 600.0]).lat > middle.lat);
        let (page, at) = find(&d, middle).expect("searches").expect("finds the place");
        assert!(page == 0 && a.contains(at));
        assert!(find(&d, LatLon { lat: 0.0, lon: 0.0 }).expect("searches").is_none());
        assert!(locate(&d, 0, [50.0, 50.0]).expect("reads").is_none());
    }

    #[test]
    fn distances_grow_with_separation() {
        let a = LatLon { lat: 25.0, lon: 121.5 };
        let near = LatLon { lat: 25.01, lon: 121.5 };
        let far = LatLon { lat: 25.1, lon: 121.5 };
        assert!(distance_m(a, near) > 0.0 && distance_m(a, far) > distance_m(a, near) * 5.0);
    }
}
