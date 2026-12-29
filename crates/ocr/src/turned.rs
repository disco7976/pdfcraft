//! Windows' text recognition straightens skewed text before it measures it: a word's box is where
//! the word stands once the picture is turned level. [`turn`] puts it back on the picture as given.

use crate::Word;

/// Turn `words` clockwise by `degrees` about the middle of a `width` x `height` picture. A box
/// moves with its middle and keeps its size, its sides swapped when the text runs up or down.
pub(crate) fn turn(words: &mut [Word], degrees: f64, width: u32, height: u32) {
    if degrees == 0.0 || !degrees.is_finite() {
        return;
    }
    let (sin, cos) = (degrees.to_radians().sin() as f32, degrees.to_radians().cos() as f32);
    let (cx, cy) = (width as f32 / 2.0, height as f32 / 2.0);
    for word in words {
        let [l, t, r, b] = word.rect;
        let (dx, dy) = ((l + r) / 2.0 - cx, (t + b) / 2.0 - cy);
        let (x, y) = (cx + cos * dx - sin * dy, cy + sin * dx + cos * dy);
        let (w, h) = if sin.abs() > cos.abs() { (b - t, r - l) } else { (r - l, b - t) };
        word.rect = [x - w / 2.0, y - h / 2.0, x + w / 2.0, y + h / 2.0];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_word_goes_back_to_where_the_skewed_picture_shows_it() {
        let at = |rect| [Word::new("t", rect, "t")];
        // Clockwise, the left of the picture goes up and the right goes down.
        let (mut left, mut right) = (at([0.0, 95.0, 20.0, 105.0]), at([180.0, 95.0, 200.0, 105.0]));
        turn(&mut left, 2.0, 200, 200);
        turn(&mut right, 2.0, 200, 200);
        assert!(left[0].rect[1] < 95.0 && right[0].rect[1] > 95.0, "{left:?} {right:?}");
        // A quarter turn takes the left edge to the top, and the word runs down.
        let mut quarter = at([0.0, 95.0, 20.0, 105.0]);
        turn(&mut quarter, 90.0, 200, 200);
        assert!(quarter[0].rect.iter().zip([95.0, 0.0, 105.0, 20.0]).all(|(a, b)| (a - b).abs() < 0.01), "{quarter:?}");
    }
}
