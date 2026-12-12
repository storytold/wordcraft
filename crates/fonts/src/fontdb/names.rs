#[cfg(not(target_arch = "wasm32"))]
use super::face::HINT_STRIKE;
use super::face::{BUNDLED, FALLBACK_FAMILY, FontBytes, FontFace, NEXT_ID};
use super::{Arc, FileRef, Location, MetadataProvider, Ordering, Size, StringId};
use unicode_normalization::UnicodeNormalization;

/// Is `f` an East Asian (Chinese, Japanese or Korean) font: do its OS/2 code pages say so
/// (Shift-JIS, GB2312, Wansung, Big5, Johab), or, without them, does it map common ideographs?
pub(super) fn east_asian_font(f: &skrifa::FontRef<'_>) -> bool {
    use skrifa::raw::TableProvider;
    const CJK_CODE_PAGES: u32 = 0b1_1111 << 17;
    match f.os2().ok().and_then(|t| t.ul_code_page_range_1()) {
        Some(pages) if pages != 0 => pages & CJK_CODE_PAGES != 0,
        _ => ['中', '国', '日'].iter().all(|c| f.charmap().map(*c).is_some()),
    }
}

/// The font's average character width in font units: `OS/2.xAvgCharWidth`, or half the em when
/// the table is missing or says nothing. An East Asian font gets half the em whatever its table
/// says, because a platform's text metrics report a double-byte font's average as the width of
/// its half-width cell, not the full-width figure the table carries (Yu Gothic says 1972 of
/// 2048, and Word spaces it as 1024).
fn avg_char_width(f: &skrifa::FontRef<'_>, upem: f64) -> f64 {
    use skrifa::raw::TableProvider;
    let half = upem / 2.0;
    if east_asian_font(f) {
        return half;
    }
    f.os2().ok().map(|t| f64::from(t.x_avg_char_width())).filter(|v| v.is_finite() && *v > 0.0).unwrap_or(half).min(upem)
}

/// A family name in another language, from a font's `name` table.
#[derive(Clone, Debug, PartialEq)]
pub struct LocalName {
    /// BCP 47 language tag, lowercase (`zh-hans`, `zh-tw`, `ja-jp`).
    pub lang: String,
    /// The name in that language (宋体).
    pub name: String,
    /// The English family name it stands for (SimSun): the face's typographic or legacy family.
    pub english: String,
}

/// Does a `name` table language tag (`zh-Hans`, `zh-TW`, `ja-JP`) suit the interface language
/// `ui` (`zh-hans`, `zh-hant`, `ja`)? Chinese matches by script: Simplified for mainland China and
/// Singapore, Traditional for Taiwan, Hong Kong and Macao.
pub fn name_language_matches(ui: &str, tag: &str) -> bool {
    let parts = |s: &str| s.split(['-', '_']).map(str::to_ascii_lowercase).collect::<Vec<_>>();
    let (u, t) = (parts(ui), parts(tag));
    let (Some(up), Some(tp)) = (u.first(), t.first()) else { return false };
    if up.is_empty() || up != tp {
        return false;
    }
    if up != "zh" {
        return true;
    }
    let traditional = |p: &[String]| p.iter().any(|x| matches!(x.as_str(), "hant" | "tw" | "hk" | "mo"));
    let simplified = |p: &[String]| p.iter().any(|x| matches!(x.as_str(), "hans" | "cn" | "sg"));
    // Plain `zh` is Simplified Chinese, as in the interface languages.
    if traditional(&u) { traditional(&t) } else { simplified(&t) }
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub(super) struct CatalogEntry {
    pub(super) family: String,
    pub(super) style: String,
    pub(super) legacy: String,
    pub(super) full_name: Option<String>,
    pub(super) postscript: Option<String>,
    pub(super) local: Vec<LocalName>,
    /// A Chinese, Japanese or Korean font ([`FontFace::is_east_asian`]).
    pub(super) east_asian: bool,
    pub(super) path: std::path::PathBuf,
}

/// The longest name a document's font table gives an embedded font that faces take on.
pub(super) const MAX_FAMILY_NAME: usize = 128;

/// The longest name read from a font's `name` table, in characters. A record can hold 64K
/// characters, and each face copies its family into its localized names and into every named
/// instance, so a small font could claim hundreds of megabytes of names. Real names run to a
/// few dozen characters.
pub(super) const MAX_NAME_CHARS: usize = 128;

/// Maximum characters inspected from a single `name` record before trimming, so a hostile
/// 64 KB whitespace-only record cannot force O(32K) work per record.
const MAX_NAME_SCAN_CHARS: usize = MAX_NAME_CHARS * 2;
/// Maximum matching `name` records decoded for one `StringId` lookup.
const MAX_NAME_RECORD_DECODES: usize = 256;
/// Maximum `name` records inspected per `StringId` while collecting localized family names.
const MAX_LOCAL_NAME_RECORDS: usize = 512;

/// Trim leading and trailing whitespace while bounding both inspected and stored characters so a
/// hostile 64K-character record never spends unbounded CPU or memory.
fn clean_name(chars: impl Iterator<Item = char>) -> Option<String> {
    let mut s: String = chars.take(MAX_NAME_SCAN_CHARS).skip_while(|c| c.is_whitespace()).take(MAX_NAME_CHARS).collect();
    s.truncate(s.trim_end().len());
    (!s.is_empty()).then_some(s)
}

/// Priority rank for Windows Unicode English `name` records: UCS-4 en-US, BMP en-US, then any
/// other Windows English sublanguage (primary language ID `0x0009`). Language IDs `>= 0x8000`
/// are OpenType format-1 `langTagRecord` indices, not Windows LCIDs.
fn win_english_rank(platform: u16, encoding: u16, language: u16) -> Option<u8> {
    match (platform, encoding, language) {
        (3, 10, 0x0409) => Some(0),
        (3, 1, 0x0409) => Some(1),
        (3, 10, l) if l < 0x8000 && (l & 0x03FF) == 0x0009 => Some(2),
        (3, 1, l) if l < 0x8000 && (l & 0x03FF) == 0x0009 => Some(3),
        _ => None,
    }
}

/// Best non-empty Windows Unicode English string for `id` satisfying `keep`, if present.
fn win_english_name_filtered(font: &skrifa::FontRef<'_>, id: StringId, keep: impl Fn(&str) -> bool) -> Option<String> {
    use skrifa::raw::TableProvider;
    let table = font.name().ok()?;
    let data = table.string_data();
    let mut best: Option<(u8, String)> = None;
    let mut decoded = 0usize;
    for rec in table.name_record().iter().filter(|r| r.name_id() == id) {
        let Some(rank) = win_english_rank(rec.platform_id(), rec.encoding_id(), rec.language_id()) else { continue };
        if best.as_ref().is_some_and(|(r, _)| *r <= rank) {
            continue;
        }
        if decoded >= MAX_NAME_RECORD_DECODES {
            break;
        }
        decoded += 1;
        let Some(clean) = rec.string(data).ok().and_then(|s| clean_name(s.chars())) else { continue };
        if !keep(&clean) {
            continue;
        }
        best = Some((rank, clean));
        if rank == 0 {
            break;
        }
    }
    best.map(|(_, s)| s)
}

/// Bounded fallback when no Windows Unicode English record matches: prefers `en-US`, `en`/`en-*`,
/// language-less, then the first non-empty record satisfying `keep`, skipping whitespace-only
/// entries and Windows Unicode English records already checked by `win_english_name_filtered`.
fn fallback_english_name_filtered(font: &skrifa::FontRef<'_>, id: StringId, unicode_only: bool, keep: impl Fn(&str) -> bool) -> Option<String> {
    use skrifa::raw::TableProvider;
    let table = font.name().ok()?;
    let mut best: Option<(u8, String)> = None;
    let mut decoded = 0usize;
    for rec in table.name_record().iter().filter(|r| {
        r.name_id() == id
            && (!unicode_only || matches!(r.platform_id(), 0 | 3))
            && win_english_rank(r.platform_id(), r.encoding_id(), r.language_id()).is_none()
    }) {
        let s = skrifa::string::LocalizedString::new(&table, rec);
        let rank = match s.language() {
            Some(l) if l.eq_ignore_ascii_case("en-us") => 0,
            Some(l) if l.eq_ignore_ascii_case("en") || l.as_bytes().get(..3).is_some_and(|p| p.eq_ignore_ascii_case(b"en-")) => 1,
            None => 2,
            Some(_) => 3,
        };
        if best.as_ref().is_some_and(|(r, _)| *r <= rank) {
            continue;
        }
        if decoded >= MAX_NAME_RECORD_DECODES {
            break;
        }
        decoded += 1;
        let Some(clean) = clean_name(s.chars()) else { continue };
        if !keep(&clean) {
            continue;
        }
        best = Some((rank, clean));
        if rank == 0 {
            break;
        }
    }
    best.map(|(_, s)| s)
}

/// Best English name for one OpenType `name` ID: Windows Unicode English records first (so
/// UTF-16 Windows names beat stale Mac Roman records), falling back to bounded language ranking.
fn name_for_id(font: &skrifa::FontRef<'_>, id: StringId) -> Option<String> {
    win_english_name_filtered(font, id, |_| true).or_else(|| fallback_english_name_filtered(font, id, false, |_| true))
}

/// Best non-stale name for one OpenType `name` ID, applying platform preference after filtering
/// out aliases that still name a rejected stale typographic family: Windows Unicode English first,
/// then other Unicode platforms (0/3), falling back to all platforms only when no non-stale
/// Unicode record exists.
fn non_stale_name_for_id(font: &skrifa::FontRef<'_>, id: StringId, rejected: Option<&Rejected>, family: &str, style: &str) -> Option<String> {
    if rejected.is_none() {
        return name_for_id(font, id);
    }
    let keep = |text: &str| !is_stale_alias(text, rejected, family, style);
    win_english_name_filtered(font, id, keep)
        .or_else(|| fallback_english_name_filtered(font, id, true, keep))
        .or_else(|| fallback_english_name_filtered(font, id, false, keep))
}

pub(super) fn name(font: &skrifa::FontRef<'_>, ids: &[StringId]) -> Option<String> {
    ids.iter().find_map(|id| name_for_id(font, *id))
}

fn has_unicode_name_record(table: &skrifa::raw::tables::name::Name<'_>, id: StringId) -> bool {
    let data = table.string_data();
    table
        .name_record()
        .iter()
        .filter(|r| r.name_id() == id && matches!(r.platform_id(), 0 | 3))
        .take(MAX_LOCAL_NAME_RECORDS)
        .any(|rec| rec.string(data).ok().and_then(|s| clean_name(s.chars())).is_some())
}

fn mac_english_matches(table: &skrifa::raw::tables::name::Name<'_>, id: StringId, english: &str) -> bool {
    let target = family_norm(english);
    if target.is_empty() {
        return false;
    }
    let mut matched = false;
    for rec in table.name_record().iter().filter(|r| r.name_id() == id && r.platform_id() == 1).take(MAX_LOCAL_NAME_RECORDS) {
        let s = skrifa::string::LocalizedString::new(table, rec);
        if rec.language_id() != 0 && s.language() != Some("en") {
            continue;
        }
        let Some(mac_en) = clean_name(s.chars()) else { continue };
        if family_norm(&mac_en) != target {
            return false;
        }
        matched = true;
    }
    matched
}

fn collect_local_names(
    table: &skrifa::raw::tables::name::Name<'_>,
    id: StringId,
    english: &str,
    mac_only: bool,
    out: &mut Vec<LocalName>,
    max_names: usize,
) {
    let records = table
        .name_record()
        .iter()
        .filter(|r| r.name_id() == id && if mac_only { r.platform_id() == 1 } else { matches!(r.platform_id(), 0 | 3) })
        .take(MAX_LOCAL_NAME_RECORDS);
    for rec in records {
        let s = skrifa::string::LocalizedString::new(table, rec);
        let Some(lang) = s.language().map(str::to_ascii_lowercase) else { continue };
        if lang == "en" || lang.starts_with("en-") {
            continue;
        }
        let Some(name) = clean_name(s.chars()) else { continue };
        if name.eq_ignore_ascii_case(english) {
            continue;
        }
        let duplicate = if mac_only {
            out.iter().any(|n| {
                n.english.eq_ignore_ascii_case(english)
                    && (n.lang == lang || name_language_matches(&lang, &n.lang) || name_language_matches(&n.lang, &lang))
            })
        } else {
            out.iter().any(|n| n.lang == lang && n.name == name)
        };
        if duplicate {
            continue;
        }
        if out.len() >= max_names {
            break;
        }
        out.push(LocalName { lang, name, english: english.to_string() });
    }
}

/// The family's names in other languages: when `use_typographic` is true, localized typographic
/// family names (name ID 16) stand for `family` and localized legacy family names (name ID 1) for
/// `id1`; otherwise only localized legacy family names are read (so a stale name ID 16 never
/// attaches the parent family's localized names to a forked font). Collects Unicode records of
/// both IDs first (platforms 0/3), then Mac (platform 1) records for languages not yet seen when
/// no Unicode record exists or the Mac English name agrees with `english` (so stale Mac forks
/// cannot leak while Mac-only localizations are preserved). Bounded: a damaged font can list any
/// number of records.
fn local_names(f: &skrifa::FontRef<'_>, family: &str, id1: Option<&str>, use_typographic: bool) -> Vec<LocalName> {
    use skrifa::raw::TableProvider;
    const MAX_NAMES: usize = 64;
    let Ok(table) = f.name() else { return Vec::new() };
    let sources: [(StringId, Option<&str>); 2] = if use_typographic {
        [(StringId::TYPOGRAPHIC_FAMILY_NAME, Some(family)), (StringId::FAMILY_NAME, id1)]
    } else {
        [(StringId::TYPOGRAPHIC_FAMILY_NAME, None), (StringId::FAMILY_NAME, Some(family))]
    };
    let sources = sources.iter().filter_map(|&(id, english)| Some((id, english?)));
    let mut out: Vec<LocalName> = Vec::new();
    for (id, english) in sources.clone() {
        collect_local_names(&table, id, english, false, &mut out, MAX_NAMES);
        if out.len() >= MAX_NAMES {
            return out;
        }
    }
    for (id, english) in sources {
        if out.len() >= MAX_NAMES {
            break;
        }
        if !has_unicode_name_record(&table, id) || mac_english_matches(&table, id, english) {
            collect_local_names(&table, id, english, true, &mut out, MAX_NAMES);
        }
    }
    out
}

const RIBBI: &[&str] = &["regular", "normal", "bold", "italic", "oblique"];

fn is_ribbi_word(w: &str) -> bool {
    RIBBI.iter().any(|r| w.eq_ignore_ascii_case(r))
}

fn is_ribbi_style(style: &str) -> bool {
    let base = base_style(style);
    base.split_whitespace().all(is_ribbi_word)
        || matches!(family_norm(base).as_str(), "" | "regular" | "normal" | "bold" | "italic" | "oblique" | "bolditalic" | "boldoblique")
}

/// Characters preserved when comparing font family names: alphanumerics plus common combining
/// marks (Latin/Greek/Cyrillic, Hebrew, Arabic, Thai, Lao) so diacritics, combining vowels, and
/// tone marks distinguish distinct families (e.g. `"ก่า"` vs `"กา"`, `"กิ"` vs `"กี"`).
fn is_family_char(c: char) -> bool {
    c.is_alphanumeric()
        || matches!(
            u32::from(c),
            0x0300..=0x036F
                | 0x0591..=0x05BD
                | 0x05BF
                | 0x05C1..=0x05C2
                | 0x05C4..=0x05C5
                | 0x05C7
                | 0x0610..=0x061A
                | 0x064B..=0x065F
                | 0x0670
                | 0x06D6..=0x06DC
                | 0x06DF..=0x06E4
                | 0x06E7..=0x06E8
                | 0x06EA..=0x06ED
                | 0x08D3..=0x08FF
                | 0x0E31
                | 0x0E34..=0x0E39
                | 0x0E3A
                | 0x0E47..=0x0E4E
                | 0x0EB1
                | 0x0EB4..=0x0EB9
                | 0x0EBC
                | 0x0EC8..=0x0ECE
                | 0x1AB0..=0x1AFF
                | 0x1DC0..=0x1DFF
                | 0xFE20..=0xFE2F
        )
}

fn family_norm(s: &str) -> String {
    s.nfc().filter(|c| is_family_char(*c)).flat_map(char::to_lowercase).collect()
}

/// The substring of NFC-normalized `s` following the leading family characters whose normalized
/// form equals `norm_prefix`, or `None` if `s` does not start with `norm_prefix`.
fn suffix_after_prefix(s: &str, norm_prefix: &str) -> Option<String> {
    if norm_prefix.is_empty() {
        return None;
    }
    let nfc: String = s.nfc().collect();
    let mut matched = 0;
    for (idx, c) in nfc.char_indices() {
        if !is_family_char(c) {
            continue;
        }
        for lc in c.to_lowercase() {
            if norm_prefix.get(matched..)?.starts_with(lc) {
                matched += lc.len_utf8();
            } else {
                return None;
            }
        }
        if matched == norm_prefix.len() {
            return nfc.get(idx + c.len_utf8()..).map(str::to_owned);
        }
    }
    None
}

/// Whether `full` starts with the normalized family `norm_family` ending at a word boundary: the
/// end, a separator, a lowercase-to-capital step or an ASCII digit/non-digit step. So `Acme B` is
/// not read inside `Acme Bold`, while `Family Pro` is inside `Family Pro Regular`.
fn starts_with_family_word(full: &str, norm_family: &str) -> bool {
    let Some(rest) = suffix_after_prefix(full, norm_family) else { return false };
    let Some(next) = rest.chars().next() else { return true };
    if !is_family_char(next) {
        return true;
    }
    let nfc: String = full.nfc().collect();
    let prev = nfc.strip_suffix(rest.as_str()).and_then(|head| head.chars().next_back());
    prev.is_some_and(|p| (p.is_lowercase() && next.is_uppercase()) || p.is_ascii_digit() != next.is_ascii_digit())
}

fn full_name_confirms_typographic(id4: Option<&str>, n16: &str, n1: &str) -> bool {
    id4.is_some_and(|full| starts_with_family_word(full, n16) && !family_norm(full).starts_with(n1))
}

fn suffix_matches_subfamily(suffix: &str, id1: &str, id2: Option<&str>, id17: Option<&str>) -> bool {
    let nsuf = family_norm(suffix);
    let Some(target) = id17.or(id2).map(family_norm).filter(|s| !s.is_empty()) else { return false };
    if nsuf.is_empty() {
        return false;
    }
    if nsuf == target {
        return true;
    }
    if id17.is_some() && id2.map(family_norm).is_some_and(|n2| !n2.is_empty() && format!("{nsuf}{n2}") == target) {
        return true;
    }
    (30..=31).contains(&id1.encode_utf16().count()) && target.starts_with(&nsuf)
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut hay = haystack.chars();
    needle.chars().all(|c| hay.any(|h| h == c))
}

fn style_word_abbrevs(word: &str) -> &'static [&'static str] {
    match word {
        "roman" => &["rg", "reg", "rm", "rom", "roman"],
        "regular" => &["rg", "reg", "regular"],
        "normal" => &["nm", "nrm", "rg", "reg", "normal"],
        "italic" => &["it", "ita", "ital", "italic", "ob", "obl"],
        "oblique" => &["ob", "obl", "oblique", "it", "ita"],
        "bold" => &["bd", "bld", "bold"],
        "semibold" => &["sb", "smb", "smbd", "semibold"],
        "demibold" => &["db", "dmb", "dmbd", "demibold"],
        "extrabold" => &["xb", "eb", "xbd", "ebd", "extrabold"],
        "ultrabold" => &["ub", "ubd", "ultrabold"],
        "light" => &["lt", "lgt", "light"],
        "semilight" => &["sl", "slt", "semilight"],
        "extralight" => &["xl", "el", "xlt", "elt", "extralight"],
        "ultralight" => &["ul", "ult", "ultralight"],
        "medium" => &["md", "med", "medium"],
        "thin" => &["th", "thn", "thin"],
        "black" => &["bk", "blk", "black"],
        "heavy" => &["hv", "hvy", "heavy"],
        "book" => &["bk", "book"],
        "condensed" => &["cn", "cnd", "cond", "condensed"],
        "semicondensed" => &["scn", "scnd", "semicondensed"],
        "extracondensed" => &["xcn", "ecn", "extracondensed"],
        "ultracondensed" => &["ucn", "ultracondensed"],
        "extended" => &["ex", "ext", "extended"],
        "expanded" => &["ex", "exp", "expanded"],
        "narrow" => &["nr", "nar", "narrow"],
        "wide" => &["wd", "wide"],
        _ => &[],
    }
}

fn match_word_abbrevs(abbr: &str, words: &[String], matched_any: bool) -> bool {
    if abbr.is_empty() {
        return matched_any;
    }
    let Some((first, rest_words)) = words.split_first() else {
        return false;
    };
    if abbr.strip_prefix(first.as_str()).is_some_and(|after| match_word_abbrevs(after, rest_words, true)) {
        return true;
    }
    if style_word_abbrevs(first).iter().any(|cand| abbr.strip_prefix(cand).is_some_and(|after| match_word_abbrevs(after, rest_words, true))) {
        return true;
    }
    if let Some((second, tail_words)) = rest_words.split_first() {
        let joined = format!("{first}{second}");
        return style_word_abbrevs(&joined)
            .iter()
            .any(|cand| abbr.strip_prefix(cand).is_some_and(|after| match_word_abbrevs(after, tail_words, true)));
    }
    false
}

fn matches_abbreviated_style_words(abbr: &str, style_words_str: &str) -> bool {
    if abbr.is_empty() || !abbr.is_ascii() {
        return false;
    }
    let words: Vec<String> = style_words_str
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(6)
        .flat_map(|w| split_compound_style(&w.to_ascii_lowercase()))
        .take(MAX_STYLE_WORDS)
        .collect();
    !words.is_empty() && match_word_abbrevs(abbr, &words, false)
}

const MAX_STYLE_WORDS: usize = 8;

/// Splits a compact style token such as `bolditalic` (from ID 17 `BoldItalic`) into its style
/// words (`bold`, `italic`), so it abbreviates exactly like the spaced `Bold Italic`. A token that
/// is not wholly made of known style words is returned unchanged.
fn split_compound_style(token: &str) -> Vec<String> {
    const MAX_LEN: usize = 64;
    let len = token.len();
    if !token.is_ascii() || len == 0 || len > MAX_LEN {
        return vec![token.to_owned()];
    }
    let mut prev = [None::<usize>; MAX_LEN + 1];
    let mut reach = [false; MAX_LEN + 1];
    reach[0] = true;
    for i in 0..len {
        if !reach[i] {
            continue;
        }
        for atom in STYLE_ATOMS {
            let end = i + atom.len();
            if end <= len && !reach[end] && token.get(i..end) == Some(*atom) {
                reach[end] = true;
                prev[end] = Some(i);
            }
        }
    }
    if !reach[len] {
        return vec![token.to_owned()];
    }
    let mut words = Vec::new();
    let mut end = len;
    while end > 0 {
        let Some(start) = prev[end] else { return vec![token.to_owned()] };
        words.push(token[start..end].to_owned());
        end = start;
    }
    words.reverse();
    words
}

fn strip_leading_digits<'a>(s: &'a str, digits: &str) -> Option<&'a str> {
    let trimmed = s.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
    let rest = trimmed.strip_prefix(digits)?;
    Some(rest.trim_start_matches(|c: char| !c.is_ascii_alphanumeric()))
}

fn hyphen_tail_matches_style(tail: &str, id17: Option<&str>) -> bool {
    if !tail.is_ascii() || tail.is_empty() || tail.chars().any(char::is_whitespace) {
        return false;
    }
    if is_compact_style_token(tail) {
        return true;
    }
    let Some(id17_raw) = id17 else { return false };
    let n17 = family_norm(id17_raw);
    let nt = family_norm(tail);
    if nt.is_empty() || n17.is_empty() {
        return false;
    }
    let digit_len = nt.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len > 0 {
        let digits = &nt[..digit_len];
        if !n17.starts_with(digits) || n17.as_bytes().get(digit_len).is_some_and(u8::is_ascii_digit) {
            return false;
        }
        let tail_rest = &nt[digit_len..];
        if tail_rest.is_empty() {
            return true;
        }
        let Some(style_rest) = strip_leading_digits(id17_raw, digits) else { return false };
        return matches_abbreviated_style_words(tail_rest, style_rest);
    }
    matches_abbreviated_style_words(&nt, id17_raw)
}

fn legacy_base_abbreviates(id1: &str, id17: Option<&str>, n16: &str) -> bool {
    let base = if let Some(n17) = id17.map(family_norm).filter(|s| !s.is_empty())
        && let Some(stripped) = family_norm(id1).strip_suffix(&n17)
        && !stripped.is_empty()
    {
        stripped.to_owned()
    } else if let Some((h, t)) = id1.rsplit_once('-')
        && !h.is_empty()
        && hyphen_tail_matches_style(t, id17)
    {
        family_norm(h)
    } else {
        family_norm(id1)
    };
    if base.chars().count() < 3 || base.chars().next() != n16.chars().next() {
        return false;
    }
    if n16.starts_with(&base) && !(30..=31).contains(&id1.encode_utf16().count()) {
        return false;
    }
    is_subsequence(&base, n16)
}

struct NameFields<'a> {
    id16: &'a str,
    id1: &'a str,
    id2: Option<&'a str>,
    id17: Option<&'a str>,
    id4: Option<&'a str>,
    has_named_instances: bool,
}

/// Whether a font's typographic family name (name ID 16) agrees with its legacy family name
/// (name ID 1), rather than being a stale parent-family string left behind when a font was forked
/// (e.g. `TH SarabunIT๙` carrying its ancestor's `id16 = "TH SarabunPSK"`).
fn typographic_family_matches(fields: &NameFields<'_>) -> bool {
    if fields.id1.eq_ignore_ascii_case(fields.id16) {
        return true;
    }
    let (n16, n1) = (family_norm(fields.id16), family_norm(fields.id1));
    if n16.is_empty() || n1.is_empty() {
        return false;
    }
    if n1 == n16 {
        return true;
    }
    if let Some(rest) = suffix_after_prefix(fields.id1, &n16) {
        let suffix = rest.trim_start_matches(|c: char| !is_family_char(c));
        if suffix.is_empty() {
            return true;
        }
        // Variable fonts with a non-RIBBI default instance often omit name ID 17 while placing
        // all styles in `fvar` named instances (e.g. id1 = "MyVar Light", id16 = "MyVar").
        if fields.has_named_instances && fields.id17.is_none() {
            return suffix_matches_subfamily(suffix, fields.id1, fields.id2, fields.id17) || is_style_suffix(suffix);
        }
        let style_for_check = fields.id17.or(fields.id2).unwrap_or("Regular");
        let same_subfamily = fields.id17.is_none_or(|s17| norm(fields.id2.unwrap_or("Regular")) == norm(s17));
        if !same_subfamily || !is_ribbi_style(style_for_check) {
            return suffix_matches_subfamily(suffix, fields.id1, fields.id2, fields.id17) || is_style_suffix(suffix);
        }
        return is_ribbi_style(suffix);
    }
    if n16.starts_with(&n1) {
        // Accept a shortened legacy alias confirmed by `id4`, reject when `id4` explicitly names
        // the legacy `id1` family instead of `id16`, and otherwise accept 30..=31 UTF-16 code-unit
        // Windows GDI truncation of `id1` (when `id4` is absent or non-contradicting).
        if fields.id4.is_some_and(|full| starts_with_family_word(full, &n16)) {
            return true;
        }
        if fields.id4.is_some_and(|full| family_norm(full).starts_with(&n1)) {
            return false;
        }
        return (30..=31).contains(&fields.id1.encode_utf16().count());
    }
    if full_name_confirms_typographic(fields.id4, &n16, &n1) {
        return true;
    }
    let same_subfamily = fields.id17.is_none_or(|s17| norm(fields.id2.unwrap_or("Regular")) == norm(s17));
    if same_subfamily {
        return false;
    }
    legacy_base_abbreviates(fields.id1, fields.id17, &n16)
}

const STYLE_ATOMS: &[&str] = &[
    "ultracondensed",
    "extracondensed",
    "semicondensed",
    "ultraexpanded",
    "extraexpanded",
    "semiexpanded",
    "extralight",
    "ultralight",
    "extrabold",
    "ultrabold",
    "extrablack",
    "ultrablack",
    "condensed",
    "expanded",
    "extended",
    "semilight",
    "demilight",
    "semibold",
    "demibold",
    "hairline",
    "regular",
    "oblique",
    "normal",
    "italic",
    "medium",
    "narrow",
    "roman",
    "light",
    "black",
    "heavy",
    "book",
    "bold",
    "thin",
    "wide",
];

fn is_compact_style_token(token: &str) -> bool {
    const MAX_LEN: usize = 64;
    let len = token.len();
    if !token.is_ascii() || len == 0 || len > MAX_LEN {
        return false;
    }
    let mut dp = [false; MAX_LEN + 1];
    dp[0] = true;
    for i in 0..len {
        if !dp[i] {
            continue;
        }
        for atom in STYLE_ATOMS {
            let end = i + atom.len();
            if end <= len && token.get(i..end).is_some_and(|s| s.eq_ignore_ascii_case(atom)) {
                dp[end] = true;
            }
        }
    }
    dp[len]
}

fn is_style_suffix(s: &str) -> bool {
    let trimmed = s.trim_matches(|c: char| !is_family_char(c));
    if trimmed.is_empty() {
        return true;
    }
    trimmed.split(|c: char| !is_family_char(c)).filter(|w| !w.is_empty()).all(is_compact_style_token)
}

fn canonical_style_norm(s: &str) -> String {
    family_norm(s).replace("oblique", "italic").replace("roman", "regular").replace("normal", "regular")
}

/// Whether `alias` still names a rejected stale typographic family (rather than `family`), so it
/// must be dropped from full/PostScript lookup tables to avoid hijacking the parent family. Keeps
/// aliases that identify the resolved fork itself (e.g. `"GarudaBook-Regular"` or
/// `"GarudaBook-Oblique"` for fork `"Garuda Book"` with rejected `"Garuda"`, or `"Acme-Light"`
/// for fork `"Acme-Light"`), as well as ASCII-transliterated fork PostScript names such as
/// `"GarudaIT9-Regular"`. Drops aliases carrying either the face's own style or the rejected
/// family's own subfamily (`Garuda-55Roman` for rejected `Garuda` / `55 Roman`).
fn is_stale_alias(alias: &str, rejected: Option<&Rejected>, family: &str, style: &str) -> bool {
    let Some(Rejected { family: stale, style: stale_style }) = rejected else { return false };
    let (ns, nf) = (family_norm(stale), family_norm(family));
    if ns.is_empty() || ns == nf {
        return false;
    }
    let na = family_norm(alias);
    let nstyle = family_norm(style);
    let cstyle = canonical_style_norm(style);
    if !nf.is_empty()
        && na != ns
        && let Some(fork_rest) = suffix_after_prefix(alias, &nf)
    {
        let nr = family_norm(&fork_rest);
        if nr.is_empty() || (!nstyle.is_empty() && canonical_style_norm(&fork_rest) == cstyle) {
            return false;
        }
    }
    let Some(rest) = suffix_after_prefix(alias, &ns) else { return false };
    let crest = canonical_style_norm(&rest);
    is_style_suffix(&rest)
        || (!nstyle.is_empty() && crest == cstyle)
        || stale_style.as_deref().map(canonical_style_norm).is_some_and(|s| !s.is_empty() && crest == s)
}

/// A stale name ID 16 the face rejected, with its name ID 17.
pub(crate) struct Rejected {
    pub(crate) family: String,
    pub(crate) style: Option<String>,
}

/// Resolved English names for a face from its OpenType `name` table.
pub(crate) struct FaceNames {
    pub(crate) family: String,
    pub(crate) style: String,
    pub(crate) id1: Option<String>,
    pub(crate) use_typographic: bool,
    pub(crate) rejected: Option<Rejected>,
}

/// A face's family and style names (the default instance's style for a variable font), its legacy
/// family name (name ID 1) when it has one, whether name ID 16 was accepted, and any rejected
/// stale name ID 16 with its name ID 17.
pub(crate) fn face_names(f: &skrifa::FontRef<'_>) -> Option<FaceNames> {
    let id16 = name(f, &[StringId::TYPOGRAPHIC_FAMILY_NAME]);
    let id1 = name(f, &[StringId::FAMILY_NAME]);
    let id17 = name(f, &[StringId::TYPOGRAPHIC_SUBFAMILY_NAME]);
    let id2 = name(f, &[StringId::SUBFAMILY_NAME]);
    let id4 = name(f, &[StringId::FULL_NAME]);
    let has_named_instances = f.named_instances().iter().next().is_some();
    let use_typographic = id16.as_deref().is_some_and(|t| {
        id1.as_deref().is_none_or(|l| {
            typographic_family_matches(&NameFields {
                id16: t,
                id1: l,
                id2: id2.as_deref(),
                id17: id17.as_deref(),
                id4: id4.as_deref(),
                has_named_instances,
            })
        })
    });
    let rejected = (!use_typographic).then(|| id16.clone().map(|family| Rejected { family, style: id17.clone() })).flatten();
    let family = if use_typographic { id16? } else { id1.clone().or(id16)? };
    let style = if rejected.is_some() { id2.or(id17) } else { id17.or(id2) };
    Some(FaceNames { family, style: style.unwrap_or_else(|| "Regular".into()), id1, use_typographic, rejected })
}

/// The family name Word uses for a face that has no legacy name (name ID 1) of its own, such as a
/// variable font's named instance: the family plus the style's words other than Regular, Bold and
/// Italic, which stay styles within it (OpenType `name` table, IDs 1/2 vs 16/17). "Roboto" +
/// "Light Italic" → "Roboto Light"; "Roboto" + "Bold Italic" → "Roboto".
pub(crate) fn legacy_family(family: &str, style: &str) -> String {
    let extra: Vec<&str> = base_style(style).split_whitespace().filter(|w| !is_ribbi_word(w)).collect();
    if extra.is_empty() { family.to_string() } else { format!("{family} {}", extra.join(" ")) }
}

/// The color bitmap tables the renderer draws glyphs from ([`FontFace::color_glyph`]).
#[cfg(not(target_arch = "wasm32"))]
pub(super) const COLOR_BITMAP_TABLES: [&[u8; 4]; 2] = [b"sbix", b"CBDT"];

/// The names of every face in the font file at `path`, reading only its table directories and
/// `name` and `fvar` tables: a scan opens hundreds of font files, many of them megabytes long
/// (CJK collections run to 20 MB and more). A variable font yields one entry per named instance,
/// as it does loaded. Faces with none of the [`OUTLINE_TABLES`](crate::ui_fallback::OUTLINE_TABLES)
/// and [`COLOR_BITMAP_TABLES`] are left out.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn file_face_names(path: &std::path::Path) -> Vec<Found> {
    use crate::ui_fallback::OUTLINE_TABLES;
    /// The longest `name`, `OS/2` or `fvar` table read.
    const MAX_TABLE: u32 = 1 << 20;
    let Some(mut file) = TableReader::open(path) else { return vec![] };
    (0..file.faces.len())
        .filter_map(|face| {
            if !OUTLINE_TABLES.iter().chain(&COLOR_BITMAP_TABLES).any(|t| file.locate(face, t).is_some()) {
                return None;
            }
            let mut table = |tag: &[u8; 4]| file.locate(face, tag).and_then(|at| file.read(at, MAX_TABLE));
            let name = table(b"name")?;
            // Variable fonts: the named instances; OS/2: the code pages (East Asian fonts).
            let mut tables: Vec<([u8; 4], Vec<u8>)> = table(b"OS/2").map(|t| (*b"OS/2", t)).into_iter().collect();
            tables.extend(table(b"fvar").map(|t| (*b"fvar", t)));
            tables.push((*b"name", name));
            // A font holding just those tables, to read them as the font itself would.
            let font = mini_font(&tables);
            Some(font_faces(&skrifa::FontRef::new(&font).ok()?, 0))
        })
        .flatten()
        .collect()
}

/// A font file (or collection) read table by table instead of whole: the font folder scan and
/// the fallback coverage index open hundreds of files, many of them megabytes long (CJK
/// collections run to 20 MB and more, Apple Color Emoji to 180 MB).
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct TableReader {
    file: std::fs::File,
    /// Each face's table records (tag, checksum, offset, length), for the faces whose table
    /// directory could be read.
    pub(super) faces: Vec<Vec<[u8; 16]>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl TableReader {
    /// Most faces read from a (possibly damaged) collection.
    const MAX_FACES: u32 = 256;

    /// Open the font file at `path` and read its table directories; `None` when it can't be read.
    pub(super) fn open(path: &std::path::Path) -> Option<TableReader> {
        let file = std::fs::File::open(path).ok()?;
        let mut reader = TableReader { file, faces: Vec::new() };
        let head = reader.read_at(0, 12)?;
        // A collection lists where each face's table directory starts.
        let starts: Vec<u32> = if head.starts_with(b"ttcf") {
            let n = be32(&head, 8).unwrap_or(0).min(Self::MAX_FACES) as usize;
            reader.read_at(12, n * 4).map(|b| b.as_chunks::<4>().0.iter().map(|c| u32::from_be_bytes(*c)).collect()).unwrap_or_default()
        } else {
            vec![0]
        };
        for start in starts {
            if let Some(records) = reader.directory(start) {
                reader.faces.push(records);
            }
        }
        Some(reader)
    }

    /// The table records of the face whose table directory starts at `start`.
    fn directory(&mut self, start: u32) -> Option<Vec<[u8; 16]>> {
        let dir = self.read_at(start.into(), 12)?;
        let tables = u16::from_be_bytes(dir.get(4..6)?.try_into().ok()?) as usize;
        let records = self.read_at(u64::from(start) + 12, tables * 16)?;
        Some(records.as_chunks::<16>().0.to_vec())
    }

    /// Where face `face`'s table `tag` is: (offset, length).
    pub(super) fn locate(&self, face: usize, tag: &[u8; 4]) -> Option<(u32, u32)> {
        let rec = self.faces.get(face)?.iter().find(|r| r.starts_with(tag))?;
        Some((be32(rec, 8)?, be32(rec, 12)?))
    }

    /// The table at `(offset, length)`; `None` when it is longer than `max_len` or can't be read.
    pub(super) fn read(&mut self, (offset, len): (u32, u32), max_len: u32) -> Option<Vec<u8>> {
        if len > max_len {
            return None;
        }
        self.read_at(offset.into(), len as usize)
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut buf = vec![0; len];
        self.file.seek(SeekFrom::Start(offset)).ok()?;
        self.file.read_exact(&mut buf).ok()?;
        Some(buf)
    }
}

/// The big-endian `u32` at `at` in `b`.
#[cfg(not(target_arch = "wasm32"))]
fn be32(b: &[u8], at: usize) -> Option<u32> {
    b.get(at..at.checked_add(4)?).and_then(|s| s.try_into().ok()).map(u32::from_be_bytes)
}

/// A font file holding just `tables` (sorted by tag), each padded to four bytes.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn mini_font(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let mut font = Vec::new();
    font.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
    // numTables, then searchRange, entrySelector and rangeShift (which readers don't need).
    font.extend_from_slice(&u16::try_from(tables.len()).unwrap_or(0).to_be_bytes());
    font.extend_from_slice(&[0; 6]);
    let mut offset = 12 + 16 * tables.len();
    for (tag, data) in tables {
        font.extend_from_slice(tag);
        font.extend_from_slice(&[0; 4]);
        for v in [offset, data.len()] {
            font.extend_from_slice(&u32::try_from(v).unwrap_or(0).to_be_bytes());
        }
        offset += data.len().next_multiple_of(4);
    }
    for (_, data) in tables {
        font.extend_from_slice(data);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    font
}

/// The platform's font folders (the system's and the user's), scanned by [`FontDb::global`].
/// Empty on wasm.
pub fn system_font_dirs() -> Vec<std::path::PathBuf> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if cfg!(target_arch = "wasm32") {
        return dirs;
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    if cfg!(target_os = "macos") {
        dirs.extend(["/System/Library/Fonts", "/Library/Fonts"].map(Into::into));
        if let Some(h) = &home {
            dirs.push(h.join("Library/Fonts"));
        }
        // Fonts macOS ships as assets (PingFang, Yu Mincho, …): com_apple_MobileAsset_Font<N>
        // (`Assets` before macOS 11, `AssetsV2` since).
        for parent in ["/System/Library/AssetsV2", "/System/Library/AssetsV2/PreinstalledAssetsV2/InstallWithOs", "/System/Library/Assets"] {
            let Ok(entries) = std::fs::read_dir(parent) else { continue };
            for e in entries.flatten() {
                if e.file_name().to_string_lossy().starts_with("com_apple_MobileAsset_Font") {
                    dirs.push(e.path());
                }
            }
        }
    } else if cfg!(windows) {
        let root = std::env::var_os("WINDIR").map(std::path::PathBuf::from).unwrap_or_else(|| "C:\\Windows".into());
        dirs.push(root.join("Fonts"));
        if let Some(l) = std::env::var_os("LOCALAPPDATA") {
            dirs.push(std::path::PathBuf::from(l).join("Microsoft\\Windows\\Fonts"));
        }
    } else {
        dirs.extend(["/usr/share/fonts", "/usr/local/share/fonts"].map(Into::into));
        if let Some(h) = &home {
            dirs.push(h.join(".fonts"));
            dirs.push(h.join(".local/share/fonts"));
        }
        // Flatpak (#1937): the folders above are the runtime's, and the host's system, local and
        // user fonts are mounted here instead (no filesystem permission needed). Flatpak after
        // 1.19.2 also mounts ~/.fonts, at user-fonts-legacy when the XDG user font folder exists too.
        dirs.extend(["/run/host/fonts", "/run/host/local-fonts", "/run/host/user-fonts", "/run/host/user-fonts-legacy"].map(Into::into));
    }
    dirs
}

/// One face found in a font file.
pub(super) struct Found {
    /// Face index within the file.
    pub(super) index: u32,
    pub(super) family: String,
    pub(super) style: String,
    /// The legacy family name ([`FontFace::legacy_family`]).
    pub(super) legacy: String,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) full_name: Option<String>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) postscript: Option<String>,
    /// The family's names in other languages ([`FontFace::local_names`]).
    pub(super) local: Vec<LocalName>,
    /// A Chinese, Japanese or Korean font ([`FontFace::is_east_asian`]); the scan's catalog keeps it.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) east_asian: bool,
    /// Variable fonts: the named instance's axis settings.
    pub(super) coords: Vec<([u8; 4], f32)>,
}

/// The faces of `f` (face `index` of its file): one per named instance of a variable font
/// (InDesign lists them as styles), otherwise the font itself.
pub(super) fn font_faces(f: &skrifa::FontRef<'_>, index: u32) -> Vec<Found> {
    let Some(FaceNames { family, style, id1, use_typographic, rejected }) = face_names(f) else { return vec![] };
    let local = local_names(f, &family, id1.as_deref(), use_typographic);
    let east_asian = east_asian_font(f);
    let axes = f.axes();
    let mut named: Vec<Found> = Vec::new();
    // At most one more than a file may add, so a caller can tell there are more (#3716).
    for ni in f.named_instances().iter().take(MAX_FILE_FACES + 1) {
        let Some(style) = name(f, &[ni.subfamily_name_id()]) else { continue };
        if named.iter().any(|n| n.style.eq_ignore_ascii_case(&style)) {
            continue;
        }
        let coords: Vec<([u8; 4], f32)> = axes.iter().zip(ni.user_coords()).map(|(a, v)| (a.tag().to_be_bytes(), v)).collect();
        // Name ID 1 names the default instance only.
        let legacy = legacy_family(&family, &style);
        // Name ID 1 names the default instance only: keep the names of the whole family.
        let local = local.iter().filter(|n| n.english.eq_ignore_ascii_case(&family)).cloned().collect();
        named.push(Found { index, family: family.clone(), style, legacy, full_name: None, postscript: None, local, east_asian, coords });
    }
    if !named.is_empty() {
        return named;
    }
    let legacy = id1.filter(|n| !n.eq_ignore_ascii_case(&family)).unwrap_or_else(|| legacy_family(&family, &style));
    let full_name = non_stale_name_for_id(f, StringId::FULL_NAME, rejected.as_ref(), &family, &style);
    let postscript = non_stale_name_for_id(f, StringId::POSTSCRIPT_NAME, rejected.as_ref(), &family, &style);
    vec![Found { index, family, style, legacy, full_name, postscript, local, east_asian, coords: Vec::new() }]
}

/// Most faces one font file adds (collection members, variable fonts' named instances).
pub(super) const MAX_FILE_FACES: usize = 256;

/// Parse the faces in `data` (a font file or collection), at most `limit` of them; a variable
/// font yields one face per named instance. A face with the family, style and legacy family of an
/// earlier one is left out (a collection can list one font many times, #3716).
pub(super) fn enumerate_faces(data: &[u8], limit: usize) -> Vec<Found> {
    let count = match FileRef::new(data) {
        Ok(FileRef::Font(_)) => 1,
        Ok(FileRef::Collection(c)) => c.len().min(u32::try_from(limit).unwrap_or(u32::MAX)),
        Err(_) => 0,
    };
    let mut seen = std::collections::HashSet::new();
    (0..count)
        .filter_map(|i| skrifa::FontRef::from_index(data, i).ok().map(|f| font_faces(&f, i)))
        .flatten()
        .filter(|f| seen.insert((f.family.to_ascii_lowercase(), f.style.to_ascii_lowercase(), f.legacy.to_ascii_lowercase())))
        .take(limit)
        .collect()
}

/// The compiled-in Source Sans 3 Regular, for a database that somehow has no faces at all.
pub(crate) fn last_resort_face() -> Arc<FontFace> {
    static FACE: std::sync::OnceLock<Arc<FontFace>> = std::sync::OnceLock::new();
    FACE.get_or_init(|| {
        // The font is compiled in (`include_bytes!`), so parsing it can't depend on input; the
        // `last_resort_face_parses` test proves it on every run.
        #[allow(clippy::expect_used)]
        let face = make_face(FontBytes::Static(BUNDLED[0]), 0, FALLBACK_FAMILY.into(), "Regular".into(), FALLBACK_FAMILY.into(), Vec::new())
            .expect("the compiled-in Source Sans 3 Regular parses");
        Arc::new(face)
    })
    .clone()
}

pub(super) fn make_face(
    bytes: FontBytes,
    index: u32,
    family: String,
    style: String,
    legacy_family: String,
    coords: Vec<([u8; 4], f32)>,
) -> Option<FontFace> {
    let data: &[u8] = match &bytes {
        FontBytes::Static(b) => b,
        FontBytes::Owned(v) => v.as_slice(),
    };
    let f = skrifa::FontRef::from_index(data, index).ok()?;
    let settings: Vec<(skrifa::Tag, f32)> = coords.iter().map(|(t, v)| (skrifa::Tag::new(t), *v)).collect();
    let location = if coords.is_empty() { Location::default() } else { f.axes().location(settings.iter().copied()) };
    let m = f.metrics(Size::unscaled(), &location);
    let a = f.attributes();
    let hb = harfrust::FontRef::from_index(data, index).ok()?;
    let shaper = harfrust::ShaperData::new(&hb);
    let instance = (!coords.is_empty())
        .then(|| harfrust::ShaperInstance::from_variations(&hb, settings.iter().map(|(t, v)| harfrust::Variation { tag: *t, value: *v })));
    let axis = |tag: &[u8; 4]| coords.iter().find(|(t, _)| t == tag).map(|(_, v)| *v);
    // Old releases of heavy faces (Arial Black in the core fonts) claim weight 400 where current
    // ones say 900, which Word doesn't embolden: a family named for its weight is that heavy.
    let weight = axis(b"wght").unwrap_or(if coords.is_empty() { static_weight(a.weight.value(), &legacy_family) } else { style_weight(&style) });
    let italic = axis(b"ital")
        .map(|v| v >= 0.5)
        .or(axis(b"slnt").map(|v| v.abs() > 0.1))
        .unwrap_or(!matches!(a.style, skrifa::attribute::Style::Normal) || style_italic(&style));
    let upem = m.units_per_em.max(1) as f64;
    let rejected = coords.is_empty().then(|| face_names(&f).and_then(|n| n.rejected)).flatten();
    let full_name = coords.is_empty().then(|| non_stale_name_for_id(&f, StringId::FULL_NAME, rejected.as_ref(), &family, &style)).flatten();
    let postscript = coords.is_empty().then(|| non_stale_name_for_id(&f, StringId::POSTSCRIPT_NAME, rejected.as_ref(), &family, &style)).flatten();
    Some(FontFace {
        id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
        family,
        style,
        legacy_family,
        local_names: Vec::new(),
        full_name,
        postscript,
        weight,
        italic,
        upem,
        ascent: m.ascent as f64,
        descent: -(m.descent as f64),
        cap_height: m.cap_height.map(|v| v as f64).filter(|v| *v > 0.0).unwrap_or(m.ascent as f64 * 0.72),
        x_height: m.x_height.map(|v| v as f64).filter(|v| *v > 0.0).unwrap_or(m.ascent as f64 * 0.5),
        avg_char_width: avg_char_width(&f, upem),
        shaper,
        coords,
        location,
        instance,
        bytes,
        index,
        bmp: std::sync::OnceLock::new(),
        outline_hinter: std::sync::OnceLock::new(),
        glyph_styles: std::sync::OnceLock::new(),
        hint_draws: Default::default(),
        hint_slow: Default::default(),
        hinting_off: Default::default(),
        #[cfg(not(target_arch = "wasm32"))]
        hint_strike: HINT_STRIKE,
    })
}

/// The named style part of a style with axis settings (`Bold {wght:650}` → `Bold`).
pub fn base_style(style: &str) -> &str {
    style.split('{').next().unwrap_or(style).trim()
}

pub(super) fn norm(s: &str) -> String {
    s.nfc().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Weight implied by a style name.
pub(super) fn style_weight(style: &str) -> f32 {
    let s = norm(style);
    const TABLE: &[(&str, f32)] = &[
        ("extralight", 200.0),
        ("ultralight", 200.0),
        ("semibold", 600.0),
        ("demibold", 600.0),
        ("extrabold", 800.0),
        ("ultrabold", 800.0),
        ("hairline", 100.0),
        ("thin", 100.0),
        ("light", 300.0),
        ("medium", 500.0),
        ("bold", 700.0),
        ("black", 900.0),
        ("heavy", 900.0),
    ];
    TABLE.iter().find(|(k, _)| s.contains(k)).map(|(_, w)| *w).unwrap_or(400.0)
}

/// A static face's weight: the file's, or the weight the last word of its family name stands
/// for (`Arial Black`, `Franklin Gothic Heavy`) when the file says less than semibold.
fn static_weight(file: f32, family: &str) -> f32 {
    if file >= 600.0 {
        return file;
    }
    match family.split_whitespace().next_back().unwrap_or("").to_ascii_lowercase().as_str() {
        "black" | "heavy" => 900.0,
        "extrabold" | "ultrabold" => 800.0,
        _ => file,
    }
}

pub(super) fn style_italic(style: &str) -> bool {
    let s = norm(style);
    s.contains("italic") || s.contains("oblique") || s == "it"
}
