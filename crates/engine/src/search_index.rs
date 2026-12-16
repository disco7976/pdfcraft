//! Tools ▸ Add search index: each page's text, kept in the document so a search knows which pages
//! hold a word before it has read them.
//!
//! The index is the application data of ISO 32000-2 §14.5: the catalog's `/PieceInfo` holds an
//! `SXPDF` entry whose `/Private` stream (Flate) lists, per page, a fingerprint of the page's
//! content and its text folded for search: case folded as find folds it, ligatures as their
//! letters, and without spaces, hyphens or invisible characters, so a query read the same way is
//! found in it whatever the line breaks. Other readers ignore it. A page whose content changed
//! since the index was built no longer matches its fingerprint and counts as unindexed.
//!
//! Find reads the pages the index names first, so their matches appear first; it still reads
//! every page, so a page the index misses is found too.

use pdfcraft_cos::{Dict, Document, Object, PdfString, Stream};

/// The application's entry in `/PieceInfo`.
const APP: &[u8] = b"SXPDF";
/// The first line of the index.
const HEADER: &str = "SXPDF search index 1";
/// The most text one page keeps in the index, in bytes: a page past it is cut, and the index
/// stays bounded however much text a page holds.
const MAX_PAGE_TEXT: usize = 256 * 1024;
/// The most an index may decode to.
const MAX_INDEX_BYTES: usize = 256 * 1024 * 1024;

/// `text` as the index keeps it and as a query is compared with it.
pub fn folded(text: &str) -> String {
    let lower = pdfcraft_render::text::fold_case(text);
    let mut out = String::with_capacity(lower.len());
    for c in lower.chars() {
        match c {
            '\u{FB00}' => out.push_str("ff"),
            '\u{FB01}' => out.push_str("fi"),
            '\u{FB02}' => out.push_str("fl"),
            '\u{FB03}' => out.push_str("ffi"),
            '\u{FB04}' => out.push_str("ffl"),
            '\u{FB05}' | '\u{FB06}' => out.push_str("st"),
            c if c.is_whitespace() || matches!(c, '-' | '\u{2010}' | '\u{AD}' | '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}') => {}
            c => out.push(c),
        }
    }
    out
}

/// A stable fingerprint (FNV-1a, 64 bits) of page `page`'s content streams as stored.
fn fingerprint(doc: &Document, page: &pdfcraft_model::Page) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut eat = |bytes: &[u8]| {
        for b in bytes {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    let contents = page.dict.get(b"Contents").map(|c| doc.resolve(c));
    let streams: Vec<Object> = match contents.as_deref() {
        Some(Object::Array(list)) => list.clone(),
        Some(o) => vec![o.clone()],
        None => Vec::new(),
    };
    for s in streams {
        if let Object::Stream(s) = &*doc.resolve(&s) {
            eat(&s.raw);
        }
    }
    h
}

/// The index as read from a document: per page, its fingerprint and folded text.
struct Index {
    pages: Vec<(u64, String)>,
}

fn private(doc: &Document) -> Option<Object> {
    let cat = doc.root().map(|r| doc.get(r))?;
    let piece = cat.as_dict()?.get(b"PieceInfo").map(|p| doc.resolve(p))?;
    let app = piece.as_dict()?.get(APP).map(|a| doc.resolve(a))?;
    app.as_dict()?.get(b"Private").cloned()
}

fn read(doc: &Document) -> Option<Index> {
    let private = private(doc)?;
    let Object::Stream(s) = &*doc.resolve(&private) else { return None };
    let bytes = s.decoded_within(MAX_INDEX_BYTES).ok()?;
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let mut lines = text.split('\n');
    if lines.next()? != HEADER {
        return None;
    }
    let pages = lines
        .filter(|l| !l.is_empty())
        .map(|l| {
            let (hash, text) = l.split_once('\t').unwrap_or((l, ""));
            (u64::from_str_radix(hash, 16).unwrap_or_default(), text.to_string())
        })
        .collect();
    Some(Index { pages })
}

/// What the document's index covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Pages the index lists.
    pub pages: usize,
    /// Pages (0-based) whose content changed since, or that the index doesn't list.
    pub stale: Vec<usize>,
}

/// The document's index, when it has one.
pub fn status(doc: &Document) -> Option<Status> {
    let index = read(doc)?;
    let pages = pdfcraft_model::pages(doc);
    let stale =
        pages.iter().enumerate().filter(|(i, p)| index.pages.get(*i).is_none_or(|(hash, _)| *hash != fingerprint(doc, p))).map(|(i, _)| i).collect();
    Some(Status { pages: index.pages.len(), stale })
}

/// The pages (0-based, in order) that may hold `query`: those whose indexed text holds it, and
/// those the index can't speak for. `None` when the document has no index.
pub fn candidates(doc: &Document, query: &str) -> Option<Vec<usize>> {
    let index = read(doc)?;
    let needle = folded(query);
    let pages = pdfcraft_model::pages(doc);
    Some(
        pages
            .iter()
            .enumerate()
            .filter(|(i, p)| match index.pages.get(*i) {
                Some((hash, text)) if *hash == fingerprint(doc, p) => needle.is_empty() || text.contains(&needle),
                _ => true,
            })
            .map(|(i, _)| i)
            .collect(),
    )
}

/// Writes the index of `texts`, one per page in order, replacing any the document has.
pub fn write(doc: &mut Document, texts: &[String], now: Option<String>) -> Result<(), pdfcraft_cos::CosError> {
    let root = doc.root().ok_or(pdfcraft_cos::CosError::MissingObject(0))?;
    let pages = pdfcraft_model::pages(doc);
    let mut body = String::from(HEADER);
    body.push('\n');
    for (i, p) in pages.iter().enumerate() {
        let mut text = folded(texts.get(i).map(String::as_str).unwrap_or_default());
        if text.len() > MAX_PAGE_TEXT {
            let mut cut = MAX_PAGE_TEXT;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
        }
        body.push_str(&format!("{:016x}\t{text}\n", fingerprint(doc, p)));
    }
    let stream = doc.add(Object::Stream(Stream::flate(Dict::new(), body.as_bytes())));
    let mut app = Dict::new();
    app.set(b"LastModified".to_vec(), PdfString::text(now.as_deref().unwrap_or("D:19700101000000Z")));
    app.set(b"Private".to_vec(), Object::Ref(stream));
    let cat = doc.get(root);
    let mut piece = cat.as_dict().and_then(|c| c.get(b"PieceInfo")).map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()).unwrap_or_default();
    piece.set(APP.to_vec(), Object::Dict(app));
    doc.update_dict(root, |c| c.set(b"PieceInfo".to_vec(), Object::Dict(piece)))
}

/// Removes the document's index; `false` when it had none.
pub fn remove(doc: &mut Document) -> Result<bool, pdfcraft_cos::CosError> {
    let Some(root) = doc.root() else { return Ok(false) };
    let cat = doc.get(root);
    let Some(mut piece) = cat.as_dict().and_then(|c| c.get(b"PieceInfo")).map(|p| doc.resolve(p)).and_then(|p| p.as_dict().cloned()) else {
        return Ok(false);
    };
    if piece.remove(APP).is_none() {
        return Ok(false);
    }
    doc.update_dict(root, |c| {
        if piece.is_empty() {
            c.remove(b"PieceInfo");
        } else {
            c.set(b"PieceInfo".to_vec(), Object::Dict(piece));
        }
    })?;
    Ok(true)
}

impl crate::Document {
    /// What the document's search index covers, when it has one.
    pub fn search_index_status(&self) -> Option<Status> {
        self.editor.as_ref().and_then(|e| status(&e.cos))
    }

    /// The pages that may hold `query`, by the search index; `None` without one.
    pub fn search_index_candidates(&self, query: &str) -> Option<Vec<usize>> {
        self.editor.as_ref().and_then(|e| candidates(&e.cos, query))
    }
}

/// Reads every page's text for a new index, off the UI thread.
pub struct IndexJob {
    bytes: std::sync::Arc<Vec<u8>>,
    config: pdfcraft_render::RenderConfig,
    pages: usize,
}

impl IndexJob {
    /// Every page's text, in order; a page that can't be read gives none.
    pub fn run(self) -> Vec<String> {
        let mut r = pdfcraft_render::PageRenderer::new(self.bytes, self.config);
        (0..self.pages)
            .map(|page| {
                let out =
                    r.render(pdfcraft_render::RenderRequest { page, kind: pdfcraft_render::RequestKind::Text, scale: 1.0, ..Default::default() });
                out.text.map(|t| t.plain_text()).unwrap_or_default()
            })
            .collect()
    }
}

impl crate::Session {
    /// The job that reads the text a search index of document `id` keeps.
    pub fn search_index_job(&self, id: crate::DocId) -> Result<IndexJob, crate::EditError> {
        let doc = self.get(id).ok_or(crate::EditError::NoDocument)?;
        let config = self.render_config(id).unwrap_or_default();
        Ok(IndexJob { bytes: doc.display.clone(), config, pages: doc.info.pages.len() })
    }

    /// The edit that writes an index of `texts`, dated now.
    pub fn search_index_edit(&self, texts: Vec<String>) -> crate::Edit {
        crate::Edit::EmbedSearchIndex { texts, date: self.now().map(pdfcraft_cos::pdf_date) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_pages() -> Document {
        let pdf = b"%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 5 0 R >> endobj\n4 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 6 0 R >> endobj\n5 0 obj << /Length 1 >> stream\na\nendstream endobj\n6 0 obj << /Length 1 >> stream\nb\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF".to_vec();
        Document::open(std::sync::Arc::new(pdf)).unwrap()
    }

    #[test]
    fn a_query_finds_its_page_across_line_breaks_case_and_ligatures() {
        let mut doc = two_pages();
        write(&mut doc, &["Annual re-\nport of the O\u{FB03}ce".into(), "Budget 2026".into()], None).unwrap();
        assert_eq!(candidates(&doc, "annual report").unwrap(), vec![0]);
        assert_eq!(candidates(&doc, "OFFICE").unwrap(), vec![0]);
        assert_eq!(candidates(&doc, "budget").unwrap(), vec![1]);
        assert!(candidates(&doc, "missing").unwrap().is_empty());
    }

    #[test]
    fn a_changed_page_is_always_a_candidate_and_removal_leaves_no_index() {
        let mut doc = two_pages();
        write(&mut doc, &["alpha".into(), "beta".into()], None).unwrap();
        assert!(status(&doc).unwrap().stale.is_empty());
        let second = pdfcraft_model::pages(&doc)[1].clone();
        let changed = doc.add(Object::Stream(Stream::from_raw(Dict::new(), b"c".to_vec())));
        doc.update_dict(second.obj, |p| p.set(b"Contents".to_vec(), Object::Ref(changed))).unwrap();
        assert_eq!(status(&doc).unwrap().stale, vec![1]);
        assert_eq!(candidates(&doc, "alpha").unwrap(), vec![0, 1]);
        assert!(remove(&mut doc).unwrap());
        assert!(status(&doc).is_none() && candidates(&doc, "alpha").is_none());
    }
}
