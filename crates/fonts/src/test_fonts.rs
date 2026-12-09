//! Font files the unit tests derive from the repository's Inter by editing bytes: no other font
//! enters the tests (docs: no commercial fonts in fixtures).

pub const INTER: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
pub const INTER_MEDIUM: &[u8] = include_bytes!("../../../assets/fonts/Inter-Medium.ttf");

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// The table directory record of `tag` in a single sfnt: its byte position in the directory.
pub fn record(bytes: &[u8], tag: &[u8; 4]) -> Option<usize> {
    (0..usize::from(u16_at(bytes, 4))).map(|i| 12 + 16 * i).find(|&r| &bytes[r..r + 4] == tag)
}

/// Offset and length of table `tag` in a single sfnt.
pub fn table(bytes: &[u8], tag: &[u8; 4]) -> (usize, usize) {
    let r = record(bytes, tag).unwrap();
    (u32_at(bytes, r + 8) as usize, u32_at(bytes, r + 12) as usize)
}

/// The tables of a single sfnt, in directory order.
pub fn tables(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    (0..usize::from(u16_at(bytes, 4)))
        .map(|i| {
            let r = 12 + 16 * i;
            let (off, len) = (u32_at(bytes, r + 8) as usize, u32_at(bytes, r + 12) as usize);
            (bytes[r..r + 4].try_into().unwrap(), bytes[off..off + len].to_vec())
        })
        .collect()
}

/// A single sfnt of `tables` (sorted by tag), placed `base` bytes into its file. Checksums are
/// left zero: no reader here checks them.
fn sfnt_at(version: [u8; 4], tables: &[([u8; 4], Vec<u8>)], base: usize) -> Vec<u8> {
    let mut tables = tables.to_vec();
    tables.sort_by_key(|(tag, _)| *tag);
    let n = tables.len();
    let mut out = version.to_vec();
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut data = Vec::new();
    let mut at = 12 + 16 * n;
    for (tag, bytes) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&((base + at) as u32).to_be_bytes());
        out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
        data.extend_from_slice(bytes);
        while data.len() % 4 != 0 {
            data.push(0);
        }
        at = 12 + 16 * n + data.len();
    }
    out.extend(data);
    out
}

/// A single sfnt of the tables of `font` with `tag` replaced by (or, if missing, added as) `data`.
pub fn with_table(font: &[u8], tag: &[u8; 4], data: Vec<u8>) -> Vec<u8> {
    let mut t: Vec<_> = tables(font).into_iter().filter(|(t, _)| t != tag).collect();
    t.push((*tag, data));
    sfnt_at(font[0..4].try_into().unwrap(), &t, 0)
}

/// A TrueType collection of the single sfnts `fonts`, each face's tables kept as they are.
pub fn ttc(fonts: &[&[u8]]) -> Vec<u8> {
    let header = 12 + 4 * fonts.len();
    let mut faces = Vec::new();
    let mut offsets = Vec::new();
    for font in fonts {
        let at = header + faces.len();
        offsets.push(at as u32);
        faces.extend(sfnt_at(font[0..4].try_into().unwrap(), &tables(font), at));
    }
    let mut out = b"ttcf".to_vec();
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&(fonts.len() as u32).to_be_bytes());
    for o in offsets {
        out.extend_from_slice(&o.to_be_bytes());
    }
    out.extend(faces);
    out
}

/// `font` with the open licence its name table declares made unrecognisable: a font as a
/// commercial one is to the licence policy. Inter declares it once, as `SIL Open Font` in UTF-16.
pub fn without_open_licence(font: &[u8]) -> Vec<u8> {
    let needle: Vec<u8> = "SIL Open Font".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let mut out = font.to_vec();
    let at = out.windows(needle.len()).position(|w| w == needle).unwrap();
    out[at + 1] = b'X';
    out
}
