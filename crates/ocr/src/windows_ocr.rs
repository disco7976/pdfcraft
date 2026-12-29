//! Windows' own text recognition (`Windows.Media.Ocr`), driven in-process. It needs no model
//! files: each display language's recogniser comes with Windows, as an optional feature
//! (Settings ▸ Time & language ▸ Language), so a language counts only when its pack is here.

use windows::Globalization::Language;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;
use windows::core::HSTRING;

use crate::{LANGUAGES, Line, OcrError, OcrImage, RecognizeOptions, Recognizer, Word};

/// This engine's [`Recognizer::id`].
pub const ID: &str = "windows";

/// The recogniser built into Windows. Each reading creates its own engine object (they are
/// cheap), so the recogniser holds nothing and can be shared between threads.
#[derive(Clone, Copy, Debug, Default)]
pub struct WindowsOcr;

fn fail(e: windows::core::Error) -> OcrError {
    OcrError::Recognize(format!("Windows text recognition: {e}"))
}

fn tag(code: &str) -> &'static str {
    LANGUAGES.iter().find(|(c, _)| c.eq_ignore_ascii_case(code.trim())).map_or("en", |(c, _)| c)
}

impl WindowsOcr {
    /// Whether Windows has the recogniser for `code` (a [`LANGUAGES`] code) installed.
    pub fn reads(code: &str) -> bool {
        Language::CreateLanguage(&HSTRING::from(tag(code))).and_then(|l| OcrEngine::IsLanguageSupported(&l)).unwrap_or(false)
    }
}

impl Recognizer for WindowsOcr {
    fn id(&self) -> &'static str {
        ID
    }

    fn available(&self) -> bool {
        LANGUAGES.iter().any(|(code, _)| Self::reads(code))
    }

    fn languages(&self) -> Vec<(String, String)> {
        LANGUAGES.iter().filter(|(code, _)| Self::reads(code)).map(|(c, n)| ((*c).to_string(), (*n).to_string())).collect()
    }

    fn recognize(&self, image: &OcrImage, options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        let code = tag(&options.language);
        if !Self::reads(code) {
            return Err(OcrError::Recognize(format!(
                "Windows has no text recognition for {code} installed (add it under Settings > Time & language)"
            )));
        }
        let language = Language::CreateLanguage(&HSTRING::from(code)).map_err(fail)?;
        let engine = OcrEngine::TryCreateFromLanguage(&language).map_err(fail)?;
        let max = OcrEngine::MaxImageDimension().map_err(fail)?;
        if image.width() > max || image.height() > max {
            return Err(OcrError::ImageTooLarge);
        }
        let (width, height) = match (i32::try_from(image.width()), i32::try_from(image.height())) {
            (Ok(w), Ok(h)) => (w, h),
            _ => return Err(OcrError::ImageTooLarge),
        };
        let pixels = CryptographicBuffer::CreateFromByteArray(image.rgba()).map_err(fail)?;
        let bitmap = SoftwareBitmap::CreateCopyFromBuffer(&pixels, BitmapPixelFormat::Rgba8, width, height).map_err(fail)?;
        let result = engine.RecognizeAsync(&bitmap).and_then(|run| run.join()).map_err(fail)?;
        // No angle (an error here) when the text is level.
        let angle = result.TextAngle().and_then(|a| a.Value()).unwrap_or(0.0);
        let mut lines = Vec::new();
        for line in result.Lines().map_err(fail)? {
            let mut words = Vec::new();
            for word in line.Words().map_err(fail)? {
                let r = word.BoundingRect().map_err(fail)?;
                let text = word.Text().map_err(fail)?.to_string_lossy();
                if !text.trim().is_empty() {
                    words.push(Word::new(text, [r.X, r.Y, r.X + r.Width, r.Y + r.Height], ID));
                }
            }
            if !words.is_empty() {
                let mut words = crate::han::join_characters(words);
                crate::turned::turn(&mut words, angle, image.width(), image.height());
                lines.push(Line { words });
            }
        }
        Ok(lines)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs only where Windows has a recogniser (a CI image may have none): a blank page reads
    /// as nothing, not as an error.
    #[test]
    fn a_blank_page_has_no_words() {
        let Some((code, _)) = WindowsOcr.languages().into_iter().next() else { return };
        let page = OcrImage::new(200, 100, vec![255; 200 * 100 * 4]).unwrap();
        assert!(WindowsOcr.recognize(&page, &RecognizeOptions { language: code }).unwrap().is_empty());
    }
}
