use super::{Document, FaceRef, OBJ, ResolvedChar, SOFT_HYPHEN};

/// What a piece of text is shaped as: one face, case, script formatting and direction.
#[derive(Clone, Copy)]
pub(super) struct SegKey {
    pub(super) face: Option<FaceRef>,
    pub(super) small: bool,
    /// Formatted with the complex-script properties (Persian, Arabic, Hebrew…).
    pub(super) complex: bool,
    /// Odd bidi level: shaped right to left.
    pub(super) rtl: bool,
}

impl SegKey {
    pub(super) fn same(&self, o: &SegKey) -> bool {
        self.face.map(|f| f.id()) == o.face.map(|f| f.id()) && self.small == o.small && self.complex == o.complex && self.rtl == o.rtl
    }
}

/// The first character of `c`'s capital (ß → S): the shaper's one-to-one mapping, and the
/// text read back for labels and field results, whose byte ranges can't grow.
pub(super) fn upper_char(c: char) -> char {
    c.to_uppercase().next().unwrap_or(c)
}

/// The character drawn for `c` in a run formatted `rc`: All Caps capitalises every letter,
/// Small Caps the lowercase ones (as the shaper draws them). The PDF text layer uses it so
/// the text read back is the text shown (#1473).
pub(crate) fn caps_char(rc: &ResolvedChar, c: char) -> char {
    if rc.caps || (rc.small_caps && c.is_lowercase()) { upper_char(c) } else { c }
}

/// Appends the text drawn for `c` in a run formatted `rc`: like [`caps_char`], but with a
/// letter's full capital (ß → SS), as body text draws it (#1581).
pub(crate) fn push_caps(rc: &ResolvedChar, c: char, out: &mut String) {
    if rc.caps || (rc.small_caps && c.is_lowercase()) { out.extend(c.to_uppercase()) } else { out.push(c) }
}

/// The OpenType ligature features a `w14:ligatures` value sets, each on or off. Required
/// ligatures (`rlig`, Arabic lam-alef) are never turned off.
pub(crate) fn ligature_features(l: wordcraft_doc::props::Ligatures) -> [wordcraft_fonts::Feature; 4] {
    let f = |tag: &[u8; 4], on: bool| wordcraft_fonts::feature_value(tag, on as u32);
    [f(b"liga", l.standard), f(b"clig", l.contextual), f(b"hlig", l.historical), f(b"dlig", l.discretional)]
}

/// A Khmer letter, sign or digit (U+1780–U+17FF, Khmer Symbols U+19E0–U+19FF).
pub(super) fn is_khmer(c: char) -> bool {
    matches!(u32::from(c), 0x1780..=0x17FF | 0x19E0..=0x19FF)
}

/// Whether `c`'s capital is more than one character (ß → SS), so All Caps draws more
/// characters than the document holds.
pub(super) fn caps_expands(c: char) -> bool {
    c.to_uppercase().nth(1).is_some()
}

/// Combining marks and joiners (bidi classes NSM, BN: harakat, ZWNJ, ZWJ) belong to the
/// character before them: same font, same shaping run, so Arabic joining isn't broken. A mark
/// that font can't draw takes its character to a face that draws both (`segment_keys`, #7865).
pub(super) fn is_mark(c: char) -> bool {
    use unicode_bidi::BidiClass::{BN, NSM};
    // No ASCII character is a mark (its BN characters are controls).
    !c.is_ascii() && matches!(unicode_bidi::bidi_class(c), NSM | BN) && !c.is_control()
}

/// A digit Word's Numeral modes substitute: ASCII or Arabic-Indic (U+0660–U+0669).
pub(super) fn is_numeral_digit(c: char) -> bool {
    c.is_ascii_digit() || ('\u{660}'..='\u{669}').contains(&c)
}

/// Characters skipped when looking for the text around a number: digits, spaces and the
/// Arabic decimal/thousands separators (٫ ٬).
fn is_number_inside(c: char) -> bool {
    is_numeral_digit(c) || ('\u{6f0}'..='\u{6f9}').contains(&c) || c == ' ' || c == '\t' || c == '\u{66b}' || c == '\u{66c}'
}

/// Which digits of run `text` sit in right-to-left surroundings (Word › Numeral › Context), by
/// byte offset. European numbers take an even bidi level, so a digit's own level says little;
/// the nearest neighbour on either side that isn't part of the number (digits, spaces,
/// separators) decides. One pass each way, so long runs of digits and spaces stay linear.
/// Offsets past `levels` count as left to right.
pub(super) fn context_digit_dirs(text: &str, levels: &[u8], base: usize) -> Vec<bool> {
    let odd = |o: usize| levels.get(base.saturating_add(o)).is_some_and(|l| l % 2 == 1);
    let mut out = vec![false; text.len()];
    let mut left_rtl = false;
    for (o, c) in text.char_indices() {
        if !is_number_inside(c) {
            left_rtl = odd(o);
        } else if is_numeral_digit(c)
            && let Some(v) = out.get_mut(o)
        {
            *v = odd(o) || left_rtl;
        }
    }
    let mut right_rtl = false;
    for (o, c) in text.char_indices().rev() {
        if !is_number_inside(c) {
            right_rtl = odd(o);
        } else if right_rtl
            && is_numeral_digit(c)
            && let Some(v) = out.get_mut(o)
        {
            *v = true;
        }
    }
    out
}

/// Map a byte range of numeral-substituted display text back to the original text.
///
/// `map_starts[i]` is the display byte offset of the `i`th char and `orig_of[i]` its original
/// byte offset (`orig_of` ends with the original length as a sentinel). Substitution is
/// 1 char → 1 char, so both ends land on char boundaries; anything else falls back to the
/// end of the original text instead of panicking or slicing mid-character.
pub(crate) fn remap_range(map_starts: &[usize], orig_of: &[usize], orig_len: usize, ms: usize, me: usize) -> (usize, usize) {
    let n = map_starts.len();
    let i = map_starts.partition_point(|&b| b < ms).min(n);
    let j = map_starts.partition_point(|&b| b < me).min(n);
    let s = orig_of.get(i).copied().unwrap_or(orig_len);
    let e = orig_of.get(j).copied().unwrap_or(orig_len);
    (s.min(e), s.max(e))
}

/// Word draws a font that isn't installed in Cambria when the document's font table classes it
/// as roman (measured in Word).
pub(super) const MISSING_ROMAN_FONT: &str = "Cambria";

/// Word draws a run font that isn't installed in Calibri when the font table doesn't class it as
/// roman and it has no alternate that can be drawn: measured in Word for Windows 16.0.20625 for a
/// font classed swiss, modern, auto, decorative or script. The generic sans substitutes start
/// with Carlito, Calibri's metric twin, then Arial, so without this rule Windows drew Arial.
pub(super) const MISSING_SANS_FONT: &str = "Calibri";

/// The family to look a run's font `font` up as. A font that isn't installed is drawn, as Word
/// draws it (measured in Word 2024, #2702):
/// 1. in the alternate the font table names for it (`w:altName`), when that one can be drawn:
///    installed, or a font one of whose own substitutes is installed. That comes before the
///    family class: a roman font with an installed alternate is drawn in the alternate;
/// 2. in the core font its name starts with ([`core_font_named_by`]: `Arial MT` in Arial), whatever
///    its family class;
/// 3. in [`MISSING_ROMAN_FONT`] when the font table classes it as roman, or as modern with an
///    alternate that can't be drawn either;
/// 4. in [`MISSING_SANS_FONT`] otherwise: a swiss font with or without an alternate, and a modern
///    one with none.
///
/// With no roman or modern hint, a family with a serif or monospace fallback keeps its name so
/// the font resolver can use that fallback instead of Calibri.
///
/// Rules 2 to 4 skip a Thai font (drawn in a Thai face, #1549), a symbol font, and a font with
/// substitutes of its own (Times New Roman is roman in every font table, and where it isn't
/// installed Liberation Serif has its metrics; Word never meets it missing): those keep `font`,
/// which [`wordcraft_fonts::word::resolve`] substitutes. Rules 2 and 4 also skip a fallback list
/// (`Liberation Sans;Arial`, #5843), which its own candidates draw.
pub(super) fn lookup_family<'f>(doc: &'f Document, font: &'f str) -> &'f str {
    lookup_family_in(wordcraft_fonts::FontDb::global(), doc, font)
}

#[cfg(test)]
/// The family to look a run's East Asian (`w:eastAsia`) or complex-script (`w:cs`) font up as:
/// rules 1 and 3 of [`lookup_family`], not the core fonts of rule 2 nor the Calibri of rule 4,
/// which have no CJK; a missing one keeps its name, and the script's own fallback draws it.
pub(super) fn lookup_script_family<'f>(doc: &'f Document, font: &'f str) -> &'f str {
    lookup_script_family_in(wordcraft_fonts::FontDb::global(), doc, font)
}

pub(super) fn lookup_family_in<'f>(db: &wordcraft_fonts::FontDb, doc: &'f Document, font: &'f str) -> &'f str {
    lookup_in(db, doc, font, true)
}

/// The family to look a run's East Asian (`w:eastAsia`) or complex-script (`w:cs`) font up as:
/// rules 1 and 3 of [`lookup_family`], not the core fonts of rule 2 nor the Calibri of rule 4,
/// which have no CJK; a missing one keeps its name, and the script's own fallback draws it.
pub(super) fn lookup_script_family_in<'f>(db: &wordcraft_fonts::FontDb, doc: &'f Document, font: &'f str) -> &'f str {
    lookup_in(db, doc, font, false)
}

fn lookup_in<'f>(db: &wordcraft_fonts::FontDb, doc: &'f Document, font: &'f str, run_font: bool) -> &'f str {
    let settings = &doc.settings;
    // A fallback list (`Liberation Serif;Times New Roman`) is in a class when one of its
    // candidates is.
    let listed = |list: &[String]| {
        !list.is_empty() && font.split(';').map(str::trim).filter(|f| !f.is_empty()).any(|f| list.iter().any(|r| r.eq_ignore_ascii_case(f)))
    };
    let alternate = settings.font_alt_names.iter().find(|(f, _)| f.eq_ignore_ascii_case(font)).map(|(_, alt)| alt.as_str());
    let roman = listed(&settings.roman_fonts);
    if alternate.is_none() && !roman && (!run_font || font.trim().is_empty()) {
        return font;
    }
    let installed = |f: &str| db.has_family(f) || db.has_family(wordcraft_fonts::word::charset_base_family(f));
    // A fallback list is there when one of its candidates is.
    let missing = if font.contains(';') { wordcraft_fonts::word::resolve_in(db, font, false, false).substituted } else { !installed(font) };
    if !missing {
        return font;
    }
    // Calibri has no list of its own because the generic sans list is its (Carlito first).
    let drawable =
        |f: &&str| !f.is_empty() && (installed(f) || wordcraft_fonts::word::has_installed_substitute_in(db, f) || f.eq_ignore_ascii_case("Calibri"));
    // ECMA-376 calls the alternate a comma-separated list, but Word reads the whole value as one
    // name (MS-OE376 2.1.264), so a value with a comma names a font that isn't there.
    if let Some(alt) = alternate.map(str::trim).filter(drawable) {
        return alt;
    }
    let modern = listed(&settings.modern_fonts);
    // Thai, symbol and fonts with substitutes of their own keep their name: those substitutes
    // draw them, Cambria and Calibri wouldn't.
    let keeps_name = wordcraft_fonts::word::is_thai_family(font)
        || wordcraft_doc::symbol_fonts::is_symbol_font(font)
        || wordcraft_fonts::word::has_named_substitutes(font);
    if keeps_name {
        font
    } else if let Some(core) = run_font.then(|| core_font_named_by(font)).flatten() {
        core
    } else if roman || (modern && alternate.is_some()) {
        MISSING_ROMAN_FONT
    } else if run_font && !font.contains(';') && (modern || !wordcraft_fonts::word::uses_generic_serif_or_monospace_fallback(font)) {
        MISSING_SANS_FONT
    } else {
        font
    }
}

/// The font Word draws a missing font in when its name starts with a core font's (measured in
/// Word for Windows 16.0.20625, whatever the family class): Arial for `Arial MT`, `ArialFoo`,
/// `Arial Narrow Foo` and the Helvetica names (`Helv…`), Times New Roman for `Times…`, Courier New
/// for `Courier…`, Segoe UI for `Segoe UI…`. Only the start counts (`Foo Arial` is drawn in
/// Calibri), and no other installed font is matched this way (`Verdana MT`, `Tahoma Foo` and
/// `Georgia Foo` are drawn in Calibri). A fallback list (`;`) is left to its candidates.
fn core_font_named_by(font: &str) -> Option<&'static str> {
    if font.contains(';') {
        return None;
    }
    let f = font.trim().to_ascii_lowercase();
    [("arial", "Arial"), ("helv", "Arial"), ("times", "Times New Roman"), ("courier", "Courier New"), ("segoe ui", "Segoe UI")]
        .into_iter()
        .find(|(prefix, _)| f.starts_with(prefix))
        .map(|(_, core)| core)
}

/// One face for a run in a Thai font that isn't installed (#1549): Word substitutes one font
/// (Cordia New) for the whole run, so the Latin letters, digits and ฿ keep the Thai letters' face
/// and size. `None` unless `font` is a Thai family, it was substituted (or drawn in its font
/// table alternate, #2702), and its stand-in `primary` lacks some of the run's Thai or Latin
/// characters; then the first face covering all of them, if one does. Other families keep Latin
/// text in their own substitute, as Word does.
#[cfg(test)]
pub(crate) fn thai_run_face(font: &str, substituted: bool, primary: FaceRef, text: &str, bold: bool, italic: bool) -> Option<FaceRef> {
    thai_run_face_in(wordcraft_fonts::FontDb::global(), font, substituted, primary, text, bold, italic)
}

pub(crate) fn thai_run_face_in(
    db: &wordcraft_fonts::FontDb,
    font: &str,
    substituted: bool,
    primary: FaceRef,
    text: &str,
    bold: bool,
    italic: bool,
) -> Option<FaceRef> {
    if !substituted || !wordcraft_fonts::word::is_thai_family(font) {
        return None;
    }
    let run: Vec<char> = text.chars().filter(|c| thai_or_latin(*c)).collect();
    if run.iter().all(|c| primary.covers(*c)) {
        return None;
    }
    db.fallback_for_run(&run, primary.id(), bold, italic).map(|f| FaceRef::of(&f))
}

/// Text a Thai substitute draws: Thai letters, digits and signs (฿), and Latin letters, digits
/// and punctuation.
fn thai_or_latin(c: char) -> bool {
    matches!(u32::from(c), 0x0021..=0x024F | 0x0E00..=0x0E7F) && !c.is_whitespace() && !c.is_control() && c != SOFT_HYPHEN
}

/// The face text set in `font` is drawn in when `font` isn't installed, as layout picks it (a
/// missing font the document classes as roman is drawn in [`MISSING_ROMAN_FONT`]); `None` when it
/// is installed. Characters the face lacks are drawn in fallback faces.
pub fn substitute_face(doc: &Document, font: &str) -> Option<FaceRef> {
    if font.trim().is_empty() {
        return None;
    }
    let family = lookup_family(doc, font);
    let r = wordcraft_fonts::word::resolve(family, false, false);
    (r.substituted || family != font).then_some(r.face)
}

const THEME_FONTS_PASSTHROUGH: &str = "wordcraft:theme.fonts";

/// The theme's East Asian face, falling back to its per-script font for the settings'
/// East Asian theme language when the main `a:ea` face is empty.
fn theme_ea_face(doc: &Document, major: bool) -> Option<&str> {
    let text = std::str::from_utf8(doc.passthrough.get(THEME_FONTS_PASSTHROUGH)?).ok()?;
    let key = if major { "major" } else { "minor" };
    let find = |kind: &str, which: &str| {
        text.lines().find_map(|line| {
            let mut parts = line.splitn(4, '\t');
            let (k, t, w, face) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
            (k == key && t == kind && w == which && !face.trim().is_empty()).then_some(face)
        })
    };
    find("face", "ea").or_else(|| {
        let settings = craft_xml::parse(doc.passthrough.get("wordcraft:settings.orig")?).ok()?;
        let lang = settings.child(craft_xml::Local("themeFontLang"))?.attr_local("eastAsia")?;
        find("script", theme_ea_script(lang)?)
    })
}

/// The East Asian scripts used by theme font entries. An explicit script takes precedence
/// over the language's usual script, including Traditional Chinese outside Taiwan/Hong Kong.
fn theme_ea_script(lang: &str) -> Option<&'static str> {
    let mut parts = lang.trim().split(['-', '_']);
    let language = parts.next()?;
    let rest: Vec<_> = parts.collect();
    if let Some(script) = rest.iter().find_map(|p| ["Hans", "Hant", "Jpan", "Hang"].into_iter().find(|s| s.eq_ignore_ascii_case(p))) {
        return Some(script);
    }
    if language.eq_ignore_ascii_case("ja") {
        Some("Jpan")
    } else if language.eq_ignore_ascii_case("ko") {
        Some("Hang")
    } else if language.eq_ignore_ascii_case("zh") {
        Some(if rest.iter().any(|p| ["TW", "HK", "MO"].iter().any(|r| r.eq_ignore_ascii_case(p))) { "Hant" } else { "Hans" })
    } else {
        None
    }
}

/// The East Asian font effective for a run (`w:eastAsiaTheme` takes precedence over `w:eastAsia`,
/// including an inherited `w:eastAsia`). Returns `None` when none is named or the theme slot
/// points to an East Asian theme font with neither a main face nor a matching per-script face.
pub(super) fn east_asian_font<'a>(doc: &'a Document, rc: &'a ResolvedChar) -> Option<&'a str> {
    use wordcraft_doc::props::ThemeFont;
    match rc.font_ea_theme {
        Some(ThemeFont::MajorEastAsia) => theme_ea_face(doc, true),
        Some(ThemeFont::MinorEastAsia) => theme_ea_face(doc, false),
        Some(ThemeFont::MajorAscii | ThemeFont::MajorHAnsi) => Some(doc.settings.major_font.as_str()).filter(|f| !f.trim().is_empty()),
        Some(ThemeFont::MinorAscii | ThemeFont::MinorHAnsi) => Some(doc.settings.minor_font.as_str()).filter(|f| !f.trim().is_empty()),
        Some(ThemeFont::MajorBidi | ThemeFont::MinorBidi) => None,
        None => rc.font_ea.as_deref().filter(|f| !f.trim().is_empty()),
    }
}

/// The face Chinese, Japanese and Korean text is drawn in when its East Asian font (`w:eastAsia`)
/// `font_ea` isn't installed and the run's font is `font`; `None` when `font_ea` is installed. As
/// layout draws it: an East Asian font is looked up by name alone (the roman-font rule of
/// [`substitute_face`] is for the run's font), and the text goes to the run's font when it has the
/// characters, else to the first fallback face that does.
pub fn east_asian_substitute_face(doc: &Document, font_ea: &str, font: &str) -> Option<FaceRef> {
    if font_ea.trim().is_empty() || !wordcraft_fonts::word::resolve(font_ea, false, false).substituted {
        return None;
    }
    // 日: one ideograph stands for the text, which isn't known yet.
    const IDEOGRAPH: char = '\u{65E5}';
    let primary = wordcraft_fonts::word::resolve(lookup_family(doc, font), false, false).face;
    if primary.covers(IDEOGRAPH) {
        return Some(primary);
    }
    let fallback = wordcraft_fonts::FontDb::global().fallback_for_run(&[IDEOGRAPH], primary.id(), false, false);
    Some(fallback.map_or(primary, |f| FaceRef::of(&f)))
}

/// `font` as [`ParaLayout::substituted`](super::ParaLayout::substituted) records it: a hostile
/// file's font name can be megabytes long, so the first 256 characters. Look names up through
/// this to match it.
pub fn reported_font_name(font: &str) -> &str {
    font.char_indices().nth(256).and_then(|(i, _)| font.get(..i)).unwrap_or(font)
}

/// Whether `c` draws anything: not whitespace, a control, an object's placeholder or a Unicode
/// Default_Ignorable_Code_Point (soft hyphen, zero-width spaces and joiners, bidi controls,
/// variation selectors, Hangul fillers, the BOM, tags…).
pub fn draws_something(c: char) -> bool {
    !c.is_whitespace()
        && !c.is_control()
        && c != OBJ
        && !matches!(c,
            '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}'..='\u{1160}' | '\u{17B4}'..='\u{17B5}' | '\u{180B}'..='\u{180F}'
            | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{3164}' | '\u{FE00}'..='\u{FE0F}'
            | '\u{FEFF}' | '\u{FFA0}' | '\u{FFF0}'..='\u{FFF8}' | '\u{1BCA0}'..='\u{1BCA3}' | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0000}'..='\u{E0FFF}')
}
