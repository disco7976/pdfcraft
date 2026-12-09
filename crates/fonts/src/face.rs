//! One face of a font file and what the per-character fallback chain needs to know about it,
//! read once from the file: names, style class, weight, embedding permission, the characters it
//! really draws and its vertical metrics.

use std::sync::Arc;

use skrifa::{FontRef, MetadataProvider, raw::TableProvider, string::StringId};

use crate::EmbeddedFace;
use crate::class::{CjkClass, classify};
use crate::coverage::Coverage;
use crate::permission::{EmbedLevel, EmbedPermission};
use crate::vmetrics::VMetrics;

/// A font file's bytes: compiled in, or read at run time and shared.
#[derive(Clone)]
pub enum FaceBytes {
    Static(&'static [u8]),
    Shared(Arc<[u8]>),
}

impl AsRef<[u8]> for FaceBytes {
    fn as_ref(&self) -> &[u8] {
        match self {
            Self::Static(b) => b,
            Self::Shared(b) => b,
        }
    }
}

impl std::fmt::Debug for FaceBytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match self {
            Self::Static(_) => "Static",
            Self::Shared(_) => "Shared",
        };
        write!(f, "{kind}({} bytes)", self.as_ref().len())
    }
}

/// Where a face comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FaceOrigin {
    /// Compiled into the program (craft-fonts, `assets/fonts`).
    Bundled,
    /// Installed on this computer.
    Installed,
    /// A font file the person chose.
    UserFile,
    /// A subset program embedded in the document.
    DocumentSubset,
}

/// What identifies a face across sessions and computers: its names, its index in a collection
/// and a digest of its file (computed by whoever reads the file).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FaceKey {
    pub postscript: String,
    pub family: String,
    pub index: u32,
    pub digest: [u8; 16],
}

impl FaceKey {
    /// The key of `face`: its names and index, and the [`crate::digest::digest`] of its file.
    /// Reads the whole file once; a caller that keeps faces keeps their keys too.
    pub fn of(face: &FaceData) -> Self {
        Self {
            postscript: face.postscript.to_string(),
            family: face.family.to_string(),
            index: face.index,
            digest: crate::digest::digest(face.bytes.as_ref()),
        }
    }
}

/// A face and what the fallback chain knows about it.
#[derive(Clone, Debug)]
pub struct FaceData {
    pub bytes: FaceBytes,
    /// The face's index in a font collection; 0 for a single font.
    pub index: u32,
    /// The family name, in Traditional Chinese when the face has one.
    pub family: Arc<str>,
    pub postscript: Arc<str>,
    pub class: CjkClass,
    /// OS/2 `usWeightClass` (400 without one).
    pub weight: u16,
    pub origin: FaceOrigin,
    pub permission: EmbedPermission,
    pub coverage: Arc<Coverage>,
    pub metrics: VMetrics,
}

/// The languages a face's family name is preferred in, best first.
const FAMILY_LANGUAGES: [&str; 4] = ["zh-TW", "zh-HK", "zh-MO", "en"];

impl FaceData {
    /// Read face `index` of `bytes` (a single font, or a `.ttc`/`.otc` collection). Fails as
    /// [`crate::embedding::validate_face`] does; no size or mapping-count limit applies here.
    pub fn read(bytes: FaceBytes, index: u32, origin: FaceOrigin) -> Result<Self, String> {
        let data = bytes.as_ref();
        crate::embedding::validate_face(data, index)?;
        let font = FontRef::from_index(data, index).map_err(|e| e.to_string())?;
        let (english, postscript) = crate::embedding::face_names(&font)?;
        let family = localized(&font, StringId::FAMILY_NAME).unwrap_or(english);
        let metrics = VMetrics::read(&font).ok_or("the font has no valid units per em")?;
        Ok(Self {
            bytes: bytes.clone(),
            index,
            family: family.into(),
            postscript: postscript.into(),
            class: classify(&font),
            weight: font.os2().map_or(400, |t| t.us_weight_class()),
            origin,
            permission: EmbedPermission::of(&font),
            coverage: Arc::new(Coverage::from_font(&font)),
            metrics,
        })
    }

    /// Whether this face may give outlines to a document at all.
    pub fn embeddable(&self) -> bool {
        self.permission.embeddable()
    }

    /// The Han region the face's OS/2 code pages declare.
    pub fn han_region(&self) -> Option<crate::class::HanRegion> {
        FontRef::from_index(self.bytes.as_ref(), self.index).ok().and_then(|f| crate::class::face_han_region(&f))
    }

    /// Whether the face draws Han characters: then it is a CJK face for [`crate::vmetrics::Placement`].
    pub fn is_cjk(&self) -> bool {
        ['一', '永', '中'].iter().any(|&c| self.coverage.has(c))
    }
}

/// The face's `id` name in the first of [`FAMILY_LANGUAGES`] it has, at most 128 bytes.
pub(crate) fn localized(font: &FontRef, id: StringId) -> Option<String> {
    let strings: Vec<_> = font.localized_strings(id).take(256).collect();
    FAMILY_LANGUAGES
        .iter()
        .find_map(|lang| strings.iter().find(|s| s.language() == Some(lang)).map(|s| s.to_string()).filter(|s| !s.is_empty() && s.len() <= 128))
}

/// A bundled face. One that can't be read (craft-fonts are checked when they are built, so this
/// is not expected) covers nothing and may not be embedded, so the chain never picks it.
impl From<&'static EmbeddedFace> for FaceData {
    fn from(face: &'static EmbeddedFace) -> Self {
        Self::read(FaceBytes::Static(face.bytes), face.index, FaceOrigin::Bundled).unwrap_or_else(|_| Self {
            bytes: FaceBytes::Static(face.bytes),
            index: face.index,
            family: face.family.into(),
            postscript: face.name().replace(' ', "-").into(),
            class: CjkClass::Other,
            weight: face.weight(),
            origin: FaceOrigin::Bundled,
            permission: EmbedPermission { level: EmbedLevel::Restricted, no_subsetting: true },
            coverage: Arc::default(),
            metrics: VMetrics {
                units_per_em: 1000,
                ascender: 880,
                descender: -120,
                line_gap: 0,
                win_ascent: 880,
                win_descent: 120,
                cap_height: None,
                ideo_bottom: -120,
                ideo_top: 880,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_fonts::{INTER, INTER_MEDIUM, ttc};

    #[test]
    fn each_face_of_a_collection_reads_as_itself() {
        let collection: Arc<[u8]> = ttc(&[INTER, INTER_MEDIUM]).into();
        let regular = FaceData::read(FaceBytes::Shared(collection.clone()), 0, FaceOrigin::Installed).unwrap();
        let medium = FaceData::read(FaceBytes::Shared(collection.clone()), 1, FaceOrigin::Installed).unwrap();
        assert_ne!(regular.postscript, medium.postscript);
        assert!(medium.weight > regular.weight);
        assert_eq!(regular.coverage, FaceData::read(FaceBytes::Static(INTER), 0, FaceOrigin::UserFile).unwrap().coverage);
        assert!(regular.coverage.has('A') && !regular.is_cjk());
        assert!(FaceData::read(FaceBytes::Shared(collection), 2, FaceOrigin::Installed).is_err(), "no third face");
        assert!(FaceData::read(FaceBytes::Static(INTER), 1, FaceOrigin::UserFile).is_err(), "a single font has face 0 only");
    }

    #[test]
    fn a_face_without_traditional_chinese_names_keeps_its_own_and_reports_its_permission() {
        let face = FaceData::read(FaceBytes::Static(INTER), 0, FaceOrigin::UserFile).unwrap();
        assert!(face.family.starts_with("Inter"), "{}", face.family);
        assert!(face.embeddable());
        assert_eq!(format!("{:?}", face.bytes), format!("Static({} bytes)", INTER.len()));
    }
}
