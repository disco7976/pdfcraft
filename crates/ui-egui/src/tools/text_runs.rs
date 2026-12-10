//! What text being typed is shown in (spec §2.10, §2.12): the faces the writer draws it with, each
//! registered as a document face, and the same placement (rise and size) the writer gives a CJK
//! fallback, so what the editor shows while typing is what is saved.
//!
//! The runs come from the engine (`Document::added_text_runs`, `Document::editor_fallback_runs`),
//! which segments the text with the fallback chain's coverage only: no file is read, so it runs on
//! every keystroke, an input method's composition included. A face's bytes reach egui through
//! [`FacesCx::document_face`], whose load runs on the document-face queue, off the interface
//! thread; until a face is ready its run is drawn in the interface family and the editor asks for
//! another pass.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use craft::ui::fonts::{FaceBytes, FaceState};
use craft::ui::primitives::FacesCx;
use egui::{Color32, FontFamily, FontId};
use pdfcraft_fonts::FaceData;

/// The session's text faces ([`Session::text_faces`](pdfcraft_engine::Session::text_faces)): the
/// faces chosen for text and the fallbacks. Compared by identity.
#[derive(Clone, Default)]
pub(crate) struct SessionFaces(pub(crate) Option<Arc<pdfcraft_engine::text_fonts::TextFaces>>);

impl SessionFaces {
    /// The faces' generation: an answer from another one may be out of date.
    pub(crate) fn generation(&self) -> u64 {
        self.0.as_ref().map_or(0, |f| f.generation())
    }

    /// The faces as a resolver: the bundled ones when there is no session.
    pub(crate) fn resolver(&self) -> &dyn pdfcraft_fonts::FaceResolver {
        match self.0.as_deref() {
            Some(faces) => faces,
            None => &pdfcraft_fonts::BundledOnly,
        }
    }

    /// The faces Edit text draws what a page font lacks with, and the interface language's region.
    pub(crate) fn fallback(&self) -> pdfcraft_engine::FallbackFaces<'_> {
        pdfcraft_engine::FallbackFaces { faces: self.resolver(), region: self.0.as_ref().and_then(|f| f.region()) }
    }
}

impl PartialEq for SessionFaces {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

impl std::fmt::Debug for SessionFaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SessionFaces").field(&self.0.is_some()).finish()
    }
}

/// The families of the faces that are ready to draw, by [`face_key`].
pub(crate) type ReadyFaces = BTreeMap<String, FontFamily>;

/// The document-face key of `face`: its PostScript name, its index in a collection and its file's
/// length (names repeat across files, a subset's most of all).
pub(crate) fn face_key(face: &FaceData) -> String {
    format!("pc-face-{}-{}-{}", face.postscript, face.index, face.bytes.as_ref().len())
}

#[cfg(test)]
thread_local! {
    /// How many face loads ran on this thread: the interface thread's must stay at zero.
    pub(crate) static LOADS_HERE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The face loads that ran anywhere, for the test that they ran at all.
#[cfg(test)]
pub(crate) static LOADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The load of `face` for the document-face queue: its bytes as egui takes them. A bundled face's
/// compiled-in bytes are copied there, not on the interface thread.
fn load(face: Arc<FaceData>) -> impl FnOnce() -> Option<FaceBytes> + Send + 'static {
    move || {
        #[cfg(test)]
        {
            LOADS_HERE.with(|n| n.set(n.get() + 1));
            LOADS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let bytes: Arc<[u8]> = match &face.bytes {
            pdfcraft_fonts::FaceBytes::Shared(b) => Arc::clone(b),
            pdfcraft_fonts::FaceBytes::Static(b) => Arc::from(*b),
        };
        Some(FaceBytes::new(bytes, face.index))
    }
}

/// Ask for each of `faces` as a document face, and note in `ready` those that are ready to draw.
/// Whether `ready` changed: the text is laid out again then.
pub(crate) fn register<'a>(cx: &impl FacesCx, faces: impl IntoIterator<Item = &'a Arc<FaceData>>, ready: &mut ReadyFaces) -> bool {
    let mut changed = false;
    for face in faces {
        let key = face_key(face);
        if ready.contains_key(&key) {
            // Asked again so the registry keeps it as drawn.
            let _ = cx.document_face(&key, || load(Arc::clone(face)));
            continue;
        }
        if let FaceState::Ready(font) = cx.document_face(&key, || load(Arc::clone(face))) {
            ready.insert(key, font.family());
            changed = true;
        }
    }
    changed
}

/// A run of the text as the editor shows it: in a face's own family, or in the interface family
/// while the face loads (or when the writer uses a standard font); `scale` and `rise_em` are the
/// writer's placement of the run (font size factor, and rise in ems of the text's size).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShownRun {
    pub range: Range<usize>,
    pub family: Option<FontFamily>,
    pub scale: f32,
    pub rise_em: f32,
}

/// The runs of added text as the editor shows them, from the writer's runs.
pub(crate) fn added_runs(runs: &[pdfcraft_engine::AddedRun], ready: &ReadyFaces) -> Vec<ShownRun> {
    runs.iter()
        .map(|r| {
            let family = r.face.as_ref().and_then(|f| ready.get(&face_key(f))).cloned();
            // A run still in the interface family keeps the text's size and baseline.
            let (scale, rise_em) = if family.is_some() { (r.placement.scale as f32, r.placement.rise_em as f32) } else { (1.0, 0.0) };
            ShownRun { range: r.range.clone(), family, scale, rise_em }
        })
        .collect()
}

/// A text format for one section: `base` with the run's family and size.
fn format_of(base: &egui::TextFormat, run: Option<&ShownRun>) -> egui::TextFormat {
    let mut format = base.clone();
    if let Some(family) = run.and_then(|r| r.family.clone()) {
        format.font_id = FontId::new((base.font_id.size * run.map_or(1.0, |r| r.scale)).max(0.5), family);
        // A face's own outlines are what the writer draws: no synthetic slant.
        format.italics = false;
    }
    format
}

/// `text` (the bytes from `offset` of the text the runs are of) appended to `job` as sections in
/// `base` and the runs' faces: what no run covers (line breaks) is in `base`. Returns each new
/// section's rise in points.
pub(crate) fn append_runs(job: &mut egui::text::LayoutJob, text: &str, offset: usize, runs: &[ShownRun], base: &egui::TextFormat) -> Vec<f32> {
    let mut rises = Vec::new();
    let end = offset + text.len();
    let mut at = offset;
    let mut push = |job: &mut egui::text::LayoutJob, range: Range<usize>, run: Option<&ShownRun>| {
        if let Some(piece) = text.get(range.start - offset..range.end - offset).filter(|p| !p.is_empty()) {
            job.append(piece, 0.0, format_of(base, run));
            rises.push(run.filter(|r| r.family.is_some()).map_or(0.0, |r| r.rise_em * base.font_id.size));
        }
    };
    for run in runs.iter().filter(|r| r.range.end > offset && r.range.start < end && r.family.is_some()) {
        let (from, to) = (run.range.start.max(offset), run.range.end.min(end));
        if from > at {
            push(job, at..from, None);
        }
        push(job, from..to, Some(run));
        at = to;
    }
    if at < end {
        push(job, at..end, None);
    }
    rises
}

/// A job for `text` (from `offset` of the runs' text) in `font` and the runs' faces. Empty text is
/// one empty section in `font`, so its row is as tall as a line of it (as `LayoutJob::simple`
/// lays it out): an emptied text box keeps its height, and its bar stays below it.
pub(crate) fn runs_job(
    text: &str,
    offset: usize,
    runs: &[ShownRun],
    font: &FontId,
    color: Color32,
    letter_spacing: f32,
    wrap_width: f32,
) -> (egui::text::LayoutJob, Vec<f32>) {
    let base = egui::TextFormat { font_id: font.clone(), color, extra_letter_spacing: letter_spacing, ..Default::default() };
    let mut job = egui::text::LayoutJob::default();
    let mut rises = append_runs(&mut job, text, offset, runs, &base);
    if job.sections.is_empty() {
        job.append("", 0.0, base);
        rises.push(0.0);
    }
    job.wrap.max_width = (wrap_width - letter_spacing).max(0.0);
    (job, rises)
}

/// Put every glyph of each row on one baseline, raised by its section's rise (points, upwards),
/// as the writer sets a line: one baseline for every face, a CJK fallback raised by its `Ts`. egui
/// sets a section of another face on its own descent; the baseline kept is the one of the deepest
/// descent, so no glyph drops below its row. Glyphs, meshes and bounds move together.
pub(crate) fn share_baseline(galley: &mut Arc<egui::Galley>, rises: &[f32]) {
    if rises.len() < 2 && rises.iter().all(|r| *r == 0.0) {
        return;
    }
    // Each char's rise, from the section its byte is in (egui keeps a glyph's section to itself).
    let job = Arc::clone(&galley.job);
    let char_rises: Vec<f32> = job
        .text
        .char_indices()
        .map(|(at, _)| {
            job.sections.iter().position(|s| s.byte_range.start.0 <= at && at < s.byte_range.end.0).and_then(|i| rises.get(i)).copied().unwrap_or(0.0)
        })
        .collect();
    let g = Arc::make_mut(galley);
    let mut meshes = egui::Rect::NOTHING;
    let mut first = 0usize;
    for placed in &mut g.rows {
        let row = Arc::make_mut(&mut placed.row);
        let row_rises = char_rises.get(first..).unwrap_or_default();
        first = first.saturating_add(row.glyphs.len()).saturating_add(usize::from(placed.ends_with_newline));
        let base = row.glyphs.iter().map(|gl| gl.pos.y).fold(f32::INFINITY, f32::min);
        if base.is_finite() {
            for (i, glyph) in row.glyphs.iter_mut().enumerate() {
                let target = base - row_rises.get(i).copied().unwrap_or(0.0);
                let dy = target - glyph.pos.y;
                if dy == 0.0 {
                    continue;
                }
                glyph.pos.y = target;
                if !glyph.uv_rect.is_nothing() {
                    for vertex in row.visuals.mesh.vertices.iter_mut().skip(glyph.first_vertex as usize).take(4) {
                        vertex.pos.y += dy;
                    }
                }
            }
            row.visuals.mesh_bounds =
                row.visuals.mesh.vertices.iter().fold(egui::Rect::NOTHING, |r, v| r.union(egui::Rect::from_min_max(v.pos, v.pos)));
        }
        meshes = meshes.union(row.visuals.mesh_bounds.translate(placed.pos.to_vec2()));
    }
    g.mesh_bounds = meshes;
}

/// The faces an Edit text paragraph is shown in: each page font's own program by resource, the
/// fallback faces that are ready by [`face_key`], and what works out which characters take a
/// fallback (the document and the session's faces; none in a test that lays out source faces only).
#[derive(Clone, Default)]
pub(crate) struct EditorFaces<'a> {
    pub source: BTreeMap<String, craft::ui::fonts::FontRef>,
    pub fallback: ReadyFaces,
    pub doc: Option<&'a pdfcraft_engine::Document>,
    pub session: SessionFaces,
}

/// The runs of `text`, typed in `line`'s font on `page`, that Edit text draws from fallback
/// faces ([`pdfcraft_engine::Document::editor_fallback_runs`]). Kept in `ctx` for the last texts
/// asked for, so a pass that lays the paragraph out several times works them out once, and again
/// only when the text, its font or the session's faces change. Reads no file.
pub(crate) fn editor_fallback(
    ctx: &egui::Context,
    faces: &EditorFaces<'_>,
    page: usize,
    line: &pdfcraft_engine::TextLine,
    bold: bool,
    text: &str,
) -> Arc<Vec<pdfcraft_engine::EditorFallbackRun>> {
    type Key = (usize, String, String, bool, String, u64);
    type Kept = Vec<(Key, Arc<Vec<pdfcraft_engine::EditorFallbackRun>>)>;
    const KEPT: usize = 32;
    let Some(doc) = faces.doc else { return Arc::default() };
    let key: Key = (page, line.font.clone(), line.base_font.clone(), bold, text.to_owned(), faces.session.generation());
    let id = egui::Id::unique("pdfcraft-editor-fallback-runs");
    if let Some(runs) = ctx.data(|d| d.get_temp::<Arc<Kept>>(id)).and_then(|kept| kept.iter().find(|(k, _)| *k == key).map(|(_, r)| Arc::clone(r))) {
        return runs;
    }
    let runs = Arc::new(doc.editor_fallback_runs(page, &line.font, &line.base_font, bold, text, faces.session.fallback()));
    ctx.data_mut(|d| {
        let mut kept: Kept = d.get_temp::<Arc<Kept>>(id).map(|k| (*k).clone()).unwrap_or_default();
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((key, Arc::clone(&runs)));
        d.insert_temp(id, Arc::new(kept));
    });
    runs
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::ui::fonts::FontRef;
    use pdfcraft_fonts::FaceOrigin;

    /// A document-face registry that runs each load on a thread of its own, as the framework's
    /// queue does, and serves the face from the next call.
    #[derive(Default)]
    struct Queue {
        landed: std::sync::Mutex<BTreeMap<String, std::thread::JoinHandle<Option<FaceBytes>>>>,
    }

    impl FacesCx for Queue {
        fn document_face<L>(&self, key: &str, job: impl FnOnce() -> L) -> FaceState
        where
            L: FnOnce() -> Option<FaceBytes> + Send + 'static,
        {
            let mut landed = self.landed.lock().unwrap();
            match landed.get(key) {
                Some(handle) if handle.is_finished() => FaceState::Ready(FontRef::named(&format!("face:{key}"))),
                Some(_) => FaceState::Loading,
                None => {
                    landed.insert(key.to_owned(), std::thread::spawn(job()));
                    FaceState::Loading
                }
            }
        }

        fn document_face_bytes(&self, _: &str) -> Option<FaceBytes> {
            None
        }
    }

    fn face(postscript: &str, bytes: Vec<u8>) -> Arc<FaceData> {
        let mut f = FaceData::read(pdfcraft_fonts::FaceBytes::Shared(bytes.into()), 0, FaceOrigin::Installed).unwrap();
        f.postscript = postscript.into();
        Arc::new(f)
    }

    #[test]
    fn faces_load_off_the_interface_thread_and_draw_in_the_interface_family_until_then() {
        let han = face("TestHan-Regular", pdfcraft_fonts::testing::inter_as_han(pdfcraft_fonts::testing::INTER).unwrap());
        let bundled = Arc::new(FaceData::read(pdfcraft_fonts::FaceBytes::Static(pdfcraft_fonts::testing::INTER), 0, FaceOrigin::Bundled).unwrap());
        let cx = Queue::default();
        let mut ready = ReadyFaces::new();
        let before = LOADS.load(std::sync::atomic::Ordering::Relaxed);
        assert!(!register(&cx, [&han, &bundled], &mut ready), "nothing is ready in the pass that asks");
        let run = pdfcraft_engine::AddedRun {
            range: 0..3,
            slot: pdfcraft_fonts::FaceSlot::Fallback(0),
            face: Some(han.clone()),
            placement: pdfcraft_fonts::Placement { scale: 1.1, rise_em: 0.1 },
            why: Some(pdfcraft_fonts::SubstReason::MissingGlyph),
        };
        let shown = added_runs(std::slice::from_ref(&run), &ready);
        assert_eq!((shown[0].family.clone(), shown[0].scale, shown[0].rise_em), (None, 1.0, 0.0), "the interface family, unmoved, while it loads");
        for handle in std::mem::take(&mut *cx.landed.lock().unwrap()).into_values() {
            handle.join().unwrap();
        }
        assert_eq!(LOADS_HERE.with(std::cell::Cell::get), 0, "no face was loaded on the interface thread");
        assert!(LOADS.load(std::sync::atomic::Ordering::Relaxed) >= before + 2, "both faces were loaded");
    }

    #[test]
    fn empty_text_lays_out_a_row_as_tall_as_a_line_of_its_font() {
        let font = FontId::proportional(20.0);
        let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), egui::FontDefinitions::default());
        let mut fonts = fonts.with_pixels_per_point(1.0);
        let mut height = |text: &str| fonts.layout_job(runs_job(text, 0, &[], &font, Color32::BLACK, 0.0, f32::INFINITY).0).rect.height();
        let (empty, line) = (height(""), height("A"));
        assert!(line > 0.0 && (empty - line).abs() < 0.01, "empty {empty}, a line {line}");
    }

    #[test]
    fn a_raised_run_sits_its_rise_above_the_shared_baseline() {
        let runs = [
            ShownRun { range: 0..2, family: Some(FontFamily::Proportional), scale: 1.0, rise_em: 0.0 },
            ShownRun { range: 2..4, family: Some(FontFamily::Monospace), scale: 1.1, rise_em: 0.1 },
        ];
        let font = FontId::proportional(20.0);
        let (job, rises) = runs_job("ABCD", 0, &runs, &font, Color32::BLACK, 0.0, f32::INFINITY);
        assert_eq!(job.sections.len(), 2);
        assert!((job.sections[1].format.font_id.size - 22.0).abs() < 0.01, "sized as the writer sizes it");
        let mut fonts = egui::epaint::text::Fonts::new(egui::epaint::text::TextOptions::default(), egui::FontDefinitions::default());
        let mut galley = fonts.with_pixels_per_point(1.0).layout_job(job);
        share_baseline(&mut galley, &rises);
        let y = |c: char| galley.rows[0].glyphs.iter().find(|g| g.chr == c).unwrap().pos.y;
        assert!((y('A') - y('B')).abs() < 0.01);
        assert!((y('A') - y('C') - 2.0).abs() < 0.01, "{} {}", y('A'), y('C'));
    }
}
