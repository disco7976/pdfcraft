//! The session: the open documents and the operations on them.

use std::sync::{Arc, OnceLock};

use pdfcraft_cos::{SaveOptions, write_full, write_incremental};
use pdfcraft_render::{LayerOp, OpenError, ReadingColors, RenderConfig, RenderPool, inspect};

#[cfg(test)]
use crate::check_refresh_panic;
use crate::edit::{EditCtx, check_permission, run_edit};
use crate::history::{Keys, MAX_UNDO, Scope, keys_after, scope_of, uses_scripts};
use crate::{
    BookmarkPage, BookmarkRow, CombineSource, Combined, DataFormat, DocId, Document, Edit, EditError, Hairlines, HairlinesFixed, Hidden, ImagePage,
    ImageResolution, LOW_RESOLUTION_PRINT_DPI, Label, ObjectKind, OptimizeReport, RecoverySnapshot, SignOptions, SourceKind, SplitPart,
    StatusCaptions, SummarySort, TrustStore, XFA_REMOVED_PREFIX, XFA_SCRIPTS_OFF, apply_layer_state, carry_verdict_marks, comment_list,
    comment_summary, decode_text, display_bytes, display_config, editor_signatures, guard, info_fields, js, local_utc_offset, note_warnings,
    office_to_pdf, open_source, open_source_with, optimize, outline_rows, parse_ymd, print, print_layer_states, print_raster, render_threads,
    scan_colours, set_default_layer_state, shown_under_redactions, source_kind, sync_xfa_state, undrawn_notices, use_layer_choices, writable, xfa,
    xfa_sync_datasets,
};

mod editing;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use editing::{BegunEdit, run_checked_edit};
mod files;
mod save;
pub use save::{TimestampJob, TimestampTransport};
mod view;

#[derive(Default)]
pub struct Session {
    pub(crate) docs: Vec<Document>,
    pub(crate) next_id: u64,
    /// Seconds since the Unix epoch, injected so saves are deterministic in tests.
    clock: Option<fn() -> i64>,
    /// Seconds to add to UTC for local time, read from whoever knows the zone (a browser, say).
    /// Separate from `clock` on purpose: `clock` alone is the test shortcut that takes the
    /// injected time AS local time and zeroes the zone, so injecting only it leaves either the
    /// local dates or the UTC ones wrong by the zone's offset.
    utc_offset: Option<fn() -> i64>,
    /// What is trusted for signing: the user's certificates (Acrobat: Trusted Certificates) and the
    /// trust lists they loaded.
    pub(crate) trust: Arc<TrustStore>,
    /// The words signature status layers are drawn with, in the interface language.
    pub(crate) captions: Arc<StatusCaptions>,
    /// How often every open document's signatures were validated again after a trust change.
    #[cfg(test)]
    pub(crate) revalidations: usize,
    /// Preferences ▸ JavaScript ▸ Enable Acrobat JavaScript, inverted (on by default).
    pub(crate) js_off: bool,
    /// Preferences ▸ Date format, when not the default (see [`dates`]).
    pub(crate) date_format: Option<String>,
    /// Preferences ▸ Date format ▸ Language, when not following the interface language.
    pub(crate) date_language: Option<String>,
    /// Highlight fields, as the viewer shows it: what forms' scripts read as
    /// `app.runtimeHighlight` (off by default, as in a session without a viewer).
    pub(crate) field_highlight: bool,
    /// What the XFA scripts' time limits are multiplied by (`None`: 1); see
    /// [`Session::with_xfa_time_scale`].
    pub(crate) xfa_time_scale: Option<u32>,
    /// The answers the next XFA event takes for its message boxes, set by the caller running it
    /// (`js_run`'s answers, an app's button click) and taken by that event's edit.
    pub(crate) xfa_answers: Option<crate::xfa::XfaAnswers>,
    /// The faces added text is drawn with: the ones the user chose, and the fallbacks (the
    /// bundled faces only unless the app offers the installed ones, [`Session::set_fallback_faces`]).
    pub(crate) text_faces: Arc<crate::text_fonts::TextFaces>,
    /// The edits that drew text with the fallbacks while better ones were on their way, and the
    /// text edits after them, by document: drawn again when the faces come
    /// ([`Session::set_fallback_faces`]).
    pub(crate) provisional: Vec<Provisional>,
}

/// The last edits of one document, the first of them drawing text with the fallbacks while the
/// installed faces were being read: run again on the state before them once the faces come, if
/// the document is still as they left it (`generation`).
pub(crate) struct Provisional {
    pub(crate) id: DocId,
    pub(crate) edits: Vec<Edit>,
    pub(crate) generation: u64,
}

impl Session {
    /// The faces added text is drawn with, for checking what a draft can show
    /// ([`pdfcraft_edit::first_undrawable_with`]).
    pub fn text_faces(&self) -> Arc<crate::text_fonts::TextFaces> {
        self.text_faces.clone()
    }

    /// Read face `index` of `bytes`, a font on the user's computer, so that an
    /// [`Edit::RegisterTextFace`](crate::Edit::RegisterTextFace) can put it on a page: checked by
    /// the environment's font policy. A face whose licence forbids embedding is taken too (text
    /// chosen in it is drawn with the fallbacks). Returns its key.
    pub fn load_text_face(&self, bytes: Arc<[u8]>, index: u32, origin: pdfcraft_fonts::FaceOrigin) -> Result<pdfcraft_fonts::FaceKey, EditError> {
        self.text_faces.load(bytes, index, origin).map_err(EditError::Invalid)
    }

    /// Offer fallbacks for added text from `fallback` from now on (the installed fonts, say).
    /// Automation and the browser keep the bundled faces only.
    ///
    /// Text drawn with the fallbacks while they were on their way
    /// ([`Session::expect_fallback_faces`]) is drawn again with these, when its document is still
    /// as those edits left it: the edits run again on the state before them, as the same undo
    /// steps (spec §2.3: an installed face of the wanted style comes before the bundled one).
    /// Returns the documents drawn again, whose views must be refreshed.
    pub fn set_fallback_faces(&mut self, fallback: Arc<dyn pdfcraft_fonts::FaceResolver>) -> Vec<DocId> {
        self.text_faces.set_fallback(fallback);
        self.redraw_provisional()
    }

    /// The installed faces are being read: text drawn with the fallbacks until they come
    /// ([`Session::set_fallback_faces`]) is drawn again then.
    pub fn expect_fallback_faces(&self) {
        self.text_faces.set_pending(true);
    }

    /// The installed faces won't come (reading them failed, or they are turned off): what was
    /// drawn with the bundled faces stays so.
    pub fn fallback_faces_unavailable(&mut self) {
        self.text_faces.set_pending(false);
        self.provisional.clear();
    }

    /// The interface language (a BCP 47 tag): which Han glyph forms Edit text falls back to when
    /// neither the paragraph's font nor the document says (Traditional Chinese for `zh-Hant`).
    pub fn set_text_language(&self, language: &str) {
        self.text_faces.set_region(pdfcraft_fonts::class::han_region_of_language(language));
    }

    /// What Edit text draws the characters a paragraph's font lacks with: the session's faces and
    /// the interface language's Han region.
    pub fn fallback_faces(&self) -> pdfcraft_edit::text::FallbackFaces<'_> {
        pdfcraft_edit::text::FallbackFaces { faces: &*self.text_faces, region: self.text_faces.region() }
    }
}
