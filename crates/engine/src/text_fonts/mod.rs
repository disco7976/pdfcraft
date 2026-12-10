//! Explicit document-font discovery. Interface fallbacks never enter this catalogue.
//!
//! [`discover`] lists the faces on the user's computer a document may take, by the policy of
//! [`pdfcraft_fonts::embedding::validate_user_font`]: whatever the face's own embedding permission
//! says, faces that may not be embedded included and marked. The [`index`] behind it lists every
//! installed face for the per-character fallback chain ([`resolver`]) too, with a persistent
//! [`cache`] and the Windows registry's fonts ([`windows`]).
use std::path::{Path, PathBuf};

use pdfcraft_fonts::embedding::FontPolicy;

pub mod cache;
pub mod faces;
pub mod index;
pub mod resolver;
pub mod windows;

pub use faces::{TextFaces, keep_bundled_fallbacks, system_fonts_allowed, whole_font_refusal};
#[cfg(not(target_arch = "wasm32"))]
pub use faces::{resolver_of, system_resolver};
pub use index::{FaceRecord, FontIndex, IoCounts, IoStats, Sources, io_on_this_thread};
pub use resolver::SystemResolver;

#[derive(Clone, Debug)]
pub struct FontFile {
    pub path: PathBuf,
    /// The face's index in a `.ttc`/`.otc` collection; 0 for a single font.
    pub index: u32,
    /// Whether the file is a collection (embedding one face of it whole is not supported yet).
    pub collection: bool,
    pub family: String,
    /// The family name in Traditional Chinese when the face has one, else `family`.
    pub family_local: String,
    pub face: String,
    /// What the face's OS/2 `fsType` permits.
    pub embedding: pdfcraft_fonts::EmbedPermission,
}

/// The name automation and reports give an embedding permission (OS/2 `fsType`).
pub fn embedding_name(level: pdfcraft_fonts::EmbedLevel) -> &'static str {
    use pdfcraft_fonts::EmbedLevel;
    match level {
        EmbedLevel::Installable => "installable",
        EmbedLevel::Editable => "editable",
        EmbedLevel::PreviewPrint => "preview_print",
        EmbedLevel::Restricted => "restricted",
        EmbedLevel::BitmapOnly => "bitmap_only",
    }
}

/// The most font data one discovery reads: the indexed tables of the faces (a few kilobytes each,
/// 256 KiB at most), and under [`FontPolicy::OpenOnly`] the whole files whose licence is checked.
pub const MAX_DISCOVERY_READ: u64 = 256 << 20;
/// The most faces one discovery lists.
pub const MAX_LISTED_FACES: usize = 8_192;
/// The largest file whose faces are listed: the largest a document can take a face from
/// ([`resolver::MAX_FACE_FILE`]).
pub const MAX_LISTED_FILE: u64 = resolver::MAX_FACE_FILE;
/// The largest file [`FontPolicy::OpenOnly`] lists: the largest embedded whole.
const MAX_OPEN_ONLY_FILE: u64 = 16 << 20;

/// The font folders of this platform, the system's and the user's, as the font catalogue lists
/// them; discovery is performed only on request.
pub fn installed_directories() -> Vec<PathBuf> {
    craft_font_catalog::font_dirs(&craft_font_catalog::FontEnv::from_process())
}

/// The faces of the fonts installed on this computer ([`Sources::system`]: the font folders, on
/// Windows the per-user one and the registry's files too), by the environment's policy.
pub fn discover_installed() -> Vec<FontFile> {
    discover_sources(&Sources::system(), FontPolicy::current(), MAX_DISCOVERY_READ)
}

/// The faces of the fonts in `roots` (folders, or font files), by the environment's policy. Only
/// the roots themselves are resolved; links below them are not followed, so a scan of an
/// automation read root stays inside it. The caller controls roots (automation resolves
/// confinement before calling this).
pub fn discover(roots: &[PathBuf]) -> Vec<FontFile> {
    discover_budgeted(roots, MAX_DISCOVERY_READ)
}

/// [`discover`] reading at most about `budget` bytes of font data.
pub fn discover_budgeted(roots: &[PathBuf], budget: u64) -> Vec<FontFile> {
    discover_sources(&root_sources(roots), FontPolicy::current(), budget)
}

/// `roots` (at most 16), resolved, as folders and files to scan.
pub fn root_sources(roots: &[PathBuf]) -> Sources {
    let mut sources = Sources::default();
    for root in roots.iter().take(16).filter_map(|r| r.canonicalize().ok()) {
        match std::fs::metadata(&root) {
            Ok(m) if m.is_dir() => sources.dirs.push(root),
            Ok(m) if m.is_file() => sources.files.push(root),
            _ => {}
        }
    }
    sources
}

/// The faces of the font files in `sources` that `policy` lets a document take, read from the
/// [`FontIndex`] (a few positioned reads a face, never whole files) within `budget` bytes, at most
/// [`MAX_LISTED_FACES`]. Every face of a collection is listed on its own, files up to
/// [`MAX_LISTED_FILE`]. A face that may not be embedded (Restricted, Bitmap only) is listed with
/// that [`FontFile::embedding`]; variable faces are left out. The same face found twice (the same
/// names, permission and ranges in files of the same size and content, which only such a
/// coincidence reads whole) is listed once. [`FontPolicy::OpenOnly`] reads each
/// candidate file whole (16 MiB at most, within the same budget) to check its licence
/// ([`pdfcraft_fonts::embedding::validate_bundled_face`]).
///
/// The structure of a face is checked when it is used, not here.
pub fn discover_sources(sources: &Sources, policy: FontPolicy, budget: u64) -> Vec<FontFile> {
    let stats = IoStats::default();
    let index = FontIndex::build_within(sources, None, &stats, budget);
    let mut whole_reads = budget.saturating_sub(stats.counts().bytes);
    let mut whole: Option<(u32, Option<Vec<u8>>)> = None;
    let mut seen = std::collections::HashMap::new();
    let mut hashes: std::collections::HashMap<PathBuf, Option<u64>> = std::collections::HashMap::new();
    let mut files = Vec::new();
    for face in index.faces() {
        if files.len() >= MAX_LISTED_FACES {
            break;
        }
        let Some(file) = index.file(face) else { continue };
        if file.size > MAX_LISTED_FILE || face.flags.contains(index::FaceFlags::VARIABLE) {
            continue;
        }
        if policy == FontPolicy::OpenOnly {
            if whole.as_ref().is_none_or(|(at, _)| *at != face.file) {
                let fits = file.size <= MAX_OPEN_ONLY_FILE && file.size <= whole_reads;
                if fits {
                    whole_reads -= file.size;
                }
                whole = Some((face.file, fits.then(|| read_whole(&file.path, file.size)).flatten()));
            }
            let bytes = whole.as_ref().and_then(|(_, b)| b.as_deref());
            if !bytes.is_some_and(|b| pdfcraft_fonts::embedding::validate_bundled_face(b, face.index).is_ok()) {
                continue;
            }
        }
        // The same face found again: the same names and permission in a file of the same size,
        // which (read whole only then) has the same content.
        let key = (
            face.postscript.clone(),
            face.family.clone(),
            face.style.clone(),
            face.index,
            file.size,
            face.fs_type,
            face.code_pages,
            face.unicode_ranges,
        );
        let same = seen.entry(key).or_insert_with(Vec::new);
        let mut content = |path: &Path| {
            if !hashes.contains_key(path) {
                let fits = file.size <= whole_reads;
                whole_reads = whole_reads.saturating_sub(file.size);
                hashes.insert(path.to_path_buf(), fits.then(|| read_whole(path, file.size)).flatten().map(|b| content_key(&b)));
            }
            hashes.get(path).copied().flatten()
        };
        let repeat = same.iter().any(|other: &PathBuf| {
            let theirs = content(other);
            theirs.is_some() && theirs == content(&file.path)
        });
        if !repeat {
            same.push(file.path.clone());
            files.push(FontFile {
                path: file.path.clone(),
                index: face.index,
                collection: face.flags.contains(index::FaceFlags::COLLECTION),
                family: face.family.clone(),
                family_local: face.family_local.clone(),
                face: face.postscript.clone(),
                embedding: face.permission,
            });
        }
    }
    files.sort_by(|a, b| a.face.cmp(&b.face).then(a.path.cmp(&b.path)).then(a.index.cmp(&b.index)));
    files
}

/// A hash of a font file's content.
fn content_key(bytes: &[u8]) -> u64 {
    use std::hash::{DefaultHasher, Hasher};
    let mut h = DefaultHasher::new();
    h.write(bytes);
    h.finish()
}

/// The file at `path`, when it is still exactly `size` bytes.
fn read_whole(path: &Path, size: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(size.saturating_add(1)).read_to_end(&mut bytes)).ok()?;
    (bytes.len() as u64 == size).then_some(bytes)
}

#[cfg(test)]
mod index_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_linked_font_root_is_scanned_but_descendant_links_are_not() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-links-{}", std::process::id()));
        let real = root.join("real");
        std::fs::create_dir_all(&real).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        std::fs::copy(&source, real.join("regular.ttf")).unwrap();
        let link = root.join("linked");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        std::os::unix::fs::symlink(&real, real.join("cycle")).unwrap();
        std::os::unix::fs::symlink(source.with_file_name("Inter-Medium.ttf"), real.join("escape.ttf")).unwrap();
        let found = discover(&[link]);
        let expected = real.canonicalize().unwrap().join("regular.ttf");
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found.first().unwrap().face, "Inter-Regular");
        assert_eq!(found.first().unwrap().path, expected);
    }

    #[test]
    fn discovery_keeps_all_valid_faces_within_its_scan_budget() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-count-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let source = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let bytes = std::fs::read(source).unwrap();
        for id in 0..501u32 {
            let mut font = bytes.clone();
            // Valid standalone fonts with distinct bytes: an unreferenced trailer
            // does not change their tables or embedding licence.
            font.extend_from_slice(&id.to_le_bytes());
            std::fs::write(root.join(format!("font-{id:03}.ttf")), font).unwrap();
        }
        let found = discover_budgeted(std::slice::from_ref(&root), (bytes.len() as u64 + 4) * 501);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(found.len(), 501, "do not silently discard accepted fonts after sorting");
    }

    #[test]
    fn test_discover_deduplicates_non_adjacent_same_content() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-dedup-test-{}", std::process::id()));
        let dir_a = root.join("a");
        let dir_b = root.join("b");
        let dir_c = root.join("c");
        let _ = std::fs::create_dir_all(&dir_a);
        let _ = std::fs::create_dir_all(&dir_b);
        let _ = std::fs::create_dir_all(&dir_c);

        let inter_reg = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Regular.ttf");
        let inter_med = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/Inter-Medium.ttf");

        if inter_reg.exists() && inter_med.exists() {
            let _ = std::fs::copy(&inter_reg, dir_a.join("FontA.ttf"));
            let _ = std::fs::copy(&inter_med, dir_b.join("FontB.ttf"));
            let _ = std::fs::copy(&inter_reg, dir_c.join("FontC.ttf"));

            let discovered = discover(std::slice::from_ref(&root));
            let _ = std::fs::remove_dir_all(&root);

            assert_eq!(discovered.len(), 2, "identical content in non-adjacent paths is deduplicated");
            let faces: Vec<&str> = discovered.iter().map(|f| f.face.as_str()).collect();
            assert!(faces.contains(&"Inter-Regular"));
            assert!(faces.contains(&"Inter-Medium"));
        } else {
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn unusable_files_cost_only_their_first_read_and_the_budget_ends_the_scan() {
        let root = std::env::temp_dir().join(format!("pdfcraft-font-budget-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts");
        let reg_len = std::fs::metadata(fonts.join("Inter-Regular.ttf")).unwrap().len();
        // Unusable candidates as large as the font, scanned first (sorted before it).
        for i in 0..4 {
            std::fs::write(root.join(format!("00_unusable_{i}.ttf")), vec![0u8; reg_len as usize]).unwrap();
        }
        std::fs::copy(fonts.join("Inter-Regular.ttf"), root.join("01_Inter-Regular.ttf")).unwrap();
        std::fs::copy(fonts.join("Inter-Medium.ttf"), root.join("02_Inter-Medium.ttf")).unwrap();

        // A budget smaller than any one file still lists both: nothing reads a file whole.
        let run1 = discover_budgeted(std::slice::from_ref(&root), reg_len / 2);
        let run2 = discover_budgeted(std::slice::from_ref(&root), reg_len / 2);
        let faces = |run: &[FontFile]| run.iter().map(|f| (f.face.clone(), f.path.clone())).collect::<Vec<_>>();
        assert_eq!(run1.iter().map(|f| f.face.as_str()).collect::<Vec<_>>(), ["Inter-Medium", "Inter-Regular"]);
        assert_eq!(faces(&run1), faces(&run2), "the order is deterministic");
        // Reading stops once the budget is spent, whatever was read.
        let capped = discover_budgeted(std::slice::from_ref(&root), 1);
        let _ = std::fs::remove_dir_all(&root);
        assert!(capped.is_empty(), "the budget ends the scan before the real fonts");
    }
}
