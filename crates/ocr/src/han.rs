//! Chinese is written without spaces, but an engine may report every character as a word of its
//! own. [`join_characters`] puts the characters of a run back into one word.

use crate::Word;

/// Whether `c` is written without a space beside its neighbours: ideographs, kana and the
/// full-width punctuation that goes with them.
fn unspaced(c: char) -> bool {
    matches!(c, '\u{2E80}'..='\u{312F}' | '\u{31A0}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FFEF}' | '\u{20000}'..='\u{3FFFF}')
}

/// Join neighbouring words of one line where both sides of the gap are [`unspaced`] characters
/// and the gap is narrower than the text is tall; a wider one (a table column) stays a gap.
pub(crate) fn join_characters(words: Vec<Word>) -> Vec<Word> {
    let mut out: Vec<Word> = Vec::with_capacity(words.len());
    for word in words {
        if let Some(last) = out.last_mut() {
            let touching = last.text.chars().next_back().is_some_and(unspaced) && word.text.chars().next().is_some_and(unspaced);
            let height = (last.rect[3] - last.rect[1]).max(word.rect[3] - word.rect[1]);
            let gap = word.rect[0] - last.rect[2];
            if touching && gap < height && gap > -height {
                last.text.push_str(&word.text);
                let (a, b) = (last.rect, word.rect);
                last.rect = [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
                last.confidence = last.confidence.zip(word.confidence).map(|(x, y)| x.min(y));
                continue;
            }
        }
        out.push(word);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_join_but_columns_and_latin_words_stay_apart() {
        let at = |text: &str, l: f32, r: f32| Word::new(text, [l, 0.0, r, 20.0], "t");
        let joined = join_characters(vec![
            at("報", 0.0, 20.0),
            at("價", 22.0, 42.0),
            at("SXPDF", 46.0, 100.0),
            at("單", 110.0, 130.0),
            at("價", 200.0, 220.0),
        ]);
        let texts: Vec<&str> = joined.iter().map(|w| w.text.as_str()).collect();
        assert_eq!(texts, ["報價", "SXPDF", "單", "價"]);
        assert_eq!(joined[0].rect, [0.0, 0.0, 42.0, 20.0]);
    }
}
