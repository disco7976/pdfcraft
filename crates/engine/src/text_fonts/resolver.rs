//! Installed faces for the per-character fallback chain: which faces to try for Traditional
//! Chinese (by family name from the index, then any face drawn for Big5), and, on demand, their
//! bytes and coverage, kept in bounded caches.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pdfcraft_fonts::{ChainRequest, CjkClass, Coverage, EmbedLevel, FaceBytes, FaceData, FaceKey, FaceOrigin, FaceResolver, HanRegion};

use super::index::{FaceFlags, FaceRecord, FileTime, FontIndex, IoStats};

/// The largest font file read whole.
pub const MAX_FACE_FILE: u64 = 96 << 20;
/// The longest `cmap` a coverage is built from.
pub const MAX_CMAP_BYTES: usize = 4 << 20;
/// The most file bytes kept in memory.
pub const MAX_CACHED_BYTES: u64 = 128 << 20;
/// The most coverages kept.
pub const MAX_COVERAGES: usize = 64;
/// How long a file's bytes stay unused before [`FaceStore::release_idle`] lets them go.
pub const IDLE: Duration = Duration::from_secs(5 * 60);
/// The most faces tried after the named families: any face drawn for Big5.
pub const MAX_BIG5_FALLBACKS: usize = 8;

/// A least-recently-used cache bounded by entries and by the summed weight of its values. Pinned
/// entries count toward the bounds but are never the ones let go to make room.
struct Lru<K, V> {
    entries: Vec<(K, V, u64, u64, Instant)>,
    pinned: Vec<K>,
    tick: u64,
    weight: u64,
    max_weight: u64,
    max_entries: usize,
}

impl<K: PartialEq, V: Clone> Lru<K, V> {
    fn new(max_weight: u64, max_entries: usize) -> Self {
        Self { entries: Vec::new(), pinned: Vec::new(), tick: 0, weight: 0, max_weight, max_entries }
    }

    fn get(&mut self, key: &K, now: Instant) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        self.entries.iter_mut().find(|e| e.0 == *key).map(|e| {
            e.3 = tick;
            e.4 = now;
            e.1.clone()
        })
    }

    fn insert(&mut self, key: K, value: V, weight: u64, now: Instant) {
        self.remove_where(|k, _| *k == key);
        self.tick += 1;
        self.entries.push((key, value, weight, self.tick, now));
        self.weight += weight;
        while self.entries.len() > 1 && (self.weight > self.max_weight || self.entries.len() > self.max_entries) {
            let last = self.tick;
            let Some(oldest) =
                self.entries.iter().enumerate().filter(|(_, e)| e.3 != last && !self.pinned.contains(&e.0)).min_by_key(|(_, e)| e.3).map(|(i, _)| i)
            else {
                break;
            };
            let gone = self.entries.swap_remove(oldest);
            self.weight -= gone.2;
        }
    }

    /// Keep `key` whenever room is made for another.
    fn pin(&mut self, key: K) {
        if !self.pinned.contains(&key) {
            self.pinned.push(key);
        }
    }

    fn remove_where(&mut self, gone: impl Fn(&K, Instant) -> bool) {
        let weight = &mut self.weight;
        self.entries.retain(|e| {
            let keep = !gone(&e.0, e.4);
            if !keep {
                *weight -= e.2;
            }
            keep
        });
    }
}

/// The bytes and coverages of indexed faces, read on demand: whole files up to [`MAX_FACE_FILE`]
/// within [`MAX_CACHED_BYTES`] in all, and [`MAX_COVERAGES`] coverages.
pub struct FaceStore {
    bytes: Mutex<Lru<u32, Arc<[u8]>>>,
    coverage: Mutex<Lru<(u32, u32), Arc<Coverage>>>,
    stats: Arc<IoStats>,
}

impl FaceStore {
    pub fn new(stats: Arc<IoStats>) -> Self {
        Self { bytes: Mutex::new(Lru::new(MAX_CACHED_BYTES, usize::MAX)), coverage: Mutex::new(Lru::new(u64::MAX, MAX_COVERAGES)), stats }
    }

    /// The whole file `face` comes from, read once and shared; `None` when it is too large,
    /// unreadable, or no longer the file the index read (another size or modification time).
    pub fn bytes(&self, index: &FontIndex, face: &FaceRecord) -> Option<Arc<[u8]>> {
        let now = Instant::now();
        if let Some(b) = self.bytes.lock().ok()?.get(&face.file, now) {
            return Some(b);
        }
        let file = index.file(face)?;
        if file.size > MAX_FACE_FILE {
            return None;
        }
        let bytes: Arc<[u8]> = read_unchanged(&file.path, file.size, file.modified, &self.stats)?.into();
        self.bytes.lock().ok()?.insert(face.file, bytes.clone(), file.size, now);
        Some(bytes)
    }

    /// The characters `face` draws, built from its file on first use.
    pub fn coverage(&self, index: &FontIndex, face: &FaceRecord) -> Option<Arc<Coverage>> {
        let key = (face.file, face.index);
        let now = Instant::now();
        if let Some(c) = self.coverage.lock().ok()?.get(&key, now) {
            return Some(c);
        }
        let bytes = self.bytes(index, face)?;
        let coverage = Arc::new(Coverage::of_face(&bytes, face.index, MAX_CMAP_BYTES).ok()?);
        self.coverage.lock().ok()?.insert(key, coverage.clone(), 1, now);
        Some(coverage)
    }

    /// Keep the file `face` comes from in memory from now on: room for other files is made
    /// without it. [`Self::release_idle`] still lets it go.
    pub fn pin(&self, face: &FaceRecord) {
        if let Ok(mut bytes) = self.bytes.lock() {
            bytes.pin(face.file);
        }
    }

    /// The bytes and coverage of `face` if both are already in memory: no I/O.
    fn cached(&self, face: &FaceRecord) -> Option<(Arc<[u8]>, Arc<Coverage>)> {
        let now = Instant::now();
        let bytes = self.bytes.lock().ok()?.get(&face.file, now)?;
        let coverage = self.coverage.lock().ok()?.get(&(face.file, face.index), now)?;
        Some((bytes, coverage))
    }

    /// Let go of file bytes unused since [`IDLE`] before `now`. Coverages are small and stay.
    pub fn release_idle(&self, now: Instant) {
        if let Ok(mut bytes) = self.bytes.lock() {
            bytes.remove_where(|_, used| now.saturating_duration_since(used) >= IDLE);
        }
    }

    /// The file bytes held now.
    pub fn cached_bytes(&self) -> u64 {
        self.bytes.lock().map_or(0, |b| b.weight)
    }
}

/// The file at `path` whole, if it still has `size` bytes and was last changed at `modified`.
fn read_unchanged(path: &Path, size: u64, modified: FileTime, stats: &IoStats) -> Option<Vec<u8>> {
    use std::io::Read;
    let file = std::fs::File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    stats.metadata();
    if meta.len() != size || meta.modified().map(FileTime::of).ok()? != modified {
        return None;
    }
    let mut bytes = Vec::with_capacity(usize::try_from(size).ok()?);
    file.take(size.saturating_add(1)).read_to_end(&mut bytes).ok()?;
    stats.read(bytes.len() as u64);
    (bytes.len() as u64 == size).then_some(bytes)
}

/// The families tried for Traditional Chinese in each class, best first: Windows' own faces
/// (spec §2.3). The bundled face between DFKai-SB and Microsoft JhengHei for Kai comes later.
fn hant_families(class: CjkClass) -> &'static [&'static str] {
    match class {
        CjkClass::Sans | CjkClass::Other => &["Microsoft JhengHei", "Microsoft JhengHei UI"],
        CjkClass::Serif => &["PMingLiU", "MingLiU", "MingLiU_HKSCS", "PMingLiU-ExtB", "MingLiU-ExtB", "MingLiU_HKSCS-ExtB", "Microsoft JhengHei"],
        CjkClass::Kai => &["DFKai-SB", "Microsoft JhengHei"],
        CjkClass::Round => &["Microsoft JhengHei"],
    }
}

/// Whether `face` may be a fallback at all: its outlines may be embedded as a subset, and it is a
/// static, non-symbol face.
fn usable(face: &FaceRecord) -> bool {
    matches!(face.permission.level, EmbedLevel::Installable | EmbedLevel::Editable | EmbedLevel::PreviewPrint)
        && !face.permission.no_subsetting
        && !face.flags.contains(FaceFlags::VARIABLE)
        && !face.flags.contains(FaceFlags::SYMBOL)
}

/// The installed faces the fallback chain may use.
pub struct SystemResolver {
    index: Arc<FontIndex>,
    store: FaceStore,
}

impl SystemResolver {
    pub fn new(index: Arc<FontIndex>, stats: Arc<IoStats>) -> Self {
        Self { index, store: FaceStore::new(stats) }
    }

    pub fn index(&self) -> &FontIndex {
        &self.index
    }

    pub fn store(&self) -> &FaceStore {
        &self.store
    }

    /// The faces to try for `want`, best first, from the index alone: for Traditional Chinese the
    /// families of its class in order (each family's face nearest the wanted weight, upright
    /// first), then up to [`MAX_BIG5_FALLBACKS`] other families drawn for Big5 (those of the
    /// wanted class first). Other regions have none here yet.
    pub fn plan(&self, want: &ChainRequest) -> Vec<&FaceRecord> {
        if want.region != HanRegion::Hant {
            return Vec::new();
        }
        let key = pdfcraft_fonts::embedding::face_key;
        let target: i32 = if want.bold { 700 } else { 400 };
        let faces = &self.index.faces;
        // The face nearest the wanted weight among those `pred` selects, upright first.
        let pick = |pred: &dyn Fn(&FaceRecord) -> bool| {
            faces
                .iter()
                .enumerate()
                .filter(|(_, f)| usable(f) && pred(f))
                .min_by_key(|(_, f)| (f.italic, (i32::from(f.weight) - target).abs(), f.file, f.index))
                .map(|(i, _)| i)
        };
        let mut out: Vec<usize> = Vec::new();
        let named = hant_families(want.class);
        for family in named {
            let wanted = key(family);
            if let Some(i) = pick(&|f| key(&f.family) == wanted || key(&f.family_local) == wanted).filter(|i| !out.contains(i)) {
                out.push(i);
            }
        }
        let named_keys: Vec<String> = named.iter().map(|f| key(f)).collect();
        let mut others: Vec<&FaceRecord> = faces.iter().filter(|f| usable(f) && f.big5() && !named_keys.contains(&key(&f.family))).collect();
        others.sort_by(|a, b| (a.class != want.class, &a.family).cmp(&(b.class != want.class, &b.family)));
        others.dedup_by(|a, b| a.family == b.family);
        for family in others.into_iter().take(MAX_BIG5_FALLBACKS).map(|f| f.family.as_str()) {
            if let Some(i) = pick(&|f| f.big5() && f.family == family).filter(|i| !out.contains(i)) {
                out.push(i);
            }
        }
        out.into_iter().filter_map(|i| faces.get(i)).collect()
    }

    /// Read what the faces planned for `want` need (file bytes, coverage), so that
    /// [`FaceResolver::candidates`] can answer without I/O. Run it off the interface thread.
    ///
    /// The first face planned (the class's own family, Microsoft JhengHei for sans) stays in
    /// memory: the bytes of the faces after it may be let go when the files of other requests
    /// fill the cache, and then the chain does without them, but never without the face the
    /// class asks for first.
    pub fn prepare(&self, want: &ChainRequest) -> Vec<Arc<FaceData>> {
        let plan = self.plan(want);
        if let Some(first) = plan.first() {
            self.store.pin(first);
        }
        plan.into_iter()
            .filter_map(|f| self.store.coverage(&self.index, f).and_then(|_| self.store.bytes(&self.index, f)).and_then(|_| self.assemble(f)))
            .collect()
    }

    /// `face` as the chain uses it, from memory only.
    fn assemble(&self, face: &FaceRecord) -> Option<Arc<FaceData>> {
        let (bytes, coverage) = self.store.cached(face)?;
        Some(Arc::new(FaceData {
            bytes: FaceBytes::Shared(bytes),
            index: face.index,
            family: face.family_local.as_str().into(),
            postscript: face.postscript.as_str().into(),
            class: face.class,
            weight: face.weight,
            origin: FaceOrigin::Installed,
            permission: face.permission,
            coverage,
            metrics: face.metrics,
        }))
    }
}

impl FaceResolver for SystemResolver {
    fn candidates(&self, want: &ChainRequest) -> Vec<Arc<FaceData>> {
        self.plan(want).into_iter().filter_map(|f| self.assemble(f)).collect()
    }

    /// The face of that PostScript name and collection index, if it is loaded. The file digest is
    /// not compared yet: the index does not read whole files.
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>> {
        self.index.faces.iter().filter(|f| f.postscript == key.postscript && f.index == key.index).find_map(|f| self.assemble(f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_lets_the_least_recently_used_go_first_by_weight_and_by_count() {
        let now = Instant::now();
        let mut by_weight = Lru::new(10, usize::MAX);
        by_weight.insert(1, 'a', 4, now);
        by_weight.insert(2, 'b', 4, now);
        assert_eq!(by_weight.get(&1, now), Some('a'), "1 is now the more recent");
        by_weight.insert(3, 'c', 4, now);
        assert_eq!((by_weight.get(&2, now), by_weight.get(&1, now), by_weight.get(&3, now)), (None, Some('a'), Some('c')));
        assert_eq!(by_weight.weight, 8);
        by_weight.insert(4, 'd', 20, now);
        assert_eq!((by_weight.entries.len(), by_weight.weight), (1, 20), "one value larger than the cap is still kept alone");
        let mut by_count = Lru::new(u64::MAX, 2);
        for k in 0..5 {
            by_count.insert(k, k, 1, now);
        }
        assert_eq!((by_count.get(&3, now), by_count.get(&4, now), by_count.get(&2, now)), (Some(3), Some(4), None));
        by_count.insert(4, 40, 1, now);
        assert_eq!((by_count.entries.len(), by_count.get(&4, now)), (2, Some(40)), "a key is replaced, not repeated");
    }

    /// The file of the face a class asks for first (Microsoft JhengHei for sans) is pinned when it
    /// is prepared: the files the other requests read after it never push it out, or the chain
    /// would go without it and fall to the bundled face.
    #[test]
    fn a_pinned_value_stays_however_much_is_added_after_it() {
        let now = Instant::now();
        let mut cache = Lru::new(10, usize::MAX);
        cache.pin(1);
        cache.insert(1, 'a', 6, now);
        for k in 2..6 {
            cache.insert(k, 'x', 6, now);
        }
        assert_eq!((cache.get(&1, now), cache.get(&5, now), cache.get(&4, now)), (Some('a'), Some('x'), None), "the pinned and the newest");
        cache.remove_where(|_, _| true);
        assert_eq!(cache.weight, 0, "idle release still lets it go");
    }
}
