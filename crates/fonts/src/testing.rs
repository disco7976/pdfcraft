//! Font files for tests, derived from the repository's Inter by editing bytes (no other font
//! enters the tests). Compiled for this crate's tests and, with the `testing` feature, for the
//! tests of the crates that use it.

/// The bundled Inter Regular.
pub const INTER: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");

/// The Han characters [`inter_as_han`] maps, each to a capital letter's glyph.
pub const HAN_CHARS: &str = "一永中文字體測試繁說嘅喆堃台灣書寫";
/// The CJK punctuation [`inter_as_han`] maps.
pub const CJK_PUNCTUATION: &str = "，。、「」：；！？（）";

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The tables of a single sfnt, in directory order.
fn tables(bytes: &[u8]) -> Option<Vec<([u8; 4], Vec<u8>)>> {
    (0..usize::from(u16_at(bytes, 4)?))
        .map(|i| {
            let r = 12 + 16 * i;
            let (off, len) = (u32_at(bytes, r + 8)? as usize, u32_at(bytes, r + 12)? as usize);
            Some((bytes.get(r..r + 4)?.try_into().ok()?, bytes.get(off..off + len)?.to_vec()))
        })
        .collect()
}

/// A single sfnt of `tables` (sorted by tag). Checksums are left zero: no reader here checks them.
fn sfnt(version: &[u8], mut tables: Vec<([u8; 4], Vec<u8>)>) -> Vec<u8> {
    tables.sort_by_key(|(tag, _)| *tag);
    let n = tables.len();
    let mut out = version.to_vec();
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut data = Vec::new();
    for (tag, bytes) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&((12 + 16 * n + data.len()) as u32).to_be_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        data.extend_from_slice(bytes);
        while data.len() % 4 != 0 {
            data.push(0);
        }
    }
    out.extend(data);
    out
}

/// `font` (a single sfnt) with table `tag` replaced by, or added as, `data`.
pub fn with_table(font: &[u8], tag: &[u8; 4], data: Vec<u8>) -> Option<Vec<u8>> {
    let mut t: Vec<_> = tables(font)?.into_iter().filter(|(t, _)| t != tag).collect();
    t.push((*tag, data));
    Some(sfnt(font.get(0..4)?, t))
}

/// A `cmap` table of one format 12 subtable (Windows, full Unicode) mapping each `(char, glyph)`.
fn cmap(mut map: Vec<(u32, u32)>) -> Vec<u8> {
    map.sort_unstable();
    map.dedup_by_key(|(c, _)| *c);
    let mut t = Vec::new();
    for w in [0u16, 1, 3, 10] {
        t.extend_from_slice(&w.to_be_bytes());
    }
    t.extend_from_slice(&12u32.to_be_bytes());
    let length = 16 + 12 * map.len() as u32;
    t.extend_from_slice(&12u16.to_be_bytes());
    t.extend_from_slice(&0u16.to_be_bytes());
    for w in [length, 0, map.len() as u32] {
        t.extend_from_slice(&w.to_be_bytes());
    }
    for (c, g) in map {
        for w in [c, c, g] {
            t.extend_from_slice(&w.to_be_bytes());
        }
    }
    t
}

/// `font` (Inter) as a stand-in Han face: its `cmap` maps the space, ASCII digits and
/// punctuation as Inter does, and [`HAN_CHARS`] and [`CJK_PUNCTUATION`] to capital letters'
/// glyphs; no Latin letter. A test face for the fallback chain that no fixture has to ship.
pub fn inter_as_han(font: &[u8]) -> Option<Vec<u8>> {
    inter_as_han_of(font, HAN_CHARS)
}

/// `n` Han characters from U+4E00 on, in order: more than [`HAN_CHARS`] for tests that need many.
pub fn han_run(n: usize) -> String {
    (0x4E00u32..0x9FFF).filter_map(char::from_u32).take(n).collect()
}

/// [`inter_as_han`] drawing `han` (and [`CJK_PUNCTUATION`]) instead of [`HAN_CHARS`].
pub fn inter_as_han_of(font: &[u8], han: &str) -> Option<Vec<u8>> {
    use skrifa::MetadataProvider;
    let f = skrifa::FontRef::new(font).ok()?;
    let charmap = f.charmap();
    let gid = |c: char| charmap.map(c).map(|g| g.to_u32());
    let mut map = Vec::new();
    for c in (' '..='~').filter(|c| !c.is_ascii_alphabetic()) {
        map.push((u32::from(c), gid(c)?));
    }
    for (i, c) in han.chars().chain(CJK_PUNCTUATION.chars()).enumerate() {
        let letter = char::from(b'A' + (i % 26) as u8);
        map.push((u32::from(c), gid(letter)?));
    }
    with_table(font, b"cmap", cmap(map))
}

/// `font` (a single sfnt) with its OS/2 `fsType` set to `fs_type`.
pub fn with_fs_type(font: &[u8], fs_type: u16) -> Option<Vec<u8>> {
    let mut t = tables(font)?;
    let os2 = t.iter_mut().find(|(tag, _)| tag == b"OS/2")?;
    os2.1.get_mut(8..10)?.copy_from_slice(&fs_type.to_be_bytes());
    Some(sfnt(font.get(0..4)?, t))
}
