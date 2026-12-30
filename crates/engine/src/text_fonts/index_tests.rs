//! The installed-font index, its cache, the registry's paths and the fallback resolver, over
//! fonts derived from the repository's Inter by editing bytes (no other font enters the tests).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_fonts::{ChainRequest, CjkClass, EmbedLevel, FaceResolver, HanRegion};

use super::cache;
use super::index::{FontIndex, IoStats, MAX_FACE_BYTES, MAX_FACES, MAX_READS_PER_FACE, Sources};
use super::resolver::{MAX_BIG5_FALLBACKS, SystemResolver};

const INTER: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Medium.ttf");

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pdfcraft-font-index-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn be16(b: &[u8], at: usize) -> u16 {
    u16::from_be_bytes([b[at], b[at + 1]])
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

/// The tables of a single sfnt, in directory order.
fn tables(font: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    (0..usize::from(be16(font, 4)))
        .map(|i| {
            let r = 12 + 16 * i;
            let (at, len) = (be32(font, r + 8) as usize, be32(font, r + 12) as usize);
            (font[r..r + 4].try_into().unwrap(), font[at..at + len].to_vec())
        })
        .collect()
}

fn sfnt(version: &[u8], tables: &[([u8; 4], Vec<u8>)], base: usize) -> Vec<u8> {
    let refs: Vec<_> = tables.iter().map(|(t, b)| (*t, b.as_slice())).collect();
    pdfcraft_fonts::write_sfnt(version.try_into().unwrap(), &refs, base as u32).unwrap()
}

/// A TrueType collection of the single sfnts `fonts`.
fn ttc(fonts: &[&[u8]]) -> Vec<u8> {
    let header = 12 + 4 * fonts.len();
    let mut faces = Vec::new();
    let mut out = b"ttcf\0\x01\0\0".to_vec();
    out.extend_from_slice(&(fonts.len() as u32).to_be_bytes());
    for font in fonts {
        out.extend_from_slice(&((header + faces.len()) as u32).to_be_bytes());
        faces.extend(sfnt(&font[..4], &tables(font), header + faces.len()));
    }
    out.extend(faces);
    out
}

/// A name table (format 0, Windows Unicode) with these family, subfamily and PostScript names,
/// and a Traditional Chinese (zh-TW) family name when given; `padding` unreferenced bytes follow.
fn name_table(family: &str, style: &str, postscript: &str, zh_family: Option<&str>, padding: usize) -> Vec<u8> {
    let mut records = vec![(0x0409u16, 1u16, family), (0x0409, 2, style), (0x0409, 4, family), (0x0409, 6, postscript)];
    records.extend(zh_family.map(|z| (0x0404, 1, z)));
    // Sorted by language as the format requires: a Windows font's Traditional Chinese (0x0404)
    // names come before its US English (0x0409) ones.
    records.sort_by_key(|&(lang, id, _)| (lang, id));
    let mut strings = Vec::new();
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(records.len() as u16).to_be_bytes());
    out.extend_from_slice(&((6 + 12 * records.len()) as u16).to_be_bytes());
    for (lang, id, text) in records {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [3u16, 1, lang, id, utf16.len() as u16, strings.len() as u16] {
            out.extend_from_slice(&v.to_be_bytes());
        }
        strings.extend(utf16);
    }
    out.extend(strings);
    out.resize(out.len() + padding, b'x');
    out
}

/// Inter (or `base`, a font derived from it) renamed, with its OS/2 weight, fsType and code page
/// range 1 replaced.
struct Face<'a> {
    base: &'a [u8],
    family: &'a str,
    zh: Option<&'a str>,
    weight: u16,
    fs_type: u16,
    big5: bool,
}

impl Face<'_> {
    fn of(family: &str) -> Face<'_> {
        Face { base: INTER, family, zh: None, weight: 400, fs_type: 0, big5: true }
    }

    fn bytes(&self) -> Vec<u8> {
        let ps: String = self.family.chars().filter(|c| !c.is_whitespace()).collect();
        let style = if self.weight >= 700 { "Bold" } else { "Regular" };
        let mut t: Vec<_> = tables(self.base).into_iter().filter(|(t, _)| t != b"name").collect();
        t.push((*b"name", name_table(self.family, style, &format!("{ps}-{style}"), self.zh, 0)));
        let os2 = &mut t.iter_mut().find(|(t, _)| t == b"OS/2").unwrap().1;
        os2[4..6].copy_from_slice(&self.weight.to_be_bytes());
        os2[8..10].copy_from_slice(&self.fs_type.to_be_bytes());
        os2[78..82].copy_from_slice(&(if self.big5 { 1u32 << 20 } else { 1 }).to_be_bytes());
        sfnt(&self.base[..4], &t, 0)
    }
}

fn dirs(dir: &Path) -> Sources {
    Sources { dirs: vec![dir.to_path_buf()], files: Vec::new() }
}

#[test]
fn a_per_user_folder_lists_each_face_of_a_collection_within_six_reads_a_face() {
    let user = tmp("per-user");
    std::fs::create_dir_all(user.join("sub")).unwrap();
    let collection = ttc(&[INTER, INTER_MEDIUM]);
    std::fs::write(user.join("Pair.TTC"), &collection).unwrap();
    std::fs::write(user.join("sub").join("Inter.ttf"), INTER).unwrap();
    std::fs::write(user.join("readme.txt"), b"not a font").unwrap();
    let stats = IoStats::default();
    let index = FontIndex::build(&dirs(&user), None, &stats);
    let counts = stats.counts();
    let _ = std::fs::remove_dir_all(&user);

    assert_eq!(index.files().len(), 2, "the font files only");
    let faces = index.faces();
    assert_eq!(faces.len(), 3);
    let in_collection: Vec<_> = faces.iter().filter(|f| index.file(f).unwrap().path.ends_with("Pair.TTC")).collect();
    assert_eq!(in_collection.iter().map(|f| f.index).collect::<Vec<_>>(), [0, 1]);
    assert_ne!(in_collection[0].postscript, in_collection[1].postscript);
    assert!(in_collection[1].weight > in_collection[0].weight);
    assert!(faces.iter().all(|f| f.permission.editable() && f.family == f.family_local && !f.flags.contains(super::index::FaceFlags::CFF)));
    assert!(counts.reads <= (MAX_READS_PER_FACE * faces.len()) as u64, "{counts:?}");
    assert!(counts.bytes < (collection.len() + INTER.len()) as u64 / 4, "the outlines are never read: {counts:?}");
    assert_eq!(counts.files_indexed, 2);
}

#[test]
fn the_traditional_chinese_family_name_is_kept_beside_the_english_one() {
    let dir = tmp("zh-name");
    std::fs::write(dir.join("kai.ttf"), Face { zh: Some("標楷體"), ..Face::of("DFKai-SB") }.bytes()).unwrap();
    let index = FontIndex::build(&dirs(&dir), None, &IoStats::default());
    let _ = std::fs::remove_dir_all(&dir);
    let face = &index.faces()[0];
    assert_eq!((face.family.as_str(), face.family_local.as_str()), ("DFKai-SB", "標楷體"));
    assert_eq!(face.class, CjkClass::Kai);
    assert!(face.big5());
}

#[test]
fn a_cached_index_costs_one_metadata_lookup_a_file_and_a_changed_file_alone_is_read_again() {
    let dir = tmp("cache");
    let names = ["a.ttf", "b.ttc", "c.otf"];
    std::fs::write(dir.join(names[0]), INTER).unwrap();
    std::fs::write(dir.join(names[1]), ttc(&[INTER, INTER_MEDIUM])).unwrap();
    std::fs::write(dir.join(names[2]), b"not a font, remembered as such").unwrap();
    let cache_file = cache::cache_path(&dir.join("settings"));

    let cold = IoStats::default();
    let first = cache::refresh(&dirs(&dir), Some(&cache_file), &cold);
    assert_eq!(cold.counts().files_indexed, 3);
    assert!(cache_file.is_file(), "the index is kept");
    assert_eq!(cache::load(&cache_file).as_ref(), Some(&first));

    let warm = IoStats::default();
    let second = cache::refresh(&dirs(&dir), Some(&cache_file), &warm);
    assert_eq!(second, first);
    let counts = warm.counts();
    assert_eq!((counts.reads, counts.bytes, counts.files_indexed), (0, 0, 0), "{counts:?}");
    // The settings folder is in the scanned folder here: one lookup per entry, files and folders.
    let entries = names.len() as u64 + 3; // settings, settings/cache, the cache file
    assert_eq!(counts.metadata, entries);

    // A new modification time is a new file: it alone is read again.
    let changed = std::fs::OpenOptions::new().write(true).open(dir.join(names[0])).unwrap();
    changed.set_modified(std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).unwrap();
    drop(changed);
    let after = IoStats::default();
    let third = cache::refresh(&dirs(&dir), Some(&cache_file), &after);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(after.counts().files_indexed, 1);
    assert!(after.counts().reads > 0 && after.counts().reads <= MAX_READS_PER_FACE as u64);
    assert_eq!(third.faces(), first.faces(), "same bytes, same faces");
    assert_ne!(third.files(), first.files());
}

/// Bytes that must not crash the index: every face of them is either read or left out.
fn hostile_fonts() -> Vec<(&'static str, Vec<u8>)> {
    let mut out: Vec<(&str, Vec<u8>)> = vec![
        ("empty.ttf", Vec::new()),
        ("short.ttf", b"\0\x01\0\0\0\x01".to_vec()),
        ("half.ttf", INTER[..INTER.len() / 2].to_vec()),
        ("head-only.ttf", INTER[..4096].to_vec()),
        ("text.otf", b"OTTO this is not a font at all, only text long enough".repeat(10)),
    ];
    let header = |count: u32, offsets: &[u32]| {
        let mut b = b"ttcf\0\x01\0\0".to_vec();
        b.extend_from_slice(&count.to_be_bytes());
        for o in offsets {
            b.extend_from_slice(&o.to_be_bytes());
        }
        b
    };
    out.push(("count-max.ttc", header(u32::MAX, &[12; 8])));
    out.push(("offsets-zero.ttc", header(2, &[0, 0])));
    out.push(("offsets-max.ttc", header(2, &[u32::MAX, u32::MAX - 11])));
    out.push(("offsets-self.ttc", header(1, &[12])));
    // A collection claiming a thousand faces, all the same real one: at most 32 are read.
    let mut many = header(1000, &[]);
    let at = 12 + 4 * 1000;
    many.extend((0..1000).flat_map(|_| (at as u32).to_be_bytes()));
    many.extend(sfnt(&INTER[..4], &tables(INTER), at));
    out.push(("many.ttc", many));
    // Directory edits on a real font.
    let edit = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut b = INTER.to_vec();
        f(&mut b);
        b
    };
    let record = |b: &[u8], tag: &[u8; 4]| (0..usize::from(be16(b, 4))).map(|i| 12 + 16 * i).find(|&r| &b[r..r + 4] == tag).unwrap();
    out.push(("tables-max.ttf", edit(&|b| b[4..6].copy_from_slice(&u16::MAX.to_be_bytes()))));
    out.push(("tables-zero.ttf", edit(&|b| b[4..6].copy_from_slice(&0u16.to_be_bytes()))));
    for tag in [b"name", b"head", b"OS/2", b"hhea", b"maxp"] {
        out.push((
            "offset-max.ttf",
            edit(&|b| {
                let r = record(b, tag);
                b[r + 8..r + 12].copy_from_slice(&u32::MAX.to_be_bytes());
            }),
        ));
        out.push((
            "length-max.ttf",
            edit(&|b| {
                let r = record(b, tag);
                b[r + 12..r + 16].copy_from_slice(&u32::MAX.to_be_bytes());
            }),
        ));
        out.push((
            "offset-zero.ttf",
            edit(&|b| {
                let r = record(b, tag);
                b[r + 8..r + 12].copy_from_slice(&0u32.to_be_bytes());
            }),
        ));
    }
    // Every wanted table pointing at the same bytes.
    out.push((
        "overlap.ttf",
        edit(&|b| {
            let at = be32(b, record(b, b"name") + 8);
            for tag in [b"head", b"OS/2", b"hhea", b"maxp"] {
                let r = record(b, tag);
                b[r + 8..r + 12].copy_from_slice(&at.to_be_bytes());
            }
        }),
    ));
    out
}

#[test]
fn malformed_fonts_are_left_out_without_panicking_and_within_the_read_budget() {
    let dir = tmp("hostile");
    for (i, (name, bytes)) in hostile_fonts().into_iter().enumerate() {
        std::fs::write(dir.join(format!("{i:02}-{name}")), bytes).unwrap();
    }
    std::fs::create_dir_all(dir.join("folder.ttf")).unwrap();
    let stats = IoStats::default();
    let index = FontIndex::build(&dirs(&dir), None, &stats);
    let counts = stats.counts();
    let _ = std::fs::remove_dir_all(&dir);
    let faces = index.faces();
    let from = |suffix: &str| faces.iter().filter(|f| index.file(f).unwrap().path.to_string_lossy().ends_with(suffix)).count();
    assert_eq!(from("many.ttc"), MAX_FACES as usize, "a collection is read to 32 faces");
    for gone in ["empty.ttf", "short.ttf", "text.otf", "count-max.ttc", "offsets-zero.ttc", "offsets-max.ttc", "tables-max.ttf", "tables-zero.ttf"] {
        assert_eq!(from(gone), 0, "{gone}");
    }
    let files = index.files().len() as u64;
    assert!(counts.reads <= files + MAX_READS_PER_FACE as u64 * faces.len().max(1) as u64 * 2, "{counts:?}");
}

#[test]
fn an_os2_table_past_the_end_of_the_file_reads_as_restricted() {
    let dir = tmp("os2-gone");
    let mut b = INTER.to_vec();
    let r = (0..usize::from(be16(&b, 4))).map(|i| 12 + 16 * i).find(|&r| &b[r..r + 4] == b"OS/2").unwrap();
    b[r + 8..r + 12].copy_from_slice(&u32::MAX.to_be_bytes());
    std::fs::write(dir.join("f.ttf"), b).unwrap();
    let index = FontIndex::build(&dirs(&dir), None, &IoStats::default());
    let _ = std::fs::remove_dir_all(&dir);
    let face = &index.faces()[0];
    assert_eq!(face.permission.level, EmbedLevel::Restricted);
}

#[test]
fn a_large_name_table_is_read_within_the_face_budget() {
    let dir = tmp("large-name");
    let mut t: Vec<_> = tables(INTER).into_iter().filter(|(t, _)| t != b"name").collect();
    t.push((*b"name", name_table("Big Name", "Regular", "BigName-Regular", None, 700 << 10)));
    std::fs::write(dir.join("big.ttf"), sfnt(&INTER[..4], &t, 0)).unwrap();
    let stats = IoStats::default();
    let index = FontIndex::build(&dirs(&dir), None, &stats);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(index.faces()[0].family, "Big Name", "the records before the cut are read");
    assert!(stats.counts().bytes <= MAX_FACE_BYTES + (4 << 10), "{:?}", stats.counts());
}

#[test]
fn registered_files_join_the_folders_once() {
    let dir = tmp("registered");
    let elsewhere = tmp("registered-elsewhere");
    std::fs::write(dir.join("in-folder.ttf"), INTER).unwrap();
    std::fs::write(elsewhere.join("own-folder.otf"), INTER_MEDIUM).unwrap();
    let registered = super::windows::registered_font_files(
        vec![("A".into(), "in-folder.ttf".into()), ("B".into(), elsewhere.join("own-folder.otf").to_string_lossy().into_owned())],
        Some(&dir),
    );
    let index = FontIndex::build(&Sources { dirs: vec![dir.clone()], files: registered }, None, &IoStats::default());
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&elsewhere);
    assert_eq!(index.files().len(), 2, "{:?}", index.files());
    assert_eq!(index.faces().len(), 2);
}

#[test]
fn malformed_cache_files_are_discarded() {
    let dir = tmp("bad-cache");
    std::fs::write(dir.join("a.ttf"), INTER).unwrap();
    std::fs::write(dir.join("b.ttc"), ttc(&[INTER, INTER_MEDIUM])).unwrap();
    let index = FontIndex::build(&dirs(&dir), None, &IoStats::default());
    let good = cache::encode(&index);
    assert_eq!(cache::decode(&good).as_ref(), Some(&index));
    for cut in 0..good.len() {
        assert!(cache::decode(&good[..cut]).is_none(), "cut at {cut}");
    }
    let mut longer = good.clone();
    longer.push(0);
    assert!(cache::decode(&longer).is_none(), "trailing bytes");
    let mut version = good.clone();
    version[8] = 2;
    assert!(cache::decode(&version).is_none(), "another version");
    let mut count = good.clone();
    count[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(cache::decode(&count).is_none(), "more files than bytes");
    let mut path_len = good.clone();
    path_len[16..18].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(cache::decode(&path_len).is_none(), "a path longer than allowed");
    assert!(cache::decode(&vec![0; cache::MAX_CACHE_BYTES + 1]).is_none());
    // Any single byte changed: never a panic.
    for i in 0..good.len() {
        for v in [0u8, 1, 0x7F, 0xFF] {
            let mut b = good.clone();
            b[i] = v;
            let _ = cache::decode(&b);
        }
    }
    // A broken cache file is rebuilt from the fonts and replaced.
    let cache_file = dir.join("cache.bin");
    std::fs::write(&cache_file, &good[..good.len() / 2]).unwrap();
    let stats = IoStats::default();
    let rebuilt = cache::refresh(&Sources { dirs: vec![dir.clone()], files: Vec::new() }, Some(&cache_file), &stats);
    assert_eq!(rebuilt.faces(), index.faces());
    assert_eq!(stats.counts().files_indexed, 2);
    assert_eq!(cache::load(&cache_file).as_ref(), Some(&rebuilt));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder of renamed Inters standing in for Windows' Traditional Chinese faces.
fn hant_folder(name: &str) -> PathBuf {
    let dir = tmp(name);
    let faces = [
        ("pmingliu.ttf", Face::of("PMingLiU")),
        ("mingliu-restricted.ttf", Face { fs_type: 0x0002, ..Face::of("MingLiU") }),
        ("mingliu.ttf", Face::of("MingLiU")),
        ("msjh.ttf", Face { zh: Some("微軟正黑體"), ..Face::of("Microsoft JhengHei") }),
        ("msjhbd.ttf", Face { weight: 700, zh: Some("微軟正黑體"), ..Face::of("Microsoft JhengHei") }),
        ("kai.ttf", Face { zh: Some("標楷體"), ..Face::of("DFKai-SB") }),
        ("latin.ttf", Face { big5: false, ..Face::of("Latin Only") }),
        ("preview.ttf", Face { fs_type: 0x0104, ..Face::of("No Subset Big5") }),
    ];
    for (file, face) in faces {
        std::fs::write(dir.join(file), face.bytes()).unwrap();
    }
    for i in 0..10 {
        std::fs::write(dir.join(format!("big5-{i}.ttf")), Face::of(&format!("Vendor Font {i}")).bytes()).unwrap();
    }
    dir
}

fn want(class: CjkClass, bold: bool) -> ChainRequest {
    ChainRequest { class, bold, region: HanRegion::Hant }
}

#[test]
fn traditional_chinese_candidates_follow_the_class_order_then_big5_faces() {
    let dir = hant_folder("resolver-order");
    let stats = Arc::new(IoStats::default());
    let index = Arc::new(FontIndex::build(&dirs(&dir), None, &stats));
    let resolver = SystemResolver::new(index.clone(), stats);
    let families = |want: ChainRequest| resolver.plan(&want).iter().map(|f| (f.family.clone(), f.weight)).collect::<Vec<_>>();

    let serif = families(want(CjkClass::Serif, false));
    assert_eq!(serif[..3], [("PMingLiU".into(), 400), ("MingLiU".into(), 400), ("Microsoft JhengHei".into(), 400)]);
    assert_eq!(serif.len(), 3 + MAX_BIG5_FALLBACKS, "then at most eight other Big5 families");
    // DFKai-SB is drawn for Big5 too, though not a serif family.
    assert!(serif[3..].iter().all(|(f, _)| f.starts_with("Vendor Font") || f == "DFKai-SB"), "{serif:?}");
    assert!(!serif.iter().any(|(f, _)| f == "Latin Only" || f == "No Subset Big5"), "not Big5, or not to be subset");
    // The restricted MingLiU is never offered.
    let mingliu = resolver.plan(&want(CjkClass::Serif, false))[1];
    assert!(index.file(mingliu).unwrap().path.ends_with("mingliu.ttf"));

    assert_eq!(families(want(CjkClass::Sans, true))[0], ("Microsoft JhengHei".into(), 700), "bold takes the bold face");
    assert_eq!(families(want(CjkClass::Sans, false))[0], ("Microsoft JhengHei".into(), 400));
    assert_eq!(families(want(CjkClass::Kai, false))[..2], [("DFKai-SB".into(), 400), ("Microsoft JhengHei".into(), 400)]);
    assert!(resolver.plan(&ChainRequest { region: HanRegion::Hans, ..want(CjkClass::Sans, false) }).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn prepared_candidates_are_answered_from_memory() {
    let dir = hant_folder("resolver-memory");
    let stats = Arc::new(IoStats::default());
    let index = Arc::new(FontIndex::build(&dirs(&dir), None, &stats));
    let resolver = SystemResolver::new(index, stats.clone());
    let kai = want(CjkClass::Kai, false);
    assert!(resolver.candidates(&kai).is_empty(), "nothing is read to answer");
    let before = stats.counts();
    let prepared = resolver.prepare(&kai);
    let read = stats.counts();
    assert!(read.reads > before.reads);
    assert_eq!(prepared.len(), resolver.plan(&kai).len());
    let answered = resolver.candidates(&kai);
    assert_eq!(stats.counts(), read, "no I/O once prepared");
    assert_eq!(answered.iter().map(|f| f.postscript.clone()).collect::<Vec<_>>(), prepared.iter().map(|f| f.postscript.clone()).collect::<Vec<_>>());
    assert_eq!(&*answered[0].family, "標楷體");
    assert!(answered[0].coverage.has('A'));
    let key = pdfcraft_fonts::FaceKey { postscript: answered[0].postscript.to_string(), family: String::new(), index: 0, digest: [0; 16] };
    assert!(resolver.by_key(&key).is_some());
    // Preparing again reads nothing: the bytes and coverages are cached.
    let _ = resolver.prepare(&kai);
    assert_eq!(stats.counts(), read);
    assert!(resolver.store().cached_bytes() > 0);
    resolver.store().release_idle(std::time::Instant::now() + super::resolver::IDLE);
    assert_eq!(resolver.store().cached_bytes(), 0, "idle bytes are let go");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_changed_since_it_was_indexed_is_not_read() {
    let dir = tmp("stale");
    std::fs::write(dir.join("kai.ttf"), Face::of("DFKai-SB").bytes()).unwrap();
    let stats = Arc::new(IoStats::default());
    let index = Arc::new(FontIndex::build(&dirs(&dir), None, &stats));
    std::fs::write(dir.join("kai.ttf"), INTER_MEDIUM).unwrap();
    let resolver = SystemResolver::new(index, stats);
    assert!(resolver.prepare(&want(CjkClass::Kai, false)).is_empty(), "another file now: index again first");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn discovery_lists_every_face_a_users_font_permits_and_open_only_the_openly_licensed() {
    use pdfcraft_fonts::embedding::FontPolicy;
    let dir = tmp("discover-ttc");
    std::fs::write(dir.join("pair.ttc"), ttc(&[INTER, INTER_MEDIUM])).unwrap();
    std::fs::write(dir.join("unlicensed.ttc"), ttc(&[&Face::of("No Licence Record").bytes()])).unwrap();
    let sources = super::root_sources(std::slice::from_ref(&dir));
    let found = super::discover_sources(&sources, FontPolicy::Permission, super::MAX_DISCOVERY_READ);
    let open_only = super::discover_sources(&sources, FontPolicy::OpenOnly, super::MAX_DISCOVERY_READ);
    let _ = std::fs::remove_dir_all(&dir);
    let faces = |found: &[super::FontFile]| found.iter().map(|f| (f.face.clone(), f.index, f.collection)).collect::<Vec<_>>();
    let s = |f: &str, i, c| (f.to_string(), i, c);
    assert_eq!(faces(&found), [s("Inter-Medium", 1, true), s("Inter-Regular", 0, true), s("NoLicenceRecord-Regular", 0, true)]);
    assert_eq!(faces(&open_only), [s("Inter-Medium", 1, true), s("Inter-Regular", 0, true)]);
    assert!(found.iter().all(|f| f.embedding.editable()));
}

#[test]
fn discovery_of_a_per_user_font_folder_lists_collection_faces_and_marks_those_that_may_not_be_embedded() {
    use pdfcraft_fonts::embedding::FontPolicy;
    let local = tmp("discover-per-user");
    let env = super::windows::WinEnv { windir: None, local_app_data: Some(local.clone()) };
    let user_fonts = env.font_dirs().pop().unwrap();
    std::fs::create_dir_all(&user_fonts).unwrap();
    let commercial = Face { fs_type: 0x0008, ..Face::of("Commercial Ming") }.bytes();
    let restricted = Face { fs_type: 0x0002, ..Face::of("Restricted Kai") }.bytes();
    let bitmap = Face { fs_type: 0x0200, ..Face::of("Bitmap Hei") }.bytes();
    std::fs::write(user_fonts.join("family.ttc"), ttc(&[&commercial, &Face { weight: 700, fs_type: 0x0008, ..Face::of("Commercial Ming") }.bytes()]))
        .unwrap();
    std::fs::write(user_fonts.join("restricted.ttf"), &restricted).unwrap();
    std::fs::write(user_fonts.join("bitmap.otf"), &bitmap).unwrap();
    // A variable face can't be embedded at all: not listed.
    let mut variable = tables(&Face::of("Variable Sans").bytes());
    variable.push((*b"fvar", vec![0; 16]));
    std::fs::write(user_fonts.join("variable.ttf"), sfnt(&INTER[..4], &variable, 0)).unwrap();
    let found = super::discover_sources(&Sources { dirs: env.font_dirs(), files: Vec::new() }, FontPolicy::Permission, super::MAX_DISCOVERY_READ);
    let _ = std::fs::remove_dir_all(&local);
    let listed: Vec<_> = found.iter().map(|f| (f.face.as_str(), f.index, f.collection, f.embedding.level)).collect();
    assert_eq!(
        listed,
        [
            ("BitmapHei-Regular", 0, false, EmbedLevel::BitmapOnly),
            ("CommercialMing-Bold", 1, true, EmbedLevel::Editable),
            ("CommercialMing-Regular", 0, true, EmbedLevel::Editable),
            ("RestrictedKai-Regular", 0, false, EmbedLevel::Restricted),
        ]
    );
}

#[test]
fn chinese_after_a_latin_face_of_a_per_user_collection_is_drawn_from_an_installed_face_and_saved() {
    use crate::{Edit, EditNotice, Session};
    let dir = tmp("chain-session");
    let han = pdfcraft_fonts::testing::inter_as_han(INTER).unwrap();
    let latin = Face { big5: false, ..Face::of("Latin Only") }.bytes();
    let jhenghei = Face { base: &han, zh: Some("微軟正黑體"), ..Face::of("Microsoft JhengHei") }.bytes();
    let collection = ttc(&[&latin, &jhenghei]);
    std::fs::write(dir.join("user.ttc"), &collection).unwrap();
    let stats = Arc::new(IoStats::default());
    let index = Arc::new(FontIndex::build(&dirs(&dir), None, &stats));
    let resolver = SystemResolver::new(index, stats);
    assert_eq!(resolver.prepare(&want(CjkClass::Sans, false)).len(), 1, "the collection's second face is planned");

    let mut s = Session::new();
    s.set_fallback_faces(Arc::new(resolver));
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank.clone(), None).unwrap();
    let key = s.load_text_face(Arc::from(collection), 0, pdfcraft_fonts::FaceOrigin::Installed).unwrap();
    s.apply(id, Edit::RegisterTextFace { page: 0, key: key.clone() }).unwrap();
    let resource = s.get(id).unwrap().text_face_resource(0, &key).unwrap();
    let text = pdfcraft_edit::AddedText {
        rect: [20.0, 120.0, 280.0, 180.0],
        text: "Note 中文".into(),
        size: 18.0,
        font_resource: Some(resource),
        ..Default::default()
    };
    s.apply(id, Edit::AddText { page: 0, text }).unwrap();
    let used: Vec<String> = s
        .get(id)
        .unwrap()
        .edit_notices
        .iter()
        .filter_map(|n| match n {
            EditNotice::Substituted(g) => Some(format!("{}:{}", g.used, g.chars)),
            _ => None,
        })
        .collect();
    assert_eq!(used, ["微軟正黑體:中文"]);

    let saved = s.save_bytes(id).unwrap();
    let doc = pdfcraft_cos::Document::open(saved.clone()).unwrap();
    let page = pdfcraft_model::pages(&doc)[0].dict.clone();
    let res = doc.resolve(page.get(b"Resources").unwrap());
    let fonts = doc.resolve(res.as_dict().unwrap().get(b"Font").unwrap()).as_dict().unwrap().clone();
    let fallbacks = fonts
        .iter()
        .filter_map(|(_, f)| doc.resolve(f).as_dict().cloned())
        .filter(|f| pdfcraft_fonts::subset::read_fallback(&doc, f).is_some())
        .count();
    assert_eq!(fallbacks, 1, "one font says it stands in for the chosen one");
    let re = s.open("saved.pdf", None, saved, None).unwrap();
    let shown: String = s.get(re).unwrap().text_lines(0).iter().map(|l| l.text.clone()).collect();
    assert!(shown.contains("Note 中文"), "{shown:?}");
    let render = |bytes: Arc<Vec<u8>>| {
        let mut r = pdfcraft_render::PageRenderer::new(bytes, Default::default());
        r.render(pdfcraft_render::RenderRequest { page: 0, scale: 1.0, ..Default::default() }).rgba.to_vec()
    };
    assert_ne!(render(s.get(re).unwrap().display.clone()), render(blank), "the reopened page has ink");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Windows' own Traditional Chinese collections, from stand-ins: Microsoft JhengHei (`msjh.ttc`,
/// its UI face second; editable embedding, 0x0008) and its bold, PMingLiU and MingLiU
/// (`mingliu.ttc`), DFKai-SB (`kaiu.ttf`), each with its Chinese family name listed before the
/// English one, in `%WINDIR%\Fonts` of a folder standing for the system drive. The font
/// folders.
fn windows_fonts(root: &Path, han: &str) -> Vec<PathBuf> {
    let env = super::windows::WinEnv { windir: Some(root.join("Windows")), local_app_data: Some(root.join("AppData")) };
    let fonts = env.fonts_dir().unwrap();
    std::fs::create_dir_all(&fonts).unwrap();
    let han = pdfcraft_fonts::testing::inter_as_han_of(INTER, han).unwrap();
    let face = |family, zh, weight| Face { base: &han, zh, weight, fs_type: 0x0008, ..Face::of(family) }.bytes();
    let jhenghei = face("Microsoft JhengHei", Some("微軟正黑體"), 400);
    let ui = face("Microsoft JhengHei UI", None, 400);
    std::fs::write(fonts.join("msjh.ttc"), ttc(&[&jhenghei, &ui])).unwrap();
    std::fs::write(fonts.join("msjhbd.ttc"), ttc(&[&face("Microsoft JhengHei", Some("微軟正黑體"), 700)])).unwrap();
    let (pming, ming) = (face("PMingLiU", Some("新細明體"), 400), face("MingLiU", Some("細明體"), 400));
    std::fs::write(fonts.join("mingliu.ttc"), ttc(&[&ming, &pming])).unwrap();
    std::fs::write(fonts.join("kaiu.ttf"), face("DFKai-SB", Some("標楷體"), 400)).unwrap();
    env.font_dirs()
}

/// The requests the app prepares: sans, serif and kai, upright and bold.
fn app_wants() -> Vec<ChainRequest> {
    [CjkClass::Sans, CjkClass::Serif, CjkClass::Kai].into_iter().flat_map(|class| [false, true].map(|bold| want(class, bold))).collect()
}

#[test]
fn windows_collections_are_found_by_their_english_family_names_listed_after_the_chinese_ones() {
    let root = tmp("win-names");
    let sources = Sources { dirs: windows_fonts(&root, "中文"), files: Vec::new() };
    let resolver = super::resolver_of(&sources, None, &app_wants());
    let first = |class, bold| resolver.plan(&want(class, bold)).first().map(|f| (f.family.clone(), f.family_local.clone(), f.index, f.weight));
    let jhenghei = |weight| Some(("Microsoft JhengHei".to_string(), "微軟正黑體".to_string(), 0, weight));
    assert_eq!(first(CjkClass::Sans, false), jhenghei(400), "Helvetica's class, sans, asks for Microsoft JhengHei first");
    assert_eq!(first(CjkClass::Sans, true), jhenghei(700));
    assert_eq!(first(CjkClass::Serif, false), Some(("PMingLiU".into(), "新細明體".into(), 1, 400)), "the collection's second face");
    assert_eq!(first(CjkClass::Kai, false), Some(("DFKai-SB".into(), "標楷體".into(), 0, 400)));
    let sans = resolver.candidates(&want(CjkClass::Sans, false));
    assert_eq!(sans.first().map(|f| (&*f.family, f.coverage.has('中'))), Some(("微軟正黑體", true)), "answered from memory once prepared");
    let _ = std::fs::remove_dir_all(&root);
}

/// The installed faces are read off the interface thread, and the user may type before they
/// come: Chinese added in Helvetica, or written in a page's paragraph (Edit text), is drawn with
/// the bundled faces meanwhile, and again with Microsoft JhengHei once the faces come, as the
/// same undo step, so the saved file has JhengHei's glyphs and the report names it.
#[test]
fn text_drawn_while_the_installed_faces_are_read_is_drawn_again_with_microsoft_jhenghei() {
    use crate::{Edit, Session};
    const TEXT: &str = "中文字是驢倉頡米";
    let root = tmp("win-pending");
    let sources = Sources { dirs: windows_fonts(&root, TEXT), files: Vec::new() };
    let settings = root.join("settings");
    // A page with Latin text for Edit text to add to.
    let mut s = Session::new();
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank.clone(), None).unwrap();
    let latin = pdfcraft_edit::AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "ab".into(), size: 18.0, ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: latin.clone() }).unwrap();
    let with_latin = s.save_bytes(id).unwrap();
    let edits: [(&[u8], Edit); 3] = [
        (&blank, Edit::AddText { page: 0, text: pdfcraft_edit::AddedText { text: TEXT.into(), ..latin } }),
        (&with_latin, Edit::EditTextLine { page: 0, line: 0, text: format!("ab{TEXT}") }),
        (&with_latin, Edit::EditTextBlock { page: 0, block: 0, text: format!("ab{TEXT}"), style: Default::default() }),
    ];
    for (start, edit) in edits {
        let mut s = Session::new();
        s.set_text_language("zh-TW");
        s.expect_fallback_faces();
        let id = s.open("a.pdf", None, Arc::new(start.to_vec()), None).unwrap();
        s.apply(id, edit.clone()).unwrap();
        let used = |s: &Session| {
            s.get(id)
                .unwrap()
                .font_substitutions()
                .iter()
                .filter(|r| TEXT.chars().any(|c| r.chars.contains(c)))
                .map(|r| r.used.clone())
                .collect::<Vec<_>>()
        };
        let before = used(&s);
        assert!(!before.is_empty() && !before.iter().any(|u| u == "微軟正黑體"), "the faces are still being read: {before:?}");

        let resolver = super::resolver_of(&sources, Some(&settings), &app_wants());
        assert_eq!(s.set_fallback_faces(resolver), [id], "{edit:?}");
        assert_eq!(used(&s), ["微軟正黑體"], "{edit:?}");
        // The saved file says so too: its report is rebuilt from the fonts written.
        let saved = s.save_bytes(id).unwrap();
        let reopened = s.open("saved.pdf", None, saved, None).unwrap();
        let report = s.get(reopened).unwrap().font_substitutions();
        assert!(report.iter().any(|r| r.used == "微軟正黑體" && TEXT.chars().all(|c| r.chars.contains(c))), "{edit:?}: {report:?}");
        assert!(report.iter().all(|r| r.used == "微軟正黑體" || !TEXT.chars().any(|c| r.chars.contains(c))), "{edit:?}: {report:?}");
        // One undo step takes the text away, as it did before the faces came.
        s.undo(id).unwrap();
        assert!(used(&s).is_empty(), "{edit:?}");
        assert!(s.undo(id).is_err(), "{edit:?}: no step was added");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// So are a header and a watermark applied before the faces came, as the same undo steps.
#[test]
fn chinese_page_marks_are_drawn_again_with_the_installed_faces() {
    use crate::{Edit, HeaderFooter, Session, Watermark};
    const TEXT: &str = "中文字是";
    let root = tmp("win-marks");
    let sources = Sources { dirs: windows_fonts(&root, TEXT), files: Vec::new() };
    let mut s = Session::new();
    s.expect_fallback_faces();
    let blank = s.create_blank(300.0, 200.0, 2).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    let mut settings = HeaderFooter::default();
    settings.text[1] = TEXT.into();
    let edits = [
        Edit::AddHeaderFooter { pages: vec![0, 1], settings, replace: false },
        Edit::AddWatermark { pages: vec![0, 1], settings: Watermark { text: TEXT.into(), ..Default::default() }, replace: false, file: None },
    ];
    // Without a bundled face that draws it there is nothing to draw again.
    if edits.into_iter().any(|e| s.apply(id, e).is_err()) {
        assert!(pdfcraft_fonts::bundled_faces().all(|f| !pdfcraft_fonts::embedding::covers(f.bytes, TEXT)));
        return;
    }
    let mark_fonts = |s: &mut Session| -> Vec<String> {
        let doc = pdfcraft_cos::Document::open(s.save_bytes(id).unwrap()).unwrap();
        let page = pdfcraft_model::pages(&doc).swap_remove(1);
        let res = doc.dict(page.dict.get(b"Resources").unwrap()).unwrap();
        let fonts = doc.dict(res.get(b"Font").unwrap()).unwrap();
        let marks = fonts.iter().filter(|(k, _)| k.starts_with(b"PCMk"));
        marks.map(|(_, f)| String::from_utf8_lossy(doc.dict(f).unwrap().name(b"BaseFont").unwrap()).into_owned()).collect()
    };
    let resolver = super::resolver_of(&sources, None, &app_wants());
    let wanted = resolver.candidates(&app_wants()[0])[0].postscript.to_string();
    assert_eq!(s.set_fallback_faces(resolver), [id]);
    let fonts = mark_fonts(&mut s);
    assert!(fonts.len() == 2 && fonts.iter().all(|f| f.ends_with(&format!("+{wanted}"))), "{wanted}: {fonts:?}");
    s.undo(id).unwrap();
    s.undo(id).unwrap();
    assert!(s.undo(id).is_err(), "no step was added");
    let _ = std::fs::remove_dir_all(&root);
}

/// The faces come after the document changed in another way (an undo here): what was drawn
/// stays as it is, and nothing else is touched.
#[test]
fn text_is_not_drawn_again_once_its_document_changed_otherwise() {
    use crate::{Edit, Session};
    let root = tmp("win-changed");
    let sources = Sources { dirs: windows_fonts(&root, "中文"), files: Vec::new() };
    let mut s = Session::new();
    s.expect_fallback_faces();
    let blank = s.create_blank(300.0, 200.0, 1).unwrap();
    let id = s.open("blank.pdf", None, blank, None).unwrap();
    let t = pdfcraft_edit::AddedText { rect: [20.0, 120.0, 280.0, 180.0], text: "中文".into(), size: 18.0, ..Default::default() };
    s.apply(id, Edit::AddText { page: 0, text: t }).unwrap();
    s.undo(id).unwrap();
    assert!(s.set_fallback_faces(super::resolver_of(&sources, None, &app_wants())).is_empty());
    s.redo(id).unwrap();
    assert!(!s.get(id).unwrap().font_substitutions().iter().any(|r| r.used == "微軟正黑體"), "the redone step is the one undone");
    let _ = std::fs::remove_dir_all(&root);
}
