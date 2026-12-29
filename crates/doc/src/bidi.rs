//! Script classification for bidirectional and complex-script text (Persian, Arabic, Hebrew…).
//!
//! The full Unicode Bidirectional Algorithm (UAX #9) runs in layout; this module only answers
//! the cheap questions the model and the engine need: does a character belong to a
//! right-to-left script, and is it formatted with the complex-script properties?

/// A character of a right-to-left script: Hebrew, Arabic (Persian, Urdu…), Syriac, Thaana, N'Ko,
/// Samaritan, Mandaic, and their presentation forms. Includes the Arabic-Indic and Persian
/// (Extended Arabic-Indic) digits and the Arabic combining marks.
pub fn is_rtl_script(c: char) -> bool {
    matches!(u32::from(c),
        0x0590..=0x08FF
        | 0xFB1D..=0xFDFF
        | 0xFE70..=0xFEFF
        | 0x10800..=0x10FFF
        | 0x1E800..=0x1EFFF)
}

/// A character Word formats with the complex-script properties (`w:cs` font, `w:szCs`, `w:bCs`,
/// `w:iCs`): right-to-left scripts, the Indic scripts, Thai and Lao.
pub fn is_complex_script(c: char) -> bool {
    is_rtl_script(c) || matches!(u32::from(c), 0x0900..=0x0EFF)
}

/// A character that belongs to a word for word selection and Ctrl+arrow movement: letters,
/// digits, `_` and `'`, plus what sits inside Persian and Arabic words: the zero-width non-joiner
/// (نیم‌فاصله, as in «می‌خواهم»), the zero-width joiner, tatweel and the Arabic combining marks;
/// and the signs of the Indic scripts ([`is_indic_word_sign`]).
pub fn is_word_char(c: char) -> bool {
    c.is_alphanumeric()
        || c == '_'
        || c == '\''
        || matches!(u32::from(c), 0x200C | 0x200D | 0x0640 | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670 | 0x06D6..=0x06DC | 0x06DF..=0x06E8 | 0x06EA..=0x06ED | 0x08D3..=0x08FF | 0x0300..=0x036F)
        || is_indic_word_sign(c)
}

/// A combining mark in the Indic blocks (Devanagari … Sinhala, U+0900–U+0DFF). These ranges
/// contain only Unicode General_Category Mn, Mc or Me code points; gaps can include letters,
/// punctuation and unassigned characters such as U+0984.
fn is_indic_word_sign(c: char) -> bool {
    matches!(u32::from(c),
        0x0900..=0x0903 | 0x093A..=0x093C | 0x093E..=0x094F | 0x0951..=0x0957 | 0x0962..=0x0963 | // Devanagari
        0x0981..=0x0983 | 0x09BC | 0x09BE..=0x09C4 | 0x09C7..=0x09C8 | 0x09CB..=0x09CD | 0x09D7 | 0x09E2..=0x09E3 | 0x09FE | // Bengali
        0x0A01..=0x0A03 | 0x0A3C | 0x0A3E..=0x0A42 | 0x0A47..=0x0A48 | 0x0A4B..=0x0A4D | 0x0A51 | 0x0A70..=0x0A71 | 0x0A75 | 0x0AFA..=0x0AFF | // Gurmukhi
        0x0A81..=0x0A83 | 0x0ABC | 0x0ABE..=0x0AC5 | 0x0AC7..=0x0AC9 | 0x0ACB..=0x0ACD | 0x0AE2..=0x0AE3 | // Gujarati
        0x0B01..=0x0B03 | 0x0B3C | 0x0B3E..=0x0B44 | 0x0B47..=0x0B48 | 0x0B4B..=0x0B4D | 0x0B55..=0x0B57 | 0x0B62..=0x0B63 | // Odia
        0x0B82 | 0x0BBE..=0x0BC2 | 0x0BC6..=0x0BC8 | 0x0BCA..=0x0BCD | 0x0BD7 | // Tamil
        0x0C00..=0x0C04 | 0x0C3C | 0x0C3E..=0x0C44 | 0x0C46..=0x0C48 | 0x0C4A..=0x0C4D | 0x0C55..=0x0C56 | 0x0C62..=0x0C63 | // Telugu
        0x0C81..=0x0C83 | 0x0CBC | 0x0CBE..=0x0CC4 | 0x0CC6..=0x0CC8 | 0x0CCA..=0x0CCD | 0x0CD5..=0x0CD6 | 0x0CE2..=0x0CE3 | 0x0CF3 | // Kannada
        0x0D00..=0x0D03 | 0x0D3B..=0x0D3C | 0x0D3E..=0x0D44 | 0x0D46..=0x0D48 | 0x0D4A..=0x0D4D | 0x0D57 | 0x0D62..=0x0D63 | // Malayalam
        0x0D81..=0x0D83 | 0x0DCA | 0x0DCF..=0x0DD4 | 0x0DD6 | 0x0DD8..=0x0DDF | 0x0DF2..=0x0DF3 // Sinhala
    )
}

/// A character that attaches to the one before it in one grapheme cluster (a combining mark:
/// Arabic harakat, Hebrew points, accents; a joiner). It has no direction of its own, so it takes
/// the direction of the letter it is typed after (#6766).
pub fn attaches_to_previous(c: char) -> bool {
    use unicode_segmentation::UnicodeSegmentation;
    let pair: String = ['a', c].iter().collect();
    pair.graphemes(true).count() == 1
}

/// Does `text` contain a right-to-left character?
pub fn has_rtl(text: &str) -> bool {
    text.chars().any(is_rtl_script)
}

/// Does the first strong directional character in `text` belong to a right-to-left script?
///
/// Follows UAX #9 rules P2 and P3: characters with strong bidirectional class AL or R
/// (Arabic, Hebrew, Syriac, Thaana…) give `true`; strong L characters (Latin, Greek,
/// Cyrillic, CJK…) give `false`. Neutral, weak and whitespace characters are skipped.
pub fn first_strong_is_rtl(text: &str) -> bool {
    for c in text.chars() {
        if c == '\u{200F}' {
            return true;
        }
        if c == '\u{200E}' {
            return false;
        }
        if c.is_alphabetic() {
            return is_rtl_script(c);
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #6766: combining marks attach to the character before them; letters, digits, spaces and
    /// punctuation don't.
    #[test]
    fn combining_marks_attach_to_the_previous_character() {
        for c in ['\u{064E}', '\u{0650}', '\u{0651}', '\u{0670}', '\u{05B4}', '\u{0301}', '\u{200D}'] {
            assert!(attaches_to_previous(c), "U+{:04X}", u32::from(c));
        }
        for c in ['\u{0628}', '\u{05D0}', 'a', '1', ' ', '.', '\u{0640}'] {
            assert!(!attaches_to_previous(c), "U+{:04X}", u32::from(c));
        }
    }

    #[test]
    fn classifies_persian_and_latin() {
        // Persian letters, the Persian-only letters (پ چ ژ گ ک ی), ZWNJ-free word, digits.
        assert!("سلام".chars().all(is_rtl_script));
        assert!("پچژگکی".chars().all(is_rtl_script));
        assert!("۰۱۲۳۴۵۶۷۸۹".chars().all(is_rtl_script));
        assert!(is_rtl_script('\u{064E}'), "fatha (a combining mark) is Arabic script");
        assert!("שלום".chars().all(is_rtl_script));
        assert!(!"Hello 123".chars().any(is_rtl_script));
        assert!(!is_rtl_script('\u{200C}'), "ZWNJ is a format character, not a letter");
        assert!(is_complex_script('क') && !is_rtl_script('क'));
        assert!(has_rtl("Word ورد 2024") && !has_rtl("Word 2024"));
        assert!("می‌خواهم".chars().all(is_word_char), "ZWNJ is inside the word");
        assert!("کِتاب".chars().all(is_word_char), "so are harakat");
        for word in ["जन्माचे", "क्षेत्र", "ज़मीन"] {
            assert!(word.chars().all(is_word_char), "Indic signs stay inside {word}");
        }
        assert!(is_word_char('\u{094D}'), "Devanagari virama");
        assert!(is_word_char('\u{093C}'), "Devanagari nukta");
        assert!(is_word_char('\u{09BC}'), "Bengali nukta");
        assert!(!is_word_char('\u{0984}'), "unassigned Bengali code point is not a word character");
        assert!(!is_word_char('।'), "the danda ends a word");
        assert!(!is_word_char(' ') && !is_word_char('،'));
        assert!(first_strong_is_rtl("سلام"));
        assert!(first_strong_is_rtl("من ناوم هێڤاره"));
        assert!(first_strong_is_rtl("  123. سلام"));
        assert!(!first_strong_is_rtl("Hello سلام"));
        assert!(!first_strong_is_rtl("123 Hello"));
        assert!(!first_strong_is_rtl(""));
    }
}
