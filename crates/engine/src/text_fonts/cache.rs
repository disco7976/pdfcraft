//! The font index kept between runs: `cache/font-index-v1.bin` in the app's settings folder.
//!
//! A little-endian format of our own: a magic and version, then each file (path, size,
//! modification time) with its faces. The file is untrusted like any other: every count and length
//! is bounded, the whole file is at most [`MAX_CACHE_BYTES`], and anything unexpected discards it
//! (the index is then built again from the fonts). Paths that are not valid Unicode are not kept.

use std::path::{Path, PathBuf};

use pdfcraft_fonts::{CjkClass, EmbedLevel, EmbedPermission, VMetrics};

use super::index::{FaceFlags, FaceRecord, FileTime, FontIndex, IndexedFile, MAX_FACES};

/// The cache file's name, in the `cache` folder of the settings folder.
pub const CACHE_FILE: &str = "font-index-v1.bin";
/// The largest cache file read or written.
pub const MAX_CACHE_BYTES: usize = 2 << 20;
const MAGIC: &[u8; 8] = b"SXPDFFI\0";
const VERSION: u32 = 1;
/// The longest path kept, in bytes.
const MAX_PATH: usize = 4_096;
/// The longest name kept, in bytes (names are read up to 128).
const MAX_NAME: usize = 255;

/// Where the cache lives for the settings folder `settings_dir`.
pub fn cache_path(settings_dir: &Path) -> PathBuf {
    settings_dir.join("cache").join(CACHE_FILE)
}

/// The index stored at `path`; `None` when there is none or it can't be used.
pub fn load(path: &Path) -> Option<FontIndex> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_CACHE_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    decode(&bytes)
}

/// Store `index` at `path` (through a temporary file, so a reader never sees half of it). Files
/// that would take it past [`MAX_CACHE_BYTES`] are left out, with their faces.
pub fn save(path: &Path, index: &FontIndex) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("bin.tmp");
    std::fs::write(&tmp, encode(index))?;
    std::fs::rename(&tmp, path)
}

/// The cache bytes of `index`.
pub fn encode(index: &FontIndex) -> Vec<u8> {
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(&VERSION.to_le_bytes());
    let count_at = out.len();
    out.extend_from_slice(&0u32.to_le_bytes());
    let mut count = 0u32;
    for (id, file) in index.files.iter().enumerate() {
        let faces: Vec<&FaceRecord> = index.faces.iter().filter(|f| f.file as usize == id).collect();
        let Some(entry) = encode_file(file, &faces) else { continue };
        if out.len() + entry.len() > MAX_CACHE_BYTES {
            break;
        }
        out.extend(entry);
        count += 1;
    }
    out[count_at..count_at + 4].copy_from_slice(&count.to_le_bytes());
    out
}

fn put_str(out: &mut Vec<u8>, s: &str, max: usize) -> Option<()> {
    let len = u16::try_from(s.len()).ok().filter(|&l| usize::from(l) <= max)?;
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Some(())
}

fn encode_file(file: &IndexedFile, faces: &[&FaceRecord]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    put_str(&mut out, file.path.to_str()?, MAX_PATH)?;
    out.extend_from_slice(&file.size.to_le_bytes());
    out.extend_from_slice(&file.modified.secs.to_le_bytes());
    out.extend_from_slice(&file.modified.nanos.to_le_bytes());
    out.push(u8::try_from(faces.len()).ok().filter(|&n| u32::from(n) <= MAX_FACES)?);
    for f in faces {
        out.extend_from_slice(&f.index.to_le_bytes());
        for s in [&f.family, &f.family_local, &f.postscript, &f.style] {
            put_str(&mut out, s, MAX_NAME)?;
        }
        out.extend_from_slice(&f.weight.to_le_bytes());
        out.push(u8::from(f.italic));
        out.push(class_code(f.class));
        out.push(u8::from(f.fs_type.is_some()));
        out.extend_from_slice(&f.fs_type.unwrap_or(0).to_le_bytes());
        out.push(level_code(f.permission.level));
        out.push(u8::from(f.permission.no_subsetting));
        out.push(f.flags.0);
        for v in f.code_pages.iter().chain(&f.unicode_ranges) {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let m = &f.metrics;
        out.extend_from_slice(&m.units_per_em.to_le_bytes());
        for v in [m.ascender, m.descender, m.line_gap] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&m.win_ascent.to_le_bytes());
        out.extend_from_slice(&m.win_descent.to_le_bytes());
        out.push(u8::from(m.cap_height.is_some()));
        for v in [m.cap_height.unwrap_or(0), m.ideo_bottom, m.ideo_top] {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    Some(out)
}

fn class_code(c: CjkClass) -> u8 {
    match c {
        CjkClass::Sans => 0,
        CjkClass::Serif => 1,
        CjkClass::Kai => 2,
        CjkClass::Round => 3,
        CjkClass::Other => 4,
    }
}

fn class_of(code: u8) -> Option<CjkClass> {
    [CjkClass::Sans, CjkClass::Serif, CjkClass::Kai, CjkClass::Round, CjkClass::Other].get(usize::from(code)).copied()
}

fn level_code(l: EmbedLevel) -> u8 {
    match l {
        EmbedLevel::Installable => 0,
        EmbedLevel::Editable => 1,
        EmbedLevel::PreviewPrint => 2,
        EmbedLevel::Restricted => 3,
        EmbedLevel::BitmapOnly => 4,
    }
}

fn level_of(code: u8) -> Option<EmbedLevel> {
    [EmbedLevel::Installable, EmbedLevel::Editable, EmbedLevel::PreviewPrint, EmbedLevel::Restricted, EmbedLevel::BitmapOnly]
        .get(usize::from(code))
        .copied()
}

/// A reader over the cache bytes; every read fails past the end.
struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, rest) = (self.0.get(..n)?, self.0.get(n..)?);
        self.0 = rest;
        Some(head)
    }
    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.arr::<1>()?[0])
    }
    fn bool(&mut self) -> Option<bool> {
        match self.u8()? {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    }
    fn u16(&mut self) -> Option<u16> {
        Some(u16::from_le_bytes(self.arr()?))
    }
    fn i16(&mut self) -> Option<i16> {
        Some(i16::from_le_bytes(self.arr()?))
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.arr()?))
    }
    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.arr()?))
    }
    fn i64(&mut self) -> Option<i64> {
        Some(i64::from_le_bytes(self.arr()?))
    }
    fn str(&mut self, max: usize) -> Option<String> {
        let len = usize::from(self.u16()?);
        if len > max {
            return None;
        }
        String::from_utf8(self.take(len)?.to_vec()).ok()
    }
}

/// The index in cache bytes; `None` for anything but a well-formed cache of this version.
pub fn decode(bytes: &[u8]) -> Option<FontIndex> {
    if bytes.len() > MAX_CACHE_BYTES {
        return None;
    }
    let mut c = Cursor(bytes);
    if c.take(MAGIC.len())? != MAGIC || c.u32()? != VERSION {
        return None;
    }
    let count = c.u32()?;
    let mut index = FontIndex::default();
    for id in 0..count {
        let path = PathBuf::from(c.str(MAX_PATH)?);
        let size = c.u64()?;
        let modified = FileTime { secs: c.i64()?, nanos: c.u32()?.min(999_999_999) };
        let faces = c.u8()?;
        if u32::from(faces) > MAX_FACES {
            return None;
        }
        for _ in 0..faces {
            index.faces.push(decode_face(&mut c, id)?);
        }
        index.files.push(IndexedFile { path, size, modified });
    }
    c.0.is_empty().then_some(index)
}

fn decode_face(c: &mut Cursor, file: u32) -> Option<FaceRecord> {
    let index = c.u32()?;
    if index >= MAX_FACES {
        return None;
    }
    let (family, family_local, postscript, style) = (c.str(MAX_NAME)?, c.str(MAX_NAME)?, c.str(MAX_NAME)?, c.str(MAX_NAME)?);
    let weight = c.u16()?;
    let italic = c.bool()?;
    let class = class_of(c.u8()?)?;
    let has_fs_type = c.bool()?;
    let fs_type = c.u16()?;
    let permission = EmbedPermission { level: level_of(c.u8()?)?, no_subsetting: c.bool()? };
    let flags = FaceFlags(c.u8()?);
    let code_pages = [c.u32()?, c.u32()?];
    let unicode_ranges = [c.u32()?, c.u32()?, c.u32()?, c.u32()?];
    let units_per_em = c.u16()?;
    if units_per_em == 0 {
        return None;
    }
    let (ascender, descender, line_gap) = (c.i16()?, c.i16()?, c.i16()?);
    let (win_ascent, win_descent) = (c.u16()?, c.u16()?);
    let has_cap = c.bool()?;
    let (cap, ideo_bottom, ideo_top) = (c.i16()?, c.i16()?, c.i16()?);
    let metrics =
        VMetrics { units_per_em, ascender, descender, line_gap, win_ascent, win_descent, cap_height: has_cap.then_some(cap), ideo_bottom, ideo_top };
    Some(FaceRecord {
        file,
        index,
        family,
        family_local,
        postscript,
        style,
        weight,
        italic,
        class,
        fs_type: has_fs_type.then_some(fs_type),
        permission,
        flags,
        code_pages,
        unicode_ranges,
        metrics,
    })
}

/// The index of `sources`, using and then updating the cache at `cache` (when given): files the
/// cache knows unchanged are not opened. The cache is rewritten only when the index changed; a
/// cache that can't be written costs only the next run's time.
pub fn refresh(sources: &super::index::Sources, cache: Option<&Path>, stats: &super::index::IoStats) -> FontIndex {
    let previous = cache.and_then(load);
    let index = FontIndex::build(sources, previous.as_ref(), stats);
    if let Some(path) = cache.filter(|_| previous.as_ref() != Some(&index)) {
        let _ = save(path, &index);
    }
    index
}
