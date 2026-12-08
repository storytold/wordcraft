//! Asian typography line-breaking rules (the paragraph's `kinsoku` and `word_wrap` flags), applied
//! on top of the Unicode line-break opportunities (UAX #14).
//!
//! - Kinsoku on (the default): no ordinary break opportunity falls before closing East Asian
//!   punctuation (、。，）」…) or an iteration mark, and none falls after opening punctuation
//!   (（「【…). UAX #14 already forbids most of these breaks; the lists make sure of it for the
//!   standard Japanese/Chinese sets. A small kana (っゃゕヶ) or the prolonged sound mark (ー ｰ) may
//!   start a line: ECMA-376 Part 1 §17.3.1.16 leaves them out of the default Japanese set and
//!   lists them only for `strictFirstAndLastChars`, a document setting this crate does not read
//!   yet. UAX #14 classes them CJ, which the line breaker resolves as NS (no break before), so
//!   their opportunities are added here. A line too narrow for any opportunity still takes the
//!   emergency break in `para::break_lines`, which can put any character at the start of the line.
//! - Kinsoku off: a line may break between any two East Asian characters, punctuation included.
//! - Word wrap off: Latin words may break at any character.
//! - Automatic spacing (`autoSpaceDE`, `autoSpaceDN`): which neighbouring characters get room
//!   between Asian text and Latin text or digits ([`auto_space`]).
//!
//! Only East Asian characters are in the lists, and the extra breaks need letters on both sides,
//! so text with no East Asian characters breaks exactly as before unless word wrap is off.

use unicode_segmentation::UnicodeSegmentation;

/// 行頭禁則: East Asian characters a line may not start with, as in the default sets of ECMA-376
/// Part 1 §17.3.1.16:
/// - 繰り返し記号 (iteration marks, with the sound marks): `゛゜ヽヾゝゞ々〻ﾞﾟ`;
/// - 閉じ括弧類 and the rest: closing brackets and quotes, the ideographic comma and full stop,
///   the fullwidth and halfwidth punctuation, the middle dot, `％` and `￠`.
const NO_START: &str = "゛゜ヽヾゝゞ々〻ﾞﾟ、。，．・：；？！〉》」』】〕〗〙〛〞〟）］｝｠｡｣､･％￠";

/// The small kana and the prolonged sound mark: hiragana `ぁぃぅぇぉっゃゅょゎゕゖ`, katakana
/// `ァィゥェォッャュョヮヵヶ`, the katakana phonetic extensions (U+31F0…U+31FF), the halfwidth small
/// kana `ｧｨｩｪｫｬｭｮｯ`, and `ー` with its halfwidth form `ｰ`. They are not in the default 行頭禁則 set,
/// so a line may start with one; only the strict Japanese set forbids it.
const SMALL_KANA: &str = "ぁぃぅぇぉっゃゅょゎゕゖァィゥェォッャュョヮヵヶㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿｧｨｩｪｫｬｭｮｯーｰ";

/// East Asian characters a line may not end with: opening brackets and quotes, currency signs.
const NO_END: &str = "〈《「『【〔〖〘〚〝（［｛｟｢＄￡￥";

/// Whether `c` is East Asian text: CJK ideographs, kana, bopomofo, CJK punctuation, and
/// fullwidth/halfwidth forms (not spaces, not combining sound marks).
pub fn is_east_asian(c: char) -> bool {
    matches!(c as u32,
        0x2E80..=0x2FFF          // radicals, ideographic description
        | 0x3001..=0x303F        // CJK symbols and punctuation (not the ideographic space)
        | 0x3040..=0x3098        // hiragana
        | 0x309B..=0x30FF        // sound marks, katakana
        | 0x3100..=0x312F        // bopomofo
        | 0x3190..=0x31FF        // kanbun, CJK strokes, katakana extensions
        | 0x3400..=0x4DBF        // CJK extension A
        | 0x4E00..=0x9FFF        // CJK unified ideographs
        | 0xF900..=0xFAFF        // compatibility ideographs
        | 0xFE30..=0xFE4F        // CJK compatibility forms
        | 0xFF01..=0xFFEF        // fullwidth and halfwidth forms
        | 0x20000..=0x3FFFF) // supplementary ideographs
}

/// Adjust the break opportunities `opps` (byte offsets into `text`: a line may start there) for
/// the paragraph's kinsoku and word-wrap settings. The result is sorted and has no duplicates.
pub fn apply(text: &str, opps: &mut Vec<usize>, kinsoku: bool, word_wrap: bool) {
    let next_char = |i: usize| text.get(i..).and_then(|t| t.chars().next());
    let prev_char = |i: usize| text.get(..i).and_then(|t| t.chars().next_back());
    if kinsoku {
        opps.retain(|&i| !next_char(i).is_some_and(|c| NO_START.contains(c)) && !prev_char(i).is_some_and(|c| NO_END.contains(c)));
        // A small kana or the prolonged sound mark may start a line after East Asian text, like
        // the kana or ideograph it is written with (not after an opening bracket). A kana written
        // with a combining sound mark (キ + U+3099) counts as its base, like the precomposed ギ.
        let base_before = |i: usize| text.get(..i).and_then(|t| t.chars().rev().find(|c| !matches!(c, '\u{3099}' | '\u{309A}')));
        for (i, c) in text.char_indices().skip(1) {
            if SMALL_KANA.contains(c) && base_before(i).is_some_and(|p| is_east_asian(p) && !NO_END.contains(p)) {
                opps.push(i);
            }
        }
    } else {
        // Between any two East Asian characters.
        for (i, c) in text.char_indices().skip(1) {
            if is_east_asian(c) && prev_char(i).is_some_and(is_east_asian) {
                opps.push(i);
            }
        }
    }
    if !word_wrap {
        // Between any two letters or digits that are not East Asian (whole graphemes, so accents
        // stay with their letters).
        let latin = |g: &str| g.chars().next().is_some_and(|c| c.is_alphanumeric() && !is_east_asian(c));
        let mut prev: Option<&str> = None;
        for (i, g) in text.grapheme_indices(true) {
            if prev.is_some_and(latin) && latin(g) {
                opps.push(i);
            }
            prev = Some(g);
        }
    }
    opps.sort_unstable();
    opps.dedup();
}

/// Which of two adjacent characters is the Asian one, when the paragraph's automatic spacing puts
/// room between them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsianSide {
    Left,
    Right,
}

/// Whether the paragraph's `autoSpaceDE` (Asian and Latin text) or `autoSpaceDN` (Asian text and
/// digits) spaces `a` from the `b` right after it, and which side is Asian. Asian text is
/// ideographs, kana and bopomofo, not their punctuation: Word leaves "5、" and "、8" alone. Hangul
/// is neither Asian nor Latin here, and Latin punctuation such as `%` or `(` is not Latin.
pub fn auto_space(a: char, b: char, de: bool, dn: bool) -> Option<AsianSide> {
    let spaced = |other: char| (de && is_latin_letter(other)) || (dn && other.is_ascii_digit());
    if is_asian_text(a) && spaced(b) {
        Some(AsianSide::Left)
    } else if is_asian_text(b) && spaced(a) {
        Some(AsianSide::Right)
    } else {
        None
    }
}

fn is_asian_text(c: char) -> bool {
    is_east_asian(c) && c.is_alphanumeric() && !is_hangul(c)
}

fn is_latin_letter(c: char) -> bool {
    c.is_alphabetic() && !is_east_asian(c) && !is_hangul(c)
}

/// Hangul jamo, compatibility jamo, extended jamo, syllables and halfwidth Hangul.
fn is_hangul(c: char) -> bool {
    matches!(c as u32, 0x1100..=0x11FF | 0x3130..=0x318F | 0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xFFA0..=0xFFDC)
}

#[cfg(test)]
mod tests {
    use super::{AsianSide, apply, auto_space};

    #[test]
    fn auto_space_pairs() {
        crate::test_fonts();
        assert_eq!(auto_space('院', '9', true, true), Some(AsianSide::Left));
        assert_eq!(auto_space('A', 'カ', true, true), Some(AsianSide::Right));
        assert_eq!(auto_space('院', '9', true, false), None);
        assert_eq!(auto_space('A', '字', false, true), None);
        for (a, b) in [('5', '、'), ('、', '8'), ('漢', '%'), ('漢', '한'), ('한', 'A'), ('a', 'b'), ('漢', '字'), ('漢', '１')] {
            assert_eq!(auto_space(a, b, true, true), None, "{a}{b}");
        }
    }

    /// Where a line may start, as the text from there to the next opportunity.
    fn breaks(text: &str, kinsoku: bool, word_wrap: bool) -> Vec<String> {
        let mut opps: Vec<usize> = unicode_linebreak::linebreaks(text).map(|(i, _)| i).filter(|&i| i < text.len()).collect();
        apply(text, &mut opps, kinsoku, word_wrap);
        opps.iter().map(|&i| text.get(i..).and_then(|t| t.chars().next()).map(String::from).unwrap_or_default()).collect()
    }

    #[test]
    fn kinsoku_and_word_wrap_break_opportunities() {
        crate::test_fonts();
        let ja = "日本語、「漢字」。テスト";
        let on = breaks(ja, true, true);
        for c in ["、", "」", "。", "漢"] {
            assert!(!on.iter().any(|s| s == c), "kinsoku: no line starts with {c}: {on:?}");
        }
        assert!(on.iter().any(|s| s == "「"), "a line may start at an opening bracket: {on:?}");
        assert!(on.iter().any(|s| s == "テ"), "{on:?}");
        let off = breaks(ja, false, true);
        for c in ["、", "」", "。", "漢"] {
            assert!(off.iter().any(|s| s == c), "kinsoku off: a line may start with {c}: {off:?}");
        }
        // Latin text: unchanged by kinsoku, broken anywhere without word wrap.
        let en = "Hello wonderful (world), 50%.";
        assert_eq!(breaks(en, true, true), breaks(en, false, true));
        assert_eq!(breaks(en, true, true), ["w", "(", "5"]);
        let any = breaks("Hello café", true, false);
        assert_eq!(any, ["e", "l", "l", "o", "c", "a", "f", "é"]);
    }

    /// The default 行頭禁則 set (ECMA-376 Part 1 §17.3.1.16) holds no small kana and no prolonged
    /// sound mark: a line may start with one after East Asian text, though the line breaker
    /// (UAX #14 class CJ, resolved as NS) offers no break there.
    #[test]
    fn kinsoku_lets_a_line_start_with_a_small_kana_or_the_prolonged_sound_mark() {
        let ja = "漢っ、ゃ漢ー漢ッ漢ャ漢ゕ漢ヶ漢ㇺ漢ｯ漢ｬ漢ｰ";
        let starters = ["っ", "ゃ", "ー", "ッ", "ャ", "ゕ", "ヶ", "ㇺ", "ｯ", "ｬ", "ｰ"];
        let raw: Vec<usize> = unicode_linebreak::linebreaks(ja).map(|(i, _)| i).filter(|&i| i < ja.len()).collect();
        let first = |i: usize| ja.get(i..).and_then(|t| t.chars().next()).map(String::from).unwrap_or_default();
        assert!(raw.iter().all(|&i| !starters.contains(&first(i).as_str())), "the line breaker offers none of them: {raw:?}");
        let on = breaks(ja, true, true);
        for c in starters {
            assert!(on.iter().any(|s| s == c), "kinsoku: a line may start with {c}: {on:?}");
        }
        // A kana written with a combining sound mark breaks like the precomposed one.
        for ja in ["ギャ漢", "キ\u{3099}ャ漢", "ピュ漢", "ヒ\u{309A}ュ漢"] {
            let on = breaks(ja, true, true);
            assert!(on.iter().any(|s| s == "ャ" || s == "ュ"), "{ja:?}: {on:?}");
        }
        // Kinsoku on and off agree where no character of the lists is involved.
        let plain = "漢っ漢ゃ漢ー漢ッ漢";
        assert_eq!(breaks(plain, true, true), breaks(plain, false, true));
        // The lists still hold around them: none starts a line right after an opening bracket,
        // and closing punctuation after one stays with it.
        let bracketed = "漢「っ漢」漢（ー、漢";
        let on = breaks(bracketed, true, true);
        assert_eq!(on, ["「", "漢", "漢", "（", "漢"], "{on:?}");
        // Text with no East Asian characters breaks exactly as before either way.
        let en = "Hello wonderful (world), 50%.";
        assert_eq!(breaks(en, true, true), breaks(en, false, true));
        assert_eq!(breaks(en, true, true), ["w", "(", "5"]);
    }
}
