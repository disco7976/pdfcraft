//! Font substitution notices (spec §2.9): when to say that text is drawn with another face than
//! the font chosen for it, the status badge that counts what the document draws that way, and the
//! list behind it.
//!
//! [`FontNotices`] is pure: it is given the time (`ctx.input(|i| i.time)`, seconds) and decides,
//! so its rules are tested without a window. A toast is said once per (font, fallback, reason) in
//! an editing session (the document's tab), never while an input method composes, and 600 ms after
//! the last committed change, so typing a sentence says it once. Only a font the user picked says
//! it; a standard font, or the page's own font in Edit text, shows on the badge alone.

use std::collections::{HashMap, HashSet};

use pdfcraft_engine::DocId;
use pdfcraft_fonts::{GlyphSubstitution, SubstReason};

/// How long after the last committed change a toast waits, in seconds.
pub(crate) const DEBOUNCE_SECS: f64 = 0.6;

/// What a toast is said once for, in an editing session.
type Key = (DocId, String, String, SubstReason);

fn key(doc: DocId, s: &GlyphSubstitution) -> Key {
    (doc, s.wanted.clone(), s.used.clone(), s.why)
}

/// A toast waiting for its turn: from the text being typed (`live`, replaced by each look at it),
/// or from an edit just applied.
#[derive(Clone, Debug, PartialEq)]
struct Pending {
    doc: DocId,
    sub: GlyphSubstitution,
    live: bool,
}

/// When to say a substitution, and what the badge last announced.
#[derive(Clone, Debug, Default)]
pub(crate) struct FontNotices {
    said: HashSet<Key>,
    pending: Vec<Pending>,
    /// When the last committed change was seen: a toast waits [`DEBOUNCE_SECS`] from it.
    changed_at: Option<f64>,
    /// An input method is composing: nothing is said until it commits.
    composing: bool,
    /// The count the badge last announced, by document.
    announced: HashMap<DocId, usize>,
}

impl FontNotices {
    /// Hold `s`, drawn in `doc` with another face than the font the user picked, to be said once
    /// the typing settles. Said already in this session: nothing.
    pub(crate) fn offer(&mut self, doc: DocId, s: &GlyphSubstitution, now: f64) {
        self.offer_as(doc, s, false, now);
    }

    fn offer_as(&mut self, doc: DocId, s: &GlyphSubstitution, live: bool, now: f64) {
        let k = key(doc, s);
        if self.said.contains(&k) || s.chars.is_empty() {
            return;
        }
        match self.pending.iter_mut().find(|p| key(p.doc, &p.sub) == k) {
            Some(p) => {
                let mut grew = false;
                for c in s.chars.chars() {
                    if !p.sub.chars.contains(c) {
                        p.sub.chars.push(c);
                        grew = true;
                    }
                }
                p.live &= live;
                if grew {
                    self.changed_at = Some(now);
                }
            }
            None => {
                self.pending.push(Pending { doc, sub: s.clone(), live });
                self.changed_at = Some(now);
            }
        }
    }

    /// What the text being typed in `doc` would draw with other faces than the picked font, as it
    /// is now, and whether an input method is composing it. Marked text says nothing; committing
    /// it starts the wait. A substitution the text no longer has is not said.
    pub(crate) fn typing(&mut self, doc: DocId, subs: &[GlyphSubstitution], composing: bool, now: f64) {
        if composing {
            self.composing = true;
            return;
        }
        if std::mem::take(&mut self.composing) {
            self.changed_at = Some(now);
        }
        self.pending.retain(|p| !(p.live && p.doc == doc && !subs.iter().any(|s| key(doc, s) == key(p.doc, &p.sub))));
        for s in subs {
            self.offer_as(doc, s, true, now);
        }
    }

    /// No text is being typed in any document: nothing is composing.
    pub(crate) fn not_typing(&mut self, now: f64) {
        if std::mem::take(&mut self.composing) {
            self.changed_at = Some(now);
        }
    }

    /// The substitutions to say now, each marked said for its session.
    pub(crate) fn due(&mut self, now: f64) -> Vec<(DocId, GlyphSubstitution)> {
        if self.composing || self.pending.is_empty() || self.changed_at.is_some_and(|t| now - t < DEBOUNCE_SECS) {
            return Vec::new();
        }
        let due: Vec<Pending> = std::mem::take(&mut self.pending);
        due.into_iter().filter(|p| self.said.insert(key(p.doc, &p.sub))).map(|p| (p.doc, p.sub)).collect()
    }

    /// Seconds until a held toast is due, for the next repaint; `None` when nothing waits on time.
    pub(crate) fn wake_in(&self, now: f64) -> Option<f64> {
        if self.composing || self.pending.is_empty() {
            return None;
        }
        Some(self.changed_at.map_or(0.0, |t| (t + DEBOUNCE_SECS - now).max(0.0)))
    }

    /// `doc`'s tab closed: its session ends, and a document opened again says it again.
    pub(crate) fn forget(&mut self, doc: DocId) {
        self.said.retain(|k| k.0 != doc);
        self.pending.retain(|p| p.doc != doc);
        self.announced.remove(&doc);
    }

    /// The badge of `doc` counts `count`: whether that changed since it was last announced.
    pub(crate) fn badge_changed(&mut self, doc: DocId, count: usize) -> bool {
        self.announced.insert(doc, count) != Some(count)
    }
}

/// The reason in a few words, for the list and the Properties row.
pub(crate) fn reason_label(why: SubstReason) -> &'static str {
    match why {
        SubstReason::MissingGlyph => tl!("Missing characters"),
        SubstReason::EmbeddingRestricted => tl!("Licence doesn't allow embedding"),
        SubstReason::NoSubsetting => tl!("Partial embedding not allowed"),
        SubstReason::BitmapOnly => tl!("Bitmap-only font"),
        SubstReason::VariableFont => tl!("Variable font"),
        SubstReason::TooLarge => tl!("Font file too large"),
        SubstReason::FontUnavailable => tl!("Font not installed"),
    }
}

/// At most this many characters of an entry are named in the list.
const SHOWN_CHARS: usize = 8;

/// `chars` cut to [`SHOWN_CHARS`], with `…` when longer.
fn shown_chars(chars: &str) -> String {
    let mut out: String = chars.chars().take(SHOWN_CHARS).collect();
    if chars.chars().count() > SHOWN_CHARS {
        out.push('…');
    }
    out
}

/// One row of the list: "Page 2: “Font” → “Fallback”: 嘅喆 (2 characters)".
pub(crate) fn list_row(s: &GlyphSubstitution) -> String {
    let n = s.chars.chars().count();
    let count = crate::i18n::trn(crate::i18n::current(), n as u64, "{n} character", "{n} characters");
    crate::i18n::fmt(
        tl!("Page {page}: “{font}” → “{fallback}”: {chars} ({count})"),
        &[("page", &(s.page + 1).to_string()), ("font", &s.wanted), ("fallback", &s.used), ("chars", &shown_chars(&s.chars)), ("count", &count)],
    )
}

/// The badge's label, which is also its accessible name: "Font substitutions: 12".
pub(crate) fn badge_label(n: usize) -> String {
    crate::i18n::fmt(tl!("Font substitutions: {n}"), &[("n", &n.to_string())])
}

/// The badge's tooltip.
pub(crate) fn badge_tooltip(n: usize) -> String {
    crate::i18n::fmt(tl!("{n} characters in this document use a substitute font. Select to review them before printing."), &[("n", &n.to_string())])
}

/// The print dialog's line about them.
pub(crate) fn print_note(n: usize) -> String {
    crate::i18n::fmt(tl!("{n} characters use a substitute font."), &[("n", &n.to_string())])
}

/// What the text being typed in the Add text box would draw with other faces than the font the
/// user picked, from the writer's runs: none for the standard fonts, which the user didn't pick
/// for their glyphs. `wanted` names the picked font as the edit's notices do.
pub(crate) fn draft_substitutions(text: &str, runs: &[pdfcraft_engine::AddedRun], wanted: &str, page: usize) -> Vec<GlyphSubstitution> {
    let mut out: Vec<GlyphSubstitution> = Vec::new();
    for r in runs.iter().filter(|r| matches!(r.slot, pdfcraft_fonts::FaceSlot::Fallback(_))) {
        let (Some(face), Some(why), Some(part)) = (r.face.as_ref(), r.why, text.get(r.range.clone())) else { continue };
        let at = match out.iter().position(|s| *s.used == *face.family && s.why == why) {
            Some(at) => at,
            None => {
                out.push(GlyphSubstitution { page, wanted: wanted.to_string(), used: face.family.to_string(), chars: String::new(), why });
                out.len() - 1
            }
        };
        if let Some(entry) = out.get_mut(at) {
            for c in part.chars().filter(|c| !c.is_whitespace() && !pdfcraft_fonts::chain::is_default_ignorable(*c)) {
                if !entry.chars.contains(c) {
                    entry.chars.push(c);
                }
            }
        }
    }
    out.retain(|s| !s.chars.is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(wanted: &str, used: &str, chars: &str, why: SubstReason) -> GlyphSubstitution {
        GlyphSubstitution { page: 0, wanted: wanted.into(), used: used.into(), chars: chars.into(), why }
    }

    const DOC: DocId = DocId(1);

    /// Typing settles before anything is said, and each (font, fallback, reason) is said once in
    /// a session however often it comes back; a new reason or fallback is said on its own.
    #[test]
    fn a_substitution_is_said_once_after_the_typing_settles() {
        let mut n = FontNotices::default();
        let han = sub("Brand Sans", "JhengHei", "中", SubstReason::MissingGlyph);
        n.typing(DOC, std::slice::from_ref(&han), false, 10.0);
        assert!(n.due(10.3).is_empty(), "not before the wait");
        // Typing more in the same fallback starts the wait again.
        n.typing(DOC, &[sub("Brand Sans", "JhengHei", "中文", SubstReason::MissingGlyph)], false, 10.4);
        assert!(n.due(10.8).is_empty(), "the wait runs from the last change");
        let said = n.due(11.1);
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].1.chars, "中文", "the characters typed by then");
        // The same again, typed or from the edit that adds the text: never said twice.
        n.typing(DOC, &[sub("Brand Sans", "JhengHei", "中文字", SubstReason::MissingGlyph)], false, 12.0);
        n.offer(DOC, &han, 12.0);
        assert!(n.due(20.0).is_empty());
        // Another reason is another notice.
        n.offer(DOC, &sub("Brand Sans", "JhengHei", "中", SubstReason::FontUnavailable), 20.0);
        assert_eq!(n.due(21.0).len(), 1);
        // A new session (the tab closed and opened again) says it again.
        n.forget(DOC);
        n.offer(DOC, &han, 30.0);
        assert_eq!(n.due(31.0).len(), 1);
    }

    /// Nothing is said while an input method composes, however long; committing starts the wait.
    #[test]
    fn nothing_is_said_while_composing() {
        let mut n = FontNotices::default();
        n.offer(DOC, &sub("Brand Sans", "JhengHei", "中", SubstReason::MissingGlyph), 0.0);
        n.typing(DOC, &[], true, 0.1);
        assert!(n.due(5.0).is_empty(), "composing holds it");
        assert_eq!(n.wake_in(5.0), None, "and needs no timer");
        n.typing(DOC, &[sub("Brand Sans", "JhengHei", "中", SubstReason::MissingGlyph)], false, 5.0);
        assert!(n.due(5.5).is_empty(), "the commit starts the wait");
        assert!(n.wake_in(5.5).is_some_and(|t| t > 0.0));
        assert_eq!(n.due(5.7).len(), 1);
    }

    /// Text deleted before the wait ends says nothing; a substitution an applied edit reported
    /// is not taken back by the box's next look.
    #[test]
    fn what_the_text_no_longer_has_is_not_said() {
        let mut n = FontNotices::default();
        n.typing(DOC, &[sub("Brand Sans", "JhengHei", "中", SubstReason::MissingGlyph)], false, 0.0);
        n.typing(DOC, &[], false, 0.2);
        assert!(n.due(2.0).is_empty());
        n.offer(DOC, &sub("Brand Sans", "Inter", "Ω", SubstReason::MissingGlyph), 3.0);
        n.typing(DOC, &[], false, 3.1);
        assert_eq!(n.due(4.0).len(), 1, "the applied edit's notice stays");
    }

    /// The badge is announced when its count changes, not every pass.
    #[test]
    fn the_badge_is_announced_on_change() {
        let mut n = FontNotices::default();
        assert!(n.badge_changed(DOC, 3));
        assert!(!n.badge_changed(DOC, 3));
        assert!(n.badge_changed(DOC, 5));
    }

    /// The list names at most eight characters, and the count of all of them.
    #[test]
    fn a_list_row_names_page_fonts_characters_and_count() {
        let row = list_row(&GlyphSubstitution {
            page: 1,
            wanted: "Brand Sans".into(),
            used: "JhengHei".into(),
            chars: "一二三四五六七八九十".into(),
            why: SubstReason::MissingGlyph,
        });
        assert!(row.contains("2") && row.contains("Brand Sans") && row.contains("JhengHei"), "{row}");
        assert!(row.contains("一二三四五六七八…") && !row.contains('九'), "{row}");
        assert!(row.contains("10"), "the count is of all of them: {row}");
    }
}
