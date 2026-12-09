//! The per-character fallback chain's source of faces.
//!
//! Only the interface for now: the installed-font resolver (crates/engine `text_fonts`) answers
//! it. The chain itself and the segmenter that walks it come with the text writer.

use std::sync::Arc;

use crate::class::{CjkClass, HanRegion};
use crate::face::{FaceData, FaceKey};

/// What a fallback should look like: the chosen face's style class, weight and Han region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ChainRequest {
    pub class: CjkClass,
    pub bold: bool,
    pub region: HanRegion,
}

/// Where the chain's fallback faces come from.
pub trait FaceResolver: Send + Sync {
    /// The faces to try after the chosen one, best first. Does no file I/O: a resolver answers
    /// from faces it has already loaded.
    fn candidates(&self, want: &ChainRequest) -> Vec<Arc<FaceData>>;
    /// The loaded face `key` names, if this resolver has it.
    fn by_key(&self, key: &FaceKey) -> Option<Arc<FaceData>>;
}
