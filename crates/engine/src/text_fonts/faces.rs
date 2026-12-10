//! The faces a session's edits draw added text with: the faces the user chose (installed, or a
//! font file loaded), found by their [`FaceKey`], and a resolver for the fallbacks (the bundled
//! faces only, or the installed ones on the desktop).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use pdfcraft_fonts::{BundledOnly, ChainRequest, CjkClass, FaceBytes, FaceData, FaceKey, FaceOrigin, FaceResolver, HanRegion};

/// The most chosen faces a session keeps; the least recently loaded goes first. A document that
/// names a face no longer kept draws new text with the fallbacks, as on a computer without it.
pub const MAX_CHOSEN_FACES: usize = 16;

/// The chosen faces and the fallback resolver of a session.
pub struct TextFaces {
    chosen: Mutex<Vec<(FaceKey, Arc<FaceData>)>>,
    fallback: RwLock<Arc<dyn FaceResolver>>,
    /// The Han region of the interface language, for text whose font and document don't say.
    region: RwLock<Option<HanRegion>>,
    /// Counts the changes to what the faces answer, so a caller that keeps an answer knows when to
    /// ask again ([`Self::generation`]).
    generation: AtomicU64,
}

impl Default for TextFaces {
    fn default() -> Self {
        Self::new(Arc::new(BundledOnly))
    }
}

impl std::fmt::Debug for TextFaces {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextFaces").field("chosen", &self.chosen.lock().map(|c| c.len()).unwrap_or(0)).finish_non_exhaustive()
    }
}

impl TextFaces {
    pub fn new(fallback: Arc<dyn FaceResolver>) -> Self {
        Self { chosen: Mutex::new(Vec::new()), fallback: RwLock::new(fallback), region: RwLock::new(None), generation: AtomicU64::new(0) }
    }

    /// A number that changes whenever a face is loaded or the fallbacks or region change: an
    /// answer kept from an earlier generation may be out of date.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn changed(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Take `region` (the interface language's: [`pdfcraft_fonts::class::han_region_of_language`])
    /// for text whose font and document say nothing of theirs.
    pub fn set_region(&self, region: Option<HanRegion>) {
        if let Ok(mut r) = self.region.write() {
            *r = region;
        }
        self.changed();
    }

    /// The interface language's Han region, when it has one.
    pub fn region(&self) -> Option<HanRegion> {
        self.region.read().ok().and_then(|r| *r)
    }

    /// Offer fallbacks from `fallback` from now on.
    pub fn set_fallback(&self, fallback: Arc<dyn FaceResolver>) {
        if let Ok(mut f) = self.fallback.write() {
            *f = fallback;
        }
        self.changed();
    }

    fn fallback(&self) -> Arc<dyn FaceResolver> {
        self.fallback.read().map_or_else(|_| Arc::new(BundledOnly) as Arc<dyn FaceResolver>, |f| f.clone())
    }

    /// Read face `index` of `bytes`, a font on the user's computer, and keep it: checked by the
    /// font policy of the environment ([`pdfcraft_fonts::embedding::validate_user_font`]). A
    /// face whose licence forbids embedding is kept too: text chosen in it is drawn with the
    /// fallbacks. Returns its key.
    pub fn load(&self, bytes: Arc<[u8]>, index: u32, origin: FaceOrigin) -> Result<FaceKey, String> {
        pdfcraft_fonts::embedding::validate_user_font(&bytes, index)?;
        let face = Arc::new(FaceData::read(FaceBytes::Shared(bytes), index, origin)?);
        let key = FaceKey::of(&face);
        let mut chosen = self.chosen.lock().map_err(|_| "the font list is unavailable".to_string())?;
        chosen.retain(|(k, _)| *k != key);
        chosen.push((key.clone(), face));
        if chosen.len() > MAX_CHOSEN_FACES {
            chosen.remove(0);
        }
        drop(chosen);
        self.changed();
        Ok(key)
    }
}

impl TextFaces {
    /// The chosen face named `name` (its PostScript or family name, either case), the one loaded
    /// last when several are.
    pub fn find(&self, name: &str) -> Option<Arc<FaceData>> {
        let chosen = self.chosen.lock().ok()?;
        chosen
            .iter()
            .rev()
            .map(|(_, f)| f)
            .find(|f| {
                f.postscript.eq_ignore_ascii_case(name) || f.family.eq_ignore_ascii_case(name) || f.family.to_lowercase() == name.to_lowercase()
            })
            .cloned()
    }
}

impl FaceResolver for TextFaces {
    /// The fallback resolver's faces, then the bundled ones it lacks (spec §2.3: installed faces,
    /// then the bundled Traditional Chinese face), so added text keeps the bundled faces once the
    /// installed ones are offered. For Traditional Chinese Kai the bundled face (a Kai face) comes
    /// right after the installed Kai faces (DFKai-SB), ahead of the sans faces that follow them.
    fn candidates(&self, want: &ChainRequest) -> Vec<Arc<FaceData>> {
        let mut out = self.fallback().candidates(want);
        let same = |a: &FaceData, b: &FaceData| a.postscript == b.postscript && a.index == b.index;
        if want.region == HanRegion::Hant
            && want.class == CjkClass::Kai
            && let Some(hant) = pdfcraft_fonts::document_hant_font().map(pdfcraft_fonts::bundled_face)
            && !out.iter().any(|f| same(f, &hant))
        {
            let at = out.iter().take_while(|f| f.class == CjkClass::Kai).count();
            out.insert(at, hant);
        }
        for face in BundledOnly.candidates(want) {
            if !out.iter().any(|f| same(f, &face)) {
                out.push(face);
            }
        }
        out
    }

    /// A chosen face of exactly that key, else the fallback resolver's face of that name.
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>> {
        let chosen = self.chosen.lock().ok().and_then(|c| c.iter().find(|(k, _)| k == key).map(|(_, f)| f.clone()));
        chosen.or_else(|| self.fallback().by_key(key))
    }
}

/// Why [`Edit::RegisterTextFont`](crate::Edit::RegisterTextFont) would refuse to embed `bytes`
/// whole, when the refusal is about the font's licence or size rather than a broken file: such a
/// face may still be taken for added text ([`TextFaces::load`]).
pub fn whole_font_refusal(bytes: &[u8]) -> Option<pdfcraft_edit::text::FontRefusal> {
    match pdfcraft_edit::text::whole_font_check(bytes) {
        Err(pdfcraft_edit::EditError::Font(refusal)) => Some(refusal),
        _ => None,
    }
}

/// Whether added text may take fallbacks from the fonts installed on this computer: not in the
/// browser, and not when `PDFCRAFT_SYSTEM_FONTS=0`.
pub fn system_fonts_allowed() -> bool {
    !cfg!(target_arch = "wasm32") && std::env::var_os("PDFCRAFT_SYSTEM_FONTS").is_none_or(|v| v != "0")
}

/// The installed faces as fallbacks, for the Traditional Chinese text `wants` describe: the index
/// (from the cache in `settings_dir`, refreshed) and the faces planned for each request read, so
/// the resolver answers without I/O afterwards. Reads font files: run it off the interface
/// thread. `None` when [`system_fonts_allowed`] says no.
#[cfg(not(target_arch = "wasm32"))]
pub fn system_resolver(settings_dir: Option<&std::path::Path>, wants: &[ChainRequest]) -> Option<Arc<super::SystemResolver>> {
    if !system_fonts_allowed() {
        return None;
    }
    let stats = Arc::new(super::IoStats::default());
    let cache = settings_dir.map(super::cache::cache_path);
    let index = super::cache::refresh(&super::Sources::system(), cache.as_deref(), &stats);
    let resolver = super::SystemResolver::new(Arc::new(index), stats);
    for want in wants {
        resolver.prepare(want);
    }
    Some(Arc::new(resolver))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfcraft_fonts::testing::{INTER, with_fs_type};

    #[test]
    fn a_chosen_face_is_found_by_its_key_and_another_file_of_that_name_is_not_it() {
        let faces = TextFaces::default();
        let key = faces.load(Arc::from(INTER), 0, FaceOrigin::UserFile).unwrap();
        assert_eq!(faces.by_key(&key).map(|f| f.postscript.to_string()), Some(key.postscript.clone()));
        // Another file under the same name is another face; the bundled Inter answers by name.
        let other = faces.load(Arc::from(with_fs_type(INTER, 0x0002).unwrap()), 0, FaceOrigin::UserFile).unwrap();
        assert_ne!(other.digest, key.digest);
        assert!(faces.by_key(&other).is_some_and(|f| !f.embeddable()), "a face that may not be embedded is kept");
        assert!(faces.load(Arc::from(&INTER[..100]), 0, FaceOrigin::UserFile).is_err());
        for i in 0..MAX_CHOSEN_FACES {
            let mut bytes = INTER.to_vec();
            bytes.extend_from_slice(&[0; 4]);
            bytes.extend_from_slice(&(i as u32).to_be_bytes());
            faces.load(Arc::from(bytes), 0, FaceOrigin::UserFile).unwrap();
        }
        assert!(faces.chosen.lock().unwrap().iter().all(|(k, _)| *k != other), "the least recently loaded went first");
    }
}
