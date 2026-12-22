//! The two heading clean-up tools ported from the user's Word VBA template:
//! `tools.applyHeadingStyles` reads a manual numbering prefix at the start of each paragraph and
//! puts the document's own heading style on it; `tools.cleanManualNumbering` removes such a prefix
//! only from paragraphs that are headings or carry automatic numbering. Both are document-wide and
//! deliberately conservative: tables, fields, TOC paragraphs and ordinary body numbering are left
//! alone.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Value, json};
use wordcraft_doc::numbering::Counters;
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::section::NumFormat;
use wordcraft_doc::{Path, Pos, StoryRef, StyleKind};

use crate::{CmdError, CmdResult, CommandSpec, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Prefix {
    /// UTF-8 byte length of the prefix, including trailing spaces.
    bytes: usize,
    /// `None` means a recognised single-number prefix such as `1、` that is not a heading.
    level: Option<u8>,
    /// Index into `FORM_NAMES` for the report.
    form: u8,
}

const FORM_NAMES: [&str; 15] = [
    "",
    "第X章/第X篇/第X部分",
    "第X节",
    "（一）括号中文编号",
    "（1）括号数字编号",
    "一、中文数字+顿号",
    "X.Y（两段数字）",
    "X.Y.Z（三段数字）",
    "X.Y.Z.W（四段数字）",
    "五段数字编号",
    "六段数字编号",
    "七段数字编号",
    "八段数字编号",
    "九段数字编号",
    "1、/1.（单段数字）",
];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("tools.applyHeadingStyles", "Apply Heading Styles", "View › Macros", apply_heading_styles)
            // The stamp fields let an automation client reject a stale preview before applying:
            // pass the `docId` and `docRev` returned by previewHeadingStyleMap as
            // `expectedDocId`/`expectedRev`; Apply refuses when either no longer matches. Supplying
            // neither intentionally permits an unstamped Apply (the GUI path). Documented here so
            // automation clients can discover the whole flow from the command registry (#10126
            // review event 6316412953).
            .params("{map?: [{styleId, target}], expectedDocId?: u64, expectedRev?: u64} → {newHeadings, releveled, unchanged, setBody, skipped, forms}. `expectedDocId`/`expectedRev` pair with Preview's `docId`/`docRev`; omit both for an unstamped Apply."),
        CommandSpec::new(
            "tools.previewHeadingStyleMap",
            "Preview Heading Style Map",
            "View › Macros",
            preview_heading_style_map,
        )
        .params("{} → {docId: u64, docRev: u64, styles: [{id, name, count, suggested, reason, sample}], headingLevels}. Pass `docId`/`docRev` to Apply as `expectedDocId`/`expectedRev` to reject a stale preview.")
        .pure(),
        CommandSpec::new("tools.cleanManualNumbering", "Clean Manual Numbering", "View › Macros", clean_manual_numbering)
            .params("{} → {cleaned, checked, skipped, forms}"),
    ]
}

/// A target in the style-mapping dialog. `keep` is the default so cover/title styles are never
/// auto-demoted; `body` is only chosen explicitly by the user.
const TARGET_KEEP: &str = "keep";
const TARGET_BODY: &str = "body";

fn target_heading(level: u8) -> String {
    format!("h{level}")
}

/// Parse a heading level from a style name/id such as `标题 2`, `标题2`, `Heading 3`, `Heading3`.
/// Uses "contains" semantics like the VBA `InStr`, so `封面标题` is *not* a heading (no number).
fn heading_level_in_name(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    for token in ["标题", "heading"] {
        let mut start = 0;
        while let Some(at) = lower[start..].find(token) {
            let mut i = start + at + token.len();
            let bytes = lower.as_bytes();
            while i < bytes.len() && bytes[i] == b' ' {
                i += 1;
            }
            if i < bytes.len() && (b'1'..=b'9').contains(&bytes[i]) {
                // Read the whole numeric run. A name like `Custom Heading 10` resolves to an
                // outline level elsewhere (e.g. 2); the first digit alone would wrongly suggest
                // h1. A level is only a single digit 1-9; anything with a trailing digit falls
                // through so the real outline level is used. `Heading 4 Mark` stays valid.
                let mut end = i;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end == i + 1 {
                    return Some(bytes[i] - b'0');
                }
            }
            start += at + token.len();
            if start >= lower.len() {
                break;
            }
        }
    }
    None
}

/// The style a paragraph directly carries, falling back to its resolved style.
fn paragraph_style_id(s: &Session, p: &wordcraft_doc::Paragraph) -> String {
    p.props
        .style
        .clone()
        .unwrap_or_else(|| s.doc.styles.resolve_para(&p.props).style.clone())
}

/// Ids a submitted map may legitimately name: every style in the sheet plus the ids preview can
/// actually emit for body paragraphs. A valid partial map may omit any of them; a misspelled id
/// must be rejected instead of silently falling through to prefix-based promotion (#10126 review).
fn source_style_ids(s: &Session) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
    ids.insert("Normal".to_string());
    for path in s.doc.para_paths(StoryRef::Body) {
        if let Some(p) = s.doc.para(StoryRef::Body, &path) {
            ids.insert(paragraph_style_id(s, p));
        }
    }
    ids
}

fn form_counts() -> Value {
    json!(FORM_NAMES.iter().skip(1).map(|name| (name.to_string(), json!(0))).collect::<serde_json::Map<_, _>>())
}

fn bump(forms: &mut Value, form: u8) {
    if let Some(name) = FORM_NAMES.get(form as usize) {
        if let Some(v) = forms.get_mut(*name) {
            *v = json!(v.as_u64().unwrap_or(0) + 1);
        }
    }
}

/// Spacing accepted between a manual number and its title. This is deliberately the full Unicode
/// horizontal-space family (plus the legacy vertical tab) rather than a hand-picked subset: the
/// title boundary and the value-suffix scan must agree on what counts as spacing, so a suffix can
/// never hide behind a space the boundary check did not recognise (#10126 round-10 review).
fn is_prefix_space(c: char) -> bool {
    matches!(
        c,
        '\u{0009}' | '\u{000B}' | '\u{0020}' | '\u{00A0}' | '\u{1680}'
            | '\u{2000}' | '\u{2001}' | '\u{2002}' | '\u{2003}' | '\u{2004}'
            | '\u{2005}' | '\u{2006}' | '\u{2007}' | '\u{2008}' | '\u{2009}'
            | '\u{200A}' | '\u{202F}' | '\u{205F}' | '\u{3000}'
    )
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_chinese_numeral(c: char) -> bool {
    matches!(c, '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十' | '百')
}

/// A CJK ideograph can begin a heading title right after a manual number (`1.1范围`).
fn is_cjk_ideograph(c: char) -> bool {
    ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
}

/// Whether a character can follow a dotted heading number and still start a title. Spacing and
/// a CJK ideograph do; value suffixes such as `%`, Latin letters and further digits do not —
/// `1.1% growth` is a percentage, not a numbered heading, and stripping `1.1` leaves `% growth`.
fn is_heading_prefix_boundary(c: char) -> bool {
    is_prefix_space(c) || is_cjk_ideograph(c)
}

/// A percent-like character is a value suffix, not a heading title. A Latin letter or a CJK word
/// after the optional spacing can start a title (`1.1 Scope`, `1.1范围`), but `1.1 % growth` is a
/// measurement: stripping `1.1 ` would leave a dangling `% growth` (#10126 review).
fn is_value_suffix(c: char) -> bool {
    matches!(c, '%' | '％' | '‰' | '‱')
}

/// A degree sign only continues a measurement when the prefix is a two-component decimal that can
/// be a measurement centre (`1.25 °C tolerance`); an explicit chapter token followed by a
/// degree-led title (`第一章 °C and °F conversion`) is still a heading, so the chapter path must
/// not apply this guard (#10126 review, finding 4901302160).
fn is_degree_value_suffix(c: char) -> bool {
    matches!(c, '°')
}

/// A measurement-unit token (mm, cm, km, m, etc.) after a two-component decimal continues the
/// measurement (`1.25 mm tolerance` is a measurement, not a `1.25 ` heading prefix to strip).
/// Only applies when `allow_uncertainty` is true (two-component decimal prefix); chapter tokens
/// must not be affected (#10126 review).
fn is_measurement_unit_start(chars: &[char], at: usize) -> bool {
    const UNITS: &[&str] = &["mm", "cm", "km", "nm", "μm", "um"];
    for u in UNITS {
        let bytes = u.as_bytes();
        if at + bytes.len() <= chars.len() {
            let matches = bytes.iter().enumerate().all(|(i, &b)| {
                chars[at + i].to_ascii_lowercase() == (b as char).to_ascii_lowercase()
            });
            if matches {
                let after = at + bytes.len();
                return after >= chars.len() || chars[after] == ' ' || chars[after] == '\u{3000}' || chars[after] == '\t';
            }
        }
    }
    false
}

/// First title character after a prefix's optional trailing spacing, or `None` when the number is
/// followed by a value suffix. Shared by every prefix form, and uses the same spacing rule as the
/// title-boundary check so no delimiter can be accepted on one side but stop the suffix scan on
/// the other (#10126 round-10 review).
fn title_after_prefix_spaces(chars: &[char], at: usize, allow_uncertainty: bool) -> Option<usize> {
    let at = skip_spaces(chars, at);
    if chars.get(at).copied().is_some_and(is_value_suffix) {
        return None;
    }
    // A degree-led title is a value continuation only for a measurement-capable numeric prefix
    // (two dotted components, the same forms the ±/range guard applies to). Chapter/parenthesised
    // tokens pass `allow_uncertainty = false` and keep recognizing `第一章 °C and °F` as a heading.
    if allow_uncertainty && chars.get(at).copied().is_some_and(is_degree_value_suffix) {
        return None;
    }
    // A measurement-unit token (mm, cm, km, …) after a two-component decimal continues the
    // measurement: `1.25 mm tolerance` is a measurement, not a `1.25 ` heading prefix (#10126
    // review). Only applies to dotted numeric prefixes (`allow_uncertainty`).
    if allow_uncertainty && is_measurement_unit_start(chars, at) {
        return None;
    }
    // An uncertainty expression such as `± 0.03` continues the measurement begun by `1.25`:
    // `1.25 ± 0.03 mm tolerance` is a heading title, not a bare `1.25 ` prefix to strip. Span
    // both the plus-minus sign and the minus signs used for a range/uncertainty, with optional
    // spacing before the following number (#10126 post-push review). The ASCII spelling `+/-`
    // is the same expression and must keep the central value too (#10126 round-4 review,
    // finding 4896963611). Only dotted numeric prefixes can be a measurement's central value:
    // `第一章 - 2026 Results` is a chapter title (#10126 current-head review).
    if allow_uncertainty {
        // En/em dashes are typographic range separators too: `1.25 – 1.50 mm tolerance` must
        // keep its central value just like `1.25 - 1.50 mm tolerance` (#10126 full-review
        // finding 4898989692). They are only range signs when a numeric value follows, so
        // `1.1 – 2026 Results` still reads as a titled section.
        // A multiplication sign between two numbers (`1.25 × 2.50 mm`) is a
        // two-dimensional measurement: the space admits `1.25` as a prefix and the
        // continuation check must recognize `×` or cleanup leaves `× 2.50 mm`
        // (#10126 full-review finding 4900552373). `1.25 Scope` stays eligible.
        let after_sign = if matches!(chars.get(at).copied(), Some('\u{00B1}' | '\u{2212}' | '\u{2013}' | '\u{2014}' | '-' | '\u{00D7}' )) {
            at + 1
        } else if matches!(chars.get(at..at + 3), Some(['+', '/', '-'])) {
            at + 3
        } else {
            at
        };
        if after_sign > at && chars.get(after_sign..).is_some_and(uncertainty_value_follows) {
            return None;
        }
    }
    Some(at)
}

/// The value after `±`/a range minus: a digit, or a decimal separator followed by a digit, with
/// optional spacing. `1.25 ± .03 mm` keeps its central value just like `1.25 ± 0.03 mm`.
fn uncertainty_value_follows(rest: &[char]) -> bool {
    fn next_value_char(chars: &[char]) -> Option<(usize, char)> {
        chars.iter().enumerate()
            .find(|(_, c)| !is_prefix_space(**c))
            .map(|(i, c)| (i, *c))
    }
    let Some((mut at, mut first)) = next_value_char(rest) else { return false };
    // A second dimension may be signed: `1.25 × −2.50 mm` keeps its leading measurement just
    // like `1.25 × +2.50 mm`. Typographic minus and plus-minus are accepted too. Without this
    // the space after `1.25` admits a prefix and cleanup deletes the first dimension
    // (#10126 current-head review).
    if matches!(first, '+' | '-' | '\u{2212}' | '\u{00B1}') {
        let Some((offset, next)) = next_value_char(&rest[at + 1..]) else { return false };
        at += 1 + offset;
        first = next;
    }
    if is_digit(first) {
        return true;
    }
    if matches!(first, '.' | '．') {
        return next_value_char(&rest[at + 1..])
            .is_some_and(|(_, c)| is_digit(c));
    }
    false
}

fn skip_spaces(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && is_prefix_space(chars[i]) {
        i += 1;
    }
    i
}

fn byte_at(chars: &[char], text: &str, at: usize) -> usize {
    if at >= chars.len() {
        text.len()
    } else {
        text.char_indices().nth(at).map_or(text.len(), |(b, _)| b)
    }
}

/// Recognise the same manual prefixes as the VBA template. A prefix may have leading spaces and
/// trailing spaces; both are part of what `cleanManualNumbering` removes.
fn parse_prefix(text: &str) -> Option<Prefix> {
    let chars: Vec<char> = text.chars().collect();
    let i = skip_spaces(&chars, 0);
    if i >= chars.len() {
        return None;
    }
    let make = |end: usize, level: Option<u8>, form: u8, allow_uncertainty: bool| -> Option<Prefix> {
        let title = title_after_prefix_spaces(&chars, end, allow_uncertainty)?;
        Some(Prefix { bytes: byte_at(&chars, text, title), level, form })
    };

    // 第X章 / 第X篇 / 第X部分 → 1；第X节 → 2.
    if chars[i] == '第' {
        let mut j = i + 1;
        while j < chars.len() && (is_digit(chars[j]) || is_chinese_numeral(chars[j])) {
            j += 1;
        }
        if j > i + 1 {
            if j + 1 < chars.len() && chars[j] == '部' && chars[j + 1] == '分' {
                return make(j + 2, Some(1), 1, false);
            }
            if j < chars.len() && matches!(chars[j], '章' | '篇') {
                return make(j + 1, Some(1), 1, false);
            }
            if j < chars.len() && chars[j] == '节' {
                return make(j + 1, Some(2), 2, false);
            }
        }
    }

    // （一）→ 2；（1）→ 3. Both half-width and full-width parentheses are accepted.
    if matches!(chars[i], '（' | '(') && i + 2 < chars.len() {
        let close = if chars[i] == '（' { '）' } else { ')' };
        if chars[i + 2] == close {
            if is_chinese_numeral(chars[i + 1]) {
                return make(i + 3, Some(2), 3, false);
            }
            if is_digit(chars[i + 1]) {
                return make(i + 3, Some(3), 4, false);
            }
        }
    }

    // 一、→ 1. The single Arabic-number form is handled below as "not a heading".
    if is_chinese_numeral(chars[i]) {
        let mut j = i;
        while j < chars.len() && is_chinese_numeral(chars[j]) {
            j += 1;
        }
        if j < chars.len() && chars[j] == '、' {
            return make(j + 1, Some(1), 5, false);
        }
    }

    // 1.1 → 2, 1.1.1 → 3, … up to nine dot-separated numbers. A single number followed by 、/. is
    // recognised only so the clean-up macro can remove it; it never becomes a heading.
    if is_digit(chars[i]) {
        let mut j = i;
        let mut segments = 0u8;
        let mut last_end = j;
        loop {
            let start = j;
            while j < chars.len() && is_digit(chars[j]) {
                j += 1;
            }
            if j == start || j - start > 3 {
                break;
            }
            segments += 1;
            last_end = j;
            if j < chars.len() && matches!(chars[j], '.' | '．') {
                j += 1;
            } else {
                break;
            }
            if segments >= 9 {
                break;
            }
        }
        j = last_end;
        if segments >= 2 {
            // A component longer than three digits stops the loop above. If the retained
            // endpoint is still followed by `.` + digits, the prefix is incomplete; accepting
            // it would delete only `1.1` from `1.1.1000 Scope` and leave `.1000 Scope`.
            if j < chars.len()
                && matches!(chars[j], '.' | '．')
                && chars.get(j + 1).copied().is_some_and(is_digit)
            {
                return None;
            }
            // A trailing period after the last component (`1.2. – 2026 Results`) is a section
            // separator the parser consumed, not the decimal point of a measurement centre.
            // Track it so the dash-and-digit guard below stays off: otherwise `1.2.` looks like
            // a two-component decimal followed by `– 2026` and loses its prefix vote
            // (#10126 full-review finding 4902445279).
            let consumed_trailing_period = j < chars.len()
                && matches!(chars[j], '.' | '．')
                && (j + 1 >= chars.len() || !is_digit(chars[j + 1]));
            if consumed_trailing_period {
                j += 1;
            }
            // The number must be followed by a title boundary, not a value suffix. `1.1% growth`
            // is a decimal value; treating `1.1` as a manual number would delete it and leave
            // `% growth`. End of text and whitespace/CJK are valid; `%`, letters and digits are not.
            if j < chars.len() && !is_heading_prefix_boundary(chars[j]) {
                return None;
            }
            let level = segments.min(9);
            // The measurement guard (en dash / ± range) only makes sense for a two-component
            // decimal such as `1.25 – 1.50 mm`. A 3+ component form like `1.2.3 – 2026 Results`
            // is a section number, not a measurement centre; applying the guard there would
            // reject a valid heading and lose its preview vote (#10126 full-review finding
            // 4899241040). A consumed trailing period (`1.2.`) is likewise a section number,
            // so keep the guard off there too (finding 4902445279).
            return make(j, Some(level), 4 + level, segments == 2 && !consumed_trailing_period);
        }
        if segments == 1 && j < chars.len() {
            let sep = chars[j];
            if sep == '、' {
                // A `、` prefix introduces a title (`1、 - 2026 Results`), never a measurement:
                // the uncertainty check must stay off or a dash-led title reads as a value range
                // (#10126 current-head review). Only dotted forms can be a measurement's centre.
                return make(j + 1, None, 14, false);
            }
            // A single `1.` is a manual-number prefix only when followed by a title boundary.
            // `1.txt release notes` is a filename, not `1. txt release notes`; stripping `1.`
            // there would corrupt the title. End of text and a space/CJK start are valid, while
            // a Latin letter or digit (a value suffix) is not.
            if matches!(sep, '.' | '．')
                && (j + 1 >= chars.len() || !is_digit(chars[j + 1]))
                && (j + 1 >= chars.len() || is_heading_prefix_boundary(chars[j + 1]))
            {
                // A single `1.` introduces a title just like `1、`: a dash-led title (`1. - 2026
                // Results`) must not be read as the centre of a measurement range. Only dotted
                // two-component numbers can be measurement centres, so the uncertainty guard stays
                // off here while the title-boundary check above still rejects `1.txt`
                // (#10126 current-head review).
                return make(j + 1, None, 14, false);
            }
        }
    }
    None
}

fn has_field(p: &wordcraft_doc::Paragraph) -> bool {
    p.objects.iter().any(|o| matches!(o, InlineObject::Field { .. } | InlineObject::FieldStart { .. } | InlineObject::FieldEnd))
}

fn style_name(s: &Session, id: &str) -> String {
    s.doc.styles.get(id).map_or_else(|| id.to_string(), |st| st.name.clone())
}

/// Paragraph paths covered by a range field (its `FieldStart` and `FieldEnd` may sit in
/// different paragraphs). Computed once per command: the scan walks the whole story.
fn collect_field_ranges(s: &Session) -> Vec<(wordcraft_doc::Pos, wordcraft_doc::Pos)> {
    s.doc.field_ranges(StoryRef::Body).iter().map(|r| (r.start.clone(), r.end.clone())).collect()
}

/// Every body paragraph covered by a range field. Built once per command instead of scanning
/// the whole range list for every paragraph; the set is ordered, so lookup is logarithmic.
fn field_path_set(s: &Session) -> BTreeSet<Path> {
    // Merge the field spans once, then use interval lookup instead of scanning every range for
    // every paragraph. Endpoints stay inclusive: a paragraph on the field boundary is still
    // inside the field, including nested and multi-paragraph fields.
    let mut ranges = collect_field_ranges(s);
    ranges.sort_by(|a, b| a.0.path.cmp(&b.0.path).then_with(|| a.1.path.cmp(&b.1.path)));
    let mut spans: Vec<(Path, Path)> = Vec::new();
    for (start, end) in ranges {
        if let Some(last) = spans.last_mut() {
            if start.path <= last.1 {
                if end.path > last.1 {
                    last.1 = end.path;
                }
                continue;
            }
        }
        spans.push((start.path, end.path));
    }
    s.doc
        .para_paths(StoryRef::Body)
        .into_iter()
        .filter(|path| {
            spans
                .binary_search_by(|(start, end)| {
                    if *path < *start {
                        std::cmp::Ordering::Greater
                    } else if *path > *end {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .is_ok()
        })
        .collect()
}

/// Recognize built-in and localized TOC styles precisely. A bare `toc` prefix is not enough:
/// a custom style like `TocquevilleQuote`, `Table of Contents Research` or `目录 2026 Notes` is
/// not a TOC entry and must still be previewed/processed (#10126 round-4 review).
///
/// Match only the exact built-in names, or a name whose remaining segment is a *complete*
/// numeric level (`toc 2`, `Table of Contents 3`, `目录 1`) or the known `toc heading` suffix.
/// Checking just the first digit of a suffix misclassifies `目录 2026 Notes`; a raw
/// `starts_with("table of contents")` misclassifies `Table of Contents Research`.
fn is_toc_style(id: &str, name: &str) -> bool {
    let lid = id.trim().to_ascii_lowercase();
    let lname = name.trim().to_ascii_lowercase();
    // A suffix is a recognized TOC level only when the *whole* trimmed segment is an ASCII
    // number, so `目录 2026 Notes` and `Table of Contents 2nd Draft` stay custom styles.
    let numeric_level = |rest: &str| -> bool {
        let rest = rest.trim();
        // Only a complete single-digit outline level is a TOC level. `目录 2026` and
        // `Table of Contents 0` are custom styles, not built-in TOC levels (#10126 review).
        rest.len() == 1 && matches!(rest.as_bytes()[0], b'1'..=b'9')
    };
    // Built-in ids `toc`, `tocheading`, `toc1`..`toc9`.
    if lid == "toc" || lid == "tocheading" {
        return true;
    }
    if let Some(rest) = lid.strip_prefix("toc") {
        if numeric_level(rest) {
            return true;
        }
    }
    // English names: `toc`, `table of contents`, `table of contents N`, `toc N`, `toc heading`.
    if lname == "toc" || lname == "table of contents" {
        return true;
    }
    if let Some(rest) = lname.strip_prefix("table of contents") {
        if numeric_level(rest) {
            return true;
        }
    }
    if let Some(rest) = lname.strip_prefix("toc") {
        let rest = rest.trim();
        if rest.eq_ignore_ascii_case("heading") || numeric_level(rest) {
            return true;
        }
    }
    // Localized names: `目录`, `目录标题`, `目录 N`. The whole trimmed suffix must be a level.
    let nt = name.trim();
    if nt == "目录" || nt == "目录标题" {
        return true;
    }
    if let Some(rest) = nt.strip_prefix("目录") {
        if numeric_level(rest) {
            return true;
        }
    }
    false
}

fn skip_para(s: &Session, path: &Path, field_paths: &BTreeSet<Path>) -> bool {
    if path.cell().is_some() || field_paths.contains(path) {
        return true;
    }
    let Some(p) = s.doc.para(StoryRef::Body, path) else { return true };
    if has_field(p) {
        return true;
    }
    let resolved = s.doc.styles.resolve_para(&p.props);
    let name = style_name(s, &resolved.style);
    is_toc_style(&resolved.style, &name)
}

/// A prefix from text the reader actually sees: tracked-deleted runs are ignored, and each live
/// character keeps its original byte offset so cleanup deletes the right span.
fn live_prefix(s: &Session, p: &wordcraft_doc::Paragraph) -> Option<(Prefix, usize, usize)> {
    let mut live = String::new();
    let mut visible = String::new();
    let mut bookmark_bytes = 0usize;
    // `ends[live byte offset]` is the original byte offset immediately after that live byte.
    let mut ends = vec![0usize];
    // `visible_ends[visible byte offset]` maps visible-string byte offsets back to live-string
    // byte offsets, so a prefix found in `visible` can be mapped to the original text via `ends`.
    let mut visible_ends = vec![0usize];
    for (range, props) in p.run_ranges() {
        if props.del.is_some() {
            continue;
        }
        if s.doc.styles.resolve_char(p.props.style.as_deref(), &props).hidden {
            continue;
        }
        let start = range.start;
        for (at, ch) in p.text[range].char_indices() {
            let byte_start_live = live.len();
            live.push(ch);
            let is_bookmark = matches!(p.object_at(start + at), Some(InlineObject::BookmarkStart { .. } | InlineObject::BookmarkEnd { .. }));
            if is_bookmark {
                bookmark_bytes += ch.len_utf8();
            } else {
                let byte_start_vis = visible.len();
                visible.push(ch);
                visible_ends.resize(visible.len() + 1, byte_start_live);
                for k in 1..ch.len_utf8() {
                    visible_ends[byte_start_vis + k] = byte_start_live + k;
                }
                visible_ends[visible.len()] = live.len();
            }
            ends.resize(live.len() + 1, 0);
            for k in 1..ch.len_utf8() {
                ends[byte_start_live + k] = start + at + k;
            }
            ends[live.len()] = start + at + ch.len_utf8();
        }
    }
    let prefix = parse_prefix(&visible)?;
    let live_end = visible_ends.get(prefix.bytes).copied().unwrap_or(live.len());
    let end = ends.get(live_end).copied().unwrap_or(p.text.len());
    Some((prefix, end, live.len() - bookmark_bytes))
}

/// Whether rejecting pending style-definition changes would turn this paragraph into unnumbered
/// body text. A tracked outline-level edit on an unnumbered style records the old props on the
/// *style* (`Style::para_change`), not the paragraph, so the paragraph-level
/// [`pending_conversion_leaves_unnumbered_body`] guard misses it. Cleanup sees a heading through
/// the resolved style, deletes the manual prefix, and Reject All then restores an unnumbered body
/// with no number. Replay the whole style chain with its pre-change props and check whether the
/// paragraph stops being a heading and loses automatic numbering; a confirmed heading (no pending
/// style revision) stays eligible (#10126 review, finding 4903725487).
/// Build the stylesheet Reject All would leave behind. Building it once per cleanup avoids
/// cloning every style for every paragraph (#10126 current-head review).
fn rejected_stylesheet(s: &Session) -> wordcraft_doc::styles::StyleSheet {
    let mut sheet = (*s.doc.styles).clone();
    for st in &mut sheet.styles {
        if let Some(change) = &st.para_change {
            st.para = change.old.clone();
            st.para_change = None;
        }
    }
    sheet
}

fn style_revision_leaves_unnumbered_body(
    s: &Session,
    path: &Path,
    p: &wordcraft_doc::Paragraph,
    sheet: &wordcraft_doc::styles::StyleSheet,
    rejected_empty_numbers: &BTreeSet<Path>,
) -> bool {
    // Reject All restores the paragraph's tracked properties together with the style chain.
    // A plain paragraph can omit its style id and inherit the document default, so derive the
    // effective id from the saved props with the same fallback the resolver uses; selecting the
    // chain from live props would skip a pending Normal revision entirely.
    let saved = p.props.fmt_change.as_ref().map(|c| &c.old).unwrap_or(&p.props);
    let effective = s.doc.styles.resolve_para(saved).style;
    // A survivor can depend on a pending style change in an EARLIER paragraph (its generated
    // number comes from a counter a predecessor feeds), so evaluate the counter under the
    // rejected sheet whatever the survivor's own chain holds (#10131 review).
    let _ = &effective;
    let heading = sheet.resolve_para(saved).outline_level.is_some_and(|l| l < 9);
    // A nonempty NumRef can still render nothing: a Roman level starting at 0, a literal-only
    // template, or an override without an abstract definition. Use the same generated-label test
    // as the live guard, resolved through the rejected stylesheet, then remove paths whose counter
    // scan rendered no marker (#10126 local review).
    let numbered = automatic_numbering_with_styles(s, sheet, saved).is_some()
        && !rejected_empty_numbers.contains(path);
    !heading && !numbered
}

/// Whether the deletion span `0..end` would remove a hidden run. `live_prefix` skips hidden runs
/// when parsing (`1.x1 Scope` with hidden `x` reads as `1.1 Scope`) but the stored endpoint maps
/// past them, so deleting `0..end` would also delete the hidden text — data the reader did not
/// contribute to the prefix. Tracked-deleted runs are excluded: they are already accepted away and
/// the established cleanup behaviour deletes them along with the visible prefix (#10126 review,
/// finding 4903725500).
fn prefix_span_crosses_hidden(s: &Session, p: &wordcraft_doc::Paragraph, end: usize) -> bool {
    p.run_ranges().any(|(range, props)| {
        range.start < end
            && props.del.is_none()
            && s.doc.styles.resolve_char(p.props.style.as_deref(), props).hidden
    })
}

/// Whether the deletion span `0..end` crosses a run carrying a pending tracked deletion.
/// With tracking off, `delete_range` physically removes that pending deletion, which
/// Reject All can no longer restore (#10131 review).
fn prefix_span_crosses_pending_deletion(p: &wordcraft_doc::Paragraph, end: usize) -> bool {
    p.run_ranges().any(|(range, props)| range.start < end && props.del.is_some())
}

/// Style id to use for a heading level. Reuse the document's existing (possibly localized)
/// heading style; the built-in `Heading{n}` id is the fallback.
fn resolved_level(s: &Session, id: &str) -> Option<u8> {
    s.doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .outline_level
        .filter(|l| *l < 9)
        .map(|l| l + 1)
}

/// Whether the style chain explicitly sets outline level 9 (Body Text). `resolve_para` filters
/// level 9 out, so a paragraph using such a style looks outline-less and would be scored by name
/// or prefix into a heading. Distinguish an explicit Body Text level from an unset one so the
/// default row stays on `keep` (#10126 full-review finding 4901885770).
fn style_chain_is_body_text(s: &Session, id: &str) -> bool {
    let mut level = None;
    for st in s.doc.styles.chain(id) {
        if let Some(l) = st.para.outline_level {
            level = Some(l);
        }
    }
    level == Some(9)
}

fn heading_style_id(s: &Session, level: u8) -> Option<String> {
    // A style whose name says "Heading 4" but whose resolved outline is empty is not a heading
    // in this document: applying it would report a new heading the navigation pane cannot show.
    // Pre-build a resolved-level index once so the fallback scan does not call `resolve_para`
    // (a linear style-ID lookup) for every style on every level (#10126 review, finding 4854341180).
    let resolved_levels: std::collections::HashMap<&str, Option<u8>> = s.doc.styles.styles
        .iter()
        .map(|st| (st.id.as_str(), resolved_level(s, &st.id)))
        .collect();
    let eligible = |st: &wordcraft_doc::Style| {
        // A customized TOC style may carry an outline level, but it is never a valid heading
        // target: assigning it would make Clean Manual Numbering skip the paragraph (#10126 review).
        st.kind == StyleKind::Paragraph
            && !is_toc_style(&st.id, &st.name)
            && resolved_levels.get(st.id.as_str()).copied().flatten() == Some(level)
    };
    let builtin = format!("Heading{level}");
    if s.doc.styles.get(&builtin).is_some_and(&eligible) {
        return Some(builtin);
    }
    // Exact id / name matches are preferences; a style with the right resolved outline level but
    // a non-traditional name (e.g. a localized `一级标题`) is still a valid candidate. Run the
    // cheap name filter first so `eligible` (a linear stylesheet lookup per style) only runs on
    // likely matches, then fall back to scanning by outline level. Results are cached per command
    // by `heading_style_cache`, so the fallback scan happens at most nine times per command.
    let named = s.doc.styles.styles.iter().find(|st| {
        (heading_level_in_name(&st.id) == Some(level) || heading_level_in_name(&st.name) == Some(level))
            && eligible(st)
    });
    if let Some(st) = named {
        return Some(st.id.clone());
    }
    s.doc.styles.styles.iter().find(|st| eligible(st)).map(|st| st.id.clone())
}

/// Resolve every heading level once for a command run. `heading_style_id` walks the stylesheet,
/// so calling it once per paragraph makes a large document quadratic; the stylesheet cannot change
/// during a command, so the nine results (including misses) stay valid for its whole run.
type HeadingStyleCache = [Option<String>; 10];

fn heading_style_cache(s: &Session) -> HeadingStyleCache {
    std::array::from_fn(|level| if level == 0 { None } else { heading_style_id(s, level as u8) })
}

/// Local equivalent of the formatting-protection check for a style id.
fn check_locked_style(s: &Session, id: &str) -> Result<(), CmdError> {
    let locked = s.doc.styles.styles.iter().any(|st| st.locked && (st.id == id || st.name.eq_ignore_ascii_case(id)));
    if locked {
        return Err(CmdError::Disabled(format!("para.style: the style {id:?} is locked in this document")));
    }
    Ok(())
}

fn is_heading(s: &Session, p: &wordcraft_doc::Paragraph) -> bool {
    // An explicit outline level of 9 (Body Text) on the paragraph itself is a deliberate override:
    // the resolver filters it out of the outline (`resolve.rs` keeps only levels < 9), so relying
    // on `resolved.outline_level` alone would fall through to the style-name heuristic and treat a
    // demoted Heading2 as a heading again, letting cleanup delete its only number (#10126 review).
    if p.props.outline_level.is_some_and(|l| l >= 9) {
        return false;
    }
    let resolved = s.doc.styles.resolve_para(&p.props);
    if resolved.outline_level.is_some_and(|l| l < 9) {
        return true;
    }
    // An outline level of 9 (Body Text) set on the *style* is also a deliberate demotion. The
    // resolver filters level 9 out (`resolve.rs` keeps only `l < 9`), so `resolved.outline_level`
    // is empty here and the name heuristic below would wrongly re-classify a demoted `Heading2`
    // as a heading again, letting its only number be cleaned away. Check the effective style-chain
    // level before it was filtered. A direct level < 9 already returned true above, so the style
    // check cannot overrule a per-paragraph override (#10126 review, finding 4901569346).
    let (style_props, _) = s.doc.styles.para_style_props(&resolved.style);
    if style_props.outline_level.is_some_and(|l| l >= 9) {
        return false;
    }
    // VBA `IsTitle` uses InStr (contains), not a prefix test: "封面标题" contains "标题" and is
    // therefore a heading-style paragraph that must be left alone, not demoted to body text.
    let name = style_name(s, &resolved.style);
    resolved.style.to_ascii_lowercase().contains("heading")
        || resolved.style.contains("标题")
        || name.to_ascii_lowercase().contains("heading")
        || name.contains("标题")
}

fn style_has_numbering(s: &Session, id: &str) -> bool {
    s.doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .numbering
        .is_some_and(|n| n.num != 0)
}

/// The document's Body destination: its default paragraph style, with the built-in `Normal` as
/// fallback. DOCX can mark any id as default (`Normalny` in localized files), so the literal
/// `Normal` id cannot be used for preview, preflight, no-op checks and the write (#10126 review).
/// Resolving once here keeps all four call sites on the same style.
fn body_style_id(s: &Session) -> Option<String> {
    s.doc.styles.styles.iter()
        .find(|st| st.default && st.kind == StyleKind::Paragraph)
        .or_else(|| s.doc.styles.styles.iter().find(|st| st.id == "Normal" && st.kind == StyleKind::Paragraph))
        .map(|st| st.id.clone())
}

/// Whether applying `id` must clear a direct numbering override. `NumRef { num: 0, level: 0 }`
/// left by "turn numbering off" suppresses a style-linked number just like a real numPr.
/// `body_id` lets a localized default Body style clear stale direct numbering without relying
/// on the literal `Normal` id (#10126 review).
fn numbering_needs_clear(s: &Session, p: &wordcraft_doc::Paragraph, id: &str, body_id: Option<&str>) -> bool {
    if style_has_numbering(s, id) {
        return p.props.numbering.is_some();
    }
    // A style with no numbering of its own but a real heading role (outline level) must still
    // clear a stale direct list reference: layout renders the label from that reference even
    // though the target style is unnumbered. Use the resolved role, not an id prefix, so a
    // localized target such as `FirstSubsection` behaves like `Heading2` (#10126 review).
    let heading_role = resolved_level(s, id).is_some() || is_cover_or_title_style(id, &style_name(s, id));
    (body_id == Some(id) || heading_role)
        && p.props.numbering.is_some_and(|n| n.num != 0)
}

/// Effective generated numbering label for a set of paragraph properties. This includes numbering
/// inherited from the paragraph style; a `num: 0` override or a `numFmt="none"` literal label is
/// not a generated label, but a `none` level whose template references other levels is (#10126
/// current-head review).
fn automatic_numbering(s: &Session, props: &ParaProps) -> Option<wordcraft_doc::props::NumRef> {
    automatic_numbering_with_styles(s, s.doc.styles.as_ref(), props)
}

/// Same generated-number test as [`automatic_numbering`], but resolved against an explicit
/// stylesheet. A style-level Reject All guard must inspect the restored chain, not the live
/// definitions (#10126 local review).
fn automatic_numbering_with_styles(
    s: &Session,
    styles: &wordcraft_doc::styles::StyleSheet,
    props: &ParaProps,
) -> Option<wordcraft_doc::props::NumRef> {
    use wordcraft_doc::section::NumFormat;
    let n = styles.resolve_para(props).numbering?;
    if n.num == 0 {
        return None;
    }
    let level = s.doc.numbering.level(n.num, n.level)?;
    if matches!(level.format, NumFormat::Bullet) {
        return None;
    }
    // A `none` level can still render a generated number through the levels its template
    // references (`%1.`), so evaluate it exactly like the renderer instead of returning early
    // (#10126 current-head review). A level whose template is literal text (`RESPONSE:`) has no
    // placeholders and stays ineligible; a bullet still shows no generated number.
    let referenced = wordcraft_doc::numbering::template_levels(&level.text);
    if referenced.is_empty() {
        return None;
    }
    for index in referenced {
        match s.doc.numbering.level(n.num, index as u8) {
            None => return Some(n), // renderer still emits a number for an unknown level
            // Legal numbering renders every referenced level as Decimal, including a Bullet
            // definition; inferring `keep` here would let the default overwrite a real label
            // (#10126 review). A non-legal Bullet remains nonnumeric.
            Some(ref_level)
                if !matches!(ref_level.format, NumFormat::None)
                    && (!matches!(ref_level.format, NumFormat::Bullet) || level.legal) =>
            {
                return Some(n)
            }
            Some(_) => {}
        }
    }
    None
}

/// The list a paragraph actually participates in, even when that list's level has no generated
/// label (`numFmt="none"`, a literal marker). Such a paragraph still counts for later items:
/// removing it from the list restarts or continues their numbering (#10126 review).
fn numbering_participation(s: &Session, props: &ParaProps) -> Option<wordcraft_doc::props::NumRef> {
    let n = s.doc.styles.resolve_para(props).numbering?;
    (n.num != 0).then_some(n)
}

/// Whether submitting `target` would replace or discard a generated label the paragraph already
/// has, or change which list it participates in. The direct-override check alone misses a custom
/// body style that supplies the number through its style chain (#10126 review).
fn numbering_label_would_change(s: &Session, p: &wordcraft_doc::Paragraph, target: &str, body_id: Option<&str>) -> bool {
    let current = automatic_numbering(s, &p.props);
    let current_list = numbering_participation(s, &p.props);
    let mut props = p.props.clone();
    props.style = Some(target.to_string());
    if numbering_needs_clear(s, p, target, body_id) {
        props.numbering = None;
    }
    let target_number = automatic_numbering(s, &props);
    let target_list = numbering_participation(s, &props);
    if current.is_none() && current_list.is_none() {
        // An unnumbered paragraph can still join the target style's list, which renumbers
        // every later item in that list. Treat that as a label change too (#10126 review).
        return target_number.is_some() || target_list.is_some();
    }
    current != target_number || current_list != target_list
}

/// A style is only really applied when no direct outline or numbering override still wins over it.
fn style_applied(s: &Session, p: &wordcraft_doc::Paragraph, id: &str, body_id: Option<&str>) -> bool {
    s.doc.styles.resolve_para(&p.props).style == id
        && p.props.outline_level.is_none()
        && !numbering_needs_clear(s, p, id, body_id)
}

/// Validate every target the command would apply before changing any paragraph. Format-only
/// protection does not run a protected-region post-check, so a locked style would otherwise be
/// changed silently.
fn check_locked_targets(s: &Session, map: &BTreeMap<String, Target>, use_map: bool, sig: &str) -> Result<(), CmdError> {
    let cache = heading_style_cache(s);
    // Resolve the Body destination once and use it for availability, preflight and the write so
    // a localized default (`Normalny`) is treated exactly like `Normal` (#10126 review).
    let body_id = body_style_id(s);
    let body_blocked = body_id.as_deref().is_some_and(|id| resolved_level(s, id).is_some());
    // An explicit level the document cannot supply must fail before any edit; otherwise the
    // dialog closes with only a silent `skipped` increment.
    if use_map {
        for target in map.values() {
            if let Target::Heading(level) = target
                && cache[*level as usize].is_none()
            {
                return Err(CmdError::Params(format!("no heading style for level {level}")));
            }
            // An explicit `body` mapping cannot demote anything when the Body destination itself
            // carries an outline level. Refuse it before writing instead of reporting a silent
            // skip that a script cannot distinguish from tables and fields (#10126 review).
            if matches!(target, Target::Body) && body_blocked {
                return Err(CmdError::Params("body target is unavailable: the default paragraph style has an outline level".into()));
            }
            // Without a default (or `Normal`) style there is no Body destination at all. An
            // explicit mapping would otherwise skip every paragraph and report success (#10126
            // current-head review).
            if matches!(target, Target::Body) && body_id.is_none() {
                return Err(CmdError::Params("body target is unavailable: the document has no default paragraph style".into()));
            }
        }
    }
    if !s.doc.settings.protect_formatting {
        return Ok(());
    }
    // Collect the recorded revisions once for this invocation; the replay identity checks in
    // the loop below share it instead of rescanning every recorded path per paragraph
    // (#10126 review, finding 4901834465).
    let recorded_revs = if s.replaying {
        s.heading_applied.get(&s.document_id())
            .map(|h| historical_recorded_revs(s, h))
            .unwrap_or_default()
    } else {
        BTreeSet::new()
    };
    let mut targets = BTreeSet::new();
    let field_paths = field_path_set(s);
    for path in s.doc.para_paths(StoryRef::Body) {
        if skip_para(s, &path, &field_paths) {
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let mapped = if use_map { map.get(&paragraph_style_id(s, p)).copied() } else { None };
        // On an `edit.repeat` replay in MAP mode, Apply skips paragraphs an earlier application
        // wrote (they are in `heading_applied`, all targets), so preflight must not derive a
        // different heading from their prefix and reject a map over a lock Apply never writes.
        // The skip requires `use_map`: outside map mode Apply never consults the provenance and
        // still writes through the numbering-prefix path, so preflight must keep its lock check
        // (#10126 round-6 Major, finding 4897064560). The record is stamped with its document id,
        // so switching documents cannot apply A's decision to B's independent paragraphs
        // (finding 4897064570). Apply now skips recorded paragraphs even under an explicit row
        // (#10126 full-review finding 4898989703), so preflight must do the same: an explicit
        // row's lock check must not reject a map Apply will never write through. Apply and
        // preflight share this one decision.
        if use_map
            && s.replaying
            && s.heading_applied.get(&s.document_id()).is_some_and(|h| {
                h.map_sig == sig && para_identity_matches(s, h, &path, &recorded_revs)
            })
        {
            continue;
        }
        // A style absent from the map (including an empty `map: []`) still falls through to the
        // numbering-prefix path in apply_heading_styles, so validate the derived target too.
        let derived = mapped.or_else(|| {
            live_prefix(s, p)
                .and_then(|(prefix, _, _)| prefix.level)
                .filter(|l| (1..=9).contains(l))
                .map(Target::Heading)
        });
        let target_id = match derived {
            // Apply skips a `body` row when the Body destination itself supplies an outline level
            // (assigning it would not demote the paragraph). Preflight must use the same eligibility
            // rule, or a locked localized default rejects the whole map even though that row would
            // never write (#10126 review). Keep the lock check when Apply would actually write it.
            Some(Target::Body) if !body_blocked => body_id.clone(),
            Some(Target::Body) => None,
            Some(Target::Heading(level)) => cache[level as usize].clone(),
            Some(Target::Keep) | None => None,
        };
        // A true no-op writes nothing, so a locked style may stay locked for that paragraph.
        if let Some(id) = target_id
            && !style_applied(s, p, &id, body_id.as_deref())
        {
            targets.insert(id);
        }
    }
    for id in targets {
        check_locked_style(s, &id)?;
    }
    Ok(())
}

fn set_style(s: &mut Session, path: &Path, id: &str) {
    // Preflight, preview suggestions and the actual write must all agree on which direct
    // numbering override the target style replaces. Compute the decision before taking the
    // mutable paragraph borrow; an id-prefix rule here would disagree with `style_applied` for
    // localized/custom heading styles (#10126 round-10 review).
    let body_id = body_style_id(s);
    let clear_numbering = s
        .doc
        .para(StoryRef::Body, path)
        .is_some_and(|p| numbering_needs_clear(s, p, id, body_id.as_deref()));
    let Ok(p) = s.doc.para_mut(StoryRef::Body, path) else { return };
    p.props.style = Some(id.to_string());
    // The target style must decide the outline role; a stale direct override would still show
    // the old level in navigation after the style changed.
    p.props.outline_level = None;
    // A style-linked list owns the number, and a heading/body role must not keep a stale direct
    // list reference. `numbering_needs_clear` covers both the `num: 0` toggle-off marker and a
    // real direct number, so the destructive write can no longer drift from the predictions.
    if clear_numbering {
        p.props.numbering = None;
    }
    p.touch();
}

/// Record a paragraph an apply wrote, both by path and by its revision. `rev` is process-unique
/// and changes only when that paragraph is edited (Apply's own `set_style` bumps it before this
/// call): inserting a paragraph above keeps the rev while shifting the path, so Repeat still
/// recognises its product; editing the paragraph changes its rev, dropping the match
/// (#10126 full-review findings 4898989714 / 4899367157 / 4899500750).
fn record_written(s: &Session, path: &Path, written: &mut BTreeSet<Path>, revs: &mut BTreeSet<u64>, current: &mut BTreeSet<Path>) {
    written.insert(path.clone());
    current.insert(path.clone());
    if let Some(p) = s.doc.para(StoryRef::Body, path) {
        revs.insert(p.rev);
    }
}

/// A paragraph is its own product when the path matches, or when its revision matches the one
/// recorded at write time. `rev` identifies the paragraph itself, so a different paragraph with
/// identical text (or the same paragraph after its text was edited) is not mistaken for the
/// written one, while an insertion-shifted path still resolves by the unchanged rev
/// (#10126 full-review finding 4899500750).
/// Revisions currently sitting at the recorded historical paths, collected once per command.
/// The copy-vs-move check below used to re-scan every recorded path for every replay paragraph:
/// with 5,000 written headings past their paths that is 25M document lookups, repeated in both
/// preflight and Apply (#10126 review, finding 4901834465). A path's current occupant is read once
/// here and the result is shared by all identity checks in this invocation. Only revisions that
/// Apply actually wrote matter, so a paragraph a later edit placed at a historical path is not
/// mistaken for the original.
fn historical_recorded_revs(s: &Session, h: &crate::session::HeadingApplied) -> BTreeSet<u64> {
    h.paths.iter()
        .filter_map(|recorded| s.doc.para(StoryRef::Body, recorded))
        .filter(|q| h.para_revs.contains(&q.rev))
        .map(|q| q.rev)
        .collect()
}

fn para_identity_matches(s: &Session, h: &crate::session::HeadingApplied, path: &Path, recorded_revs: &BTreeSet<u64>) -> bool {
    // A recorded path is our own product only while its occupant still carries a revision Apply
    // wrote. Editing the recorded paragraph bumps its rev, so the path alone must not shield the
    // new content: it is an ordinary paragraph again and must follow the map/prefix inference
    // (#10126 review). Keep the revision-based checks below for moved and copied paragraphs.
    if h.paths.contains(path) {
        return s.doc.para(StoryRef::Body, path)
            .is_some_and(|p| h.para_revs.contains(&p.rev));
    }
    let Some(p) = s.doc.para(StoryRef::Body, path) else { return false };
    if !h.para_revs.contains(&p.rev) {
        return false;
    }
    // A revision also identifies a paragraph that survived a move: inserting a paragraph above
    // shifts its path but keeps its rev, so it must still match. An ordinary untracked copy,
    // however, clones the revision into a new paragraph without touching it. When the original is
    // still present at a recorded path carrying that same revision, this other paragraph is the
    // copy — Apply never wrote it, so it must go through prefix inference instead of being
    // shielded as our own product (#10126 review, finding 4901569350). A moved original no longer
    // sits at its recorded path (a different paragraph does), so the move case still matches.
    // `recorded_revs` is the precomputed set of revisions at the recorded paths with this same
    // paragraph identity; membership is the copy signal, without a per-paragraph path scan.
    !recorded_revs.contains(&p.rev)
}

/// Parse the target chosen in the preview dialog: `keep`, `body`, or `h1`..`h9`.
fn parse_target(v: &str) -> Option<Target> {
    match v {
        TARGET_KEEP => Some(Target::Keep),
        TARGET_BODY => Some(Target::Body),
        other => other.strip_prefix('h').and_then(|n| n.parse::<u8>().ok()).filter(|n| (1..=9).contains(n)).map(Target::Heading),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Keep,
    Body,
    Heading(u8),
}

/// Canonical identity of the map an apply used. Length-prefixed so a style id containing `=`
/// or `|` cannot collide with another row, and `use_map` distinguishes `{}` (prefix-only) from
/// `{"map":[]}` (an explicit empty map). The replayed `last_command` JSON is unchanged, so this
/// signature is stable across apply / preflight / repeat (#10126 round-7 review).
fn map_signature(use_map: bool, map: &BTreeMap<String, Target>) -> String {
    let mut sig = if use_map { "m".to_string() } else { "p".to_string() };
    for (id, target) in map {
        let t = match target {
            Target::Keep => "k".to_string(),
            Target::Body => "b".to_string(),
            Target::Heading(level) => format!("h{level}"),
        };
        sig.push('|');
        sig.push_str(&id.len().to_string());
        sig.push(':');
        sig.push_str(id);
        sig.push_str(&t);
    }
    sig
}

fn is_cover_or_title_style(id: &str, name: &str) -> bool {
    let lower_id = id.to_ascii_lowercase();
    let lower_name = name.to_ascii_lowercase();
    lower_id.contains("title")
        || lower_name.contains("title")
        || lower_id.contains("caption")
        || lower_name.contains("caption")
        || id.contains("题注")
        || name.contains("题注")
        || id.contains("封面")
        || name.contains("封面")
        || name == "标题"
}

/// Whether a style is locked by formatting protection. Uses the same id-or-name match as
/// `check_locked_style` (Apply) so preview and Apply agree: a locked heading reachable by name
/// must not be preselected as a default, otherwise the submitted map is rejected whole. A locked
/// heading may still be explicitly kept as a no-op, but it is never a safe default.
fn style_is_locked(s: &Session, id: &str) -> bool {
    s.doc.styles.styles.iter().any(|st| st.locked && (st.id == id || st.name.eq_ignore_ascii_case(id)))
}

/// Read-only scan of every paragraph style actually used in the body. Each row gets a suggested
/// target computed from three signals (style name, resolved outline level, manual prefixes on its
/// paragraphs), so cover/title/caption styles default to "keep" and are never auto-demoted.
fn preview_heading_style_map(s: &mut Session, _v: &Value) -> CmdResult {
    use std::collections::BTreeMap;

    // (name, count, prefix votes, sample, has direct outline override, paragraph paths). Keeping
    // the paths lets a suggestion evaluate the *proposed target* against every paragraph in the
    // style group instead of asking whether the current style would clear an override
    // (#10126 round-10 review).
    let mut stats: BTreeMap<String, (String, usize, BTreeMap<u8, usize>, String, bool, Vec<Path>)> = BTreeMap::new();
    let field_paths = field_path_set(s);
    // Resolve the Body destination once so preview and Apply agree even when the default
    // paragraph style is localized (`Normalny`) rather than literally `Normal` (#10126 review).
    let body_id = body_style_id(s);
    // Assigning Body text is a no-op when the Body destination itself carries an outline level.
    // Use exactly the same rule as Apply: `resolved_level` treats level 9 as body text, so an
    // explicit `outlineLevel: 9` must not block a valid Body choice (#10126 round-10 review).
    let body_blocked = body_id.as_deref().is_some_and(|id| resolved_level(s, id).is_some());
    // With formatting protection on, a Body row Apply would actually write a locked default
    // paragraph style and the whole map is rejected. Tell the picker per row so it never offers
    // a choice Apply cannot honour; a locked style that needs no write is still fine (#10126 review).
    let body_locked = s.doc.settings.protect_formatting && body_id.as_deref().is_some_and(|id| style_is_locked(s, id));
    for path in s.doc.para_paths(StoryRef::Body) {
        if skip_para(s, &path, &field_paths) {
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let id = paragraph_style_id(s, p);
        let name = style_name(s, &id);
        let entry = stats.entry(id.clone()).or_insert_with(|| (name, 0, BTreeMap::new(), String::new(), false, Vec::new()));
        entry.1 += 1;
        if entry.3.is_empty() {
            entry.3 = p.text.chars().take(18).collect();
        }
        entry.4 |= p.props.outline_level.is_some();
        entry.5.push(path.clone());
        if let Some(level) = live_prefix(s, p).and_then(|(prefix, _, _)| prefix.level) {
            *entry.2.entry(level).or_default() += 1;
        }
    }

    let mut styles = Vec::new();
    let cache = heading_style_cache(s);
    // The picker must not offer levels Apply would reject for the whole map. Keep engine
    // validation for scripts and for styles edited after the preview was opened (#10126 review).
    // A locked target is only unwritable while formatting protection is on; Apply accepts an
    // explicit mapping to it otherwise. Keep a locked level in the picker when protection is off
    // so the user can choose a conversion the engine will actually perform (#10126 post-push
    // review). Missing levels stay excluded regardless, and the protected lock check is kept.
    let available_levels: Vec<u8> = (1u8..=9)
        .filter(|level| {
            cache[*level as usize].as_deref().is_some_and(|id| {
                !s.doc.settings.protect_formatting || !style_is_locked(s, id)
            })
        })
        .collect();
    // A preselected target must be one Apply can actually use; otherwise submitting the form's
    // untouched default would fail the whole map because of one unavailable level.
    let suggestion = |id: &str, level: u8, reason: &'static str, paths: &[Path]| -> (String, &'static str) {
        let available = cache[level as usize]
            .as_deref()
            .filter(|target| !style_is_locked(s, target));
        if let Some(target) = available {
            // A custom style already at this outline level must not be replaced by the built-in
            // target just because the inferred level matches; Apply would silently discard the
            // custom style's formatting while reporting a relevel that changes nothing (#10126
            // round-8 review). An explicit h2 choice can still replace it.
            if resolved_level(s, id) == Some(level) && target != id {
                (TARGET_KEEP.to_string(), "keep")
            } else {
                // Evaluate the target the form would actually submit. Both a direct list
                // reference and a label inherited from the current style must survive an
                // untouched default; the latter is missed by a direct-override-only check
                // (#10126 round-9/10/11 reviews). Explicit user choices bypass this suggestion
                // entirely and may still change or clear the numbering.
                let changes_numbering = paths
                    .iter()
                    .filter_map(|path| s.doc.para(StoryRef::Body, path))
                    .any(|p| {
                        numbering_needs_clear(s, p, target, body_id.as_deref())
                            || numbering_label_would_change(s, p, target, body_id.as_deref())
                    });
                if changes_numbering {
                    (TARGET_KEEP.to_string(), "keep")
                } else {
                    (target_heading(level), reason)
                }
            }
        } else {
            // A missing or locked style cannot be a safe default: preflight would reject the
            // whole submitted map for paragraphs that need an edit.
            (TARGET_KEEP.to_string(), "keep")
        }
    };
    for (id, (name, count, votes, sample, has_override, paths)) in stats {
        let (suggested, reason) = if is_cover_or_title_style(&id, &name) {
            // The form promises cover/title/caption styles stay as they are unless the person
            // changes them; a stray "第一章" there must not preselect a heading mapping.
            (TARGET_KEEP.to_string(), "keep")
        } else if has_override {
            // A paragraph's own direct outline override must survive every inferred suggestion,
            // not just the resolved-outline branch: name and numbering-prefix votes would likewise
            // submit a default that Apply then writes, clearing the override without the user
            // changing the row. Only an explicit user mapping may change it (#10126 review).
            (TARGET_KEEP.to_string(), "keep")
        } else if style_chain_is_body_text(s, &id) {
            // An explicit Body Text (outline 9) level on the style chain is a real choice, not an
            // unset level: keep the row so name/prefix scoring cannot pull the paragraph into the
            // outline. An explicit h2 the user picks in the form still overrides this default
            // (#10126 full-review finding 4901885770).
            (TARGET_KEEP.to_string(), "keep")
        } else if let Some(level) = resolved_level(s, &id) {
            suggestion(&id, level, "outline", &paths)
        } else if let Some(level) = heading_level_in_name(&name).or_else(|| heading_level_in_name(&id)) {
            suggestion(&id, level, "name", &paths)
        } else if votes.len() == 1 && votes.values().sum::<usize>() == count {
            // Only a unanimous prefix vote can preselect a heading. Mixed styles such as Normal
            // stay on "keep" so the dialog never proposes turning ordinary body text into headings.
            let level = *votes.keys().next().unwrap();
            suggestion(&id, level, "prefix", &paths)
        } else {
            (TARGET_KEEP.to_string(), "keep")
        };
        // Exactly Apply's Body eligibility: an outlined destination is a skip at Apply time, so
        // never offer it here (#10126 review). Otherwise a no-op (the Body destination already
        // applied, including the direct-override checks in `style_applied`) writes nothing, and
        // only a real write to a locked localized default is unsafe. No default style means Body
        // is not offered at all.
        let body_available = !body_blocked && body_id.as_deref().is_some_and(|id| {
            !body_locked
                || paths
                    .iter()
                    .filter_map(|path| s.doc.para(StoryRef::Body, path))
                    .all(|p| style_applied(s, p, id, body_id.as_deref()))
        });
        styles.push(json!({
            "id": id,
            "name": name,
            "count": count,
            "suggested": suggested,
            "reason": reason,
            "sample": sample,
            "bodyAvailable": body_available,
        }));
    }
    // Stamp the preview with the exact document state it inspected. A dialog stays open while
    // the person can still edit; Apply must reject a submission whose document has changed,
    // because the rows only cover styles that existed when the preview ran and prefix inference
    // would otherwise change an unreviewed style (#10126 full-review finding 4898989721).
    Ok(json!({
        "styles": styles,
        "headingLevels": 9,
        "availableHeadingLevels": available_levels,
        "bodyBlocked": body_blocked,
        "docId": s.document_id(),
        "docRev": s.rev()
    }))
}

fn apply_heading_styles(s: &mut Session, v: &Value) -> CmdResult {
    // The CLI forwards JSON arrays unchanged. Without this guard an array of rows looks like an
    // omitted `map`, so a script that meant "keep everything" would silently get prefix-based
    // promotion instead (#10126 round-10 review). `{}` and `{"map":[]}` stay valid.
    if !v.is_object() {
        return Err(CmdError::Params(
            "tools.applyHeadingStyles expects a JSON object: wrap rows in `map`".into(),
        ));
    }
    // A preview dialog submits the document stamp it inspected. If the document changed while
    // the dialog was open (an edit, a body replacement, a different document), the rows no
    // longer describe what Apply would change: a style that appeared after the preview has no
    // row and would be changed silently by prefix inference. Refuse instead of guessing
    // (#10126 full-review finding 4898989721). Scripts omit the stamp and keep working.
    // A malformed stamp must be rejected, not silently treated as absent: a client that
    // serializes a revision as a string would otherwise skip the edit check and could
    // promote a paragraph added behind the preview dialog (#10126 full-review finding
    // 4900552392). A stamp that is not supplied at all still takes the unstamped path.
    for field in ["expectedDocId", "expectedRev"] {
        if let Some(value) = v.get(field)
            && !value.is_u64()
        {
            return Err(CmdError::Params(format!("`{field}` must be an unsigned integer")));
        }
    }
    // A partial stamp gives a false sense of safety: `expectedDocId` alone doesn't detect an edit
    // in the same document (a paragraph added behind the dialog can still be promoted by prefix
    // inference), and `expectedRev` alone can match a different document because new documents
    // start at revision 1. Require both fields together, or neither for the unstamped path
    // (#10126 review, finding 4901569355).
    let has_doc = v.get("expectedDocId").is_some();
    let has_rev = v.get("expectedRev").is_some();
    if has_doc != has_rev {
        return Err(CmdError::Params(
            "`expectedDocId` and `expectedRev` must be supplied together or omitted together".into(),
        ));
    }
    if let Some(expected_id) = v.get("expectedDocId").and_then(Value::as_u64)
        && expected_id != s.document_id()
    {
        return Err(CmdError::Params("the document changed since the preview was opened; reopen the Apply Heading Styles dialog".into()));
    }
    if let Some(expected_rev) = v.get("expectedRev").and_then(Value::as_u64)
        && expected_rev != s.rev()
    {
        return Err(CmdError::Params("the document was edited since the preview was opened; reopen the Apply Heading Styles dialog".into()));
    }
    let mut forms = form_counts();
    let mut new_headings = 0u64;
    let mut releveled = 0u64;
    let mut unchanged = 0u64;
    let mut set_body = 0u64;
    let mut skipped = 0u64;
    // Resolve heading styles once per command: large documents can apply hundreds of paragraphs,
    // and the stylesheet cannot change while the command runs.
    let cache = heading_style_cache(s);
    // Resolve the Body destination once so the write, preflight and preview all target the same
    // default paragraph style, even when it is localized (`Normalny`) (#10126 review).
    let body_id = body_style_id(s);

    // The preview dialog sends `map: [{styleId, target}]` so the person decides which style goes
    // where. Scripts/agents omit it and get VBA v1.4 behaviour: apply by numbering prefix only,
    // never demote anything to body text.
    let use_map = v.get("map").is_some();
    let map: BTreeMap<String, Target> = if use_map {
        let rows = v.get("map").and_then(Value::as_array).ok_or_else(|| {
            CmdError::Params("`map` must be an array of {styleId, target} rows".into())
        })?;
        let mut seen: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        rows.iter()
            .map(|row| {
                let id = row.get("styleId").and_then(Value::as_str).ok_or_else(|| {
                    CmdError::Params("`map` rows need a string `styleId`".into())
                })?;
                let target = row.get("target").and_then(Value::as_str).and_then(parse_target).ok_or_else(|| {
                    CmdError::Params(format!("invalid `target` for style `{id}`"))
                })?;
                // Two rows for the same source style silently replace each other when collected
                // into the BTreeMap, so the last target wins and the dialog's first choice is lost.
                // Reject the ambiguity before preflight; distinct sources and partial maps stay valid
                // (#10126 review, finding 4901569362).
                if !seen.insert(id.to_string()) {
                    return Err(CmdError::Params(format!("conflicting `map` rows for style `{id}`")));
                }
                Ok((id.to_string(), target))
            })
            .collect::<Result<BTreeMap<String, Target>, CmdError>>()?
    } else {
        BTreeMap::new()
    };
    // A typo in a script's `styleId` must not silently drop the row and fall through to prefix
    // promotion. Valid partial maps still omit styles on purpose and keep inference for them
    // (#10126 review).
    let sig = map_signature(use_map, &map);
    if use_map {
        let mut known = source_style_ids(s);
        // A replay of an already-validated map can reference a style whose last use Apply
        // replaced: the style definition is gone, so it no longer appears in the sheet.
        // When the map signature matches the recorded one, those ids were accepted by the
        // original Apply and must stay valid for the immediate Repeat (#10126 full-review
        // finding 4900552395). A fresh Apply or an unrelated document has no matching record
        // and still rejects unknown ids.
        if s.replaying
            && s.heading_applied.get(&s.document_id()).is_some_and(|h| h.map_sig == sig)
        {
            known.extend(map.keys().cloned());
        }
        for id in map.keys() {
            if !known.contains(id) {
                return Err(CmdError::Params(format!("unknown `styleId` in map: `{id}`")));
            }
        }
    }
    check_locked_targets(s, &map, use_map, &sig)?;

    // Guard against an `edit.repeat` replay re-reading the numbering prefix of paragraphs an
    // earlier application of this map already wrote — otherwise their chosen heading/body target
    // is silently undone (Normal->h1 repeated re-promotes `1.1` to h2; Heading1->body repeated
    // re-promotes it to h2 again). The guard must key on the *paragraphs actually written*, not on
    // a style-id heuristic: a body target writes the default style, so a style-based guard cannot
    // tell an earlier body product from an independent existing body paragraph (#10126 round-5
    // review). `Session::heading_applied` is recorded by the previous non-replay call and
    // covers all targets; `edit.repeat` sets `replaying` around the nested replay.
    // The record belongs to one document: switching to another document with the same path
    // numbers must not inherit it. Undo/Redo clears the record because those writes were
    // restored away (#10126 round-6 review, findings 4897064563 / 4897064570).
    let doc = s.document_id();
    let (applied_paths, applied_revs, recorded_revs): (BTreeSet<Path>, BTreeSet<u64>, BTreeSet<u64>) = if s.replaying {
        s.heading_applied.get(&doc)
            .filter(|h| h.map_sig == sig)
            .map(|h| (h.paths.clone(), h.para_revs.clone(), historical_recorded_revs(s, h)))
            .unwrap_or_default()
    } else { (BTreeSet::new(), BTreeSet::new(), BTreeSet::new()) };
    // Paths this call actually writes, recorded for a later repeat. A replay starts from the
    // recorded set so a no-op replay cannot clear it (a second Repeat would otherwise re-infer
    // the paragraph and replace the approved target). A fresh application starts empty and
    // captures every heading and body write (#10126 round-6, findings 4897064567 / 4897075174).
    let mut written: BTreeSet<Path> = applied_paths.clone();
    // Each written paragraph's revision is recorded alongside its path: an insertion shifts the
    // path but keeps the rev, while a different paragraph (even with identical text) has a
    // different rev, giving Repeat a stable identity (#10126 finding 4899500750).
    let mut written_revs: BTreeSet<u64> = applied_revs.clone();
    // Paths written by THIS invocation only (no replay inheritance), so a later formatting
    // refresh records revisions for these paragraphs alone and never for a different paragraph
    // that happens to occupy a historical path (#10126 full-review finding 4900807655).
    let mut current_paths: BTreeSet<Path> = BTreeSet::new();

    let paths = s.doc.para_paths(StoryRef::Body);
    let field_paths = field_path_set(s);
    for path in paths {
        if skip_para(s, &path, &field_paths) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let heading = is_heading(s, p);
        let prefix = live_prefix(s, p).map(|(prefix, _, _)| prefix);

        // In map mode the style's chosen target wins over the paragraph's numbering prefix.
        if use_map {
            // A paragraph this map's earlier application wrote is its own product. On a replay,
            // skip it BEFORE dispatching any row, including an explicit one: `Heading1 -> h2`
            // would otherwise re-promote the Heading1 that a prior `Normal -> h1` just wrote,
            // with no new mapping choice (#10126 full-review finding 4898989703). Key on the
            // recorded paragraph, not on a style-id heuristic (a `Heading1 -> body` product is
            // Normal). Also match the paragraph's revision: an inserted paragraph shifts the
            // path but keeps the rev, and a different paragraph with the same text has its own
            // rev, so neither case wrongly shields an untouched paragraph from Repeat
            // (#10126 findings 4898989714 / 4899367157 / 4899500750). A fresh Apply has empty
            // records, so an existing Heading1 still goes through its explicit row.
            let replay_own = s.replaying && s.heading_applied.get(&s.document_id()).is_some_and(|h| {
                h.map_sig == sig && para_identity_matches(s, h, &path, &recorded_revs)
            });
            // Skip only paragraphs that are still the ones the earlier application wrote:
            // a path-only check would shield a paragraph edited at the same path (its rev
            // changed), leaving it at an unrelated style instead of re-inferring its target
            // (#10126 full-review finding 4900552385). `para_identity_matches` already accepts
            // an insertion-shifted product by rev and rejects a changed rev at the same path.
            if replay_own {
                unchanged += 1;
                continue;
            }
            let id = paragraph_style_id(s, p);
            match map.get(&id).copied() {
                Some(Target::Keep) => {
                    unchanged += 1;
                    continue;
                }
                Some(Target::Body) => {
                    // The document's default paragraph style is not necessarily named `Normal`
                    // (DOCX can mark any id as default). `body_id` was resolved once at command
                    // start; writing a literal id would reference a style the file lacks (#10126).
                    let Some(body_ref) = body_id.as_deref() else {
                        skipped += 1;
                        continue;
                    };
                    // If the body style carries an outline level, assigning it does not produce
                    // body text — the paragraph would stay in the outline while the report claims
                    // a successful demotion. Refuse that target instead.
                    if resolved_level(s, body_ref).is_some() {
                        skipped += 1;
                        continue;
                    }
                    if style_applied(s, p, body_ref, body_id.as_deref()) {
                        unchanged += 1;
                    } else {
                        set_style(s, &path, body_ref);
                        record_written(s, &path, &mut written, &mut written_revs, &mut current_paths);
                        set_body += 1;
                    }
                    continue;
                }
                Some(Target::Heading(level)) => {
                    let Some(style_id) = cache[level as usize].clone() else {
                        skipped += 1;
                        continue;
                    };
                    if style_applied(s, p, &style_id, body_id.as_deref()) {
                        unchanged += 1;
                    } else {
                        set_style(s, &path, &style_id);
                        record_written(s, &path, &mut written, &mut written_revs, &mut current_paths);
                        if heading { releveled += 1 } else { new_headings += 1 }
                        // `forms` counts edits in the prefix path too; bump only on a real write
                        // so an already-correct heading is consistent in both paths (#10126 review).
                        if let Some(prefix) = prefix {
                            bump(&mut forms, prefix.form);
                        }
                    }
                    continue;
                }
                None => {
                    // A style absent from the submitted map keeps its numbering-prefix treatment.
                    // Replay provenance was already checked at the top of map mode, so explicit
                    // rows and inferred prefixes share one guard (#10126 full-review finding
                    // 4898989703).
                }
            }
        }

        let target_level = prefix.and_then(|x| x.level).filter(|l| (1..=9).contains(l));
        if let Some(level) = target_level {
            let Some(id) = cache[level as usize].clone() else {
                skipped += 1;
                continue;
            };
            if style_applied(s, p, &id, body_id.as_deref()) {
                unchanged += 1;
            } else {
                let form = prefix.map(|x| x.form);
                set_style(s, &path, &id);
                record_written(s, &path, &mut written, &mut written_revs, &mut current_paths);
                if heading { releveled += 1 } else { new_headings += 1 }
                if let Some(form) = form {
                    bump(&mut forms, form);
                }
            }
        } else {
            // VBA v1.4: never demote. A paragraph without a recognisable number prefix keeps its
            // current style whether or not it looks like a heading (protects 封面标题, captions…).
            unchanged += 1;
            if let Some(prefix) = prefix {
                bump(&mut forms, prefix.form);
            }
        }
    }

    // Record this call's actual writes, stamped with the owning document, for a later repeat.
    // On a replay `written` already contains the guarded paths, so a no-op keeps the record.
    // Publish a fresh immutable record; undo/redo/snapshot checkpoints share it via `Arc` until
    // the next apply replaces it (#10126 review, finding 4897526043).
    s.heading_applied.insert(
        doc,
        std::sync::Arc::new(crate::session::HeadingApplied { map_sig: sig, paths: written, para_revs: written_revs, current_paths }),
    );
    s.status = format!("Heading styles applied: {new_headings} new, {releveled} releveled, {set_body} body");
    Ok(json!({
        "newHeadings": new_headings,
        "releveled": releveled,
        "unchanged": unchanged,
        "setBody": set_body,
        "skipped": skipped,
        "forms": forms,
    }))
}

/// A nonzero `NumRef` alone does not mean a paragraph carries automatic numbering: Word can bind
/// a list level with `numFmt="none"` and a literal label such as `RESPONSE:`. Cleanup must only
/// spare non-heading body text when the resolved level actually supplies a generated marker
/// (#10126 round-9 review).
fn resolved_numbering_is_automatic(s: &Session, p: &wordcraft_doc::Paragraph) -> bool {
    automatic_numbering(s, &p.props).is_some()
}

/// Whether rejecting the paragraph's own pending formatting change would leave it as unnumbered
/// body text. Cleanup authorizes a prefix deletion from the current style; if a tracked heading
/// conversion is still pending, Reject All restores the old (non-heading, unnumbered) state but
/// cannot restore the deleted prefix. Defer in that case; a confirmed heading has no pending
/// change and stays eligible (#10126 full-review finding 4901885774).
///
/// A valid `NumRef` in the restored props is not enough: a counter can render no marker at all
/// (e.g. an upper-Roman `%1` list starting at 0), leaving the manual prefix as the only number.
/// Replay the empty-rendered-number scan with the restored props substituted at this paragraph
/// so a list that renders nothing is treated as unnumbered (#10126 current-head review).
fn pending_conversion_leaves_unnumbered_body(
    s: &Session,
    path: &Path,
    p: &wordcraft_doc::Paragraph,
    pending_overrides: &BTreeMap<Path, ParaProps>,
) -> bool {
    let Some(change) = &p.props.fmt_change else { return false };
    let mut old = p.clone();
    old.props = change.old.clone();
    if is_heading(s, &old) {
        return false;
    }
    if !automatic_numbering(s, &old.props).is_some() {
        return true;
    }
    // The restored body has a real list reference — but verify it actually renders a marker.
    // Substitute this paragraph's restored props AND every other paragraph whose list membership
    // is pending, so the counter scan reflects the state Reject All would actually produce. If
    // only the candidate were restored, an earlier pending list join would still be counted from
    // live props and could make the candidate look numbered when rejection leaves it at an empty
    // counter (#10126 review, finding 4903725492). A start-0 Roman list is likewise caught.
    let mut overrides = pending_overrides.clone();
    overrides.insert(path.clone(), old.props.clone());
    empty_rendered_number_paths_with_overrides(s, &overrides).contains(path)
}

/// Pre-change properties of every paragraph whose list membership is being tracked. Replaying the
/// counter scan with these substituted models the state after Reject All, so a manual number whose
/// "redundant" appearance depends on an unresolved list edit is not removed (#10126 review).
fn pending_list_reject_overrides(s: &Session) -> BTreeMap<Path, ParaProps> {
    let mut out = BTreeMap::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        if p.mark.ins.is_some() {
            // Reject All removes an inserted paragraph entirely. It can supply the earlier
            // counter value that makes a start-zero list look numbered to a later candidate;
            // model it as a non-participant even when it has no tracked format change
            // (#10126 current-head review).
            let mut restored = p.props.clone();
            restored.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
            out.insert(path, restored);
            continue;
        }
        let Some(change) = &p.props.fmt_change else { continue };
        let current = s.doc.styles.resolve_para(&p.props).numbering.filter(|n| n.num != 0);
        let old = s.doc.styles.resolve_para(&change.old).numbering.filter(|n| n.num != 0);
        let changed = match (&current, &old) {
            (None, None) => false,
            (Some(a), Some(b)) => a.num != b.num || a.level != b.level,
            _ => true,
        };
        if changed || p.mark.del.is_some() || p.mark.ins.is_some() {
            out.insert(path, change.old.clone());
        }
    }
    out
}

/// Saved properties of every body paragraph, for counter scans replaying Reject All. The pending
/// list map above intentionally includes only paragraphs whose list membership changed under the
/// *live* stylesheet; the style guard instead inspects `fmt_change.old` through the rejected
/// stylesheet. Those two observations can disagree about list membership. Rebuild the full saved
/// state for style-level scans, while still suppressing inserted paragraphs (Reject All removes
/// them) from the counter (#10126 local review).
fn rejected_state_overrides(s: &Session) -> BTreeMap<Path, ParaProps> {
    let mut out = BTreeMap::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let mut saved = p.props.fmt_change.as_ref()
            .map(|change| change.old.clone())
            .unwrap_or_else(|| p.props.clone());
        if p.mark.ins.is_some() {
            saved.numbering = Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });
        }
        out.insert(path, saved);
    }
    out
}

/// Paragraphs whose automatic numbering renders no visible marker at all. A list can bind a real
/// `num` whose counter renders empty — e.g. `upperRoman` with `start: 0` renders `roman(0) == ""`
/// for a `%1`-only template — so `automatic_numbering` alone would wrongly spare the paragraph from
/// cleanup and let it delete the paragraph's only (manual) number. Walk the body in document order
/// with the same counter progression the layout uses, and record the paths whose rendered label is
/// empty (#10126 current-head review). A generated marker can be a digit, a roman/letter, or a
/// symbol such as Chicago's `*`; the check compares the rendered label with the template's literal
/// text (the template with every `%N` removed): when they match, every placeholder rendered empty
/// and the manual prefix is the paragraph's only number. A literal-only template (no `%N`, e.g.
/// `RESPONSE:`) is left alone (#10126 current-head review, findings 4897904232 / 4897939126).
/// Whether a numbering template contains a `%N` counter placeholder.
fn has_placeholder(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    chars.iter().enumerate().any(|(i, c)| {
        *c == '%' && chars.get(i + 1).is_some_and(|n| n.to_digit(10).is_some_and(|d| (1..=9).contains(&d)))
    })
}

/// The literal part of a numbering template: the text with every `%N` placeholder removed. When
/// a rendered label equals this, all its counters rendered empty (#10126 review, finding
/// 4897939126).
fn template_literal(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && chars.get(i + 1).is_some_and(|n| n.to_digit(10).is_some_and(|d| (1..=9).contains(&d))) {
            i += 2;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// Paths in an automatic list whose visible number can change when a pending revision on an
/// earlier item is resolved. Cleanup must defer their manual prefixes until then: the counter
/// scan counts a track-deleted item, so a survivor's manual number can look redundant now yet be
/// the only number after the deletion is accepted; symmetrically, rejecting a pending inserted
/// item removes a counter that made the survivor's manual number look redundant. A pending
/// formatting change that adds an earlier paragraph to the same list has the same effect: rejecting
/// it drops that counter and can leave a later item unnumbered
/// (#10126 full-review finding 4900897058, review finding 4901352755, finding 4901885772).
/// The previous body paragraph in the same container as `path`, if any. Used to check
/// whether a tracked split tail would rejoin into a different list when Reject All
/// accepts the split (#10126 review).
fn prev_path_in_same_container(s: &Session, path: &Path) -> Option<Path> {
    let idx = s.doc.para_paths(StoryRef::Body).iter().position(|p| p == path)?;
    if idx == 0 { return None; }
    let prev = &s.doc.para_paths(StoryRef::Body)[idx - 1];
    if prev.parent() == path.parent() && prev.0.len() == path.0.len() {
        Some(prev.clone())
    } else {
        None
    }
}

fn list_paths_with_pending_deletion(s: &Session) -> BTreeSet<Path> {
    let mut affected = BTreeSet::new();
    // Per-`num` "a preceding item of this list has an unresolved revision" flag. A list restarts
    // on a section break, but tracking across the whole document is conservative and safe.
    let mut pending: BTreeMap<u32, bool> = BTreeMap::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let current = s.doc.styles.resolve_para(&p.props).numbering.filter(|n| n.num != 0);
        // The list Reject All would restore for this paragraph. A tracked "numbering off" stores
        // num: 0 in the live props but keeps the old list in fmt_change.old; skipping the paragraph
        // before reading that membership would let cleanup delete a later item's only manual
        // number even though rejecting the change restarts its counter (#10126 review).
        let restored = p.props.fmt_change.as_ref()
            .and_then(|change| s.doc.styles.resolve_para(&change.old).numbering.filter(|n| n.num != 0));
        let Some(n) = current else {
            if let Some(old) = restored {
                // A paragraph that is not in a list today can still be cleaned as a heading.
                // Rejecting its pending conversion puts it back in `old`, so a provisional
                // predecessor there can leave it unnumbered. Defer it before marking `old`
                // provisional itself (#10126 current-head review).
                if pending.get(&old.num).copied().unwrap_or(false) {
                    affected.insert(path.clone());
                }
                pending.insert(old.num, true);
            }
            continue;
        };
        // The candidate may be restored into a different list when its pending formatting
        // change is rejected. An unresolved predecessor in either state can leave its only
        // generated number empty, so check both lists; a confirmed standalone paragraph has
        // neither and stays eligible (#10126 current-head review).
        let had_pending = pending.get(&n.num).copied().unwrap_or(false)
            || restored.as_ref().is_some_and(|old| {
                old.num != n.num && pending.get(&old.num).copied().unwrap_or(false)
            });
        if had_pending {
            affected.insert(path.clone());
        }
        // A tracked formatting change that moves this paragraph into (or out of) the list makes
        // its counter provisional. `fmt_change.old` is the state Reject All restores; resolve it
        // the same way as the live props so a style-inherited list is compared fairly
        // (#10126 full-review finding 4901885772).
        let old_list = p.props.fmt_change.as_ref()
            .and_then(|change| s.doc.styles.resolve_para(&change.old).numbering.filter(|n| n.num != 0));
        // A tracked indent within the same list changes the rendered counter without changing the
        // list ID. Rejecting it restores the old level and can leave a later item's manual number
        // as its only number, so compare the effective level as well (#10126 review).
        let list_membership_pending = match old_list {
            Some(o) => o.num != n.num || o.level != n.level,
            // A change that drops the list entirely is also a pending membership change.
            None if p.props.fmt_change.is_some() => true,
            None => false,
        };
        if p.mark.del.is_some() || p.mark.ins.is_some() || list_membership_pending {
            pending.insert(n.num, true);
            // Moving from list A to list B makes BOTH counters provisional: rejecting the edit
            // returns this item to A and can restart a later A item at an empty number. Marking
            // only the current list leaves that later item's manual prefix eligible for cleanup
            // (#10126 review, finding 4903725497). Unrelated lists are untouched.
            if let Some(o) = old_list.filter(|o| o.num != n.num) {
                pending.insert(o.num, true);
            }
            // A tracked split tail (`mark.ins.is_some()`) rejoins the previous paragraph when
            // Reject All accepts the split. If the previous paragraph is in a different list
            // (or no list), the tail's list membership changes: rejecting the split drops the
            // tail from this list and can restart a later item's counter at empty. Mark the
            // previous paragraph's list as provisional too (#10126 review, finding 4855555221).
            if p.mark.ins.is_some() {
                if let Some(prev_path) = prev_path_in_same_container(s, &path) {
                    if let Some(prev_p) = s.doc.para(StoryRef::Body, &prev_path) {
                        if let Some(prev_num) = s.doc.styles.resolve_para(&prev_p.props).numbering.filter(|n| n.num != 0) {
                            if prev_num.num != n.num {
                                pending.insert(prev_num.num, true);
                            }
                        }
                    }
                }
            }
        }
    }
    affected
}

fn empty_rendered_number_paths(s: &Session) -> BTreeSet<Path> {
    empty_rendered_number_paths_with_styles(s, s.doc.styles.as_ref(), &BTreeMap::new())
}

/// Same scan as [`empty_rendered_number_paths`], but paragraphs listed in `overrides` are walked
/// with substituted properties (used to ask whether a pending conversion's *restored* body renders
/// a marker after every pending list edit is rejected).
fn empty_rendered_number_paths_with_overrides(
    s: &Session,
    overrides: &BTreeMap<Path, ParaProps>,
) -> BTreeSet<Path> {
    empty_rendered_number_paths_with_styles(s, s.doc.styles.as_ref(), overrides)
}

/// The same counter scan under an explicit stylesheet, so a style-level Reject All can be replayed
/// without cloning the whole session (#10126 19:25 review).
fn empty_rendered_number_paths_with_styles(
    s: &Session,
    styles: &wordcraft_doc::styles::StyleSheet,
    overrides: &BTreeMap<Path, ParaProps>,
) -> BTreeSet<Path> {
    // Build one definition index for the whole scan: a per-paragraph linear lookup of
    // nums/abstracts makes 5k paragraphs in 5k lists do tens of millions of id
    // comparisons. Layout uses the same indexed path (#10126 full-review finding
    // 4900552398).
    let numbering = wordcraft_doc::numbering::NumberingIndex::new(&s.doc.numbering);
    let mut counters = Counters::default();
    let mut empty = BTreeSet::new();
    let mut section_ended = false;
    for path in s.doc.para_paths(StoryRef::Body) {
        if std::mem::take(&mut section_ended) {
            counters.section_break(&s.doc.numbering);
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        section_ended = p.section.is_some();
        // Advance the counter for *every* effective list participant before deciding whether its
        // label is usable. A `none` level with an empty template renders nothing, so
        // `automatic_numbering` returns None for it — but layout still counts it and restarts the
        // deeper levels. Skipping it here predicts the wrong label for later paragraphs and lets
        // cleanup delete their only manual number (#10126 round-2 review; reset at
        // crates/doc/src/numbering.rs). Paragraphs with a literal template keep a non-empty label
        // and stay out of `empty`; non-participants have no numbering and are skipped entirely.
        let resolved = overrides.get(&path)
            .map(|props| styles.resolve_para(props))
            .unwrap_or_else(|| styles.resolve_para(&p.props));
        let Some(n) = resolved.numbering else { continue };
        if n.num == 0 {
            continue;
        }
        // A native JSON list can keep a Decimal `%1.` level override with no abstract definition.
        // `Numbering::level` sees the override so `automatic_numbering` treats the paragraph as
        // numbered, but `Counters::next_label_indexed` needs the abstract definition and yields no
        // label — layout draws nothing. Record it as empty rather than skipping, or cleanup treats
        // the absence from `empty_numbers` as proof of a generated label and strips the only
        // visible manual number (#10126 review, finding 4901418327).
        if numbering.level(n.num, n.level).is_none() {
            if s.doc.numbering.level(n.num, n.level).is_some() {
                empty.insert(path.clone());
            }
            continue;
        }
        let Some((label, def)) = counters.next_label_indexed(&numbering, n.num, n.level) else {
            empty.insert(path.clone());
            continue;
        };
        if def.format == NumFormat::Bullet {
            continue;
        }
        // A label equals the template's literal text only when every `%N` placeholder rendered
        // empty. That covers the Roman start-0 case (`%1` -> "", `%1.` -> ".") while keeping
        // generated symbols like Chicago's `*` and literal templates like `RESPONSE:` out.
        // Both scans must use the same 64-character prefix the renderer expands
        // (`render_label` take(MAX_LEVEL_TEXT), numbering.rs): native JSON loading can preserve a
        // template longer than 64 characters, and comparing the untruncated literal against the
        // truncated rendered label misclassifies the paragraph as non-empty (#10126 review,
        // finding 4898000346).
        let rendered: String = def.text.chars().take(64).collect();
        if has_placeholder(&rendered) && label == template_literal(&rendered) {
            empty.insert(path);
        }
    }
    empty
}

/// The ranges a tracked deletion will physically remove because the author inserted them. Runs
/// marked deleted are kept in the document, so they must not move the selection (#10126 review).
fn own_insertion_ranges(s: &Session, from: &Pos, to: &Pos) -> Vec<(Path, usize, usize)> {
    let mut out = Vec::new();
    for path in s.doc.paths_between(from, to) {
        let Some(p) = s.doc.para(from.story, &path) else { continue };
        let start = if path == from.path { from.off } else { 0 };
        let end = if path == to.path { to.off } else { p.len() };
        for (r, c) in p.run_ranges() {
            if r.end <= start || r.start >= end || c.del.is_some() {
                continue;
            }
            let own = c
                .ins
                .and_then(|i| s.doc.revisions.get(i as usize))
                .is_some_and(|rv| rv.author.as_str() == s.author.as_str());
            if own {
                out.push((path.clone(), r.start.max(start), r.end.min(end)));
            }
        }
    }
    out
}

/// Move an endpoint across bytes that were physically removed; an endpoint inside such a run
/// lands at its start, as it does after an ordinary deletion.
fn remap_removed_position(mut pos: Pos, story: StoryRef, removed: &[(Path, usize, usize)]) -> Pos {
    if pos.story != story {
        return pos;
    }
    // `removed` holds original-offset ranges. Apply them from the end so each shift uses the
    // original offsets of the range being applied; going forward would compare an already-shifted
    // offset against a later range's original start (#10126 review).
    for (path, start, end) in removed.iter().rev() {
        if &pos.path == path {
            if pos.off > *end {
                pos.off -= end - start;
            } else if pos.off > *start {
                pos.off = *start;
            }
        }
    }
    pos
}

/// True when `paths[idx]` is laid out on the previous paragraph's last line because that
/// paragraph's mark is hidden (Show Hidden off): layout `place_para_joined` counts the paragraph's
/// list number but does not draw it. A manual number prefix is then the only visible number and
/// must not be cleaned (#10126 review, finding 4854787187).
fn joined_after_hidden_mark(s: &Session, paths: &[wordcraft_doc::Path], idx: usize) -> bool {
    if idx == 0 {
        return false;
    }
    let (path, prev_path) = (&paths[idx], &paths[idx - 1]);
    if prev_path.parent() != path.parent() || prev_path.0.len() != path.0.len() {
        return false;
    }
    // With Show Hidden on the paragraph is not joined: its own label is drawn.
    if s.view.marks || s.prefs.marks.hidden {
        return false;
    }
    let Some(prev) = s.doc.para(StoryRef::Body, prev_path) else { return false };
    // Layout's `mark_hidden`: the previous paragraph's mark resolves to hidden.
    let mark_hidden = prev.section.is_none()
        && s.doc.styles.resolve_char_in(prev.props.style.as_deref(), None, &prev.mark).hidden;
    if !mark_hidden {
        return false;
    }
    // Layout's `goes_on` guard on the continuing paragraph.
    let Some(cur) = s.doc.para(StoryRef::Body, path) else { return false };
    cur.section.is_none()
        && !s.doc.styles.resolve_para(&cur.props).page_break_before
        && !s.doc.styles.resolve_para(&cur.props).bidi
}

fn clean_manual_numbering(s: &mut Session, _v: &Value) -> CmdResult {
    let mut forms = form_counts();
    let mut cleaned = 0u64;
    let mut checked = 0u64;
    let mut skipped = 0u64;

    let paths = s.doc.para_paths(StoryRef::Body);
    let field_paths = field_path_set(s);
    // A real `num` can render no visible label (e.g. upperRoman starting at 0). Such a paragraph
    // has no generated number to protect, so its manual prefix must still be cleanable (#10126
    // current-head review). Compute once in document order, like the layout does.
    let empty_numbers = empty_rendered_number_paths(s);
    // Pre-change props of every pending list edit, computed once: each conversion guard replays
    // the counter scan with these + the candidate substituted, so recomputing per candidate would
    // make a document of N pending conversions do N full-body scans (#10126 review).
    let pending_overrides = pending_list_reject_overrides(s);
    // Defer manual-number cleanup for list items whose visible number can change when a pending
    // paragraph deletion is accepted, so accepting it cannot leave a survivor unnumbered
    // (#10126 full-review finding 4900897058).
    let affected_by_deletion = list_paths_with_pending_deletion(s);
    let rejected_sheet = rejected_stylesheet(s);
    // A style-level Reject All can leave a NumRef that renders no marker. Replay the same counter
    // scan under the rejected stylesheet with the saved state of EVERY paragraph; using the
    // pending-list overrides here would resolve live props where the guard inspects saved props
    // (#10126 local review).
    let rejected_overrides = rejected_state_overrides(s);
    let rejected_empty_numbers = empty_rendered_number_paths_with_styles(
        s,
        &rejected_sheet,
        &rejected_overrides,
    );
    let mut spans: Vec<(Pos, Pos, u8)> = Vec::new();
    for (idx, path) in paths.iter().enumerate() {
        let path = path.clone();
        if skip_para(s, &path, &field_paths) {
            skipped += 1;
            continue;
        }
        // A tracked split inserts the paragraph mark before this tail. Rejecting the split
        // rejoins the tail to preceding text, so removing its manual number here cannot be undone
        // by Reject All. Defer the tail; ordinary standalone headings stay eligible
        // (#10126 current-head review).
        let rejoins_previous = idx > 0
            // `para_paths` flattens tables into the same document-order list. Rejecting a split
            // only joins siblings in one container (`join_next_para` requires the very next
            // block), so a preceding cell paragraph cannot rejoin a body heading. Requiring the
            // same parent prefix keeps genuine same-container splits deferred (#10126 review).
            && paths[idx - 1].parent() == path.parent()
            && paths[idx - 1].0.len() == path.0.len()
            && s.doc.para(StoryRef::Body, &paths[idx - 1])
                .is_some_and(|prev| prev.mark.ins.is_some() && !prev.text.is_empty())
            && s.doc.para(StoryRef::Body, &path).is_some_and(|tail| !tail.text.is_empty());
        if rejoins_previous {
            skipped += 1;
            continue;
        }
        if affected_by_deletion.contains(&path) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let auto = resolved_numbering_is_automatic(s, p) && !empty_numbers.contains(&path);
        if !is_heading(s, p) && !auto {
            continue;
        }
        // A paragraph joined to the previous one through a hidden paragraph mark (Show Hidden off)
        // has its generated list label counted but not drawn (layout `place_para_joined`). The
        // manual prefix is then the only visible number and must be kept (#10126 review, finding
        // 4854787187). Apply this to eligible headings as well as numbered body paragraphs: an
        // unnumbered heading on a hidden-mark line (`See ` + `1.1 Scope`) must also be protected
        // (#10126 review, finding 4855555221).
        if (auto || is_heading(s, p)) && joined_after_hidden_mark(s, &paths, idx) {
            skipped += 1;
            continue;
        }
        // A pending heading conversion can make today's Heading2 look eligible while Reject All
        // would restore unnumbered body text and leave the prefix gone. Defer that paragraph;
        // a confirmed heading (no pending change) still gets cleaned (#10126 finding 4901885774).
        if pending_conversion_leaves_unnumbered_body(s, &path, p, &pending_overrides)
            || style_revision_leaves_unnumbered_body(s, &path, p, &rejected_sheet, &rejected_empty_numbers)
        {
            skipped += 1;
            continue;
        }
        checked += 1;
        // Only live text identifies a prefix: tracked-deleted digits were already accepted away.
        let Some((prefix, end, live_len)) = live_prefix(s, p) else { continue };
        // The whole-paragraph guard compares the live prefix length with the live text length.
        // `end` is a stored offset and grows past `live_len` when tracked-deleted text precedes
        // the surviving suffix: `1.x1 S` (x deleted) has live text `1.1 S`, a four-byte live
        // prefix and a stored endpoint of five. Comparing `end` would skip it although `S`
        // remains (#10126 review). `end` stays the deletion span's stored endpoint below.
        if prefix.bytes == 0 || prefix.bytes >= live_len {
            continue;
        }
        // Do not delete hidden text the prefix parser skipped over (#10126 review).
        if prefix_span_crosses_hidden(s, p, end) {
            skipped += 1;
            continue;
        }
        // With tracking off, deleting the span would physically remove pending tracked
        // deletions (`del` runs) that Reject All can no longer restore (#10131 review).
        if !s.doc.settings.track_changes && prefix_span_crosses_pending_deletion(p, end) {
            skipped += 1;
            continue;
        }
        spans.push((
            Pos { story: StoryRef::Body, path: path.clone(), off: 0 },
            Pos { story: StoryRef::Body, path, off: end },
            prefix.form,
        ));
    }
    // One control scan for the whole batch instead of one per paragraph.
    crate::cmd::controls::check_deletions(s, StoryRef::Body, spans.iter().map(|(a, b, _)| (a, b)))?;
    for (from, to, form) in spans {
        if s.doc.settings.track_changes && !crate::cmd::track_delete_would_change(s, &from, &to) {
            continue;
        }
        if s.doc.settings.track_changes {
            let removed = own_insertion_ranges(s, &from, &to);
            crate::cmd::track_delete(s, &from, &to)?;
            // The author's own insertion is gone now; a caret after it still points at the same
            // letter only when it moves back by the bytes removed. Runs merely marked deleted
            // are still there, so their bytes never shift an endpoint.
            s.sel.anchor = remap_removed_position(s.sel.anchor.clone(), StoryRef::Body, &removed);
            s.sel.focus = remap_removed_position(s.sel.focus.clone(), StoryRef::Body, &removed);
            s.clamp_selection();
        } else {
            s.doc.delete_range(&from, &to)?;
        }
        cleaned += 1;
        bump(&mut forms, form);
    }

    s.status = format!("Manual numbering cleaned: {cleaned} paragraphs");
    Ok(json!({"cleaned": cleaned, "checked": checked, "skipped": skipped, "forms": forms}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock, Document, Path, RevisionKind, Style, StyleKind};

    fn session(text: &str) -> Session {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": text})).unwrap();
        s
    }

    fn texts(s: &Session) -> Vec<String> {
        s.doc
            .para_paths(StoryRef::Body)
            .into_iter()
            .filter_map(|p| s.doc.para(StoryRef::Body, &p).map(|p| p.text.clone()))
            .collect()
    }

    fn style(s: &Session, i: usize) -> String {
        s.doc.styles.resolve_para(&s.doc.para(StoryRef::Body, &Path::top(i)).unwrap().props).style
    }

    #[test]
    fn parses_all_document_number_forms() {
        let cases = [
            ("第一章 概述", Some(1), 1),
            ("第一部分 总则", Some(1), 1),
            ("第三节 范围", Some(2), 2),
            ("（一）总体要求", Some(2), 3),
            ("(1) 范围", Some(3), 4),
            ("十一、总体要求", Some(1), 5),
            ("1.1 范围", Some(2), 6),
            ("1.1.1 细节", Some(3), 7),
            ("1.1.1.1 细节", Some(4), 8),
            ("1、普通编号", None, 14),
            ("3. 普通编号", None, 14),
        ];
        for (text, level, form) in cases {
            let p = parse_prefix(text).unwrap_or_else(|| panic!("no prefix in {text:?}"));
            assert_eq!(p.level, level, "level for {text:?}");
            assert_eq!(p.form, form, "form for {text:?}");
            assert!(text.get(p.bytes..).is_some(), "prefix byte length must land on a char boundary: {text:?}");
        }
        assert!(parse_prefix("正文内容").is_none());
        assert!(parse_prefix("2026 年计划").is_none());
        assert!(parse_prefix("1.1.100 Scope").is_some(), "three-digit components are supported");
        assert!(parse_prefix("1.1.1000 Scope").is_none(), "an incomplete dotted component must not be trimmed");
        // A dotted number must end at a title boundary, not inside a decimal value (#10126 review).
        assert!(parse_prefix("1.1% growth").is_none(), "a percentage is not a manual heading number");
        assert!(parse_prefix("1.1％ 增长").is_none(), "a full-width percent is not a heading number either");
        // Optional spacing must not smuggle a value suffix past the title-boundary check; every
        // prefix form shares the same make() guard (#10126 review).
        assert!(parse_prefix("1.1 % growth").is_none(), "a spaced percent is a value, not a title");
        assert!(parse_prefix("1.1 ％ 增长").is_none(), "a spaced full-width percent is a value too");
        assert!(parse_prefix("1.1 \u{202f}% growth").is_none(), "narrow no-break space still precedes a value");
        assert!(parse_prefix("1.1\u{202f}% growth").is_none(), "a bare narrow no-break space is spacing too");
        assert!(parse_prefix("1.1 \u{202f}Scope").is_some(), "narrow no-break space before a title is still a heading");
        assert!(parse_prefix("1.1 ‰ growth").is_none(), "a per-mille value is not a heading number");
        assert!(parse_prefix("1. % growth").is_none(), "the single-number form has the same guard");
        assert!(parse_prefix("第1章 % 概述").is_none(), "chapter prefixes share the percent guard");
        // A degree sign only guards a measurement-capable dotted number. An explicit chapter token
        // followed by a degree-led title stays a heading (#10126 review, finding 4901302160).
        assert!(parse_prefix("第一章 °C and °F conversion").is_some(), "a chapter token is not a measurement centre");
        assert!(parse_prefix("1.25 °C tolerance").is_none(), "a dotted number still keeps its degree value");
        assert!(parse_prefix("1.1Scope").is_none(), "a Latin letter is not a title boundary");
        assert!(parse_prefix("1.1 Scope").is_some(), "a Latin word after a space still starts a title");
        assert!(parse_prefix("1.1 范围").is_some(), "whitespace still starts a titled heading");
        assert!(parse_prefix("1.1范围").is_some(), "a CJK ideograph still starts a titled heading");
        // A single `1.` also needs a title boundary: `1.txt release notes` is a filename, not a
        // numbered heading, and stripping `1.` would corrupt the title (#10126 review).
        assert!(parse_prefix("1.txt release notes").is_none(), "a filename is not a numbered heading");
        assert!(parse_prefix("1. Release notes").is_some(), "a space still starts a single-number heading");
        assert!(parse_prefix("1、普通编号").is_some(), "the 、 form stays valid");
        // An uncertainty expression continues a measurement, so `1.25` is not a heading prefix
        // when followed by `± 0.03`; the central value must survive cleanup (#10126 post-push).
        assert!(parse_prefix("1.25 ± 0.03 mm tolerance").is_none(), "± uncertainty is not a heading number");
        assert!(parse_prefix("1.25±0.03 mm").is_none(), "a tight ± uncertainty is not a heading number");
        assert!(parse_prefix("1.25 − 0.03 mm").is_none(), "a minus uncertainty is not a heading number");
        // Typographic dashes introduce a numeric range, so `1.25` is the first value of a
        // measurement and must survive cleanup (#10126 full-review finding 4898989692).
        assert!(parse_prefix("1.25 – 1.50 mm tolerance").is_none(), "en dash range keeps the central value");
        assert!(parse_prefix("1.25—1.50 mm").is_none(), "em dash range keeps the central value");
        assert!(parse_prefix("1.25 Scope").is_some(), "a real title after the number still works");
        // A degree-unit suffix continues the measurement: `1.25 °C tolerance` is not a heading
        // number (#10126 full-review finding 4900897055), while `1.25 Scope` remains one.
        assert!(parse_prefix("1.25 °C tolerance").is_none(), "a degree value keeps its numeric prefix");
        assert!(parse_prefix("1.25 °F tolerance").is_none(), "Fahrenheit is a degree value too");
        assert!(parse_prefix("1.25 – Results").is_some(), "an en dash without a numeric value still starts a titled section");
        // A 3+ component section number is not a measurement centre: the en-dash guard must not
        // reject it (#10126 full-review finding 4899241040).
        assert!(parse_prefix("1.2.3 – 2026 Results").is_some(), "a multi-component section number keeps its prefix");
        // A trailing period is a section separator, not a measurement decimal point: the dash-
        // and-digit guard must stay off so `1.2. – 2026 Results` keeps its prefix vote, while
        // a genuine two-component measurement remains protected (#10126 finding 4902445279).
        assert!(parse_prefix("1.2. – 2026 Results").is_some(), "a section prefix with a trailing period keeps its vote");
        assert!(parse_prefix("1.25 – 1.50 mm tolerance").is_none(), "a real measurement range stays protected");
        // ASCII `+/-` is the same uncertainty expression as `±` and must keep the central value
        // from being stripped by cleanup (#10126 round-4 review, finding 4896963611).
        assert!(parse_prefix("1.25 +/- .03 mm tolerance").is_none(), "ASCII +/- uncertainty is not a heading number");
        assert!(parse_prefix("1.25 +/- 0.03 mm tolerance").is_none(), "ASCII +/- with a full value is not a heading number");
        assert!(parse_prefix("1.25 ± .03 mm tolerance").is_none(), "a leading-zero uncertainty value is still a measurement");
        assert!(parse_prefix("第一章 - 2026 Results").is_some(), "a chapter title may start with a dash and a digit");
        // A `、` prefix introduces a title, never a measurement: a dash-led title after it must
        // still be recognised, while the uncertainty check stays on for dotted values (#10126
        // current-head review).
        assert!(parse_prefix("1、 - 2026 Results").is_some(), "a dash-led title after 、 stays a heading");
        assert!(parse_prefix("1、 - 0.03 mm tolerance").is_some(), "、 with a decimal-looking title is still a heading");
        assert!(parse_prefix("1.25 ± 0.03 mm tolerance").is_none(), "the dotted uncertainty check stays on");
        // The single `1.` form shares the `、` rule: only two-component decimals can be a
        // measurement centre, so a dash-led title after `1.` must keep its prefix vote
        // (#10126 current-head review). The title-boundary check still rejects `1.txt`, and the
        // real range guard still protects `1.25 – 1.50 mm`.
        assert!(parse_prefix("1. - 2026 Results").is_some(), "a dash-led title after 1. stays a heading");
        assert!(parse_prefix("1. - 0.03 mm tolerance").is_some(), "1. with a decimal-looking title is still a heading");
        assert!(parse_prefix("1.txt release notes").is_none(), "1. still needs a title boundary");
        assert!(parse_prefix("1.25 – 1.50 mm tolerance").is_none(), "a real dotted range stays protected");
    }

    #[test]
    fn applies_heading_styles_by_manual_number() {
        let mut s = session("第一章 概述\n1.1 范围\n1.1.1 细节\n正文内容\n1、普通编号");
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["newHeadings"], json!(3), "{r}");
        // VBA v1.4: no paragraph is ever demoted to body text any more.
        assert_eq!(r["setBody"], json!(0), "{r}");
        assert_eq!([style(&s, 0), style(&s, 1), style(&s, 2)], ["Heading1", "Heading2", "Heading3"]);
        assert_eq!(style(&s, 3), "Normal");
        assert_eq!(style(&s, 4), "Normal");

        let again = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(again["unchanged"], json!(5), "{again}");
        assert_eq!(again["setBody"], json!(0), "{again}");
        assert_eq!(again["newHeadings"], json!(0), "{again}");
    }

    #[test]
    fn corrects_an_existing_heading_level_and_uses_existing_styles() {
        let mut s = session("第一章 概述\n1.1 范围\n正文内容");
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        let before: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();

        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["releveled"], json!(1), "{r}");
        assert_eq!(style(&s, 1), "Heading2");
        let after: Vec<String> = s.doc.styles.styles.iter().map(|st| st.id.clone()).collect();
        assert_eq!(before, after, "no style was created");
    }

    #[test]
    fn cleanup_strips_the_live_prefix_before_a_tracked_deleted_char() {
        // `1.x1 S` with `x` tracked deleted has live text `1.1 S`: a four-byte live prefix but a
        // five-byte stored endpoint. The whole-paragraph guard must compare the live prefix to
        // the live text, not the stored endpoint to it, so `S` survives and the prefix is removed
        // (#10126 review, finding 4897526039).
        let mut s = session("1.x1 S");
        if let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(&mut s.doc.body[0]) {
            p.props.style = Some("Heading2".into());
            p.runs.clear();
            p.runs.push(wordcraft_doc::para::Run { len: 2, props: wordcraft_doc::props::CharProps::default() }); // "1."
            p.runs.push(wordcraft_doc::para::Run { len: 1, props: wordcraft_doc::props::CharProps { del: Some(1), ..Default::default() } }); // "x"
            p.runs.push(wordcraft_doc::para::Run { len: 3, props: wordcraft_doc::props::CharProps::default() }); // "1 S"
        }
        s.doc.settings.track_changes = true;
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "the prefix before the deleted char is removed: {r}");
        assert!(texts(&s)[0].ends_with('S'), "the live suffix must remain: {:?}", texts(&s));
        assert!(texts(&s)[0].contains('x'), "the tracked-deleted char stays stored: {:?}", texts(&s));
    }

    #[test]
    fn tracked_prefix_removal_keeps_the_text_until_accepted() {
        let mut s = session("1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["1.1 Scope"], "a tracked deletion keeps the prefix visible");
        assert!(s.doc.revisions.iter().any(|r| r.kind == RevisionKind::Delete), "the prefix must be a deletion revision");
        s.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(texts(&s), ["Scope"], "accepting removes the prefix");
    }

    #[test]
    fn cleaning_keeps_a_spaced_percentage_value() {
        // The exact false positive from #10126: old code accepted `1.1 ` because the space passed
        // the title-boundary check, then removed it and left `% growth` behind.
        let mut s = session("1.1 % growth\n1.1 Scope\n1.1 \u{202f}% growth");
        for i in 0..3 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["1.1 % growth", "Scope", "1.1 \u{202f}% growth"], "only the real manual number is removed");
    }

    #[test]
    fn cleanup_defers_a_prefix_under_a_pending_heading_conversion() {
        // Normal `1.1 Scope` gets Heading2 with Track Changes + Track Formatting on, so a pending
        // formatting revision records the old Normal body state. Cleanup must not use today's
        // Heading2 to authorize deleting `1.1 `: Reject All would restore unnumbered body text
        // but cannot restore the prefix. A confirmed heading stays eligible
        // (#10126 full-review finding 4901885774).
        let mut s = session("1.1 Scope\n1.1 Outline");
        // Second paragraph is a confirmed heading (applied before tracking was on).
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        // First paragraph gets a tracked heading conversion (pending format change).
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("review.trackingOptions", &json!({"trackFormatting": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        assert!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.fmt_change.is_some());
        assert!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().props.fmt_change.is_none());
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "only the confirmed heading is cleaned: {r}");
        assert_eq!(texts(&s), ["1.1 Scope", "Outline"], "the pending conversion keeps its prefix");
        // Reject All restores Normal; the kept prefix is now the paragraph's only number.
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(texts(&s)[0], "1.1 Scope", "the prefix survived the rejected conversion");
    }

    #[test]
    fn cleanup_respects_an_explicit_body_text_outline_override() {
        // Applying Heading2 then explicitly setting outline level 9 (Body Text) removes the
        // paragraph from the outline; cleanup must not fall back to the Heading2 name and delete
        // its only number. An ordinary Heading2 stays eligible (#10126 current-head review).
        let mut s = session("1.1 Scope\n1.1 Outline");
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.outline_level = Some(9);
        assert_eq!(style(&s, 0), "Heading2");
        assert_eq!(style(&s, 1), "Heading2", "the style name stays; only the outline is overridden");

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["Scope", "1.1 Outline"], "only the ordinary heading's prefix is removed");
    }

    #[test]
    fn cleanup_respects_a_body_text_outline_level_set_on_the_style() {
        // Same demotion as above, but via the style's own outline level (as `styles.modify`
        // writes it) rather than a paragraph-level override. The resolver filters level 9 out,
        // so the name heuristic alone would re-classify the paragraph as a Heading2 and delete
        // its only number (#10126 review, finding 4901569346).
        let mut s = session("1.1 Scope\n1.1 Outline");
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        // Hand paragraph 0 a distinct style so only it is demoted; paragraph 1 stays a heading.
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("DemotedHeading2".into());
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "DemotedHeading2".into(), name: "Heading 2".into(), kind: StyleKind::Paragraph,
                based_on: Some("Heading2".into()),
                para: ParaProps { outline_level: Some(9), ..Default::default() },
                ..Default::default()
            });
        }
        assert_eq!(style(&s, 0), "DemotedHeading2");
        assert_eq!(style(&s, 1), "Heading2");

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["1.1 Scope", "Outline"],
            "the style-demoted paragraph keeps its number; the real Heading2 is cleaned");
    }

    #[test]
    fn cleanup_keeps_a_manual_prefix_when_the_list_renders_no_number() {
        // A real `upperRoman` list starting at 0 renders `roman(0) == ""` for a `%1` template and
        // `"."` for a `%1.` template, so the paragraph has no generated number: its manual `1.1 `
        // is the only number and cleanup must keep it. A start-1 list renders `I` / `I.`, so its
        // `1.1 ` is redundant and is removed (#10126 current-head review, finding 4897904232).
        for template in ["%1", "%1."] {
            let mut s = session("1.1 Zero\n1.1 One");
            let zero = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": template, "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
            let one = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": template, "start": 1}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
            for (i, num) in [zero, one].into_iter().enumerate() {
                s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            }
            // Both are Normal with a real list; the start-0 list has no visible number (empty or
            // a lone period), so its manual prefix must be kept. The start-1 list renders `I` (or
            // `I.`), so its `1.1 ` is a redundant manual number that cleanup removes.
            let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
            assert_eq!(r["cleaned"], json!(1), "template {template:?}: {r}");
            assert_eq!(texts(&s), ["1.1 Zero", "One"], "template {template:?}: keep the prefix whose list renders no number");
        }
    }

    #[test]
    fn cleanup_keeps_the_manual_number_when_a_joined_paragraphs_label_is_not_drawn() {
        // The paragraph after a hidden paragraph mark continues on the previous paragraph's
        // line: layout counts its automatic list number but does not draw it (place_para_joined).
        // The manual `1.1 ` is then the only visible number and must stay (#10126 review, finding
        // 4854787187).
        let mut s = session("See\n1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1.", "start": 1}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.hidden = Some(true);
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the joined paragraph keeps its manual number: {r}");
        assert_eq!(texts(&s), ["See", "1.1 Scope"], "the manual prefix is the only visible number");
        // With Show Hidden on the paragraph is not joined: its generated label is drawn, so the
        // redundant manual prefix is cleaned.
        s.view.marks = true;
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["See", "Scope"]);
    }

    #[test]
    fn cleanup_clamps_a_long_template_to_the_renderer_limit_before_the_empty_check() {
        // Native JSON loading preserves templates longer than 64 characters, but `render_label`
        // expands only the first 64 (`MAX_LEVEL_TEXT`, numbering.rs). A `upperRoman` list starting
        // at 0 with `%1` followed by 63 periods renders 62 periods; the literal of the untruncated
        // template would be 63 periods and fail the empty-label comparison, so cleanup would strip
        // the paragraph's only (`1.1 `) number (#10126 review, finding 4898000346).
        let template = format!("%1{}", ".".repeat(63));
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        // Simulate a native-loaded long template by injecting the full text into the level
        // override (list.define itself clamps to 64).
        let numbering = std::sync::Arc::make_mut(&mut s.doc.numbering);
        if let Some(n) = numbering.nums.iter_mut().find(|n| n.id == num) {
            n.level_overrides.push((0, wordcraft_doc::numbering::Level { format: wordcraft_doc::section::NumFormat::UpperRoman, text: template, start: 0, ..Default::default() }));
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the long template renders no number, so the manual prefix is not redundant: {r}");
        assert_eq!(texts(&s), ["1.1 Scope"], "the manual prefix must be kept");
    }

    #[test]
    fn cleanup_removes_a_prefix_when_the_list_generates_a_symbol() {
        // A Chicago `%1` list starting at 1 renders `*` — a generated marker, not empty. The
        // manual `1.1 ` is redundant and cleanup must remove it; the empty-number exemption is
        // only for lists whose placeholders actually render nothing (#10126 review, finding
        // 4897939126).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "chicago", "text": "%1", "start": 1}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "the generated `*` makes the manual prefix redundant: {r}");
        assert_eq!(texts(&s), ["Scope"], "the manual prefix is removed");
    }

    #[test]
    fn prefix_removal_respects_a_control_started_in_the_previous_paragraph() {
        let mut s = session("before\n1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let mut control = ContentControl::new(ControlKind::RichText);
        control.lock = ControlLock::SdtContentLocked;
        let plain = wordcraft_doc::props::CharProps::default();
        let start = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        let at = start.len();
        start.insert_object(at, InlineObject::ControlStart { control: Box::new(control) }, &plain).unwrap();
        let end_para = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        let at = end_para.len();
        end_para.insert_object(at, InlineObject::ControlEnd, &plain).unwrap();

        let err = s.run("tools.cleanManualNumbering", &json!({})).unwrap_err().to_string();
        assert!(err.contains("content control") || err.contains("locked"), "{err}");
        assert!(texts(&s)[1].contains("1.1 Scope"), "the locked prefix was not removed");
    }

    #[test]
    fn cleans_manual_numbers_only_from_headings_and_numbered_paragraphs() {
        let mut s = session("第一章 概述\n第一章 已有标题\n普通 1、正文\n第三节 范围\n正文结尾");
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading1", &json!({})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 3, "off": 0}, "focus": {"block": 3, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["checked"], json!(2), "{r}");
        assert_eq!(r["cleaned"], json!(2), "{r}");
        assert_eq!(
            texts(&s),
            ["第一章 概述", "已有标题", "普通 1、正文", "范围", "正文结尾"],
            "body numbering and non-heading text must be left alone"
        );
        assert_eq!(style(&s, 1), "Heading1");
        assert_eq!(style(&s, 3), "Heading2");
    }

    #[test]
    fn skips_tables_fields_and_toc_paragraphs() {
        let mut s = session("第一章 正文\n第一章 目录\n");
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("TOC1".into());
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["skipped"], json!(1), "{r}");
        assert_eq!(style(&s, 0), "Heading1");
        assert_eq!(style(&s, 1), "TOC1");
        assert!(super::skip_para(&s, &Path::top(1), &BTreeSet::new()));
    }

    #[test]
    fn multi_paragraph_range_fields_are_skipped_by_apply_and_cleanup() {
        // The markers sit in their own paragraphs; the interior `1.1 Scope` is marker-free AND
        // heading-styled (cleanup-eligible), so the skip assertions now fail if field protection
        // is broken. A marker-free eligible paragraph outside the field is the control (#10126
        // current-head review).
        let mut s = session("Field start\n1.1 Scope\nField end\n1.1 Outside");
        let c = wordcraft_doc::props::CharProps::default();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(
            0,
            InlineObject::FieldStart { instr: "REF X".into(), locked: false, dirty: false },
            &c,
        ).unwrap();
        let end = s.doc.para(StoryRef::Body, &Path::top(2)).unwrap().len();
        s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().insert_object(end, InlineObject::FieldEnd, &c).unwrap();
        // Apply first, with every paragraph still Normal: the field-covered marker paragraphs and
        // the interior paragraph are skipped, while the marker-free control outside is promoted.
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["skipped"], json!(3), "{r}");
        assert_eq!(style(&s, 1), "Normal", "a paragraph inside a range field must not be promoted");
        assert_eq!(style(&s, 3), "Heading2", "the marker-free control outside the field is still promoted");

        // Now make the interior paragraph cleanup-eligible by heading style directly, so cleanup
        // would remove its prefix if field protection were broken. The outside control is already
        // a heading and a real cleanup that must proceed.
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading2".into());
        let r2 = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r2["cleaned"], json!(1), "{r2}");
        assert_eq!(r2["skipped"], json!(3), "{r2}");
        assert!(texts(&s)[1].contains("1.1 Scope"), "cleanup must not delete an in-field heading's prefix");
        assert_eq!(texts(&s)[3], "Outside", "the marker-free control outside the field is cleaned");
    }

    fn cover_style_session() -> Session {
        let mut s = session("目录\n第一章 概述\n封面副标题\n正文内容");
        // A custom "封面标题" style on the first paragraph, no outline level, no number prefix.
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(Style {
            id: "CoverTitle".into(),
            name: "封面标题".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("CoverTitle".into());
        s
    }

    #[test]
    fn cover_title_style_is_never_demoted_to_body() {
        let mut s = cover_style_session();
        let r = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(r["setBody"], json!(0), "{r}");
        assert_eq!(style(&s, 0), "CoverTitle", "封面标题 must keep its style");
        assert_eq!(style(&s, 1), "Heading1", "numbered chapter still gets a heading");
        assert_eq!(style(&s, 2), "Normal");
        // "封面标题" contains 标题: VBA InStr says it is a heading-style paragraph, so it is left alone.
        assert!(super::is_heading(&s, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()));
    }

    #[test]
    fn preview_lists_used_styles_with_suggestions_and_can_force_a_mapping() {
        let mut s = cover_style_session();
        let styles_before = s.doc.styles.styles.len();
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let rows = r["styles"].as_array().unwrap();
        let find = |id: &str| rows.iter().find(|x| x["id"] == id).cloned().expect("style row");
        assert_eq!(find("CoverTitle")["suggested"], json!("keep"), "{r}");
        assert_eq!(find("CoverTitle")["reason"], json!("keep"), "{r}");
        // Normal is a mixed style (only 1 of 3 paragraphs numbered) so it stays on "keep".
        assert_eq!(find("Normal")["count"], json!(3), "{r}");
        assert_eq!(find("Normal")["suggested"], json!("keep"), "{r}");
        assert_eq!(s.doc.styles.styles.len(), styles_before, "preview must not add styles");

        // User forces 封面标题 → 标题1 only for that style; the Normal row keeps its previewed
        // `keep` treatment so a numbered Chinese body paragraph is not silently promoted.
        let map = json!({"map": [
            {"styleId": "CoverTitle", "target": "h1"},
            {"styleId": "Normal", "target": "keep"}
        ]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "explicit mapping wins");
        assert_eq!(style(&s, 1), "Normal", "an explicit keep row keeps the numbered Normal paragraph");
        assert_eq!(style(&s, 2), "Normal", "other styles are untouched");
    }

    #[test]
    fn preview_does_not_preselect_a_heading_for_mixed_normal_text() {
        let mut s = session("第一章 Overview\n第二章 Methods\nOrdinary body text");
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Normal").cloned().expect("Normal row");
        assert_eq!(row["count"], json!(3), "{r}");
        assert_eq!(row["suggested"], json!("keep"), "an unnumbered body paragraph must block the default mapping");
    }

    #[test]
    fn apply_rejects_a_stale_preview_stamp() {
        // A mapping dialog reads the document once when it opens. If an edit lands while it is
        // open, Apply must refuse instead of changing an unreviewed style through prefix
        // inference (#10126 full-review finding 4898989721).
        let map = json!([{"styleId": "Normal", "target": "h1"}]);

        // Matching stamp applies normally.
        let mut s = session("1.1 Scope");
        let preview = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let doc_id = preview["docId"].as_u64().unwrap();
        let rev = preview["docRev"].as_u64().unwrap();
        let stamped = json!({"map": map.clone(), "expectedDocId": doc_id, "expectedRev": rev});
        s.run("tools.applyHeadingStyles", &stamped).unwrap();
        assert_eq!(style(&s, 0), "Heading1");

        // A stale revision is rejected before any write. `para.heading2` edits in place
        // (bumping rev without replacing the document), isolating the revision check.
        let mut s2 = session("1.1 Scope");
        let preview2 = s2.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let stamp2 = json!({
            "map": map.clone(),
            "expectedDocId": preview2["docId"].as_u64().unwrap(),
            "expectedRev": preview2["docRev"].as_u64().unwrap()
        });
        s2.run("para.heading2", &json!({})).unwrap();
        let err = s2.run("tools.applyHeadingStyles", &stamp2).unwrap_err().to_string();
        assert!(err.contains("edited since the preview"), "{err}");
        assert_eq!(style(&s2, 0), "Heading2", "the rejected submission left the paragraph as the edit made it");

        // A stamp from a different document is rejected too.
        let mut s3 = session("1.1 Scope");
        let other = s3.add_document(Document::from_text("1.1 Other"));
        s3.activate(other).unwrap();
        let err = s3.run("tools.applyHeadingStyles", &stamp2).unwrap_err().to_string();
        assert!(err.contains("document changed since the preview"), "{err}");
    }

    #[test]
    fn a_two_dimensional_measurement_is_not_cleaned_as_a_heading_number() {
        // `1.25 × 2.50 mm` keeps both numbers; only `1.25 Scope` is a manual number to strip
        // (#10126 full-review finding 4900552373).
        let mut s = session("1.25 × 2.50 mm\n1.25 Scope");
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(texts(&s), ["1.25 × 2.50 mm", "Scope"],
            "the two-dimensional value keeps both numbers while the titled heading is cleaned");
    }

    #[test]
    fn a_temperature_heading_keeps_its_numeric_value() {
        // `1.25 °C tolerance` keeps the value; only `1.25 Scope` is a manual number to strip
        // (#10126 full-review finding 4900897055).
        let mut s = session("1.25 °C tolerance\n1.25 Scope");
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(texts(&s), ["1.25 °C tolerance", "Scope"],
            "the degree value keeps its number while the titled heading is cleaned");
    }

    #[test]
    fn apply_rejects_a_non_integer_preview_stamp() {
        let mut s = session("1.1 Scope");
        let err = s.run("tools.applyHeadingStyles", &json!({
            "map": [{"styleId": "Normal", "target": "h1"}],
            "expectedRev": "12"
        })).unwrap_err().to_string();
        assert!(err.contains("unsigned integer"), "{err}");
        assert_eq!(style(&s, 0), "Normal", "the malformed stamp left the document alone");
    }

    #[test]
    fn apply_rejects_a_non_integer_document_stamp() {
        let mut s = session("1.1 Scope");
        let err = s.run("tools.applyHeadingStyles", &json!({
            "map": [{"styleId": "Normal", "target": "h1"}],
            "expectedDocId": json!(null)
        })).unwrap_err().to_string();
        assert!(err.contains("unsigned integer"), "{err}");
    }

    #[test]
    fn apply_rejects_a_partial_preview_stamp() {
        // One half of the stamp is a false guarantee: `expectedDocId` alone cannot detect an
        // edit to the same document, and `expectedRev` alone can match a different document (new
        // documents start at revision 1). Both, or neither — never one (#10126 review, finding
        // 4901569355).
        for partial in [
            json!({"map": [{"styleId": "Normal", "target": "h1"}], "expectedDocId": 1}),
            json!({"map": [{"styleId": "Normal", "target": "h1"}], "expectedRev": 1}),
        ] {
            let mut s = session("1.1 Scope");
            let err = s.run("tools.applyHeadingStyles", &partial).unwrap_err().to_string();
            assert!(err.contains("supplied together"), "{err}");
            assert_eq!(style(&s, 0), "Normal", "a partial stamp left the document alone");
        }
    }

    #[test]
    fn apply_rejects_conflicting_map_rows() {
        // A map with two targets for one source style used to be collected into a BTreeMap with
        // the last row silently winning, formatting every eligible paragraph as Heading1. Reject
        // the ambiguity before preflight; partial maps and distinct sources still apply
        // (#10126 review, finding 4901569362).
        let mut s = session("1.1 Scope\n1.2 Other");
        let err = s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "Normal", "target": "keep"},
            {"styleId": "Normal", "target": "h1"}
        ]})).unwrap_err().to_string();
        assert!(err.contains("conflicting"), "{err}");
        assert_eq!(style(&s, 0), "Normal", "the rejected map left the document alone");

        // Distinct source ids remain valid. (Heading2 is a real style in the default document.)
        let mut s2 = session("1.1 Scope\n1.2 Other");
        std::sync::Arc::make_mut(&mut s2.doc.styles).styles.push(Style {
            id: "Body Text".into(), name: "Body Text".into(), kind: StyleKind::Paragraph,
            ..Default::default()
        });
        s2.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "Normal", "target": "keep"},
            {"styleId": "Body Text", "target": "h1"}
        ]})).unwrap();
        assert_eq!(style(&s2, 0), "Normal");
    }

    #[test]
    fn repeat_does_not_shield_an_equal_text_paragraph_that_was_never_written() {
        // Two different paragraphs share the text `Scope`. A map writes only the Normal one;
        // the Heading2 one is kept. If that kept paragraph later becomes Normal, Repeat must still
        // process it - equal text is not paragraph identity (#10126 finding 4899367157).
        let map = json!([
            {"styleId": "Normal", "target": "h1"},
            {"styleId": "Heading2", "target": "keep"}
        ]);
        let mut a = session("Scope\nScope");
        let a_id = a.document_id();
        a.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading2".into());
        assert_eq!(style(&a, 0), "Normal");
        assert_eq!(style(&a, 1), "Heading2");
        a.run("tools.applyHeadingStyles", &json!({"map": map.clone()})).unwrap();
        assert_eq!(style(&a, 0), "Heading1", "the Normal Scope is written");
        assert_eq!(style(&a, 1), "Heading2", "the Heading2 Scope is kept");

        // Apply the same map in a different document of the same session (so the provenance now
        // belongs to B), then change A's second paragraph to Normal and return to A for a Repeat.
        let b_id = a.add_document(Document::from_text("Scope"));
        a.activate(b_id).unwrap();
        a.run("tools.applyHeadingStyles", &json!({"map": map.clone()})).unwrap();
        // Back to A: its second paragraph is now Normal but shares the written paragraph's text.
        a.activate(a_id).unwrap();
        a.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Normal".into());
        assert_eq!(style(&a, 1), "Normal");
        a.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&a, 1), "Heading1",
            "the second equal-text paragraph must be processed, not shielded by the first's text");
    }

    #[test]
    fn repeat_does_not_shield_an_untouched_paragraph_after_the_written_one_is_renamed() {
        // Bot's exact sequence: two `Scope`; Apply writes the first and keeps the second; rename
        // the first to `Other` (bumping its rev) and make the second Normal. The remaining `Scope`
        // is now unique, but it was never written - its rev differs from the recorded one, so
        // Repeat must process it. Text uniqueness cannot express this; paragraph identity can
        // (#10126 full-review finding 4899500750).
        let map = json!([
            {"styleId": "Normal", "target": "h1"},
            {"styleId": "Heading2", "target": "keep"}
        ]);
        let mut a = session("Scope\nScope");
        let a_id = a.document_id();
        a.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading2".into());
        a.run("tools.applyHeadingStyles", &json!({"map": map.clone()})).unwrap();
        assert_eq!(style(&a, 0), "Heading1");
        assert_eq!(style(&a, 1), "Heading2");
        let written_rev = a.doc.para(StoryRef::Body, &Path::top(0)).unwrap().rev;

        // Rename the written first paragraph through a real edit command -> its rev changes.
        {
            let p = a.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.text = "Other".into();
            p.touch();
        }
        assert_ne!(a.doc.para(StoryRef::Body, &Path::top(0)).unwrap().rev, written_rev);
        // The remaining `Scope` (second paragraph) keeps its own, unrecorded rev and goes Normal.
        let untouched_rev = a.doc.para(StoryRef::Body, &Path::top(1)).unwrap().rev;
        assert_ne!(untouched_rev, written_rev);
        a.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Normal".into());

        // Move provenance to another document and back, then Repeat on A.
        let b_id = a.add_document(Document::from_text("Scope"));
        a.activate(b_id).unwrap();
        a.run("tools.applyHeadingStyles", &json!({"map": map.clone()})).unwrap();
        a.activate(a_id).unwrap();
        a.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&a, 1), "Heading1",
            "the untouched unique-text `Scope` must be processed, not shielded by a stale text match");
    }

    #[test]
    fn a_rejected_stamped_apply_is_not_recorded_for_repeat_or_macro() {
        // A stale-stamp Apply is refused, so it never changed the document. It must not stay in
        // the Repeat slot or a recording macro either, or replay would apply a map the user only
        // submitted against a document version that no longer exists (#10126 finding 4899367162).
        let map = json!([{"styleId": "Normal", "target": "h1"}]);
        let mut s = session("1.1 Scope");
        let preview = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let stamp = json!({
            "map": map.clone(),
            "expectedDocId": preview["docId"].as_u64().unwrap(),
            "expectedRev": preview["docRev"].as_u64().unwrap()
        });
        // Invalidate the stamp first. That edit is itself a valid command and becomes Repeat.
        s.run("para.heading2", &json!({})).unwrap();
        s.run("para.normal", &json!({})).unwrap();
        let good = s.last_command.clone();
        s.run("tools.recordMacro", &json!({"name": "reject"})).unwrap();
        let steps_after_start = s.recording.as_ref().unwrap().1.len();

        // Submit the now-stale Apply: it is rejected.
        s.run("tools.applyHeadingStyles", &stamp).unwrap_err();

        // The rejected Apply must not have replaced the good Repeat command...
        assert_eq!(s.last_command, good, "a rejected Apply must not become the Repeat target");
        // ...nor been appended to the active macro recording.
        assert_eq!(s.recording.as_ref().unwrap().1.len(), steps_after_start,
            "a rejected Apply must not be appended to a recording macro");
        s.run("tools.recordMacro", &json!({})).unwrap();

        // A successful Apply is still recorded (the guard does not block valid submissions).
        let preview2 = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let good_stamp = json!({
            "map": map,
            "expectedDocId": preview2["docId"].as_u64().unwrap(),
            "expectedRev": preview2["docRev"].as_u64().unwrap()
        });
        s.run("tools.applyHeadingStyles", &good_stamp).unwrap();
        assert!(s.last_command.as_ref().is_some_and(|(id, _)| id == "tools.applyHeadingStyles"),
            "a successful Apply is still recorded for Repeat");
    }

    #[test]
    fn a_stamped_apply_can_be_repeated_and_recorded() {
        // The preview stamp guards only the dialog submission. Repeat and macro playback reuse
        // saved params; keeping the stale `expectedRev` there would reject the replay before the
        // provenance guard can preserve the approved mapping (#10126 full-review finding
        // 4899313756).
        let mut s = session("Body text");
        let preview = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let stamped = json!({
            "map": [{"styleId": "Normal", "target": "h1"}],
            "expectedDocId": preview["docId"].as_u64().unwrap(),
            "expectedRev": preview["docRev"].as_u64().unwrap()
        });
        s.run("tools.recordMacro", &json!({"name": "stamped"})).unwrap();
        s.run("tools.applyHeadingStyles", &stamped).unwrap();
        assert_eq!(style(&s, 0), "Heading1");
        s.run("tools.recordMacro", &json!({})).unwrap();

        // The saved Repeat params must not carry the stamp, or Repeat is rejected after the
        // apply advanced the revision.
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "Repeat of a stamped Apply must still work");

        // The recorded macro must not carry the stamp either: on playback the revision differs.
        s.run("document.setText", &json!({"text": "Body text"})).unwrap();
        s.run("tools.macros", &json!({"run": "stamped"})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "recorded-macro playback must not replay a stale stamp");
    }

    #[test]
    fn explicit_body_target_is_the_only_way_to_demote() {
        let mut s = cover_style_session();
        let map = json!({"map": [{"styleId": "CoverTitle", "target": "body"}]});
        let r = s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(r["setBody"], json!(1), "{r}");
        assert_eq!(style(&s, 0), "Normal", "only an explicit body choice demotes");
    }

    #[test]
    fn body_target_uses_the_documents_default_paragraph_style() {
        // A DOCX can mark a localized id as its default paragraph style. Writing the literal
        // `Normal` would then point at a style the document does not define (#10126 review).
        let mut s = cover_style_session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(normal) = styles.styles.iter_mut().find(|st| st.id == "Normal") {
                normal.default = false;
            }
            styles.styles.push(Style {
                id: "Normalny".into(),
                name: "Normalny".into(),
                kind: StyleKind::Paragraph,
                default: true,
                ..Default::default()
            });
        }
        let map = json!({"map": [{"styleId": "CoverTitle", "target": "body"}]});
        let r = s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(r["setBody"], json!(1), "{r}");
        assert_eq!(style(&s, 0), "Normalny", "body must use the document's default style id");
    }

    #[test]
    fn body_demotion_to_localized_default_clears_stale_direct_numbering() {
        // A directly numbered heading mapped to an unnumbered localized default (`Normalny`)
        // must have its stale list reference cleared: layout renders the label from that
        // reference even though the destination style is unnumbered (#10126 review).
        let mut s = cover_style_session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(normal) = styles.styles.iter_mut().find(|st| st.id == "Normal") {
                normal.default = false;
            }
            styles.styles.push(Style {
                id: "Normalny".into(),
                name: "Normalny".into(),
                kind: StyleKind::Paragraph,
                default: true,
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering =
            Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
        s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "CoverTitle", "target": "body"}
        ]})).unwrap();
        assert_eq!(style(&s, 0), "Normalny", "body must use the localized default");
        assert!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.is_none(),
            "a Body role must clear stale direct numbering even when the default is not named Normal");
    }

    #[test]
    fn locked_localized_default_is_rejected_by_body_preflight() {
        // With formatting protection on, writing a locked `Normalny` (the default paragraph
        // style) must fail preflight; checking only the literal `Normal` would let it through
        // (#10126 review).
        let mut s = cover_style_session();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(normal) = styles.styles.iter_mut().find(|st| st.id == "Normal") {
                normal.default = false;
            }
            styles.styles.push(Style {
                id: "Normalny".into(),
                name: "Normalny".into(),
                kind: StyleKind::Paragraph,
                default: true,
                locked: true,
                ..Default::default()
            });
        }
        s.doc.settings.protect_formatting = true;
        let err = s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "CoverTitle", "target": "body"}
        ]})).unwrap_err().to_string();
        assert!(err.contains("locked") || err.contains("protected") || err.contains("formatting"),
            "a locked localized default must block the Body write: {err}");
        assert_eq!(style(&s, 0), "CoverTitle", "preflight must refuse before writing");
    }

    #[test]
    fn heading_level_is_found_by_contains_not_prefix() {
        assert_eq!(super::heading_level_in_name("标题 2"), Some(2));
        assert_eq!(super::heading_level_in_name("Heading3"), Some(3));
        assert_eq!(super::heading_level_in_name("封面标题"), None, "no number after 标题");
        assert_eq!(super::heading_level_in_name("Custom Heading 4 Mark"), Some(4));
        // A two-digit run is not a heading level; `Custom Heading 10` must fall through to the
        // style's real outline level instead of suggesting h1 (#10126 review).
        assert_eq!(super::heading_level_in_name("Custom Heading 10"), None, "10 is not a level");
        assert_eq!(super::heading_level_in_name("标题 10"), None, "a two-digit 标题 run is not a level");
    }

    #[test]
    fn preview_keeps_a_heading_name_when_no_target_level_is_available() {
        let mut s = session("Custom heading text");
        let unavailable: Vec<String> = s
            .doc
            .styles
            .styles
            .iter()
            .filter(|st| super::resolved_level(&s, &st.id) == Some(4))
            .map(|st| st.id.clone())
            .collect();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| !unavailable.contains(&st.id));
            styles.styles.push(Style {
                id: "FakeHeading4".into(),
                name: "heading 4".into(),
                kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("FakeHeading4".into());

        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "FakeHeading4").cloned().expect("style row");
        assert_eq!(row["suggested"], json!("keep"), "an unavailable h4 must not be preselected");
    }

    #[test]
    fn toc_detection_does_not_match_unrelated_names() {
        // Built-in and localized TOC styles are excluded, but a custom name that merely starts
        // with "toc" is not a TOC entry (#10126 review).
        for (id, name, want) in [
            // Exact built-in names and complete numeric level suffixes stay TOC.
            ("TOC1", "目录 1", true),
            ("TOC3", "目录 3", true),
            ("toc", "Table of Contents", true),
            ("Custom", "Table of Contents 2", true),
            ("Custom", "Table of Contents 9", true),
            ("TOCHeading", "目录标题", true),
            ("TOCHeading", "TOC Heading", true),
            ("Custom", "目录 2", true),
            // A custom name that merely starts with a TOC prefix is not a TOC entry. The whole
            // suffix must be a recognized level (#10126 round-4 review).
            ("Custom", "Table of Contents Research", false),
            ("Custom", "Table of Contents 2nd Draft", false),
            ("Custom", "目录 2026 Notes", false),
            ("Custom", "目录 Notes", false),
            ("Custom", "TOC Training", false),
            ("Custom", "Table of Contents Research Notes", false),
            ("TocquevilleQuote", "Tocqueville quote", false),
            ("Quote", "产品目录", false),
            ("Body", "Ordinary body", false),
        ] {
            assert_eq!(super::is_toc_style(id, name), want, "({id}, {name})");
        }
    }

    #[test]
    fn heading_style_id_falls_back_to_resolved_outline_level() {
        // A localized style with the right outline level but no digits in its id/name is still a
        // valid heading target (#10126 review).
        let mut s = session("Level one");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| st.id != "Heading1");
            styles.styles.push(Style {
                id: "FirstLevel".into(), name: "一级标题".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(0), ..Default::default() },
                ..Default::default()
            });
        }
        assert_eq!(super::heading_style_id(&s, 1).as_deref(), Some("FirstLevel"));
    }

    #[test]
    fn toc_style_is_never_a_heading_target() {
        // A customized TOC1 with outline level 2 must not be chosen as the h2 target; a plain
        // localized style with the same level remains eligible (#10126 review).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| st.id != "Heading2");
            styles.styles.push(Style {
                id: "TOC1".into(), name: "目录 1".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(1), ..Default::default() },
                ..Default::default()
            });
            styles.styles.push(Style {
                id: "SecondLevel".into(), name: "二级标题".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(1), ..Default::default() },
                ..Default::default()
            });
        }
        assert_eq!(super::heading_style_id(&s, 2).as_deref(), Some("SecondLevel"));
    }

    #[test]
    fn body_target_with_outlined_normal_is_rejected_not_silently_skipped() {
        // If Normal itself supplies an outline level, assigning it is not a body conversion.
        // A script must be told why its explicit `body` target failed, not get a generic
        // `skipped` count indistinguishable from tables and fields (#10126 review).
        let mut s = session("Heading text");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(normal) = styles.styles.iter_mut().find(|st| st.id == "Normal") {
                normal.para.outline_level = Some(0);
            }
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let before = s.doc.clone();
        let err = s
            .run("tools.applyHeadingStyles", &json!({"map":[{"styleId":"Heading1","target":"body"}]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("body target is unavailable"), "{err}");
        assert_eq!(s.doc, before, "the rejected map must not change any paragraph");
    }

    #[test]
    fn body_target_without_a_default_style_is_rejected_before_any_edit() {
        let mut s = session("Body text");
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.clear();
        let before = s.doc.clone();
        let err = s
            .run("tools.applyHeadingStyles", &json!({"map":[{"styleId":"Normal","target":"body"}]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("no default paragraph style"), "{err}");
        assert_eq!(s.doc, before, "a missing Body destination must not silently report success");
    }

    #[test]
    fn an_outlined_body_destination_is_never_offered_as_available() {
        // When the default paragraph style carries an outline level, Apply rejects a `body`
        // row and preflight rejects the map. The picker must not report `bodyAvailable: true`,
        // or the person selects Body and the entire submitted map is discarded (#10126 review).
        let mut s = session("Heading text\nOrdinary body");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            if let Some(normal) = styles.styles.iter_mut().find(|st| st.id == "Normal") {
                normal.para.outline_level = Some(0);
            }
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        assert_eq!(r["bodyBlocked"], json!(true), "{r}");
        let rows = r["styles"].as_array().unwrap();
        assert!(!rows.is_empty(), "{r}");
        for row in rows {
            assert_eq!(row["bodyAvailable"], json!(false), "outlined Body must not be offered: {row}");
        }
    }

    #[test]
    fn heading_style_id_ignores_character_twins() {
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| st.id != "Heading2");
            styles.styles.push(Style {
                id: "Heading2Char".into(), name: "Heading 2 字符".into(),
                kind: StyleKind::Character, ..Default::default()
            });
            styles.styles.push(Style {
                id: "CNHeading2".into(), name: "heading 2".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(1), ..Default::default() },
                ..Default::default()
            });
        }
        assert_eq!(super::heading_style_id(&s, 2).as_deref(), Some("CNHeading2"));
    }

    #[test]
    fn locked_target_is_refused_before_any_paragraph_changes() {
        let mut s = session("1.1 Scope");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        let err = s.run("tools.applyHeadingStyles", &json!({})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(texts(&s), ["1.1 Scope"], "the paragraph must not be partially changed");
    }

    #[test]
    fn locked_prefix_target_is_refused_with_an_empty_map() {
        let mut s = session("1.1 Scope\n第一章 概述");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        // An empty map still applies heading styles by numbering prefix; the preflight must
        // validate those derived targets before touching the first paragraph.
        let err = s.run("tools.applyHeadingStyles", &json!({"map": []})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(texts(&s), ["1.1 Scope", "第一章 概述"]);
        assert_eq!([style(&s, 0), style(&s, 1)], ["Normal", "Normal"], "no paragraph changed");
    }

    #[test]
    fn preview_does_not_replace_the_repeat_command() {
        let mut s = session("1.1 Scope");
        assert!(!s.registry.get("tools.previewHeadingStyleMap").unwrap().mutates, "preview is read-only");
        let map = json!({"map": [{"styleId": "Normal", "target": "h2"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        let last = s.last_command.clone();
        assert_eq!(last.as_ref().map(|(id, _)| id.as_str()), Some("tools.applyHeadingStyles"));

        s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        assert_eq!(s.last_command, last, "opening/cancelling preview must not change Repeat");
        assert_eq!(style(&s, 0), "Heading2", "preview must not change styles");

        s.doc.settings.protection = Some("readOnly".into());
        s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        assert_eq!(s.last_command, last, "a read-only document must still allow the preview");
    }

    #[test]
    fn repeat_does_not_reapply_a_map_to_paragraphs_it_already_changed() {
        // An explicit map Normal->h1 is replayed verbatim by edit.repeat. After the first call the
        // paragraph is Heading1, no longer keyed by Normal; falling through to prefix inference
        // would read `1.1` as level 2 and silently demote the approved Heading1 to Heading2
        // (#10126 current-head review).
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        let first = s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "the explicit map is applied");
        assert_eq!(first["newHeadings"], json!(1), "{first}");

        let repeated = s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(repeated["unchanged"], json!(1), "repeat must see the paragraph as already mapped: {repeated}");
        assert_eq!(style(&s, 0), "Heading1", "repeat must not demote the approved Heading1 to Heading2");
    }

    #[test]
    fn body_target_does_not_skip_prefix_inference_for_an_existing_body_paragraph() {
        // `Heading1 -> body` maps Normal as the body destination, but an existing Normal paragraph
        // is not a product of this map: it must still be inferred from its `1.1` prefix and become
        // Heading2. The old guard keyed on destination-style membership and skipped it
        // (#10126 round-2 review). Partial maps omit styles on purpose and keep inference.
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Heading1", "target": "body"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "an existing body paragraph still gets prefix inference");
    }

    #[test]
    fn preflight_checks_the_lock_of_a_first_call_prefix_promotion() {
        // On a first call, `Normal -> h1` plus an existing Heading1 `1.1 Scope` really writes
        // Heading2 through prefix inference (#10126 round-4 review), so with Heading2 locked the
        // whole map must be rejected rather than silently skipping a write Apply would perform.
        let mut s = session("第一章 概述\n1.1 Scope");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading1".into());
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        let err = s.run("tools.applyHeadingStyles", &map).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(style(&s, 0), "Normal", "a rejected map writes nothing");
        assert_eq!(style(&s, 1), "Heading1", "the existing Heading1 is unchanged");
    }

    #[test]
    fn repeat_skips_the_prefix_promotion_of_a_paragraph_it_already_changed() {
        // After the first map application a paragraph is a product of that map: an `edit.repeat`
        // replay must not read its `1.1` prefix and re-promote it away from the approved Heading1
        // (the no-op guard is replay-only after the round-4 fix).
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "repeat must not demote the approved Heading1 to Heading2");
    }

    #[test]
    fn preflight_keeps_the_lock_check_for_an_explicit_map_row() {
        // An explicit `Heading2 -> h2` row on a locked, outline-overridden Heading2 is NOT a no-op:
        // Apply still clears the direct outline override, changing a protected paragraph. The
        // destination-style skip must apply only to paragraphs without an explicit row
        // (#10126 round-3 review).
        let mut s = session("1.1 Scope");
        let i = Path::top(0);
        s.doc.para_mut(StoryRef::Body, &i).unwrap().props.style = Some("Heading2".into());
        s.doc.para_mut(StoryRef::Body, &i).unwrap().props.outline_level = Some(0);
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        let map = json!({"map": [{"styleId": "Heading2", "target": "h2"}]});
        let err = s.run("tools.applyHeadingStyles", &map).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc.para(StoryRef::Body, &i).unwrap().props.outline_level, Some(0), "no write");
    }

    #[test]
    fn first_call_promotes_an_existing_heading_paragraph_from_its_prefix() {
        // `Normal -> h1` on its first call must still infer `1.1 Scope` for a Heading1 paragraph
        // that was already in the document: unlike an `edit.repeat` replay, this paragraph was not
        // produced by a previous application of this map, so the applied-heading no-op guard must
        // not suppress prefix inference (#10126 round-4 review).
        let mut s = session("第一章 概述\n1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading1".into());
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 1), "Heading2", "an existing Heading1 with a 1.1 prefix is inferred on the first call");
    }

    #[test]
    fn repeat_keeps_a_body_target_and_still_infers_an_existing_body_paragraph() {
        // `Heading1 -> body` (Normal is the Body destination): the first call demotes an existing
        // Heading1 `1.1 Scope` to Normal, which is an earlier application's product. An
        // `edit.repeat` must leave that Normal paragraph alone — a style-based guard cannot tell
        // it from an independent existing Normal paragraph, so the guard keys on the paragraph
        // actually written. A second, never-written `1.1 Scope` Normal paragraph must still be
        // inferred to Heading2 on the first call (#10126 round-5 review).
        let mut s = session("1.1 Scope\n1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let map = json!({"map": [{"styleId": "Heading1", "target": "body"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Normal", "the first call demotes the Heading1 to the Body target");
        assert_eq!(style(&s, 1), "Heading2", "an existing Normal paragraph keeps prefix inference");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "repeat must not re-promote the earlier Body product to Heading2");
        assert_eq!(style(&s, 1), "Heading2", "repeat leaves the inferred Heading2 intact");
    }

    #[test]
    fn repeat_does_not_shield_a_copied_apply_product_while_the_original_remains() {
        // An untracked copy clones the paragraph's revision (copy/paste inserts the interior
        // block without touching it). Repeat must not mistake that copy for the paragraph Apply
        // wrote: while the original still sits at its recorded path with the same rev, the copy
        // goes through prefix inference instead of being skipped as our own product
        // (#10126 review, finding 4901569350).
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1");

        // Clone the applied paragraph into a new block, retaining its rev as an untracked copy
        // does (the original stays at recorded path 0).
        let copied = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().clone();
        s.doc.insert_block(StoryRef::Body, &Path::top(1), wordcraft_doc::Block::Para(copied)).unwrap();
        assert_eq!(style(&s, 1), "Heading1", "the copy inherits the original's style");

        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "the original stays the Apply product");
        assert_eq!(style(&s, 1), "Heading2", "the copy follows its 1.1 prefix, not shielded by a cloned rev");
    }

    #[test]
    fn repeat_does_not_shield_a_copied_apply_product_after_the_original_is_edited() {
        // The bot's exact sequence: a multi-paragraph untracked copy keeps the middle paragraph's
        // rev through interior-block insertion, then editing the original bumps its rev away from
        // the saved Apply record. Classifying the copy by "original no longer at its recorded
        // path with that rev" would shield it from Repeat, leaving the copied `1.1 Scope` at
        // Heading1 instead of letting it follow its prefix to Heading2. A pasted paragraph must
        // get a fresh identity; a path-shift move inside the document keeps its rev
        // (#10126 review, finding 4901569350 follow-up).
        let mut s = session("left\n1.1 Scope\nright\n");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 1), "Heading1");

        // Copy/paste and the edit to the original directly on the document so `last_command`
        // remains the Apply F4 will replay. The clipboard fragment still exercises the real
        // `copy_range` / `insert_fragment` path (including interior-block insertion).
        let frag = s.doc.copy_range(&Pos::body(0, 0), &Pos::body(2, 5));
        s.doc.insert_fragment(&Pos::body(3, 0), &frag).unwrap();
        assert_eq!(texts(&s).len(), 6, "the three pasted paragraphs join the three originals");
        assert_eq!(style(&s, 4), "Heading1", "the copied middle paragraph inherits the applied style");

        // Edit the original middle paragraph. Its rev changes; the copy's pasted rev must be new
        // as well, not the stale rev left behind in the Apply record.
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            p.props.style = Some("Normal".into());
            p.touch();
        }
        assert_eq!(style(&s, 1), "Normal");

        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 1), "Heading1", "the edited original no longer carries the recorded revision, so it follows the Normal->h1 map again");
        assert_eq!(style(&s, 4), "Heading2", "the copy is processed by prefix inference, not shielded");
    }

    #[test]
    fn repeat_twice_keeps_the_recorded_paragraph() {
        // A no-op replay writes nothing, so it must not replace the provenance with an empty set:
        // a second Repeat would otherwise re-infer `1.1` and flip the approved Heading1 to
        // Heading2 (#10126 round-6 review, findings 4897064567 / 4897075174).
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1");
        s.run("edit.repeat", &json!({})).unwrap();
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "the second repeat must keep the recorded Heading1");
    }

    #[test]
    fn repeat_does_not_apply_a_second_explicit_row_to_its_own_product() {
        // A replay must not feed the output of one map row into another row of the same map:
        // `Normal -> h1` writes Heading1, then Repeat's `Heading1 -> h2` row would promote it
        // again without any new choice (#10126 full-review finding 4898989703). A fresh Apply
        // on an existing Heading1 still follows the explicit row.
        let mut s = session("正文内容");
        let map = json!({"map": [
            {"styleId": "Normal", "target": "h1"},
            {"styleId": "Heading1", "target": "h2"}
        ]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "the first row writes Heading1");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "repeat must not apply the second row to its own product");
    }

    #[test]
    fn repeat_recognises_its_product_after_a_paragraph_is_inserted_above_it() {
        // Repeat must not identify a written paragraph by path alone: inserting a paragraph
        // above it shifts the path while leaving its `rev` intact, so the old path would point at
        // the new paragraph and Repeat would skip the wrong one. Match the stable `rev` too
        // (#10126 full-review finding 4898989714).
        let mut s = session("1.1 Scope\n1.1 Second");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        let map = json!({"map": [{"styleId": "Heading1", "target": "body"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Normal", "the Heading1 became the Body target");
        let written_rev = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().rev;
        assert!(s.heading_applied.get(&s.document_id()).unwrap().para_revs.contains(&written_rev),
                "the written paragraph's revision was recorded as its identity");

        // Insert a new paragraph at the head: the written one moves from path [0] to [1] but
        // keeps its text AND its revision — this is a position shift, not an edit. Use
        // insert_block (a new block), not split_paragraph: splitting touches the original
        // paragraph and bumps its rev, which would turn this move case into an edit case and
        // defeat the revision check. A path-only guard would point at the wrong paragraph.
        s.doc.insert_block(StoryRef::Body, &Path::top(0),
                           wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::with_text(
                               "New paragraph".into(), Default::default()))).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().rev, written_rev,
                   "the written paragraph kept its revision across the shift");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().text, "1.1 Scope",
                   "the written paragraph kept its text across the shift");

        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 1), "Normal", "Repeat still skips its own product at the shifted path");
    }

    #[test]
    fn undo_invalidates_the_recorded_paragraph() {
        // Undo restores the pre-apply style but the provenance must not survive it: otherwise a
        // Repeat sees a recorded path, skips the paragraph and reports unchanged instead of
        // re-applying its numbering prefix (#10126 round-6 review, finding 4897064563).
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Heading1", "target": "keep"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "prefix inference records the write");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "undo restores the original style");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "replay after undo must re-apply, not skip");
    }

    #[test]
    fn recorded_paragraphs_are_scoped_to_their_document() {
        // Provenance from document A must not suppress prefix inference for the same path in an
        // independent document B, and must still work when the session returns to A
        // (#10126 round-6 review, finding 4897064570).
        let mut s = session("1.1 Scope");
        let a = s.document_id();
        let map = json!({"map": [{"styleId": "Heading1", "target": "body"}]});
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Normal", "A's Heading1 became the Body target");

        let b = s.add_document(Document::from_text("1.1 Scope"));
        s.activate(b).unwrap();
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "B's own paragraph must still be inferred");

        s.activate(a).unwrap();
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "returning to A keeps its recorded Body product");
    }

    #[test]
    fn prefix_only_replay_keeps_the_lock_check() {
        // Bot's scenario: with Heading2 locked, Stop Protection, `{}` on Normal `1.1 Scope`,
        // then Undo restores the protection. A prefix-only replay ignores the recorded paths in
        // Apply and still writes Heading2, so preflight may not skip its lock check just because
        // the paragraph was recorded (#10126 round-6 review, finding 4897064560).
        let mut s = session("1.1 Scope");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = false;
        s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "the unlocked first call infers Heading2");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "undo restored the pre-apply document");
        s.doc.settings.protect_formatting = true;
        let err = s.run("edit.repeat", &json!({})).unwrap_err().to_string();
        assert!(err.contains("locked"), "prefix-only replay must validate the write: {err}");
    }

    #[test]
    fn edit_snapshot_restores_provenance() {
        // An apply followed by `restore` (the front end's transactional preview) rolls the
        // document back; its recorded heading paths must go with it, or a later `edit.repeat`
        // skips a paragraph whose write no longer exists (#10126 round-7b review, finding
        // 4897314077).
        let mut s = session("1.1 Scope");
        let snap = s.edit_snapshot();
        assert!(s.heading_applied.is_empty(), "no provenance before the apply");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1");
        assert!(!s.heading_applied.is_empty(), "apply recorded its provenance");

        s.restore(snap);
        assert_eq!(style(&s, 0), "Normal", "restore put the document back");
        assert!(s.heading_applied.is_empty(), "restore must also put the provenance back");

        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "repeat after restore re-applies the map");
    }

    #[test]
    fn closing_a_document_releases_its_provenance() {
        // A save/close cycle drops the document for good; its heading-map record must go with
        // it, or repeating the workflow accumulates one stale entry per document for the whole
        // session (#10126 full-review finding 4898989743). Merely parking a document keeps it.
        let mut s = session("1.1 Scope");
        let a = s.document_id();
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert!(s.heading_applied.contains_key(&a), "apply recorded A's provenance");

        let b = s.add_document(Document::from_text("1.1 Other"));
        s.activate(b).unwrap();
        assert!(s.heading_applied.contains_key(&a), "parking A keeps its provenance");

        s.close_document(a).unwrap();
        assert!(!s.heading_applied.contains_key(&a), "closing A releases its provenance");
    }

    #[test]
    fn version_restore_drops_stale_provenance_before_repeat() {
        // Reproduce finding 4897526034: save a version with Normal `1.1 Scope`, apply a
        // `Heading1 -> keep` map (which infers Heading2 from the prefix and records the path),
        // restore the version, then Repeat. `file.versions` is registered pure and keeps the
        // document id, so without invalidation the stale path matches and Repeat reports the
        // restored Normal paragraph as unchanged instead of applying Heading2.
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Heading1", "target": "keep"}]});
        s.run("file.versions", &json!({"save": "normal"})).unwrap();
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "the map infers Heading2 from the 1.1 prefix");
        assert!(!s.heading_applied.is_empty(), "apply recorded its provenance");

        // Restore the saved Normal body: same document id, paragraph Normal again.
        s.run("file.versions", &json!({"restore": 0})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "restore brought the pre-apply body back");
        assert!(s.heading_applied.is_empty(), "the stale paths must not survive the body swap");

        // `file.versions` is pure, so repeat still replays the last apply. It must re-apply
        // instead of treating the restored Normal paragraph as an already-written product.
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "repeat re-applies the inferred heading to the restored paragraph");
    }

    #[test]
    fn set_text_body_swap_drops_stale_provenance() {
        // Finding 4897526034's second case: `document.setText` replaces A's body under the same
        // id, the user applies the same map in B (making that apply the last Repeat command), then
        // returns to A. A's stale paths would make the replay skip A's now-Normal paragraph.
        let mut s = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        let a = s.document_id();
        // A: apply the map, recording provenance at path 0.
        s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&s, 0), "Heading1");
        assert!(!s.heading_applied.is_empty());

        // A's body is replaced by setText (same id): its stale provenance must be dropped.
        s.run("document.setText", &json!({"text": "1.1 Scope"})).unwrap();
        assert_eq!(s.document_id(), a, "setText keeps the document id");
        assert!(s.heading_applied.is_empty(), "the replaced body has no provenance");

        // Apply the same map in B so Repeat replays the map, not setText.
        let b = s.add_document(Document::from_text("1.1 Other"));
        s.activate(b).unwrap();
        s.run("tools.applyHeadingStyles", &map).unwrap();

        // Back to A: replay must re-apply rather than skip A's Normal paragraph via stale paths.
        s.activate(a).unwrap();
        assert_eq!(style(&s, 0), "Normal", "A is back to its replaced Normal body");
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "repeat re-applies to the restored body A");
    }

    #[test]
    fn rejected_transaction_leaves_no_provenance() {
        // With a read-only document and an editable exception elsewhere, a Heading1 -> keep map
        // on the protected `1.1 Scope` still writes Heading2 through prefix inference. The
        // protected-region post-check refuses the command and restores Normal; the recorded path
        // must be rolled back with it, or Repeat reports unchanged for a write that never
        // committed (#10126 round-7 review, finding 4897182122).
        let mut s = session("1.1 Scope\nFill in here.");
        s.run("select.text", &json!({"text": "Fill in here."})).unwrap();
        s.run("review.restrict", &json!({"exception": "add"})).unwrap();
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        let map = json!({"map": [{"styleId": "Heading1", "target": "keep"}]});
        let err = s.run("tools.applyHeadingStyles", &map).unwrap_err().to_string();
        assert!(err.contains("only the editable regions"), "{err}");
        assert_eq!(style(&s, 0), "Normal", "the post-check restored the document");

        let before = s.heading_applied.clone();
        let repeat = s.run("edit.repeat", &json!({})).unwrap_err().to_string();
        assert!(repeat.contains("only the editable regions"), "the replay must retry: {repeat}");
        assert_eq!(s.heading_applied, before, "a rejected replay leaves provenance unchanged");
    }

    #[test]
    fn redo_restores_the_recorded_paragraph() {
        // Redo brings back the applied Heading1; its provenance must come back too, or Repeat
        // finds no Normal row and re-infers `1.1` to Heading2. Undo→Repeat must still re-apply
        // the undone write (#10126 round-7 review, finding 4897182126).
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});

        // Undo→Repeat: no provenance after Undo, so the prefix is re-inferred.
        let mut undone = session("1.1 Scope");
        undone.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(style(&undone, 0), "Heading1");
        undone.run("edit.undo", &json!({})).unwrap();
        assert_eq!(style(&undone, 0), "Normal");
        undone.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&undone, 0), "Heading1", "Undo→Repeat re-applies the undone write via the map row");

        // Undo→Redo→Repeat: provenance returns with the applied heading, so Repeat keeps it.
        let mut redone = session("1.1 Scope");
        redone.run("tools.applyHeadingStyles", &map).unwrap();
        redone.run("edit.undo", &json!({})).unwrap();
        assert_eq!(style(&redone, 0), "Normal");
        redone.run("edit.redo", &json!({})).unwrap();
        assert_eq!(style(&redone, 0), "Heading1", "Redo restored the applied heading");
        redone.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&redone, 0), "Heading1", "Repeat after Redo keeps the restored product");
    }

    #[test]
    fn provenance_is_reused_only_for_the_same_map() {
        // A's record came from `Normal -> h1`; replaying B's different map after switching back
        // must not reuse it — Heading1 has no row in B's map, so a fresh application of B's map
        // infers Heading2. Consecutive repeats of the same map must still keep the record
        // (#10126 round-7 review, finding 4897182118).
        let mut s = session("1.1 Scope");
        let a = s.document_id();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        s.run("tools.applyHeadingStyles", &json!({"map": [{"styleId": "Heading1", "target": "body"}]})).unwrap();
        assert_eq!(style(&s, 0), "Normal", "A's first map produced the Body target");

        let b = s.add_document(Document::from_text("1.1 Scope"));
        s.activate(b).unwrap();
        s.run("tools.applyHeadingStyles", &json!({"map": [{"styleId": "Heading2", "target": "keep"}]})).unwrap();

        s.activate(a).unwrap();
        s.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "B's map must not reuse A's record from a different map");

        // Same-map consecutive repeats still preserve the recorded product.
        let mut s2 = session("1.1 Scope");
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        s2.run("tools.applyHeadingStyles", &map).unwrap();
        s2.run("edit.repeat", &json!({})).unwrap();
        s2.run("edit.repeat", &json!({})).unwrap();
        assert_eq!(style(&s2, 0), "Heading1", "same map keeps its recorded product");
    }

    #[test]
    fn cleanup_advances_counters_for_none_participants_before_filtering() {
        // level 0 is `none` with an empty template (renders nothing); level 1 is upperRoman with
        // start 0 (renders `roman(0) == ""`). Three Normal paragraphs at levels 1,0,1: layout counts
        // the middle participant and restarts level 1, so the last label is empty and its manual
        // `1.1 ` is the only number. If the scan skips the middle participant, it mispredicts `I`
        // and cleanup deletes the last prefix (#10126 round-2 review).
        let mut s = session("1.1 Zero\n1.1 Middle\n1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "none", "text": "", "start": 1},
            {"format": "upperRoman", "text": "%2", "start": 0}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for (i, level) in [1u8, 0, 1].into_iter().enumerate() {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering =
                Some(wordcraft_doc::props::NumRef { num, level });
        }
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(texts(&s)[2], "1.1 Scope", "last paragraph's only manual number is kept: {r}");
    }

    #[test]
    fn applying_a_target_clears_a_direct_outline_override() {
        let mut s = session("1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.outline_level = Some(0);
        s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(style(&s, 0), "Heading2");
        assert_eq!(p.props.outline_level, None, "the target style must own the outline level");
    }

    #[test]
    fn caption_styles_default_to_keep_even_with_a_unanimous_number_prefix() {
        let mut s = session("1.1 Front view\n1.2 Side view");
        std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(Style {
            id: "Caption".into(),
            name: "题注".into(),
            kind: StyleKind::Paragraph,
            ..Default::default()
        });
        for i in 0..2 {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.style = Some("Caption".into());
        }
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Caption").cloned().expect("caption row");
        assert_eq!(row["suggested"], json!("keep"), "captions must not be auto-promoted to headings (#10126 review)");
    }

    #[test]
    fn preview_does_not_preselect_a_locked_heading_style() {
        let mut s = session("1.1 Scope");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Normal").cloned().expect("normal row");
        assert_eq!(row["suggested"], json!("keep"), "a locked target cannot be a safe default (#10126 review)");
    }

    #[test]
    fn preview_and_apply_share_the_same_lock_predicate() {
        // An unlocked Heading2 id plus a different style whose *name* is `Heading2` and is locked.
        // Apply refuses it via name; preview must not preselect h2 from the unlocked id (#10126 review).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Heading2").unwrap().locked = false;
            styles.styles.push(Style {
                id: "LockedTwin".into(),
                name: "Heading2".into(),
                kind: StyleKind::Paragraph,
                locked: true,
                ..Default::default()
            });
        }
        assert!(super::style_is_locked(&s, "Heading2"), "the name-locked twin must count as locked");
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Normal").cloned().expect("normal row");
        assert_eq!(row["suggested"], json!("keep"), "preview must agree with Apply's lock check");
    }

    #[test]
    fn preview_keeps_direct_outline_override_in_prefix_and_name_branches() {
        // A Normal paragraph with a direct outline override and a `1.1 ` prefix votes for h2 via
        // the prefix branch; submitting that default would clear the override on Apply. Every
        // inferred branch (outline/name/prefix) must defer to a direct override (#10126 review).
        let mut s = session("1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.outline_level = Some(0);
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Normal").cloned().expect("normal row");
        assert_eq!(row["suggested"], json!("keep"), "a direct outline override must survive prefix scoring");

        // A custom style whose *name* says Heading 2, with a direct override, must also keep.
        let mut s2 = session("Body text");
        {
            let styles = std::sync::Arc::make_mut(&mut s2.doc.styles);
            styles.styles.push(Style {
                id: "NamedH2".into(), name: "Heading 2".into(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        s2.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("NamedH2".into());
        s2.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.outline_level = Some(0);
        let r2 = s2.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row2 = r2["styles"].as_array().unwrap().iter().find(|x| x["id"] == "NamedH2").cloned().expect("named row");
        assert_eq!(row2["suggested"], json!("keep"), "a direct outline override must survive name scoring");
    }

    #[test]
    fn preview_keeps_a_style_with_an_explicit_body_text_outline_level() {
        // `styles.modify` can set outline level 9 (Body Text) on a style whose name says
        // "Heading 2". `resolve_para` filters 9 out, so the paragraph looks outline-less and name
        // scoring would preselect h2; applying it moves the paragraph into the outline. The
        // explicit Body Text level must keep the row instead (#10126 finding 4901885770).
        let mut s = session("Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "Heading2Notes".into(), name: "Heading 2 Notes".into(), kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(9), ..Default::default() },
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2Notes".into());
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Heading2Notes").cloned().expect("row");
        assert_eq!(row["suggested"], json!("keep"), "explicit Body Text is not a heading candidate: {row}");
        // A style with no explicit level and the same name still scores h2 by name.
        let mut s2 = session("Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s2.doc.styles);
            styles.styles.push(Style {
                id: "Heading2Plain".into(), name: "Heading 2".into(), kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        s2.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading2Plain".into());
        let r2 = s2.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row2 = r2["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Heading2Plain").cloned().expect("row");
        assert_eq!(row2["suggested"], json!("h2"), "an unset level still scores by name: {row2}");
    }

    #[test]
    fn preview_keeps_a_custom_style_already_at_the_suggested_level() {
        // A custom style based on Heading2 must not default to `h2`: Apply would replace it with
        // the built-in style, lose its formatting and report a relevel with no outline change.
        let mut s = session("Report subsection");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportSubsection".into(), name: "Report Subsection".into(), kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(1), ..Default::default() },
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ReportSubsection".into());
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "ReportSubsection").cloned().expect("custom row");
        assert_eq!(row["suggested"], json!("keep"), "{row}");
    }

    #[test]
    fn preflight_reports_an_unavailable_body_target_before_any_lock_check() {
        // An explicit `body` target is refused before the formatting-protection lock checks run,
        // so a locked Normal cannot mask the real reason. With no outline on Normal the same map
        // is writable, and a locked Normal must then still be rejected (#10126 review).
        let map = json!({"map": [{"styleId": "Heading1", "target": "body"}]});
        let mut s = session("Plain body text");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Normal").unwrap().locked = true;
            styles.get_mut("Normal").unwrap().para.outline_level = Some(0);
        }
        s.doc.settings.protect_formatting = true;
        let err = s.run("tools.applyHeadingStyles", &map).unwrap_err().to_string();
        assert!(err.contains("body target is unavailable"), "the unavailable target must win over the lock check: {err}");

        // With no outline on Normal, Apply would write it; a locked Normal must still be rejected.
        let mut s2 = session("Plain body text");
        s2.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        {
            let styles = std::sync::Arc::make_mut(&mut s2.doc.styles);
            styles.get_mut("Normal").unwrap().locked = true;
            styles.get_mut("Normal").unwrap().para.outline_level = None;
        }
        s2.doc.settings.protect_formatting = true;
        let r2 = s2.run("tools.applyHeadingStyles", &map);
        assert!(r2.is_err(), "a body row Apply would write must still fail preflight on a locked style");
    }

    #[test]
    fn a_narrow_no_break_space_can_be_the_only_heading_separator() {
        assert!(parse_prefix("1.1\u{202f}Scope").is_some(), "U+202F is a title boundary");
        assert!(parse_prefix("1.1\u{202f}% growth").is_none(), "the suffix guard still wins");
    }

    #[test]
    fn preview_keeps_a_heading_with_a_direct_numbering_override() {
        // The reported scenario applies the numbered-headings preset first, so Heading2 itself
        // carries a list number; turning numbering off then leaves a `num: 0` direct override.
        // Applying the untouched `h2` default would clear that override through
        // `numbering_needs_clear`, resurrecting the number the user switched off (#10126 round-9 review).
        let mut s = session("Report subsection");
        let h2_id = super::heading_style_id(&s, 2).unwrap();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut(&h2_id).unwrap().para.numbering =
                Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering =
            Some(wordcraft_doc::props::NumRef { num: 0, level: 0 });

        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Heading2").cloned().expect("heading row");
        assert_eq!(row["suggested"], json!("keep"), "{row}");

        // An explicit h2 choice can still restore the style's numbering: it clears the override.
        s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": h2_id, "target": "h2"}
        ]})).unwrap();
        assert!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.is_none(),
            "an explicit h2 must clear the stale zero override");
    }

    #[test]
    fn cleanup_leaves_literal_list_labels_alone() {
        let mut s = session("1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        let num = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.unwrap();
        let mut level_def = s.doc.numbering.level(num.num, num.level).unwrap().clone();
        level_def.format = wordcraft_doc::section::NumFormat::None;
        level_def.text = "RESPONSE:".into();
        std::sync::Arc::make_mut(&mut s.doc.numbering)
            .nums.iter_mut().find(|n| n.id == num.num).unwrap()
            .level_overrides.push((num.level, level_def));
        s.touch();

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "{r}");
        assert_eq!(texts(&s), ["1.1 Scope"], "a literal label is the paragraph's only number");
    }

    #[test]
    fn cleanup_uses_referenced_levels_of_a_none_numbering_level() {
        let mut s = session("1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        // Level 2 has `numFmt="none"` and a `%1.` template; the renderer takes the displayed
        // number from level 1, so cleanup must not treat it as a literal label (#10126 review).
        let mut num = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.unwrap();
        num.level = 1;
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(num);
        let mut level_def = s.doc.numbering.level(num.num, num.level).unwrap().clone();
        level_def.format = wordcraft_doc::section::NumFormat::None;
        level_def.text = "%1.".into();
        std::sync::Arc::make_mut(&mut s.doc.numbering)
            .nums.iter_mut().find(|n| n.id == num.num).unwrap()
            .level_overrides.push((num.level, level_def));
        s.touch();

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(texts(&s), ["Scope"], "a `none` level that renders level 1 still has a generated label");
    }

    #[test]
    fn one_spacing_rule_governs_boundaries_and_value_suffixes() {
        // The whole Unicode horizontal-space family must behave the same in the title-boundary
        // check and in the value-suffix scan. A suffix must never hide behind a separator that
        // one of the two rules skips (#10126 round-10 review).
        let spacings = [
            ' ', '\u{0009}', '\u{000B}', '\u{00A0}', '\u{1680}',
            '\u{2000}', '\u{2001}', '\u{2002}', '\u{2003}', '\u{2004}',
            '\u{2005}', '\u{2006}', '\u{2007}', '\u{2008}', '\u{2009}',
            '\u{200A}', '\u{202F}', '\u{205F}', '\u{3000}',
        ];
        for sp in spacings {
            let titled = format!("1.1{sp}Scope");
            assert!(parse_prefix(&titled).is_some(), "a spacing title must stay valid: {titled:?}");
            let cjk = format!("1.1{sp}范围");
            assert!(parse_prefix(&cjk).is_some(), "a CJK title must stay valid: {cjk:?}");
            for suffix in ['%', '％', '‰', '‱'] {
                let value = format!("1.1{sp}{suffix} growth");
                assert!(parse_prefix(&value).is_none(), "a spaced value is not a heading: {value:?}");
                let chapter = format!("第1章{sp}{suffix} 概述");
                assert!(parse_prefix(&chapter).is_none(), "chapter prefixes share the guard: {chapter:?}");
                let single = format!("1.{sp}{suffix} growth");
                assert!(parse_prefix(&single).is_none(), "single-number prefixes share the guard: {single:?}");
            }
        }
        assert!(parse_prefix("1.1 \u{2009}\u{202F}Scope").is_some(), "mixed spacing still starts a title");
        assert!(parse_prefix("1.1 \u{2009}\u{202F}% growth").is_none(), "mixed spacing cannot hide a suffix");
    }

    #[test]
    fn preview_allows_body_when_normal_explicitly_uses_level_nine() {
        // Level 9 is the stored marker for body text; preview must use the same resolved rule as
        // Apply instead of treating the mere presence of an outlineLevel as a block.
        let mut s = session("Heading text");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Normal").unwrap().para.outline_level = Some(9);
        }
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        assert_eq!(r["bodyBlocked"], json!(false), "{r}");

        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Normal").unwrap().para.outline_level = Some(1);
        }
        let r2 = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        assert_eq!(r2["bodyBlocked"], json!(true), "{r2}");
    }

    #[test]
    fn preview_reports_body_availability_per_row_for_locked_normal() {
        // Apply rejects the whole map when a row writes locked Normal. Preview must tell the
        // picker which rows can offer Body, using Apply's no-op rule rather than a global flag.
        let mut s = session("Heading text\nPlain body text");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Heading1".into());
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Normal").unwrap().locked = true;
        }
        s.doc.settings.protect_formatting = true;
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let rows = r["styles"].as_array().unwrap();
        let h1 = rows.iter().find(|x| x["id"] == "Heading1").expect("heading row");
        let normal = rows.iter().find(|x| x["id"] == "Normal").expect("normal row");
        assert_eq!(h1["bodyAvailable"], json!(false), "{h1}");
        assert_eq!(normal["bodyAvailable"], json!(true), "{normal}: a no-op needs no write");

        s.doc.settings.protect_formatting = false;
        let r2 = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let h1_unlocked = r2["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Heading1").unwrap();
        assert_eq!(h1_unlocked["bodyAvailable"], json!(true), "{h1_unlocked}");
    }

    #[test]
    fn preview_keeps_direct_numbering_when_target_is_a_different_style() {
        // A directly numbered Normal paragraph votes for h2, but the proposed h2 write would clear
        // that direct number. The untouched default must keep the row so the user's list survives.
        let mut s = session("1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering =
            Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "Normal").cloned().expect("normal row");
        assert_eq!(row["suggested"], json!("keep"), "{row}");

        s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "Normal", "target": "h2"}
        ]})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(style(&s, 0), "Heading2");
        assert!(p.props.numbering.is_none(), "an explicit h2 choice must still clear the override");
    }

    #[test]
    fn custom_heading_target_writes_the_same_numbering_rule_preflight_uses() {
        // A localized/custom heading style must not be treated differently from `Heading2`: the
        // preflight predicate and the actual write must agree so a second Apply is a true no-op.
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| st.id != "Heading2");
            styles.styles.push(Style {
                id: "SectionLevel".into(),
                name: "Section".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(1), ..Default::default() },
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering =
            Some(wordcraft_doc::props::NumRef { num: 7, level: 0 });
        let map = json!({"map": [{"styleId": "Normal", "target": "h2"}]});
        s.run("tools.applyHeadingStyles", &map).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(style(&s, 0), "SectionLevel");
        assert!(p.props.numbering.is_none(), "the custom heading role also owns the number");
        let again = s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(again["unchanged"], json!(1), "preflight and write must agree: {again}");
    }

    #[test]
    fn apply_rejects_non_object_params_before_editing() {
        // A bare array of rows must not be mistaken for an omitted `map` by the CLI path.
        let mut s = session("1.1 Scope");
        let err = s
            .run("tools.applyHeadingStyles", &json!([
                {"styleId": "Normal", "target": "keep"}
            ]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("object"), "{err}");
        assert_eq!(style(&s, 0), "Normal", "nothing was written before rejecting the params");
        assert_eq!(texts(&s), ["1.1 Scope"]);

        let ok = s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        assert_eq!(ok["newHeadings"], json!(1), "an empty object still uses prefix-based Apply: {ok}");
        assert_eq!(style(&s, 0), "Heading2");
    }

    #[test]
    fn preview_keeps_an_inherited_generated_list_label() {
        // A custom body style can supply the list number without a direct NumRef. The default
        // suggestion must not replace it with an unnumbered Heading2 (#10126 round-11 review).
        let mut s = session("1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.numbering", &json!({"kind": "outline"})).unwrap();
        let num = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.unwrap();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "NumberedBody".into(),
                name: "Numbered body".into(),
                kind: StyleKind::Paragraph,
                para: ParaProps { numbering: Some(num), ..Default::default() },
                ..Default::default()
            });
        }
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.props.style = Some("NumberedBody".into());
        p.props.numbering = None;

        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "NumberedBody").cloned().expect("body row");
        assert_eq!(row["suggested"], json!("keep"), "{row}");

        s.run("tools.applyHeadingStyles", &json!({"map": [
            {"styleId": "NumberedBody", "target": "h2"}
        ]})).unwrap();
        assert_eq!(style(&s, 0), "Heading2", "an explicit h2 is still allowed");
        assert!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.numbering.is_none());
    }

    #[test]
    fn preview_keeps_a_legal_number_that_references_a_bullet_level() {
        // list.define allows a legal Decimal level whose template references a Bullet level;
        // the renderer turns that reference into a decimal, so it is still a generated label.
        let mut s = session("1.1 Scope");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        let levels = json!([
            {"format": "bullet", "text": "•"},
            {"format": "decimal", "text": "%1.", "legal": true}
        ]);
        let r = s.run("list.define", &json!({"levels": levels, "apply": false})).unwrap();
        let num = r["num"].as_u64().unwrap() as u32;
        let numbering = Some(wordcraft_doc::props::NumRef { num, level: 1 });
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = numbering;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "LegalBody".into(), name: "Legal body".into(), kind: StyleKind::Paragraph,
                para: ParaProps { numbering, ..Default::default() },
                ..Default::default()
            });
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("LegalBody".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = None;

        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "LegalBody").cloned().expect("body row");
        assert_eq!(row["suggested"], json!("keep"), "a legal Bullet reference still renders a number: {row}");
    }

    #[test]
    fn apply_rejects_unknown_source_style_ids_without_editing() {
        // A typo must not drop the row and let prefix inference promote the paragraph anyway.
        let mut s = session("1.1 Scope");
        let err = s
            .run("tools.applyHeadingStyles", &json!({"map": [
                {"styleId": "Nromal", "target": "keep"}
            ]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("unknown"), "{err}");
        assert_eq!(style(&s, 0), "Normal");
        assert_eq!(texts(&s), ["1.1 Scope"]);

        // A valid partial map still leaves unlisted styles to prefix inference.
        let ok = s
            .run("tools.applyHeadingStyles", &json!({"map": [
                {"styleId": "Heading1", "target": "keep"}
            ]}))
            .unwrap();
        assert_eq!(ok["newHeadings"], json!(1), "prefix inference survives a valid partial map: {ok}");
        assert_eq!(style(&s, 0), "Heading2");
    }

    #[test]
    fn preview_reports_only_usable_heading_levels() {
        let mut s = session("1.1 Scope");
        let missing: Vec<String> = s
            .doc
            .styles
            .styles
            .iter()
            .filter(|st| super::resolved_level(&s, &st.id) == Some(9))
            .map(|st| st.id.clone())
            .collect();
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.retain(|st| !missing.contains(&st.id));
        }
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let levels = r["availableHeadingLevels"].as_array().unwrap();
        assert!(!levels.iter().any(|v| v == &json!(9)), "no h9 target: {r}");
        assert!(levels.iter().any(|v| v == &json!(2)), "h2 remains available: {r}");
    }

    #[test]
    fn a_locked_level_is_offered_when_formatting_protection_is_off() {
        // Apply accepts an explicit Normal → h2 mapping to a locked target when formatting
        // protection is off, so the picker must keep that level selectable. Only the protected
        // case removes it (#10126 post-push review).
        let mut s = session("1.1 Scope");
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading2").unwrap().locked = true;
        s.doc.settings.protect_formatting = false;
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let levels = r["availableHeadingLevels"].as_array().unwrap();
        assert!(levels.iter().any(|v| v == &json!(2)), "a locked h2 is selectable with protection off: {r}");

        s.doc.settings.protect_formatting = true;
        let r2 = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let levels2 = r2["availableHeadingLevels"].as_array().unwrap();
        assert!(!levels2.iter().any(|v| v == &json!(2)), "a locked h2 is hidden with protection on: {r2}");
    }

    #[test]
    fn preview_keeps_a_literal_list_participant_that_restarts_later_items() {
        // A level with `numFmt="none"` shows no label, but the paragraph still carries the
        // level-1 restart: turning it into a heading would renumber the level-2 items after it.
        let mut s = session("1. First\n第一章 Marker\n2. Second");
        let levels = json!([
            {"format": "none", "text": ""},
            {"format": "decimal", "text": "%2."}
        ]);
        let num = s.run("list.define", &json!({"levels": levels, "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let mut marker = Style {
                id: "MarkerBody".into(),
                name: "Marker body".into(),
                kind: StyleKind::Paragraph,
                ..Default::default()
            };
            // The level-0 restart belongs to the style, not to a direct NumRef on the marker
            // paragraph. With a direct NumRef the preview picks `keep` through the
            // `numbering_needs_clear` path and never exercises inherited list participation,
            // so the regression would pass even if that comparison were removed (#10126
            // full-review finding 4898989733).
            marker.para.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            styles.styles.push(marker);
        }
        for (i, path) in s.doc.para_paths(StoryRef::Body).into_iter().enumerate() {
            let p = s.doc.para_mut(StoryRef::Body, &path).unwrap();
            if i == 1 {
                p.props.style = Some("MarkerBody".into());
            } else {
                p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 1 });
            }
        }
        let r = s.run("tools.previewHeadingStyleMap", &json!({})).unwrap();
        let row = r["styles"].as_array().unwrap().iter().find(|x| x["id"] == "MarkerBody").cloned().expect("marker row");
        assert_eq!(row["suggested"], json!("keep"), "{row}");
    }

    #[test]
    fn an_unavailable_body_target_fails_before_any_paragraph_changes() {
        let mut s = session("第一章 概述\n正文内容");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.get_mut("Normal").unwrap().para.outline_level = Some(1);
        }
        let before = s.doc.clone();
        let err = s
            .run("tools.applyHeadingStyles", &json!({"map": [{"styleId": "Heading1", "target": "body"}]}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("body target is unavailable"), "{err}");
        assert_eq!(s.doc, before, "preflight refuses before writing");
    }

    #[test]
    fn tracked_prefix_removal_remaps_a_caret_after_the_own_insertion() {
        let mut s = session("Scope text");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("text.insert", &json!({"text": "1.1 "})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 6}})).unwrap();
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text, "1.1 Scope text");

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "{r}");
        assert_eq!(s.sel.focus.off, 2, "the caret follows the text backwards over the removed prefix");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text, "Scope text", "the author's own insertion is physically removed");
    }

    #[test]
    fn split_own_insertion_ranges_remap_both_endpoints_from_the_end() {
        // Two runs of the author's own insertion are removed: [0,1) and [1,4), both using
        // original offsets. An endpoint just after the prefix must land at byte 0, not byte 1:
        // applying the ranges forward would compare an already-shifted offset to the next range's
        // original start (#10126 review).
        let path = Path::top(0);
        let removed = vec![(path.clone(), 0, 1), (path.clone(), 1, 4)];
        for off in [4, 5, 6] {
            let pos = Pos::new(StoryRef::Body, path.clone(), off);
            let mapped = super::remap_removed_position(pos, StoryRef::Body, &removed);
            assert_eq!(mapped.off, off - 4, "byte {off} crosses both removed runs");
        }
        let inside = super::remap_removed_position(
            Pos::new(StoryRef::Body, path.clone(), 2), StoryRef::Body, &removed);
        assert_eq!(inside.off, 0, "an endpoint inside the second run lands at its start");
        let other = super::remap_removed_position(
            Pos::new(StoryRef::Body, Path::top(1), 4), StoryRef::Body, &removed);
        assert_eq!(other.off, 4, "another paragraph is untouched");
    }

    #[test]
    fn a_recorded_apply_then_f4_keeps_its_replay_intent_in_a_macro() {
        // Recording `Normal -> h1` Apply followed by F4 stores a nested Apply with replay intent.
        // Replaying the saved macro on a fresh copy must not run two plain Applies (the second
        // would re-infer h2 from the h1 the first wrote) (#10126 full-review finding 4900897062).
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        let mut s = session("1.1 Scope");
        s.run("tools.recordMacro", &json!({"name": "h1thenF4"})).unwrap();
        s.run("tools.applyHeadingStyles", &map).unwrap();
        s.run("edit.repeat", &json!({})).unwrap();
        s.run("tools.recordMacro", &json!({})).unwrap();
        assert_eq!(style(&s, 0), "Heading1");

        // Reset the document in the same session (macros are session state, not copied to a new
        // session), then replay the saved macro on the fresh copy.
        s.run("document.setText", &json!({"text": "1.1 Scope"})).unwrap();
        s.run("tools.macros", &json!({"run": "h1thenF4"})).unwrap();
        assert_eq!(style(&s, 0), "Heading1", "the macro's Apply+F4 must not degrade to Heading2");
    }

    #[test]
    fn cleanup_defers_a_list_item_prefix_while_a_prior_item_is_pending_deletion() {
        // With a track-deleted first item in one `upperRoman` list starting at 0, the counter scan
        // counts it and renders `I` for the survivor — but accepting the deletion leaves start 0
        // and no Roman number. Cleanup must defer the survivor's manual prefix, keeping `1.1 `
        // (#10126 full-review finding 4900897058; hardened for review event 6316278600: exercise
        // the real accept, not just clearing the deletion marker by hand).
        let mut s = session("1.1 First\n1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for i in 0..2 {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
        // Track-delete the first item's text AND mark as a real pending whole-item deletion.
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Delete, "Alice", ""));
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            for r in &mut p.runs { r.props.del = Some(0); }
            p.mark.del = Some(0);
        }

        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the affected item's prefix is deferred: {r}");
        assert_eq!(texts(&s)[1], "1.1 Scope", "the survivor keeps its only number before acceptance");

        // Accepting the deletion joins the emptied first item into its follower, leaving the
        // survivor as item 1 of a start-0 list (no Roman number): the deferred manual prefix must
        // now be the only visible number.
        s.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(texts(&s), vec!["1.1 Scope"], "the deleted first item joins away, survivor keeps its prefix");
        // After acceptance the survivor is item 1 of a start-0 list: its automatic Roman number
        // renders empty, so cleanup must STILL keep the manual prefix — it is the only number.
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(texts(&s), vec!["1.1 Scope"], "the survivor's only number survives acceptance + cleanup: {r}");
    }

    #[test]
    fn cleanup_defers_a_later_item_when_an_earlier_list_join_is_pending() {
        // Only the second paragraph starts in an upperRoman `%1` list at 0. With Track Formatting
        // on, the first paragraph is joined to the same list, saving a formatting revision whose
        // old state had no numbering. The counter scan now counts the join and renders `I` for the
        // survivor, so cleanup would delete `1.1 `; Reject All drops the join and leaves the
        // survivor as item 1 of a start-0 list with no Roman label. Defer it
        // (#10126 full-review finding 4901885772).
        let mut s = session("1.1 Scope\n1.1 Outline");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        // Both paragraphs are Heading2 so cleanup considers them eligible.
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        // Second paragraph is the confirmed list member; first joins with a pending change.
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("review.trackingOptions", &json!({"trackFormatting": true})).unwrap();
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            // The old state had no list membership: rejecting removes this counter.
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps::default(),
            );
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the later item is deferred: {r}");
        assert_eq!(texts(&s)[1], "1.1 Outline", "the survivor keeps its only number");
        // Reject All removes the joined first item from the list; the kept prefix survives.
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(texts(&s)[1], "1.1 Outline", "the prefix survived the rejected list join");
    }

    #[test]
    fn current_writes_are_separate_from_replayed_historical_paths() {
        // `current_paths` holds only paragraphs this invocation actually wrote, never historical
        // paths carried over on Repeat. A formatting refresh must use it so an unrelated paragraph
        // that now occupies a historical path is not recorded as our product
        // (#10126 full-review finding 4900807655; hardened for review event 6316278600: exercise
        // the refresh through Repeat with a historical-path occupant and a new write elsewhere).
        let mut s = session("1.1 Scope\nplain body text");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("Normal".into());
        s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.style = Some("Heading1".into());
        let map = json!({"map": [{"styleId": "Normal", "target": "h1"}]});
        // First Apply writes paragraph 0; it becomes a historical path in the provenance.
        s.run("tools.applyHeadingStyles", &map).unwrap();
        {
            let h = s.heading_applied.get(&s.document_id()).unwrap();
            assert!(h.paths.contains(&Path::top(0)));
            assert!(h.current_paths.contains(&Path::top(0)));
        }
        // An unrelated paragraph now occupies that historical path. Make it an excluded TOC1
        // entry so Repeat won't re-evaluate it as an eligible `1.1 Scope` heading and write h2 —
        // this test must not depend on the path-only identity bug (review 4901387609). Bump its
        // revision so a refresh keyed on `h.paths` would wrongly record it as our product.
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.style = Some("TOC1".into());
            p.touch();
        }
        let unrelated_rev = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().rev;
        // Make paragraph 1 a fresh candidate and Repeat: only it is written this invocation.
        // Replace the block rather than editing `text` in place so run lengths stay consistent.
        s.doc.body[1] = std::sync::Arc::new(wordcraft_doc::Block::Para(
            wordcraft_doc::Paragraph::with_text("1.1 Second".into(), wordcraft_doc::props::CharProps::default()),
        ));
        s.run("edit.repeat", &json!({})).unwrap();
        let h = s.heading_applied.get(&s.document_id()).unwrap();
        assert!(h.paths.contains(&Path::top(0)), "the historical path stays for identity matching");
        assert!(!h.current_paths.contains(&Path::top(0)), "the historical-path occupant is not a current write");
        assert!(h.current_paths.contains(&Path::top(1)), "the freshly written paragraph is a current write");
        assert!(!h.para_revs.contains(&unrelated_rev),
            "the unrelated paragraph's revision must not enter para_revs through the refresh");
    }

    #[test]
    fn live_prefix_ignores_hidden_runs() {
        // Hidden text (Show Hidden off) is not drawn by layout, so it must not count as the
        // visible title that survives a prefix cleanup (#10126 review, finding 4901418329).
        let mut s = session("1.1 Scope");
        // Hide the `Scope` run: mark its only run hidden (offsets 4..9).
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.runs.clear();
            p.runs.push(wordcraft_doc::para::Run { len: 4, props: wordcraft_doc::props::CharProps::default() });
            p.runs.push(wordcraft_doc::para::Run { len: 5, props: wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() } });
        }
        let (_, _, live_len) = live_prefix(&s, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()).unwrap();
        assert_eq!(live_len, 4, "only the visible `1.1 ` is counted, not the hidden title");
        // Visible title counts in full: removing the hidden flag restores the whole live length.
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().runs[1].props.hidden = None;
        let (_, _, live_len) = live_prefix(&s, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()).unwrap();
        assert_eq!(live_len, 9, "a visible title counts toward the live prefix length");
    }

    #[test]
    fn live_prefix_ignores_char_style_hidden_runs() {
        // A run can be hidden by its character style with no direct `hidden` flag at all — layout
        // honours the resolved character formatting. `live_prefix` must use that same resolved
        // value or it counts an invisible title as surviving and deletes the only visible number
        // (#10126 review, finding 4901569338).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "VanishChar".into(), name: "Vanish Char".into(), kind: StyleKind::Character,
                chr: wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() },
                ..Default::default()
            });
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.runs.clear();
            p.runs.push(wordcraft_doc::para::Run { len: 4, props: wordcraft_doc::props::CharProps::default() });
            p.runs.push(wordcraft_doc::para::Run {
                len: 5,
                props: wordcraft_doc::props::CharProps { style: Some("VanishChar".into()), ..Default::default() },
            });
        }
        let (_, _, live_len) = live_prefix(&s, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()).unwrap();
        assert_eq!(live_len, 4, "a char-style-hidden title is invisible just like a direct hidden run");
        // Removing the character-style reference restores the full live length.
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().runs[1].props.style = None;
        let (_, _, live_len) = live_prefix(&s, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()).unwrap();
        assert_eq!(live_len, 9, "a visible title keeps its text in the live prefix");
    }

    #[test]
    fn cleanup_keeps_the_manual_number_for_an_override_only_list() {
        // A native JSON list can carry a Decimal `%1.` level override with no abstract definition.
        // `automatic_numbering` sees the override, but the renderer (and the empty-label scan)
        // cannot produce a label, so the manual number is the only visible one (#10126 review,
        // finding 4901418327).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1.", "start": 1}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let numbering = std::sync::Arc::make_mut(&mut s.doc.numbering);
            // Keep the num's own override, drop the abstract definition it would resolve through.
            numbering.abstracts.clear();
            if let Some(n) = numbering.nums.iter_mut().find(|n| n.id == num) {
                if n.level_overrides.is_empty() {
                    n.level_overrides.push((0, wordcraft_doc::numbering::Level {
                        format: wordcraft_doc::section::NumFormat::Decimal,
                        text: "%1.".into(), start: 1, ..Default::default()
                    }));
                }
            }
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(texts(&s), ["1.1 Scope"], "an override with no abstract renders nothing: {r}");
    }

    #[test]
    fn pending_mark_insertion_defers_a_later_list_item() {
        // Rejecting a pending inserted paragraph mark removes that item from the counter, which can
        // turn a survivor's apparently-redundant manual number into its only number. The defer
        // scan must treat an unresolved insertion like an unresolved deletion (#10126 review,
        // finding 4901352755).
        let mut s = session("1.1 Scope\n1.2 Second");
        let num = s.run("list.define", &json!({"levels": [{"format": "decimal", "text": "%1.", "start": 1}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for i in 0..2 {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
        assert!(list_paths_with_pending_deletion(&s).is_empty(), "no pending revision yet");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.ins = Some(7);
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(1)), "the later item must be deferred after a pending insertion");
        assert!(!affected.contains(&Path::top(0)), "the inserted item itself is not a survivor to defer");
    }

    #[test]
    fn pending_list_level_change_defers_a_later_item() {
        // A tracked Increase Indent moves an earlier item to a deeper level of the same list, so
        // the list ID is unchanged but the survivor's rendered counter changes. Comparing only the
        // ID misses the pending change and cleanup deletes the survivor's only manual number
        // (#10126 current-head review).
        let mut s = session("1.1 Scope\n1.1 Outline");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "none", "text": "", "start": 1},
            {"format": "upperRoman", "text": "%2", "start": 0}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for i in 0..2 {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering =
                Some(wordcraft_doc::props::NumRef { num, level: 1 });
        }
        // The first item was indented from level 0 to 1 with tracking on: old level differs,
        // same num. Rejecting it restores level 0 and restarts the survivor at zero.
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            let mut old = p.props.clone();
            old.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, old);
        }
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(1)), "a tracked level change must defer the later item");
    }

    #[test]
    fn pending_numbering_off_defers_a_later_item_via_the_old_list() {
        // Turning numbering off on a middle paragraph stores num: 0; cleanup must read its saved
        // level-0 membership so the later item is deferred. Reject All restores that membership
        // and restarts the final item, leaving its manual number as its only number (#10126
        // current-head review).
        let mut s = session("1.1 Zero\n1.1 Middle\n1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "none", "text": "", "start": 1},
            {"format": "upperRoman", "text": "%2", "start": 0}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for (i, level) in [1u8, 0, 1].into_iter().enumerate() {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering =
                Some(wordcraft_doc::props::NumRef { num, level });
        }
        // Middle paragraph: live numbering switched off, old props keep the level-0 list.
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            let old = p.props.clone();
            p.props.numbering = None;
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, old);
        }
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(2)), "the last item must be deferred via the middle's old list");
    }

    #[test]
    fn pending_conversion_to_a_start_zero_roman_list_keeps_the_manual_number() {
        // A pending unnumbered-heading conversion whose restored body carries a valid NumRef to an
        // upper-Roman list starting at 0: that reference renders no marker, so Reject All leaves
        // unnumbered body text with the prefix already deleted (#10126 current-head review).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "upperRoman", "text": "%1", "start": 0}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            let mut old = p.props.clone();
            old.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            p.props.style = Some("Heading2".into());
            p.props.numbering = None;
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, old);
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the start-0 Roman list renders no number: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the manual prefix must survive");
    }

    #[test]
    fn cleanup_defers_a_conversion_whose_restored_number_depends_on_a_pending_join() {
        // `Scope` is converted to unnumbered Heading2 (its direct list reference cleared, old ref
        // saved). An earlier paragraph is pending-joined into the same start-0 Roman list. Restoring
        // only Scope's old ref counts the earlier join and predicts a rendered `I`, allowing the
        // prefix to be removed; Reject All drops the join and leaves Scope at Roman zero with no
        // number. The guard must replay both rejections (#10126 review, finding 4903725492).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        // Insert an earlier unnumbered paragraph that will be pending-joined into the list.
        s.doc.insert_block(StoryRef::Body, &Path::top(0),
            wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::with_text("joined".into(), Default::default()))).unwrap();
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("review.trackingOptions", &json!({"trackFormatting": true})).unwrap();
        let num_ref = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        {
            // Earlier paragraph joins the list (old state unnumbered).
            let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p0.props.numbering = num_ref;
            p0.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, ParaProps::default());
            // Scope: converted to unnumbered heading; its old state carried the list ref.
            let p1 = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            p1.props.numbering = None;
            p1.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, ParaProps { numbering: num_ref, ..Default::default() });
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "the conversion must be deferred: {r}");
        assert_eq!(texts(&s)[1], "1.1 Scope", "the prefix survives until the pending join is resolved");
    }

    #[test]
    fn cleanup_defers_a_heading_whose_role_comes_from_a_pending_style_change() {
        // A tracked outline-level edit is recorded on the style definition, not the paragraph.
        // Cleanup sees a heading via the resolved style and would delete the manual prefix, but
        // Reject All restores the unnumbered ReportBody and the number is lost. Defer it
        // (#10126 review, finding 4903725487).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(0), ..Default::default() }, // pending heading role
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0,
                    ParaProps::default(), // rejected: unnumbered body, no outline level
                ),
                ..Default::default()
            });
            s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ReportBody".into());
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "a heading role from a pending style change is deferred: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the manual prefix survives until the style change is resolved");
    }

    #[test]
    fn cleanup_defers_a_style_revision_whose_restored_number_renders_empty() {
        // A tracked style edit makes ReportBody a heading and points it at a start-0 upper-Roman
        // list. Reject All restores an unnumbered body with that same NumRef, whose Roman label
        // renders nothing; the manual prefix is the only number and must survive (#10126 19:25
        // review).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps {
                    outline_level: Some(0),
                    numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                    ..Default::default()
                },
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0,
                    ParaProps {
                        numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                        ..Default::default()
                    }, // rejected: unnumbered body, but a start-0 Roman number renders empty
                ),
                ..Default::default()
            });
            s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ReportBody".into());
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "an empty rendered number must not count as a generated number: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the manual prefix is the only visible number");
    }

    #[test]
    fn cleanup_defers_a_style_revision_when_live_resolution_hides_the_saved_list() {
        // The paragraph's pending change is from ReportBody to unnumbered Heading2, so both live
        // resolutions look unnumbered and the pending-list override map omits the paragraph.
        // ReportBody's rejected style, however, is an unnumbered body in a start-0 Roman list:
        // the style guard sees that list, while the counter scan must replay the SAVED props
        // through the rejected stylesheet to see that it renders no marker (#10126 local review).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "upperRoman", "text": "%1", "start": 0}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(0), ..Default::default() }, // live: heading, no list
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0,
                    ParaProps {
                        numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                        ..Default::default()
                    }, // rejected: body in a start-0 Roman list that renders empty
                ),
                ..Default::default()
            });
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.style = Some("Heading2".into());
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps { style: Some("ReportBody".into()), ..Default::default() },
            );
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "scan and guard must inspect the same saved state: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the manual prefix is the only visible number");
    }

    #[test]
    fn cleanup_defers_a_style_revision_whose_restored_level_has_no_counter() {
        // A rejected `none` level with an empty template has no %N placeholder: even though its
        // NumRef is nonzero, no generated label survives Reject All. The style guard must use the
        // same template check as `automatic_numbering`, not just a non-bullet test (#10126 local
        // review).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "none", "text": "", "start": 1}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps {
                    outline_level: Some(0),
                    numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                    ..Default::default()
                },
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0,
                    ParaProps {
                        numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                        ..Default::default()
                    }, // rejected: body whose level renders no label at all
                ),
                ..Default::default()
            });
            s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ReportBody".into());
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "a template with no counter placeholder is unnumbered: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the manual prefix is the only visible number");
    }

    #[test]
    fn cleanup_still_cleans_when_a_restored_style_level_references_a_real_counter() {
        // Guard against over-deferring: a restored body style whose level template references a
        // real decimal level still supplies a generated number, so the manual prefix remains
        // redundant (#10126 local review).
        let mut s = session("1.1 Scope");
        let num = s.run("list.define", &json!({"levels": [
            {"format": "decimal", "text": "%1.", "start": 1}
        ], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps {
                    outline_level: Some(0),
                    numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                    ..Default::default()
                },
                para_change: wordcraft_doc::props::PropChange::boxed(
                    0,
                    ParaProps {
                        numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                        ..Default::default()
                    },
                ),
                ..Default::default()
            });
            s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.style = Some("ReportBody".into());
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "a real restored counter keeps the prefix redundant: {r}");
        assert_eq!(texts(&s)[0], "Scope");
    }

    #[test]
    fn cleanup_defers_when_style_and_paragraph_revisions_together_hide_the_number() {
        // The style definition and the paragraph each carry a tracked outline-level change.
        // The paragraph guard checks old props against the live heading style and the style guard
        // checks the restored style against the live direct outline, so both authorize deletion;
        // Reject All then leaves unnumbered body text without its manual number. Resolve the saved
        // paragraph props against the Reject-All stylesheet (#10126 current-head review).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            styles.styles.push(Style {
                id: "ReportBody".into(), name: "Report Body".into(), kind: StyleKind::Paragraph,
                para: ParaProps { outline_level: Some(0), ..Default::default() }, // pending heading role
                para_change: wordcraft_doc::props::PropChange::boxed(0, ParaProps::default()),
                ..Default::default()
            });
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.props.style = Some("ReportBody".into());
            p.props.outline_level = Some(0); // pending direct heading role
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps { style: Some("ReportBody".into()), ..Default::default() },
            );
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "both tracked changes must be restored together: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope", "the only visible number must survive");
    }

    #[test]
    fn cleanup_keeps_a_signed_second_dimension() {
        // `1.25 × −2.50 mm` is one two-dimensional measurement: the typographic minus before the
        // second value must not let cleanup delete the first dimension (#10126 current-head review).
        let mut s = session("1.25 × −2.50 mm\n1.25 Scope");
        for i in 0..2 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "only the ordinary heading is cleaned: {r}");
        assert_eq!(texts(&s)[0], "1.25 × −2.50 mm", "the signed dimension keeps its leading value");
        assert_eq!(texts(&s)[1], "Scope");
    }

    #[test]
    fn cleanup_defers_a_pending_default_style_heading_role() {
        // A plain paragraph has no explicit style id and inherits Normal. A tracked heading role
        // added to Normal must still be evaluated against the rejected stylesheet; exiting the
        // style guard because the saved paragraph has no `style` loses the manual number
        // (#10126 current-head review).
        let mut s = session("1.1 Scope");
        {
            let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
            let normal = styles.styles.iter_mut().find(|st| st.id == "Normal").unwrap();
            normal.para = ParaProps { outline_level: Some(0), ..Default::default() };
            normal.para_change = wordcraft_doc::props::PropChange::boxed(0, ParaProps::default());
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "a pending Normal heading role must defer: {r}");
        assert_eq!(texts(&s)[0], "1.1 Scope");
    }

    #[test]
    fn pending_reject_overrides_suppress_an_inserted_predecessor() {
        // A tracked-inserted earlier list item supplies a counter value in the live document but
        // is removed by Reject All. It must be modelled as a non-participant even without a
        // paragraph format change, or a later start-zero Roman item looks numbered
        // (#10126 current-head review).
        let mut s = session("Lead\nScope");
        {
            let n = Some(wordcraft_doc::props::NumRef { num: 1, level: 0 });
            let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p0.props.numbering = n;
            p0.mark.ins = Some(7);
            s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().props.numbering = n;
        }
        let overrides = pending_list_reject_overrides(&s);
        assert_eq!(overrides.get(&Path::top(0)).and_then(|p| p.numbering),
            Some(wordcraft_doc::props::NumRef { num: 0, level: 0 }),
            "an inserted predecessor must not count after Reject All: {overrides:?}");
    }

    #[test]
    fn rejected_state_overrides_restore_every_paragraph_and_suppress_inserts() {
        // The style-level scan needs the saved props of every paragraph, not just the subset whose
        // live list membership changed; inserted paragraphs still must not contribute counters
        // (#10126 local review).
        let mut s = session("Lead\nScope");
        let num = 7;
        {
            let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p0.props.numbering = None;
            p0.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps {
                    numbering: Some(wordcraft_doc::props::NumRef { num, level: 0 }),
                    ..Default::default()
                },
            );
            s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().mark.ins = Some(7);
        }
        let overrides = rejected_state_overrides(&s);
        assert_eq!(overrides.len(), 2, "every body paragraph must have a saved-state override: {overrides:?}");
        assert_eq!(overrides.get(&Path::top(0)).and_then(|p| p.numbering),
            Some(wordcraft_doc::props::NumRef { num, level: 0 }),
            "the saved list of an unrelated formatting change must be restored");
        assert_eq!(overrides.get(&Path::top(1)).and_then(|p| p.numbering),
            Some(wordcraft_doc::props::NumRef { num: 0, level: 0 }),
            "an inserted paragraph must still be suppressed");
    }

    #[test]
    fn cleanup_defers_a_tail_after_a_tracked_split() {
        // The tail of a tracked split inherits the heading. Rejecting the split rejoins it to
        // the text before it, so deleting its manual number here would be unrecoverable
        // (#10126 current-head review).
        let mut s = session("See \n1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.ins = Some(7);
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "a split tail must be deferred: {r}");
        assert_eq!(texts(&s)[1], "1.1 Scope");
    }

    #[test]
    fn cleanup_does_not_defer_a_body_heading_after_a_table_cell() {
        // `para_paths` flattens nested tables into document order, so the last cell paragraph can
        // sit immediately before a body heading. Rejecting a split there cannot join the two
        // paragraphs (`join_next_para` needs same-container siblings), so the manual number must
        // still clean while a genuine same-container split stays deferred (#10126 review).
        let mut s = session("1.1 Scope");
        let tail = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().clone();
        let mut cell_para = wordcraft_doc::Paragraph::with_text("See".into(), Default::default());
        cell_para.mark.ins = Some(7);
        let mut table = wordcraft_doc::Table::new(1, 1, 100.0);
        table.rows[0].cells[0].blocks = vec![std::sync::Arc::new(wordcraft_doc::Block::Para(cell_para))];
        s.doc.body = vec![
            std::sync::Arc::new(wordcraft_doc::Block::Table(table)),
            std::sync::Arc::new(wordcraft_doc::Block::Para(tail)),
        ];
        let target = wordcraft_doc::Path::top(1);
        s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "a table cell is not a split predecessor: {r}");
        assert_eq!(s.doc.para(StoryRef::Body, &target).unwrap().text, "Scope");
    }

    #[test]
    fn cleanup_defers_a_later_item_when_a_tracked_list_id_change_is_pending() {
        // The middle item moves from list A to list B with Track Formatting on. Only marking B as
        // pending lets cleanup strip the final A item's prefix; rejecting the move returns the
        // middle item to A and can leave the final item unnumbered. Both lists must be deferred
        // (#10126 review, finding 4903725497).
        let mut s = session("1.1 A\n1.1 B\n1.1 C");
        let a = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        let b = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        for i in 0..3 {
            s.run("select.range", &json!({"anchor": {"block": i, "off": 0}, "focus": {"block": i, "off": 0}})).unwrap();
            s.run("para.heading2", &json!({})).unwrap();
        }
        {
            let num_ref = |num| Some(wordcraft_doc::props::NumRef { num, level: 0 });
            let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p0.props.numbering = num_ref(a);
            // Middle item is now in B but its pre-change membership was A.
            let p1 = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            p1.props.numbering = num_ref(b);
            p1.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps { numbering: num_ref(a), ..Default::default() },
            );
            let p2 = s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
            p2.props.numbering = num_ref(a);
        }
        s.doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Format, "Alice", ""));
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(2)),
            "the final item in list A must be deferred when an earlier item's list id is tracked-changed: {affected:?}");
        // Unrelated list B's later items are not affected merely by being in B.
        assert!(!affected.contains(&Path::top(0)), "the first item with no pending predecessor stays eligible");
    }

    #[test]
    fn cleanup_does_not_delete_hidden_text_the_prefix_parser_skipped() {
        // `1.x1 Scope` with only `x` hidden reads as `1.1 Scope` to live_prefix, but the stored
        // endpoint maps past the hidden char. Deleting 0..end would remove `x` too — hidden text
        // the reader did not contribute to the prefix. Cleanup must skip it, while a contiguous
        // `1.1 Scope` still cleans to `Scope` (#10126 review, finding 4903725500).
        let mut s = session("1.x1 Scope");
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.runs.clear();
            p.runs.push(wordcraft_doc::para::Run { len: 2, props: wordcraft_doc::props::CharProps::default() });
            p.runs.push(wordcraft_doc::para::Run { len: 1, props: wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() } });
            p.runs.push(wordcraft_doc::para::Run { len: 6, props: wordcraft_doc::props::CharProps::default() });
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "a prefix spanning hidden text is skipped: {r}");
        assert_eq!(texts(&s)[0], "1.x1 Scope", "the hidden `x` and visible prefix are preserved");
    }

    #[test]
    fn cleanup_keeps_a_prefix_whose_only_suffix_is_an_empty_bookmark() {
        // A bookmark is an inline object with no glyphs. `live_prefix` still needs its bytes in
        // the deletion span map, but the whole-paragraph suffix guard must count only visible
        // content: `1.1 ` plus an empty bookmark keeps its number and its bookmark (#10126
        // current-head review).
        let mut s = session("1.1 ");
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.insert_object(4, InlineObject::BookmarkStart { name: "empty".into() }, &wordcraft_doc::props::CharProps::default()).unwrap();
            p.insert_object(p.len(), InlineObject::BookmarkEnd { name: "empty".into() }, &wordcraft_doc::props::CharProps::default()).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(0), "an empty bookmark is not a visible title: {r}");
        assert_eq!(texts(&s)[0], "1.1 \u{FFFC}\u{FFFC}");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().objects.len(), 2, "the marker bytes survive");
    }

    #[test]
    fn cleanup_still_removes_a_prefix_before_a_visible_title_after_a_bookmark() {
        // The visible-content correction must not spare a real title: `1.1 ` + bookmark markers
        // + `Scope` still cleans to the bookmarked title (#10126 current-head review).
        let mut s = session("1.1 Scope");
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p.insert_object(4, InlineObject::BookmarkStart { name: "kept".into() }, &wordcraft_doc::props::CharProps::default()).unwrap();
            p.insert_object(7, InlineObject::BookmarkEnd { name: "kept".into() }, &wordcraft_doc::props::CharProps::default()).unwrap();
        }
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 0}})).unwrap();
        s.run("para.heading2", &json!({})).unwrap();
        let r = s.run("tools.cleanManualNumbering", &json!({})).unwrap();
        assert_eq!(r["cleaned"], json!(1), "a visible suffix still cleans: {r}");
        assert_eq!(texts(&s)[0], "\u{FFFC}\u{FFFC}Scope");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().objects.len(), 2, "the bookmark survives");
    }

    #[test]
    fn pending_predecessor_in_restored_list_defers_a_currently_unlisted_heading() {
        // A heading with no live list can still be stripped. If Reject All puts it back into a
        // list whose earlier item has an unresolved revision, that restored counter can render
        // empty and leave the heading unnumbered. Defer it even though its current list is none
        // (#10126 current-head review).
        let mut s = session("1.1 A\n1.1 B\n1.1 Standalone");
        let num = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        let num_ref = || Some(wordcraft_doc::props::NumRef { num, level: 0 });
        for i in 0..3 {
            s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap().props.numbering = num_ref();
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().mark.del = Some(0);
        {
            let p = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            let old = p.props.clone();
            p.props.numbering = None;
            p.props.fmt_change = wordcraft_doc::props::PropChange::boxed(0, old);
        }
        s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().props.numbering = None;
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(1)), "the restored list has a pending predecessor: {affected:?}");
        assert!(!affected.contains(&Path::top(2)), "a confirmed standalone heading stays eligible: {affected:?}");
    }

    #[test]
    fn pending_predecessor_in_restored_list_defers_a_current_list_item() {
        // The candidate is currently in list B but Reject All restores it into A, where an
        // earlier item is pending. Checking only the current list misses that restored
        // predecessor and strips the only number the rejected state would leave (#10126
        // current-head review).
        let mut s = session("1.1 A\n1.1 B");
        let a = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        let b = s.run("list.define", &json!({"levels": [{"format": "upperRoman", "text": "%1", "start": 0}], "apply": false})).unwrap()["num"].as_u64().unwrap() as u32;
        {
            let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
            p0.props.numbering = Some(wordcraft_doc::props::NumRef { num: a, level: 0 });
            p0.mark.del = Some(0);
            let p1 = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            p1.props.numbering = Some(wordcraft_doc::props::NumRef { num: b, level: 0 });
            p1.props.fmt_change = wordcraft_doc::props::PropChange::boxed(
                0,
                ParaProps { numbering: Some(wordcraft_doc::props::NumRef { num: a, level: 0 }), ..Default::default() },
            );
        }
        let affected = list_paths_with_pending_deletion(&s);
        assert!(affected.contains(&Path::top(1)), "the restored list's pending predecessor must defer this item: {affected:?}");
    }
}
