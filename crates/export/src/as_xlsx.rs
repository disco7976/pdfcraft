//! Export a PDF ▸ Spreadsheet (.xlsx): one worksheet per page. A table found in the page's
//! text layout fills a block of cells (a header cell spanning sub-columns is merged); the rest
//! of the text goes one line per row, each piece of the line in a cell of its own, so a price
//! list or a statement printed without ruling still lands in columns. Numbers written as
//! numbers ("1,234.50", "-12", "NT$ 300") become numeric cells; codes that start with a zero
//! (phone numbers, part numbers) stay text.
//!
//! The workbook is the minimum SpreadsheetML (ISO/IEC 29500-1 §18) a spreadsheet application
//! opens: inline strings, one bold style, column widths sized to their text.

use crate::layout::{Block, Page, Table};
use crate::zip::Zip;

/// Most rows written to one worksheet; the rest of a very long page is left out.
const MAX_ROWS: usize = 100_000;
/// Most columns a row may use (XFD is 16 384; a page never needs more than this).
const MAX_COLS: usize = 256;

/// What the export found, for the person to be told.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XlsxSummary {
    pub sheets: usize,
    /// Tables detected from the text layout.
    pub tables: usize,
    /// Pages with no text at all (a scan needs Recognize text first).
    pub empty_pages: usize,
}

/// One cell's content.
#[derive(Clone, Debug, PartialEq)]
enum Value {
    Text(String),
    Number(f64),
}

#[derive(Clone, Debug, PartialEq)]
struct OutCell {
    value: Value,
    bold: bool,
    /// Further columns the cell covers (merged), 0 for one column.
    extra: usize,
}

/// The rows of one sheet; `None` is an empty cell.
type Rows = Vec<Vec<Option<OutCell>>>;

/// `text` as a number when it is written as one: digits with optional sign, thousands commas,
/// one decimal point, a leading currency mark (NT$, $, ¥, €, £) or a trailing percent (kept as a
/// fraction). A leading zero before another digit ("0912…") is a code, not a number.
fn number(text: &str) -> Option<f64> {
    let mut t = text.trim();
    for prefix in ["NT$", "US$", "$", "¥", "€", "£", "￥"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            t = rest.trim_start();
            break;
        }
    }
    let (t, percent) = match t.strip_suffix('%') {
        Some(rest) => (rest.trim_end(), true),
        None => (t, false),
    };
    let (negative, digits) = if let Some(inner) = t.strip_prefix('(').and_then(|r| r.strip_suffix(')')) {
        (true, inner)
    } else if let Some(rest) = t.strip_prefix('-') {
        (true, rest)
    } else {
        (false, t.strip_prefix('+').unwrap_or(t))
    };
    if digits.is_empty() || !digits.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let bytes = digits.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' && bytes[1].is_ascii_digit() {
        return None;
    }
    if !digits.chars().all(|c| c.is_ascii_digit() || c == ',' || c == '.') || digits.matches('.').count() > 1 {
        return None;
    }
    // Commas only as thousands separators: groups of three after the first.
    let whole = digits.split('.').next().unwrap_or_default();
    if whole.contains(',') {
        let mut groups = whole.split(',');
        let first = groups.next().unwrap_or_default();
        if first.is_empty() || first.len() > 3 || groups.any(|g| g.len() != 3) {
            return None;
        }
    }
    let v: f64 = digits.replace(',', "").parse().ok()?;
    let v = if negative { -v } else { v };
    Some(if percent { v / 100.0 } else { v })
}

fn cell(text: &str, bold: bool, extra: usize) -> Option<OutCell> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let value = number(text).map_or_else(|| Value::Text(text.to_string()), Value::Number);
    Some(OutCell { value, bold, extra })
}

/// The table's rows as cells, a spanning cell followed by the empty columns it covers.
fn table_rows(t: &Table) -> Rows {
    t.rows
        .iter()
        .map(|row| {
            let mut out = Vec::new();
            for c in row {
                let span = c.span.max(1);
                out.push(cell(&c.text, c.bold, span - 1));
                out.extend(std::iter::repeat_n(None, span - 1));
            }
            out
        })
        .collect()
}

/// The page's text outside tables as lines (blocks whose boxes share most of their height),
/// top to bottom, each line's blocks left to right.
fn lines<'a>(blocks: &'a [Block], consumed: &[bool]) -> Vec<([f64; 4], Vec<&'a Block>)> {
    let mut free: Vec<&Block> =
        blocks.iter().enumerate().filter(|(i, b)| !consumed.get(*i).copied().unwrap_or(false) && !b.text.trim().is_empty()).map(|(_, b)| b).collect();
    free.sort_by(|a, b| b.rect[3].total_cmp(&a.rect[3]).then(a.rect[0].total_cmp(&b.rect[0])));
    let mut out: Vec<([f64; 4], Vec<&Block>)> = Vec::new();
    for b in free {
        let h = (b.rect[3] - b.rect[1]).max(1.0);
        let joined = out.last_mut().filter(|(r, _)| {
            let overlap = r[3].min(b.rect[3]) - r[1].max(b.rect[1]);
            overlap > 0.5 * h.min((r[3] - r[1]).max(1.0))
        });
        match joined {
            Some((r, line)) => {
                r[0] = r[0].min(b.rect[0]);
                r[1] = r[1].min(b.rect[1]);
                r[2] = r[2].max(b.rect[2]);
                r[3] = r[3].max(b.rect[3]);
                line.push(b);
            }
            None => out.push((b.rect, vec![b])),
        }
    }
    for (_, line) in &mut out {
        line.sort_by(|a, b| a.rect[0].total_cmp(&b.rect[0]));
    }
    out
}

/// One page as rows: its tables and text lines from the top down, a blank row between a table
/// and what surrounds it.
fn sheet_rows(page: &Page) -> (Rows, usize) {
    let (tables, consumed) = crate::tables(&page.blocks, &page.rules);
    let found = tables.len();
    enum Part<'a> {
        Line(Vec<&'a Block>),
        Table(Table),
    }
    let mut parts: Vec<(f64, Part)> = lines(&page.blocks, &consumed).into_iter().map(|(r, l)| (r[3], Part::Line(l))).collect();
    parts.extend(tables.into_iter().map(|t| (t.rect[3], Part::Table(t))));
    parts.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut rows: Rows = Vec::new();
    let mut last_table = false;
    for (_, part) in parts {
        match part {
            Part::Line(line) => {
                if last_table {
                    rows.push(Vec::new());
                }
                rows.push(line.iter().map(|b| cell(&b.text, b.bold, 0)).collect());
                last_table = false;
            }
            Part::Table(t) => {
                if !rows.is_empty() {
                    rows.push(Vec::new());
                }
                rows.extend(table_rows(&t));
                last_table = true;
            }
        }
    }
    rows.truncate(MAX_ROWS);
    for r in &mut rows {
        r.truncate(MAX_COLS);
    }
    (rows, found)
}

/// The column letters of 0-based column `c` (A, B, …, Z, AA, …).
fn column(mut c: usize) -> String {
    let mut s = Vec::new();
    loop {
        s.push(b'A' + (c % 26) as u8);
        if c < 26 {
            break;
        }
        c = c / 26 - 1;
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

/// How wide `text` reads, in character widths (a CJK character takes two).
fn width_of(text: &str) -> usize {
    text.chars().map(|c| if c as u32 >= 0x1100 { 2 } else { 1 }).sum()
}

/// `text` safe in XML: escapes, and the control characters XML 1.0 forbids dropped.
fn xml(text: &str) -> String {
    let kept: String = text.chars().filter(|&c| matches!(c, '\t' | '\n' | '\r') || c >= ' ').collect();
    crate::esc(&kept)
}

fn sheet_xml(rows: &Rows) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![8usize; cols];
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            if let Some(OutCell { value: Value::Text(t), extra: 0, .. }) = c {
                widths[i] = widths[i].max(width_of(t).min(60) + 2);
            } else if let Some(OutCell { value: Value::Number(_), extra: 0, .. }) = c {
                widths[i] = widths[i].max(12);
            }
        }
    }
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\">",
    );
    if cols > 0 {
        s.push_str("<cols>");
        for (i, w) in widths.iter().enumerate() {
            s.push_str(&format!("<col min=\"{n}\" max=\"{n}\" width=\"{w}\" customWidth=\"1\"/>", n = i + 1));
        }
        s.push_str("</cols>");
    }
    s.push_str("<sheetData>");
    let mut merges = Vec::new();
    for (ri, r) in rows.iter().enumerate() {
        if r.iter().all(Option::is_none) {
            continue;
        }
        s.push_str(&format!("<row r=\"{}\">", ri + 1));
        for (ci, c) in r.iter().enumerate() {
            let Some(c) = c else { continue };
            let at = format!("{}{}", column(ci), ri + 1);
            let style = if c.bold { " s=\"1\"" } else { "" };
            match &c.value {
                Value::Number(v) => s.push_str(&format!("<c r=\"{at}\"{style}><v>{v}</v></c>")),
                Value::Text(t) => s.push_str(&format!("<c r=\"{at}\"{style} t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>", xml(t))),
            }
            if c.extra > 0 {
                merges.push(format!("{at}:{}{}", column(ci + c.extra), ri + 1));
            }
        }
        s.push_str("</row>");
    }
    s.push_str("</sheetData>");
    if !merges.is_empty() {
        s.push_str(&format!("<mergeCells count=\"{}\">", merges.len()));
        for m in merges {
            s.push_str(&format!("<mergeCell ref=\"{m}\"/>"));
        }
        s.push_str("</mergeCells>");
    }
    s.push_str("</worksheet>");
    s
}

const STYLES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\"><fonts count=\"2\"><font><sz val=\"11\"/><name val=\"Calibri\"/></font><font><b/><sz val=\"11\"/><name val=\"Calibri\"/></font></fonts><fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills><borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders><cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs><cellXfs count=\"2\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/><xf numFmtId=\"0\" fontId=\"1\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyFont=\"1\"/></cellXfs><cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>";

/// The workbook for `pages`, with `title` as its document title, and what was found.
pub fn xlsx(pages: &[Page], title: &str) -> (Vec<u8>, XlsxSummary) {
    let mut summary = XlsxSummary::default();
    let empty = [Page::default()];
    let pages = if pages.is_empty() { &empty[..] } else { pages };
    let mut zip = Zip::default();
    let mut sheets = String::new();
    let mut rels = String::new();
    let mut types = String::new();
    for (i, page) in pages.iter().enumerate() {
        let n = i + 1;
        let (rows, tables) = sheet_rows(page);
        summary.tables += tables;
        if rows.is_empty() {
            summary.empty_pages += 1;
        }
        zip.add(&format!("xl/worksheets/sheet{n}.xml"), sheet_xml(&rows).as_bytes(), true);
        sheets.push_str(&format!("<sheet name=\"Page {n}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>"));
        rels.push_str(&format!(
            "<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"
        ));
        types.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));
        summary.sheets += 1;
    }
    let style_rel = pages.len() + 1;
    zip.add(
        "[Content_Types].xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/><Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/><Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>{types}</Types>"
        )
        .as_bytes(),
        true,
    );
    zip.add(
        "_rels/.rels",
        b"<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/><Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>",
        true,
    );
    zip.add(
        "docProps/core.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title></cp:coreProperties>",
            xml(title)
        )
        .as_bytes(),
        true,
    );
    zip.add(
        "xl/workbook.xml",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{sheets}</sheets></workbook>"
        )
        .as_bytes(),
        true,
    );
    zip.add(
        "xl/_rels/workbook.xml.rels",
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{rels}<Relationship Id=\"rId{style_rel}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>"
        )
        .as_bytes(),
        true,
    );
    zip.add("xl/styles.xml", STYLES.as_bytes(), true);
    (zip.finish(), summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_numbers_and_codes_stay_text() {
        assert_eq!(number("1,234.50"), Some(1234.5));
        assert_eq!(number("NT$ 300"), Some(300.0));
        assert_eq!(number("(12)"), Some(-12.0));
        assert!(number("50%").is_some_and(|v| v < 1.0));
        assert_eq!(number("0912345678"), None, "a phone number keeps its zero");
        assert_eq!(number("12,34"), None, "not a thousands separator");
        assert_eq!(number("2026/12/16"), None);
        assert_eq!(number("A-100"), None);
    }

    #[test]
    fn columns_run_past_z() {
        assert_eq!(column(0), "A");
        assert_eq!(column(25), "Z");
        assert_eq!(column(26), "AA");
        assert_eq!(column(27 * 26), "AAA");
    }
}
