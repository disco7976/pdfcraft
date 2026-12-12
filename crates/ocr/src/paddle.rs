//! The PaddleOCR engine: PP-OCRv6's small detection and recognition models (PaddlePaddle,
//! Apache-2.0), run in-process by rten. It reads Traditional and Simplified Chinese and the Latin
//! alphabet with the same models, offline.
//!
//! Detection marks the pixels that belong to text ([`PaddleOcr::detect`]); each connected region,
//! grown back to the full height of its line, is cut out upright ([`Strip`]) and read as a whole
//! line ([`PaddleOcr::read`]), whose characters are then put back on the page by their position
//! along it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rten_imageproc::{PointF, RetrievalMode, RotatedRect, Vec2, find_contours};
use rten_tensor::prelude::*;
use rten_tensor::{NdTensor, NdTensorView};

use crate::{LANGUAGES, Line, Models, OcrError, OcrImage, RecognizeOptions, Recognizer, Word};

/// This engine's [`Recognizer::id`].
pub const ID: &str = "paddle";

/// The model files, as named in ATTRIBUTION.toml; the characters the recogniser knows are listed
/// in the settings file published with it.
pub const DETECTION_MODEL: &str = "ppocr-v6-small-det.onnx";
pub const RECOGNITION_MODEL: &str = "ppocr-v6-small-rec.onnx";
pub const RECOGNITION_SETTINGS: &str = "ppocr-v6-small-rec.yml";

/// A page whose longer side is over this many pixels is shrunk to it to find the lines (they are
/// still read at full resolution).
const DETECT_SIDE: u32 = 1600;
/// The detector works on blocks of this many pixels.
const BLOCK: u32 = 32;
/// How likely a pixel, and a whole line on average, must be text to count.
const PIXEL_SCORE: f32 = 0.3;
const LINE_SCORE: f32 = 0.6;
/// The detector marks the core of a line; the line is this much larger (area over perimeter).
const GROW: f32 = 1.5;
/// The most paper above the letters, and again below them, as a share of a line image's height: the
/// recogniser wants some, a word's box on the page does not.
const MAX_MARGIN: f32 = 0.35;
/// The most lines read on a page, against a page of noise.
const MAX_LINES: usize = 3000;
/// The height of the line images the recogniser reads, and the widest it is given.
const STRIP_HEIGHT: usize = 48;
const MAX_STRIP_WIDTH: usize = 3200;
/// A line read with less certainty than this on average may be upside down: it is read that way
/// too, and the surer reading kept.
const UPRIGHT_SCORE: f32 = 0.75;
/// The most threads that read lines at once.
const MAX_READERS: usize = 8;

/// Where the engine's files are.
#[derive(Clone, Debug, PartialEq)]
pub struct PaddleModels {
    detection: PathBuf,
    recognition: PathBuf,
    settings: PathBuf,
}

impl PaddleModels {
    pub fn in_dir(dir: &Path) -> Option<PaddleModels> {
        let m =
            PaddleModels { detection: dir.join(DETECTION_MODEL), recognition: dir.join(RECOGNITION_MODEL), settings: dir.join(RECOGNITION_SETTINGS) };
        (m.detection.is_file() && m.recognition.is_file() && m.settings.is_file()).then_some(m)
    }

    /// The first complete set in [`Models::search_dirs`].
    pub fn find() -> Option<PaddleModels> {
        Models::search_dirs().iter().find_map(|d| Self::in_dir(d))
    }
}

/// A loaded engine. Loading takes a moment; keep one and reuse it.
pub struct PaddleOcr {
    detection: rten::Model,
    recognition: rten::Model,
    /// The character of each recogniser class after the first, which stands for "no character".
    characters: Vec<char>,
    /// One single-threaded pool per reader: short lines gain more from being read side by side
    /// than from many threads sharing one line.
    readers: Vec<Arc<rten::ThreadPool>>,
}

fn fail(e: impl std::fmt::Display) -> OcrError {
    OcrError::Recognize(e.to_string())
}

/// The `character_dict` list of the recogniser's settings file: one character an item, quoted
/// where YAML needs it. The models add a space after the listed ones.
fn characters(settings: &str) -> Vec<char> {
    let items = settings.lines().skip_while(|l| l.trim() != "character_dict:").skip(1).map_while(|l| l.strip_prefix("  - "));
    items
        .filter_map(|item| {
            let quoted = |q: char| item.strip_prefix(q).and_then(|s| s.strip_suffix(q)).filter(|s| !s.is_empty());
            quoted('\'').or_else(|| quoted('"')).unwrap_or(item).chars().next()
        })
        .chain([' '])
        .collect()
}

impl PaddleOcr {
    pub fn load(models: &PaddleModels) -> Result<PaddleOcr, OcrError> {
        let failed = |p: &Path, e: &dyn std::fmt::Display| OcrError::Load(p.display().to_string(), e.to_string());
        let load = |p: &Path| rten::Model::load_file(p).map_err(|e| failed(p, &e));
        let settings = std::fs::read_to_string(&models.settings).map_err(|e| failed(&models.settings, &e))?;
        let count = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, MAX_READERS);
        Ok(PaddleOcr {
            detection: load(&models.detection)?,
            recognition: load(&models.recognition)?,
            characters: characters(&settings),
            readers: (0..count).map(|_| Arc::new(rten::ThreadPool::with_num_threads(1))).collect(),
        })
    }

    /// Load the models found by [`PaddleModels::find`].
    pub fn find() -> Result<PaddleOcr, OcrError> {
        Self::load(&PaddleModels::find().ok_or(OcrError::NoModels)?)
    }

    /// The lines of text on the page, in page pixels.
    fn detect(&self, image: &OcrImage) -> Result<Vec<RotatedRect>, OcrError> {
        let (width, height) = (image.width(), image.height());
        let shrink = (DETECT_SIDE as f32 / width.max(height) as f32).min(1.0);
        let side = |v: u32| (((v as f32 * shrink / BLOCK as f32).round() as u32).max(1) * BLOCK) as usize;
        let (w, h) = (side(width), side(height));
        let pixels = shrunk(image, w, h);
        // Blue, green, red: the order the models were trained on.
        let mut input = Vec::with_capacity(3 * w * h);
        for (channel, mean, deviation) in [(2, 0.485, 0.229), (1, 0.456, 0.224), (0, 0.406, 0.225)] {
            input.extend(pixels.iter().map(|p| (p[channel] / 255.0 - mean) / deviation));
        }
        let input = NdTensor::from_data([1, 3, h, w], input);
        let output = self.detection.run_one(input.view().into(), None).map_err(fail)?;
        let scores: NdTensor<f32, 4> = output.try_into().map_err(fail)?;
        if scores.shape() != [1, 1, h, w] {
            return Err(fail("the detection model returned an unexpected size"));
        }
        let scores = scores.slice((0, 0));
        let (sx, sy) = (width as f32 / w as f32, height as f32 / h as f32);
        let mask = scores.map(|s| *s > PIXEL_SCORE);
        let mut lines = Vec::new();
        for outline in find_contours(mask.view(), RetrievalMode::External).iter().take(MAX_LINES) {
            let Some(core) = smallest_rect(outline.iter().map(|p| [i64::from(p.x), i64::from(p.y)]).collect()) else { continue };
            // The outline runs through the centres of the edge pixels.
            let (cw, ch) = (core.width() + 1.0, core.height() + 1.0);
            if cw.min(ch) < 3.0 || mean_score(&scores, &core) < LINE_SCORE {
                continue;
            }
            let grow = cw * ch * GROW / (cw + ch);
            let line = RotatedRect::new(core.center(), core.up_axis(), cw + grow, ch + grow);
            // Back to page pixels; the two axes shrink by nearly the same amount.
            let c = line.center();
            let up = line.up_axis();
            let scale = |v: Vec2| ((v.x * sx).powi(2) + (v.y * sy).powi(2)).sqrt();
            let across = Vec2::from_yx(-up.x, up.y);
            lines.push(RotatedRect::new(
                PointF::from_yx((c.y + 0.5) * sy, (c.x + 0.5) * sx),
                Vec2::from_yx(up.y * sy, up.x * sx),
                line.width() * scale(across),
                line.height() * scale(up),
            ));
        }
        Ok(lines)
    }

    /// The characters on one line image with where each begins and ends along it (0 to 1), and
    /// how sure the model is, 0 to 1.
    fn read(&self, strip: &[[f32; 3]], width: usize, reader: &Arc<rten::ThreadPool>) -> Result<Vec<Read>, OcrError> {
        let mut input = Vec::with_capacity(3 * strip.len());
        for channel in [2, 1, 0] {
            input.extend(strip.iter().map(|p| p[channel] / 127.5 - 1.0));
        }
        let input = NdTensor::from_data([1, 3, STRIP_HEIGHT, width], input);
        let options = rten::RunOptions::default().with_thread_pool(Some(reader.clone()));
        let output = self.recognition.run_one(input.view().into(), Some(options)).map_err(fail)?;
        let classes: NdTensor<f32, 3> = output.try_into().map_err(fail)?;
        let [_, steps, count] = classes.shape();
        if count != self.characters.len() + 1 {
            return Err(fail("the recognition model and its character list do not match"));
        }
        let mut out: Vec<Read> = Vec::new();
        let mut last = 0;
        for step in 0..steps {
            let row = classes.slice((0, step));
            let (class, sure) = row.iter().copied().enumerate().fold((0, f32::MIN), |best, at| if at.1 > best.1 { at } else { best });
            let (from, to) = (step as f32 / steps as f32, (step + 1) as f32 / steps as f32);
            if class != 0 && class == last {
                if let Some(r) = out.last_mut() {
                    r.to = to;
                    r.sure = r.sure.max(sure);
                }
            } else if let Some(c) = class.checked_sub(1).and_then(|c| self.characters.get(c)) {
                out.push(Read { text: *c, from, to, sure });
            }
            last = class;
        }
        Ok(out)
    }

    /// One line of the page, with the way it turned out to lie; `None` if nothing is written there.
    fn line(&self, rect: &RotatedRect, image: &OcrImage, reader: &Arc<rten::ThreadPool>) -> Result<Option<Found>, OcrError> {
        let mut strip = Strip::new(rect);
        let (mut pixels, width) = strip.cut(image);
        let mut read = self.read(&pixels, width, reader)?;
        if certainty(&read) < UPRIGHT_SCORE {
            pixels.reverse();
            let turned = self.read(&pixels, width, reader)?;
            if certainty(&turned) > certainty(&read) {
                (read, strip) = (turned, strip.turned());
            }
        }
        Ok(Found::new(&read, strip, &pixels, image))
    }

    /// A line lying against most of the page was probably read upside down without the model
    /// noticing: the other way round wins where it reads more surely.
    fn turn_stray_lines(&self, lines: &mut [Found], image: &OcrImage) -> Result<(), OcrError> {
        let (way, weight) = main_way(lines);
        let Some(reader) = self.readers.first() else { return Ok(()) };
        let against = |l: &Found| -dot(l.strip.along, AXES[way]);
        if lines.iter().map(|l| against(l).max(0.0)).sum::<f32>() * 2.0 > weight {
            return Ok(()); // no clear direction
        }
        for line in lines.iter_mut().filter(|l| against(l) > 0.0) {
            let strip = line.strip.turned();
            let (pixels, width) = strip.cut(image);
            let read = self.read(&pixels, width, reader)?;
            if certainty(&read) > line.sure
                && let Some(turned) = Found::new(&read, strip, &pixels, image)
            {
                *line = turned;
            }
        }
        Ok(())
    }
}

/// A line read on the page, the way it lies, and how sure the reading is, 0 to 1.
struct Found {
    line: Line,
    strip: Strip,
    sure: f32,
}

impl Found {
    /// `pixels` is the line image that was read.
    fn new(read: &[Read], strip: Strip, pixels: &[[f32; 3]], image: &OcrImage) -> Option<Found> {
        let ink = ink(pixels);
        let words: Vec<Word> = words(read)
            .into_iter()
            .map(|(text, from, to, sure)| Word::new(text, strip.part(from, to, ink, image), ID).with_confidence(sure * 100.0))
            .collect();
        (!words.is_empty()).then(|| Found { line: Line { words }, strip, sure: certainty(read) })
    }
}

/// The four ways text can lie: to the right, down, to the left, up.
const AXES: [[f32; 2]; 4] = [[1.0, 0.0], [0.0, 1.0], [-1.0, 0.0], [0.0, -1.0]];

fn dot(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

/// Which of [`AXES`] most of the text follows, and how much of it, in pixels along it.
fn main_way(lines: &[Found]) -> (usize, f32) {
    let length = |way: usize| lines.iter().map(|l| dot(l.strip.along, AXES[way]).max(0.0)).sum::<f32>();
    (0..4).map(|way| (way, length(way))).fold((0, 0.0), |best, at| if at.1 > best.1 { at } else { best })
}

/// How sure the model was of a reading on average; 0 for an empty one.
fn certainty(read: &[Read]) -> f32 {
    read.iter().map(|r| r.sure).sum::<f32>() / read.len().max(1) as f32
}

/// One character read on a line image.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Read {
    text: char,
    from: f32,
    to: f32,
    sure: f32,
}

/// The smallest rectangle around `points` (x, y), in any direction; `None` for points on one line.
/// rten-imageproc has this too, but its hull compares rounded angles and loses corners of outlines
/// as long as a line of text, which came out 2 pixels high.
fn smallest_rect(mut points: Vec<[i64; 2]>) -> Option<RotatedRect> {
    let turn = |a: [i64; 2], b: [i64; 2], c: [i64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    points.sort_unstable();
    points.dedup();
    let chain = |points: &mut dyn Iterator<Item = [i64; 2]>| {
        let mut out: Vec<[i64; 2]> = Vec::new();
        for p in points {
            while let [.., a, b] = out[..]
                && turn(a, b, p) <= 0
            {
                out.pop();
            }
            out.push(p);
        }
        out.pop();
        out
    };
    let mut hull = chain(&mut points.iter().copied());
    hull.extend(chain(&mut points.iter().rev().copied()));
    if hull.len() < 3 {
        return None;
    }
    let mut best: Option<(f32, RotatedRect)> = None;
    for (a, b) in hull.iter().zip(hull.iter().cycle().skip(1)) {
        let (dx, dy) = ((b[0] - a[0]) as f32, (b[1] - a[1]) as f32);
        let length = dx.hypot(dy);
        let (dx, dy) = (dx / length, dy / length);
        let bounds = hull.iter().fold([f32::MAX, f32::MIN, f32::MAX, f32::MIN], |m, p| {
            let (x, y) = ((p[0] - a[0]) as f32, (p[1] - a[1]) as f32);
            let (along, across) = (x * dx + y * dy, y * dx - x * dy);
            [m[0].min(along), m[1].max(along), m[2].min(across), m[3].max(across)]
        });
        let (width, height) = (bounds[1] - bounds[0], bounds[3] - bounds[2]);
        if best.as_ref().is_none_or(|(area, _)| width * height < *area) {
            let (u, v) = ((bounds[0] + bounds[1]) / 2.0, (bounds[2] + bounds[3]) / 2.0);
            let centre = PointF::from_yx(a[1] as f32 + u * dy + v * dx, a[0] as f32 + u * dx - v * dy);
            best = Some((width * height, RotatedRect::new(centre, Vec2::from_yx(dx, -dy), width, height)));
        }
    }
    best.map(|(_, rect)| rect)
}

/// Where the letters begin and end down a line image, 0 to 1: the rows at its edges whose colours
/// hardly change are paper.
fn ink(pixels: &[[f32; 3]]) -> (f32, f32) {
    let range = |row: &[[f32; 3]]| {
        let (lo, hi) = row.iter().map(|p| p.iter().sum::<f32>()).fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(v), h.max(v)));
        hi - lo
    };
    let enough = range(pixels) * 0.35;
    let rows: Vec<bool> = pixels.chunks((pixels.len() / STRIP_HEIGHT).max(1)).map(|row| range(row) > enough).collect();
    let most = (STRIP_HEIGHT as f32 * MAX_MARGIN) as usize;
    let paper = |rows: &mut dyn Iterator<Item = &bool>| rows.take(most).take_while(|ink| !**ink).count() as f32 / STRIP_HEIGHT as f32;
    (paper(&mut rows.iter()), 1.0 - paper(&mut rows.iter().rev()))
}

/// The average score inside `rect`.
fn mean_score(scores: &NdTensorView<f32, 2>, rect: &RotatedRect) -> f32 {
    let [rows, cols] = scores.shape();
    let corners = rect.corners();
    let span = |v: [f32; 4], end: usize| {
        let (lo, hi) = v.iter().fold((f32::MAX, f32::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
        (lo.floor().max(0.0) as usize, (hi.ceil().max(0.0) as usize + 1).min(end))
    };
    let (top, bottom) = span(corners.map(|c| c.y), rows);
    let (left, right) = span(corners.map(|c| c.x), cols);
    let (mut sum, mut n) = (0.0, 0u32);
    for y in top..bottom {
        for x in left..right {
            if rect.contains(PointF::from_yx(y as f32, x as f32)) {
                sum += scores[[y, x]];
                n += 1;
            }
        }
    }
    if n == 0 { 0.0 } else { sum / n as f32 }
}

/// The page at `w` × `h` pixels, each the average of the pixels it covers, as red, green, blue.
fn shrunk(image: &OcrImage, w: usize, h: usize) -> Vec<[f32; 3]> {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let span = |at: usize, of: usize, whole: usize| {
        let from = (at * whole / of).min(whole - 1);
        (from, ((at + 1) * whole).div_ceil(of).clamp(from + 1, whole))
    };
    let columns: Vec<(usize, usize)> = (0..w).map(|x| span(x, w, width)).collect();
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        let (top, bottom) = span(y, h, height);
        for &(left, right) in &columns {
            let mut sum = [0u32; 3];
            for row in top..bottom {
                let line = image.rgba().get((row * width + left) * 4..(row * width + right) * 4).unwrap_or_default();
                for p in line.as_chunks::<4>().0 {
                    for (s, v) in sum.iter_mut().zip(p) {
                        *s += u32::from(*v);
                    }
                }
            }
            let n = ((bottom - top) * (right - left)) as f32;
            out.push(sum.map(|s| s as f32 / n));
        }
    }
    out
}

/// A line of the page laid out upright: its top left corner, and the vectors along its reading
/// direction and down its side, in page pixels.
#[derive(Clone, Copy, Debug)]
struct Strip {
    origin: [f32; 2],
    along: [f32; 2],
    down: [f32; 2],
}

impl Strip {
    /// `rect` read left to right, or top to bottom when it stands upright.
    fn new(rect: &RotatedRect) -> Strip {
        let (centre, up) = (rect.center(), rect.up_axis());
        // The rectangle's two axes with their lengths; `up` may be any of the four directions.
        let a = ([up.x, up.y], rect.height());
        let b = ([-up.y, up.x], rect.width());
        let (level, steep) = if a.0[0].abs() >= a.0[1].abs() { (a, b) } else { (b, a) };
        let sign = |v: [f32; 2], s: f32| if s < 0.0 { [-v[0], -v[1]] } else { v };
        let right = (sign(level.0, level.0[0]), level.1);
        let below = (sign(steep.0, steep.0[1]), steep.1);
        // A column: its letters lie on their side, reading downwards.
        let (along, down) = if below.1 >= 1.5 * right.1 { (below, (right.0.map(|v| -v), right.1)) } else { (right, below) };
        let scaled = |(v, l): ([f32; 2], f32)| [v[0] * l, v[1] * l];
        let (along, down) = (scaled(along), scaled(down));
        let origin = [centre.x - (along[0] + down[0]) / 2.0, centre.y - (along[1] + down[1]) / 2.0];
        Strip { origin, along, down }
    }

    /// The same line read from its other end.
    fn turned(&self) -> Strip {
        Strip { origin: self.point(1.0, 1.0), along: self.along.map(|v| -v), down: self.down.map(|v| -v) }
    }

    fn point(&self, u: f32, v: f32) -> [f32; 2] {
        [self.origin[0] + self.along[0] * u + self.down[0] * v, self.origin[1] + self.along[1] * u + self.down[1] * v]
    }

    fn size(&self) -> (f32, f32) {
        (self.along[0].hypot(self.along[1]), self.down[0].hypot(self.down[1]))
    }

    /// The line image the recogniser reads, and its width.
    fn cut(&self, image: &OcrImage) -> (Vec<[f32; 3]>, usize) {
        let (length, height) = self.size();
        let width = ((length / height.max(1.0) * STRIP_HEIGHT as f32).round() as usize).clamp(STRIP_HEIGHT / 3, MAX_STRIP_WIDTH);
        // Each pixel averages enough samples that fine strokes survive the shrinking.
        let samples = ((height / STRIP_HEIGHT as f32).round() as usize).clamp(1, 6);
        let part = 1.0 / samples as f32;
        let mut out = Vec::with_capacity(width * STRIP_HEIGHT);
        for y in 0..STRIP_HEIGHT {
            for x in 0..width {
                let mut sum = [0.0; 3];
                for sy in 0..samples {
                    for sx in 0..samples {
                        let u = (x as f32 + (sx as f32 + 0.5) * part) / width as f32;
                        let v = (y as f32 + (sy as f32 + 0.5) * part) / STRIP_HEIGHT as f32;
                        let p = self.point(u, v);
                        for (s, c) in sum.iter_mut().zip(sample(image, p[0] - 0.5, p[1] - 0.5)) {
                            *s += c;
                        }
                    }
                }
                out.push(sum.map(|s| s * part * part));
            }
        }
        (out, width)
    }

    /// The box around the part of the line from `from` to `to` (0 to 1 along it), and from `ink.0` to
    /// `ink.1` down it.
    fn part(&self, from: f32, to: f32, ink: (f32, f32), image: &OcrImage) -> [f32; 4] {
        let corners = [self.point(from, ink.0), self.point(to, ink.0), self.point(from, ink.1), self.point(to, ink.1)];
        let bound = |axis: usize, end: u32| {
            let (lo, hi) = corners.iter().fold((f32::MAX, f32::MIN), |(l, h), c| (l.min(c[axis]), h.max(c[axis])));
            (lo.clamp(0.0, end as f32), hi.clamp(0.0, end as f32))
        };
        let ((l, r), (t, b)) = (bound(0, image.width()), bound(1, image.height()));
        [l, t, r, b]
    }
}

/// The colour at (`x`, `y`), mixed from the four pixels around it; the edges go on outside.
fn sample(image: &OcrImage, x: f32, y: f32) -> [f32; 3] {
    let (width, height) = (image.width() as usize, image.height() as usize);
    let (x, y) = (x.clamp(0.0, (width - 1) as f32), y.clamp(0.0, (height - 1) as f32));
    let (x0, y0) = (x as usize, y as usize);
    let (x1, y1) = ((x0 + 1).min(width - 1), (y0 + 1).min(height - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |x: usize, y: usize| image.rgba().get((y * width + x) * 4..).and_then(|p| p.first_chunk::<3>()).map_or([255.0; 3], |p| p.map(f32::from));
    let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    [0, 1, 2].map(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fy) + (c[i] * (1.0 - fx) + d[i] * fx) * fy)
}

/// The words of a line read as `read`, split at its spaces, each with its part of the line.
/// A word runs halfway to its neighbours' characters, or to the space beside it. At the line's ends
/// it runs one character's pitch past the last one, so a box drawn there is not part of it.
fn words(read: &[Read]) -> Vec<(String, f32, f32, f32)> {
    let pitch = match read {
        [first, .., last] => (last.to - first.from) / (read.len() - 1) as f32,
        _ => 1.0,
    };
    let edge = |i: usize| match (i.checked_sub(1).and_then(|b| read.get(b)), read.get(i)) {
        (Some(a), Some(b)) => (a.to + b.from) / 2.0,
        (None, Some(first)) => (first.from - pitch).max(0.0),
        (Some(last), None) => (last.to + pitch).min(1.0),
        (None, None) => 0.0,
    };
    let mut out = Vec::new();
    let mut start = 0;
    for end in 0..=read.len() {
        if read.get(end).is_some_and(|r| !r.text.is_whitespace()) {
            continue;
        }
        if let Some(word) = read.get(start..end).filter(|w| !w.is_empty()) {
            let sure = word.iter().map(|r| r.sure).sum::<f32>() / word.len() as f32;
            out.push((word.iter().map(|r| r.text).collect(), edge(start), edge(end), sure));
        }
        start = end + 1;
    }
    out
}

/// Reading order, for whichever of the four ways most of the text lies: rows from the top, and
/// from the left within a row; columns of upright text from the right. Lines share a row when
/// their middles are closer than half the smaller one's height.
fn in_reading_order(lines: Vec<Found>) -> Vec<Line> {
    let (way, _) = main_way(&lines);
    let (along, down) = (AXES[way], AXES[(way + 1) % 4]);
    // Each line with its middle and height across the rows, and its start along them.
    let mut placed: Vec<(Line, f32, f32, f32)> = lines
        .into_iter()
        .map(|Found { line, strip, .. }| {
            let middle = dot(strip.point(0.5, 0.5), down);
            let start = dot(strip.point(0.0, 0.5), along).min(dot(strip.point(1.0, 0.5), along));
            (line, middle, strip.size().1, start)
        })
        .collect();
    placed.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut rows: Vec<Vec<(Line, f32, f32, f32)>> = Vec::new();
    for line in placed {
        let same = |row: &&mut Vec<(Line, f32, f32, f32)>| row.first().is_some_and(|first| line.1 - first.1 < first.2.min(line.2) / 2.0);
        match rows.last_mut().filter(same) {
            Some(row) => row.push(line),
            None => rows.push(vec![line]),
        }
    }
    for row in &mut rows {
        row.sort_by(|a, b| a.3.total_cmp(&b.3));
    }
    rows.into_iter().flatten().map(|(line, ..)| line).collect()
}

impl Recognizer for PaddleOcr {
    fn id(&self) -> &'static str {
        ID
    }

    fn available(&self) -> bool {
        true
    }

    fn languages(&self) -> Vec<(String, String)> {
        LANGUAGES.iter().map(|(c, n)| ((*c).to_string(), (*n).to_string())).collect()
    }

    fn recognize(&self, image: &OcrImage, _options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        let found = self.detect(image)?;
        let next = AtomicUsize::new(0);
        // Each reader takes the next line until none is left.
        let work = |reader: &Arc<rten::ThreadPool>| {
            let mut lines = Vec::new();
            while let Some(rect) = found.get(next.fetch_add(1, Ordering::Relaxed)) {
                lines.extend(self.line(rect, image, reader)?);
            }
            Ok::<_, OcrError>(lines)
        };
        let parts: Vec<Result<Vec<Found>, OcrError>> = std::thread::scope(|scope| {
            let running: Vec<_> = self.readers.iter().take(found.len()).map(|reader| scope.spawn(|| work(reader))).collect();
            running.into_iter().map(|r| r.join().unwrap_or_else(|_| Err(fail("a reader stopped unexpectedly")))).collect()
        });
        let mut lines = Vec::new();
        for part in parts {
            lines.extend(part?);
        }
        self.turn_stray_lines(&mut lines, image)?;
        Ok(in_reading_order(lines))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_character_list_unquotes_its_items_and_ends_with_a_space() {
        let settings = "Global:\n  model_name: x\nPostProcess:\n  name: CTC\n  character_dict:\n  - \u{3000}\n  - '!'\n  - ''''\n  - '\"'\n  - 報\n";
        assert_eq!(characters(settings), ['\u{3000}', '!', '\'', '"', '報', ' ']);
        assert_eq!(characters("nothing"), [' ']);
    }

    #[test]
    fn a_line_splits_into_words_at_its_spaces() {
        let read: Vec<Read> =
            "報價 No".chars().enumerate().map(|(i, text)| Read { text, from: i as f32 / 5.0, to: (i + 1) as f32 / 5.0, sure: 0.5 }).collect();
        let found = words(&read);
        assert_eq!(found.iter().map(|w| w.0.as_str()).collect::<Vec<_>>(), ["報價", "No"]);
        assert!(found[0].2 <= found[1].1, "the words do not overlap");
        assert!(words(&[]).is_empty());
    }

    /// A long, slightly tilted line keeps its height (rten-imageproc's own function gives 2 pixels).
    #[test]
    fn the_rectangle_around_a_long_outline_holds_all_of_it() {
        let points: Vec<[i64; 2]> = (0..900).flat_map(|x| [[x, x / 90], [x, x / 90 + 13 + x % 2]]).collect();
        let rect = smallest_rect(points.clone()).unwrap();
        let wider = rect.expanded(1.0, 1.0);
        assert!(points.iter().all(|p| wider.contains(PointF::from_yx(p[1] as f32, p[0] as f32))), "{rect:?}");
        assert!(rect.width().min(rect.height()) < 20.0 && rect.width().max(rect.height()) < 920.0, "{rect:?}");
        assert!(smallest_rect(vec![[0, 0], [5, 5], [9, 9]]).is_none());
    }

    /// However a rectangle's own axes point, its text runs left to right, and a column downwards.
    #[test]
    fn a_strip_reads_to_the_right_or_down_a_column() {
        for up in [(1.0, 0.0), (-1.0, 0.0)] {
            let strip = Strip::new(&RotatedRect::new(PointF::from_yx(50.0, 100.0), Vec2::from_yx(up.0, up.1), 120.0, 20.0));
            assert!(strip.along[0] > 0.0 && strip.down[1] > 0.0, "{strip:?}");
            let column = Strip::new(&RotatedRect::new(PointF::from_yx(100.0, 50.0), Vec2::from_yx(up.0, up.1), 20.0, 120.0));
            assert!(column.along[1] > 0.0 && column.down[0] < 0.0, "{column:?}");
        }
    }
}
