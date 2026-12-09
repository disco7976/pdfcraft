//! The installed-font index: one [`FaceRecord`] per face of every font file found, read with a
//! few positioned reads per face (the table directory, then `name`, `OS/2`, `head`, `maxp`,
//! `hhea` and, when the budget allows, `BASE`), never the outlines or the whole file.
//!
//! Font files are untrusted: every length is bounded and checked, a face that can't be read is
//! left out, and nothing here panics. No licence or permission filtering happens here; each
//! record carries its face's permission for the caller to decide.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use pdfcraft_fonts::{CjkClass, EmbedPermission, FaceSummary, VMetrics};

use super::windows::is_font_file;

/// The largest font file indexed.
pub const MAX_FILE_BYTES: u64 = 512 << 20;
/// The most faces indexed from one collection.
pub const MAX_FACES: u32 = 32;
/// The most reads one face costs, its table directory included.
pub const MAX_READS_PER_FACE: usize = 6;
/// The most table bytes read for one face.
pub const MAX_FACE_BYTES: u64 = 256 << 10;
/// The longest `name` table read (within [`MAX_FACE_BYTES`]).
const MAX_NAME_BYTES: u64 = 1 << 20;
/// The most of `head`, `hhea`, `maxp` and `OS/2` read: each is about a hundred bytes.
const MAX_SMALL_TABLE: u64 = 1 << 10;
/// The longest `BASE` table read.
const MAX_BASE_BYTES: u64 = 64 << 10;
/// The first read of a file and of a face: the collection header or a table directory of up to
/// 255 tables.
const HEAD_READ: u64 = 4 << 10;
/// The most tables a face's directory may list.
const MAX_TABLES: u64 = 1_024;
/// Tables closer than this are read together.
const MERGE_GAP: u64 = 16 << 10;
/// The most directory entries (files and folders) one scan looks at.
pub const MAX_ENTRIES: usize = 16_384;
/// How deep below a source folder the scan goes.
const MAX_DEPTH: usize = 4;

/// What the index did, for tests and diagnostics: positioned reads and their bytes (font data
/// only), metadata lookups, and files whose faces were read rather than taken from a previous
/// index.
#[derive(Debug, Default)]
pub struct IoStats {
    reads: AtomicU64,
    bytes: AtomicU64,
    metadata: AtomicU64,
    files_indexed: AtomicU64,
}

/// A copy of [`IoStats`] at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoCounts {
    pub reads: u64,
    pub bytes: u64,
    pub metadata: u64,
    pub files_indexed: u64,
}

impl IoStats {
    pub fn counts(&self) -> IoCounts {
        IoCounts {
            reads: self.reads.load(Ordering::Relaxed),
            bytes: self.bytes.load(Ordering::Relaxed),
            metadata: self.metadata.load(Ordering::Relaxed),
            files_indexed: self.files_indexed.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn read(&self, bytes: u64) {
        THREAD_IO.with(|c| c.set(c.get().saturating_add(1)));
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
    }

    pub(crate) fn metadata(&self) {
        THREAD_IO.with(|c| c.set(c.get().saturating_add(1)));
        self.metadata.fetch_add(1, Ordering::Relaxed);
    }
}

thread_local! {
    /// Installed-font reads and metadata lookups made on this thread, whatever [`IoStats`] counted
    /// them: what a test checks a path never does.
    static THREAD_IO: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// The installed-font reads and metadata lookups this thread has made.
pub fn io_on_this_thread() -> u64 {
    THREAD_IO.with(std::cell::Cell::get)
}

/// A face's kind, from its table directory and OS/2 table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FaceFlags(pub u8);

impl FaceFlags {
    /// An `fvar` table: a variable font.
    pub const VARIABLE: Self = Self(1);
    /// `CFF ` or `CFF2` outlines.
    pub const CFF: Self = Self(2);
    /// OS/2 code page bit 31: a symbol font.
    pub const SYMBOL: Self = Self(4);
    /// A face of a `.ttc`/`.otc` collection.
    pub const COLLECTION: Self = Self(8);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    fn with(self, other: Self, on: bool) -> Self {
        if on { Self(self.0 | other.0) } else { self }
    }
}

/// A file's modification time, to the nanosecond, before or after 1970.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileTime {
    pub secs: i64,
    pub nanos: u32,
}

impl FileTime {
    pub fn of(time: SystemTime) -> Self {
        match time.duration_since(UNIX_EPOCH) {
            Ok(d) => Self { secs: i64::try_from(d.as_secs()).unwrap_or(i64::MAX), nanos: d.subsec_nanos() },
            Err(e) => {
                let d = e.duration();
                let secs = i64::try_from(d.as_secs()).map_or(i64::MIN, |s| -s);
                if d.subsec_nanos() == 0 {
                    Self { secs, nanos: 0 }
                } else {
                    Self { secs: secs.saturating_sub(1), nanos: 1_000_000_000 - d.subsec_nanos() }
                }
            }
        }
    }
}

/// A font file the index looked at: where, how large and when it changed, which identifies the
/// faces read from it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexedFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified: FileTime,
}

/// One face of an indexed font file.
#[derive(Clone, Debug, PartialEq)]
pub struct FaceRecord {
    /// The file's position in [`FontIndex::files`].
    pub file: u32,
    /// The face's index in its collection; 0 for a single font.
    pub index: u32,
    pub family: String,
    /// The family name in Traditional Chinese when the face has one.
    pub family_local: String,
    pub postscript: String,
    pub style: String,
    pub weight: u16,
    pub italic: bool,
    pub class: CjkClass,
    pub fs_type: Option<u16>,
    pub permission: EmbedPermission,
    pub flags: FaceFlags,
    pub code_pages: [u32; 2],
    pub unicode_ranges: [u32; 4],
    pub metrics: VMetrics,
}

impl FaceRecord {
    fn new(file: u32, index: u32, s: FaceSummary, flags: FaceFlags) -> Self {
        Self {
            file,
            index,
            flags: flags.with(FaceFlags::SYMBOL, s.symbol),
            family: s.family,
            family_local: s.family_local,
            postscript: s.postscript,
            style: s.style,
            weight: s.weight,
            italic: s.italic,
            class: s.class,
            fs_type: s.fs_type,
            permission: s.permission,
            code_pages: s.code_pages,
            unicode_ranges: s.unicode_ranges,
            metrics: s.metrics,
        }
    }

    /// Whether the face declares the Big5 code page: drawn for Traditional Chinese.
    pub fn big5(&self) -> bool {
        self.code_pages[0] & (1 << 20) != 0
    }
}

/// Where the index looks: folders, scanned to [`MAX_DEPTH`] without following links below them,
/// and single files (the registry's).
#[derive(Clone, Debug, Default)]
pub struct Sources {
    pub dirs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
}

impl Sources {
    /// This computer's font folders ([`super::installed_directories`]) and, on Windows, the
    /// system and per-user font folders and the files the registry lists.
    pub fn system() -> Self {
        let env = super::windows::WinEnv::from_process();
        let mut dirs = super::installed_directories();
        if cfg!(windows) {
            dirs.extend(env.font_dirs());
        }
        let files = super::windows::registered_font_files(super::windows::read_registry(), env.fonts_dir().as_deref());
        Self { dirs, files }
    }
}

/// The faces of the font files found in some [`Sources`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontIndex {
    pub(crate) files: Vec<IndexedFile>,
    pub(crate) faces: Vec<FaceRecord>,
}

impl FontIndex {
    pub fn files(&self) -> &[IndexedFile] {
        &self.files
    }

    pub fn faces(&self) -> &[FaceRecord] {
        &self.faces
    }

    /// The file `face` was read from.
    pub fn file(&self, face: &FaceRecord) -> Option<&IndexedFile> {
        self.files.get(face.file as usize)
    }

    /// Index the font files of `sources`. A file whose path, size and modification time are those
    /// `previous` recorded keeps its faces without being opened: then the scan costs one metadata
    /// lookup per file. Files with no readable face are kept too, so they are not read again.
    pub fn build(sources: &Sources, previous: Option<&FontIndex>, stats: &IoStats) -> Self {
        Self::build_within(sources, previous, stats, u64::MAX)
    }

    /// [`FontIndex::build`] that reads at most about `max_bytes` of font data: once the reads
    /// reach it, no further file is opened and the files not reached are left out (so an index
    /// built this way should not be kept as a cache).
    pub fn build_within(sources: &Sources, previous: Option<&FontIndex>, stats: &IoStats, max_bytes: u64) -> Self {
        let start = stats.counts().bytes;
        let known: std::collections::HashMap<&Path, (usize, &IndexedFile)> =
            previous.map(|p| p.files.iter().enumerate().map(|(i, f)| (f.path.as_path(), (i, f))).collect()).unwrap_or_default();
        let mut by_file: Vec<Vec<&FaceRecord>> = vec![Vec::new(); previous.map_or(0, |p| p.files.len())];
        for face in previous.map(|p| p.faces.as_slice()).unwrap_or_default() {
            if let Some(list) = by_file.get_mut(face.file as usize) {
                list.push(face);
            }
        }
        let mut index = Self::default();
        for file in list_files(sources, stats) {
            let Ok(id) = u32::try_from(index.files.len()) else { break };
            match known.get(file.path.as_path()) {
                Some(&(old, seen)) if *seen == file => {
                    index.faces.extend(by_file.get(old).into_iter().flatten().map(|f| FaceRecord { file: id, ..(*f).clone() }));
                }
                _ if stats.counts().bytes.saturating_sub(start) >= max_bytes => break,
                _ => {
                    stats.files_indexed.fetch_add(1, Ordering::Relaxed);
                    index.faces.extend(read_faces(&file.path, file.size, stats).into_iter().map(|(i, s, flags)| FaceRecord::new(id, i, s, flags)));
                }
            }
            index.files.push(file);
        }
        index
    }
}

/// The font files of `sources`: each folder walked to [`MAX_DEPTH`] in name order (the folder
/// itself resolved, links below it skipped), then the single files; one metadata lookup per entry,
/// at most [`MAX_ENTRIES`] entries, no file twice.
fn list_files(sources: &Sources, stats: &IoStats) -> Vec<IndexedFile> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let mut entries = 0usize;
    let mut add = |path: PathBuf, meta: &std::fs::Metadata, out: &mut Vec<IndexedFile>| {
        if meta.is_file() && is_font_file(&path) && seen.insert(path.clone()) {
            let modified = meta.modified().map(FileTime::of).unwrap_or_default();
            out.push(IndexedFile { path, size: meta.len(), modified });
        }
    };
    let mut roots: Vec<PathBuf> = sources.dirs.iter().filter_map(|d| d.canonicalize().ok()).collect();
    roots.dedup();
    let mut dirs_seen = std::collections::HashSet::new();
    for root in roots {
        let mut pending = vec![(root, 0usize)];
        while let Some((dir, depth)) = pending.pop() {
            if !dirs_seen.insert(dir.clone()) {
                continue;
            }
            let Ok(children) = std::fs::read_dir(&dir) else { continue };
            let mut children: Vec<PathBuf> = children.filter_map(Result::ok).map(|e| e.path()).take(MAX_ENTRIES.saturating_sub(entries)).collect();
            children.sort();
            let mut subdirs = Vec::new();
            for child in children {
                if entries >= MAX_ENTRIES {
                    break;
                }
                entries += 1;
                stats.metadata();
                let Ok(meta) = std::fs::symlink_metadata(&child) else { continue };
                if meta.is_dir() && depth < MAX_DEPTH {
                    subdirs.push((child, depth + 1));
                } else {
                    add(child, &meta, &mut out);
                }
            }
            pending.extend(subdirs.into_iter().rev());
        }
    }
    for file in &sources.files {
        if entries >= MAX_ENTRIES {
            break;
        }
        entries += 1;
        stats.metadata();
        if let Ok(meta) = std::fs::symlink_metadata(file) {
            add(file.clone(), &meta, &mut out);
        }
    }
    out
}

/// Positioned reads of one font file, each counted.
struct Reader<'a> {
    file: File,
    len: u64,
    stats: &'a IoStats,
}

impl Reader<'_> {
    /// `len` bytes at `at`; `None` past the end of the file or on an I/O error.
    fn read(&mut self, at: u64, len: u64) -> Option<Vec<u8>> {
        if at.checked_add(len)? > self.len {
            return None;
        }
        let mut buf = vec![0; usize::try_from(len).ok()?];
        self.stats.read(len);
        self.file.seek(SeekFrom::Start(at)).ok()?;
        self.file.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

/// The faces of the font file at `path` (`size` bytes, as listed): for each face read, its index,
/// summary and flags. A file that can't be opened, is too large or is not a font has none.
pub(crate) fn read_faces(path: &Path, size: u64, stats: &IoStats) -> Vec<(u32, FaceSummary, FaceFlags)> {
    if !(12..=MAX_FILE_BYTES).contains(&size) {
        return Vec::new();
    }
    let Ok(file) = File::open(path) else { return Vec::new() };
    let mut reader = Reader { file, len: size, stats };
    let Some(head) = reader.read(0, size.min(HEAD_READ)) else { return Vec::new() };
    let collection = head.get(..4) == Some(b"ttcf");
    let offsets: Vec<u32> = if collection {
        let count = be32(&head, 8).unwrap_or(0).min(MAX_FACES);
        (0..count).map_while(|i| be32(&head, 12 + 4 * i as usize)).collect()
    } else {
        vec![0]
    };
    offsets
        .into_iter()
        .zip(0u32..)
        .filter_map(|(offset, index)| {
            read_face(&mut reader, &head, u64::from(offset)).map(|(s, f)| (index, s, f.with(FaceFlags::COLLECTION, collection)))
        })
        .collect()
}

/// One table a face wants read: where it is in the file and how much of it to read.
#[derive(Clone, Copy, Debug)]
struct Want {
    tag: [u8; 4],
    at: u64,
    len: u64,
    /// When the reads don't fit, tables with a lower number are given up first; `None`: never.
    drop_order: Option<u8>,
}

/// The face whose table directory starts `offset` bytes into the file; `head` is the file's first
/// [`HEAD_READ`] bytes. At most [`MAX_READS_PER_FACE`] reads and [`MAX_FACE_BYTES`] of tables.
fn read_face(reader: &mut Reader, head: &[u8], offset: u64) -> Option<(FaceSummary, FaceFlags)> {
    // The directory costs one read: the file's first read when it holds it, else one at the face
    // (and a second only for a directory of more than 255 tables).
    let mut reads = 1usize;
    let start = usize::try_from(offset).ok()?;
    let local: std::borrow::Cow<[u8]> = match head.get(start..).filter(|h| h.len() >= 12) {
        Some(h) => h.into(),
        None => reader.read(offset, reader.len.checked_sub(offset)?.min(HEAD_READ))?.into(),
    };
    let count = u64::from(be16(&local, 4)?);
    if count == 0 || count > MAX_TABLES {
        return None;
    }
    let dir_len = 12 + 16 * count;
    let dir: std::borrow::Cow<[u8]> = match local.get(..usize::try_from(dir_len).ok()?) {
        Some(d) => d.into(),
        None => {
            reads += 1;
            reader.read(offset, dir_len)?.into()
        }
    };
    let version: [u8; 4] = dir.get(..4)?.try_into().ok()?;
    let records = (0..count as usize).filter_map(|i| {
        let r = dir.get(12 + 16 * i..28 + 16 * i)?;
        Some((<[u8; 4]>::try_from(r.get(..4)?).ok()?, u64::from(be32(r, 8)?), u64::from(be32(r, 12)?)))
    });
    let mut flags = FaceFlags::default();
    let mut wants = Vec::new();
    // An OS/2 table the face lists but that can't be read must not read as no restriction.
    let mut os2_unreadable = false;
    for (tag, at, len) in records {
        match &tag {
            b"fvar" => flags = flags.with(FaceFlags::VARIABLE, true),
            b"CFF " | b"CFF2" => flags = flags.with(FaceFlags::CFF, true),
            _ => {}
        }
        let (cap, drop_order) = match &tag {
            b"head" | b"OS/2" => (MAX_SMALL_TABLE, None),
            b"hhea" => (MAX_SMALL_TABLE, Some(2)),
            b"maxp" => (MAX_SMALL_TABLE, Some(1)),
            b"name" => (MAX_NAME_BYTES, None),
            b"BASE" => (MAX_BASE_BYTES, Some(0)),
            _ => continue,
        };
        // A table past the end of the file is left out (and the face too, for `head` or `name`).
        if at.checked_add(len).is_some_and(|end| end <= reader.len) {
            if !wants.iter().any(|w: &Want| w.tag == tag) {
                wants.push(Want { tag, at, len: len.min(cap), drop_order });
            }
        } else if &tag == b"OS/2" {
            os2_unreadable = true;
        }
    }
    if !wants.iter().any(|w| &w.tag == b"head") || !wants.iter().any(|w| &w.tag == b"name") {
        return None;
    }
    // `name` gets what the other required tables leave of the budget.
    let others: u64 = wants.iter().filter(|w| &w.tag != b"name" && &w.tag != b"BASE").map(|w| w.len).sum();
    for w in wants.iter_mut().filter(|w| &w.tag == b"name") {
        w.len = w.len.min(MAX_FACE_BYTES.checked_sub(others)?);
    }
    let groups = plan_reads(&mut wants, MAX_READS_PER_FACE.checked_sub(reads)?, MAX_FACE_BYTES)?;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for (at, len) in groups {
        let data = reader.read(at, len)?;
        for w in wants.iter().filter(|w| w.at >= at && w.at + w.len <= at + len) {
            let from = usize::try_from(w.at - at).ok()?;
            tables.push((w.tag, data.get(from..from.checked_add(usize::try_from(w.len).ok()?)?)?.to_vec()));
        }
    }
    if os2_unreadable && !tables.iter().any(|(t, _)| t == b"OS/2") {
        tables.push((*b"OS/2", Vec::new()));
    }
    let refs: Vec<([u8; 4], &[u8])> = tables.iter().map(|(t, b)| (*t, b.as_slice())).collect();
    let font = pdfcraft_fonts::write_sfnt(version, &refs, 0)?;
    let summary = pdfcraft_fonts::summary_of(&font, 0).ok()?;
    Some((summary, flags))
}

/// The reads that cover `wants`: tables at most [`MERGE_GAP`] apart read together, then the
/// closest reads merged until there are at most `max_reads`, all within `budget` bytes. Tables that
/// may be given up are, in their [`Want::drop_order`], when they don't fit; `None` when the rest
/// don't.
fn plan_reads(wants: &mut Vec<Want>, max_reads: usize, budget: u64) -> Option<Vec<(u64, u64)>> {
    loop {
        wants.sort_by_key(|w| (w.at, w.len));
        // Start and end of each read: overlapping tables first share one.
        let mut groups: Vec<(u64, u64)> = Vec::new();
        for w in wants.iter() {
            let end = w.at.checked_add(w.len)?;
            match groups.last_mut() {
                Some(g) if w.at <= g.1 => g.1 = g.1.max(end),
                _ => groups.push((w.at, end)),
            }
        }
        let mut total: u64 = groups.iter().map(|g| g.1 - g.0).sum();
        // Then the closest neighbours, while they are near or there are too many reads.
        while let Some(i) = (1..groups.len()).min_by_key(|&i| groups[i].0 - groups[i - 1].1) {
            let gap = groups[i].0 - groups[i - 1].1;
            if !(gap <= MERGE_GAP || groups.len() > max_reads) || total.saturating_add(gap) > budget {
                break;
            }
            groups[i - 1].1 = groups[i].1;
            groups.remove(i);
            total += gap;
        }
        if groups.len() <= max_reads && total <= budget {
            return Some(groups.into_iter().map(|(at, end)| (at, end - at)).collect());
        }
        let drop = wants.iter().enumerate().filter_map(|(i, w)| Some((w.drop_order?, i))).min()?.1;
        wants.remove(drop);
    }
}
