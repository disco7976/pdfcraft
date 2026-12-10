//! What a document draws with substitute faces (spec §2.9), read back from its fonts, and the
//! faces of page fonts' own programs that added text is previewed in, kept between keystrokes.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use pdfcraft_fonts::{FaceData, GlyphSubstitution};

use crate::{Document, EditError, Session, guard};

/// At most this many program faces are kept for one document; the cache starts over past it.
const MAX_PROGRAM_FACES: usize = 64;

/// The key of a page font's program face: page, font resource, bold and italic.
type ProgramKey = (usize, String, bool, bool);

/// Program faces read for one document generation and one generation of the session's faces.
#[derive(Default)]
struct ProgramFaces {
    generation: u64,
    faces_generation: u64,
    faces: HashMap<ProgramKey, Option<Arc<FaceData>>>,
}

/// What a document derives from its fonts, by edit generation: kept until the document changes.
#[derive(Default)]
pub(crate) struct FontCaches {
    substitutions: Mutex<Option<(u64, Arc<Vec<GlyphSubstitution>>)>>,
    programs: Mutex<ProgramFaces>,
}

#[cfg(test)]
thread_local! {
    /// Program faces read (not answered from the cache) on this thread.
    pub(crate) static PROGRAM_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Document {
    /// What the document draws with another face than the font chosen for it, per page, font
    /// wanted, face used and reason ([`pdfcraft_edit::font_substitutions`]): read from the fonts
    /// PdfCraft wrote (`/PCFallbackFor`), so it is the same after saving and reopening. Read once
    /// per edit generation.
    pub fn font_substitutions(&self) -> Arc<Vec<GlyphSubstitution>> {
        let Some(editor) = self.editor.as_ref() else { return Arc::default() };
        let mut kept = self.font_caches.substitutions.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((generation, report)) = kept.as_ref()
            && *generation == self.generation
        {
            return Arc::clone(report);
        }
        let report = Arc::new(guard(|| pdfcraft_edit::font_substitutions(&editor.cos)).unwrap_or_default());
        *kept = Some((self.generation, Arc::clone(&report)));
        report
    }

    /// How many characters [`Self::font_substitutions`] names, each counted once per entry.
    pub fn substituted_chars(&self) -> usize {
        self.font_substitutions().iter().map(|s| s.chars.chars().count()).sum()
    }

    /// The name the substitutions of text added in the page font `resource` on `page` give the
    /// font wanted ([`pdfcraft_edit::added::chosen_font_name`]).
    pub fn chosen_font_name(&self, page: usize, resource: &str) -> Option<String> {
        self.editor.as_ref().and_then(|e| guard(|| pdfcraft_edit::added::chosen_font_name(&e.cos, page, resource)).ok().flatten())
    }

    /// The runs added text `t` on `page` is drawn in, each with the face of the fallback chain
    /// that draws it and where it sits, from the chain and segmenter Add text writes with
    /// ([`pdfcraft_edit::added_text_runs`]): what the editor shows while it is typed. `faces` is
    /// the session's ([`Session::text_faces`](crate::Session::text_faces)), at `faces_generation`.
    /// Reads no file. The face of a page font's own program is read once per page, font, style,
    /// faces generation and edit generation, not on every keystroke.
    pub fn added_text_runs(
        &self,
        page: usize,
        t: &crate::AddedText,
        faces: &dyn pdfcraft_fonts::FaceResolver,
        faces_generation: u64,
    ) -> Vec<crate::AddedRun> {
        let Some(editor) = self.editor.as_ref() else { return Vec::new() };
        let mut programs = self.font_caches.programs.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if programs.generation != self.generation || programs.faces_generation != faces_generation || programs.faces.len() >= MAX_PROGRAM_FACES {
            *programs = ProgramFaces { generation: self.generation, faces_generation, faces: HashMap::new() };
        }
        let (bold, italic) = (t.bold, t.italic);
        let mut program = |resource: &str, read: &mut dyn FnMut() -> Option<Arc<FaceData>>| {
            programs
                .faces
                .entry((page, resource.to_string(), bold, italic))
                .or_insert_with(|| {
                    #[cfg(test)]
                    PROGRAM_READS.with(|n| n.set(n.get() + 1));
                    read()
                })
                .clone()
        };
        guard(|| pdfcraft_edit::added_text_runs_with(&editor.cos, page, t, faces, &mut program)).unwrap_or_default()
    }
}

/// The chosen font of a coverage question: a standard family, or a face the session loaded.
fn standard_family(name: &str) -> Option<crate::FontFamily> {
    match name.trim().to_ascii_lowercase().as_str() {
        "" | "helvetica" | "sans" | "arial" => Some(crate::FontFamily::Helvetica),
        "times" | "serif" | "times new roman" => Some(crate::FontFamily::Times),
        "courier" | "mono" | "monospace" | "courier new" => Some(crate::FontFamily::Courier),
        _ => None,
    }
}

impl Session {
    /// How `text` would be drawn as added text in `font`: a standard family (`helvetica`,
    /// `times`, `courier`; the default) or the PostScript or family name of a face the session
    /// loaded ([`Session::load_text_face`]). The runs say which characters the font draws, which
    /// a fallback face draws and why, and which no face draws. Changes nothing.
    pub fn text_font_coverage(&self, text: &str, font: Option<&str>, bold: bool) -> Result<Vec<crate::AddedRun>, EditError> {
        let faces = self.text_faces();
        let (family, face) = match font.map(str::trim).filter(|f| !f.is_empty()) {
            None => (crate::FontFamily::Helvetica, None),
            Some(name) => match standard_family(name) {
                Some(family) => (family, None),
                None => (
                    crate::FontFamily::Helvetica,
                    Some(faces.find(name).ok_or_else(|| {
                        EditError::Invalid(format!(
                            "no font named \"{name}\" is loaded: load it first (text_font_import), or name helvetica, times or courier"
                        ))
                    })?),
                ),
            },
        };
        let t = crate::AddedText { text: text.to_string(), family, bold, ..Default::default() };
        guard(|| pdfcraft_edit::coverage_runs(&t, face, &*faces)).map_err(EditError::Invalid)
    }
}

#[cfg(test)]
mod tests {
    use super::PROGRAM_READS;
    use crate::{AddedText, Edit, Session};
    use std::sync::Arc;

    fn reads() -> usize {
        PROGRAM_READS.with(std::cell::Cell::get)
    }

    /// Typing in a font embedded whole reads its program once, not on every keystroke; an edit
    /// to the document reads it again.
    #[test]
    fn a_page_font_s_program_is_read_once_per_document_generation() {
        let mut s = Session::new();
        let blank = s.create_blank(300.0, 200.0, 1).unwrap();
        let id = s.open("blank.pdf", None, blank, None).unwrap();
        s.apply(id, Edit::RegisterTextFont { page: 0, bytes: Arc::new(pdfcraft_fonts::testing::INTER.to_vec()) }).unwrap();
        let resource = s.get(id).unwrap().text_editor_fonts(0).into_iter().map(|f| f.resource).find(|r| !r.starts_with("PCApproved")).unwrap();
        let faces = s.text_faces();
        let generation = faces.generation();
        let mut t = AddedText { rect: [20.0, 120.0, 280.0, 180.0], size: 18.0, font_resource: Some(resource), ..Default::default() };
        let before = reads();
        for typed in ["A", "AB", "ABC", "ABC中"] {
            t.text = typed.into();
            let runs = s.get(id).unwrap().added_text_runs(0, &t, &*faces, generation);
            assert!(!runs.is_empty());
        }
        assert_eq!(reads() - before, 1, "one read for four keystrokes");
        let face = s.get(id).unwrap().added_text_runs(0, &t, &*faces, generation)[0].face.clone();
        assert!(face.is_some(), "the program's face is kept, not dropped");
        s.apply(id, Edit::AddText { page: 0, text: AddedText { text: "x".into(), ..t.clone() } }).unwrap();
        let _ = s.get(id).unwrap().added_text_runs(0, &t, &*faces, generation);
        assert_eq!(reads() - before, 2, "the edit made the document new");
        let _ = s.get(id).unwrap().added_text_runs(0, &t, &*faces, generation + 1);
        assert_eq!(reads() - before, 3, "new faces start over too");
    }
}
