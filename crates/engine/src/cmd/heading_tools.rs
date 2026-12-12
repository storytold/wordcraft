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
            .params("{map?: [{styleId, target}]} → {newHeadings, releveled, unchanged, setBody, skipped, forms}"),
        CommandSpec::new(
            "tools.previewHeadingStyleMap",
            "Preview Heading Style Map",
            "View › Macros",
            preview_heading_style_map,
        )
        .params("{} → {styles: [{id, name, count, suggested, reason, sample}], headingLevels}")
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

/// First title character after a prefix's optional trailing spacing, or `None` when the number is
/// followed by a value suffix. Shared by every prefix form, and uses the same spacing rule as the
/// title-boundary check so no delimiter can be accepted on one side but stop the suffix scan on
/// the other (#10126 round-10 review).
fn title_after_prefix_spaces(chars: &[char], at: usize, allow_uncertainty: bool) -> Option<usize> {
    let at = skip_spaces(chars, at);
    if chars.get(at).copied().is_some_and(is_value_suffix) {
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
        let after_sign = if matches!(chars.get(at).copied(), Some('\u{00B1}' | '\u{2212}' | '-')) {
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
    let Some(first) = rest.iter().find(|c| !is_prefix_space(**c)).copied() else {
        return false;
    };
    if is_digit(first) {
        return true;
    }
    if !matches!(first, '.' | '．') {
        return false;
    }
    let after_dot = rest
        .iter()
        .skip_while(|c| is_prefix_space(**c))
        .skip(1)
        .find(|c| !is_prefix_space(**c))
        .copied();
    after_dot.is_some_and(is_digit)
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
            if j < chars.len()
                && matches!(chars[j], '.' | '．')
                && (j + 1 >= chars.len() || !is_digit(chars[j + 1]))
            {
                j += 1;
            }
            // The number must be followed by a title boundary, not a value suffix. `1.1% growth`
            // is a decimal value; treating `1.1` as a manual number would delete it and leave
            // `% growth`. End of text and whitespace/CJK are valid; `%`, letters and digits are not.
            if j < chars.len() && !is_heading_prefix_boundary(chars[j]) {
                return None;
            }
            let level = segments.min(9);
            return make(j, Some(level), 4 + level, true);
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
                return make(j + 1, None, 14, true);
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
fn live_prefix(p: &wordcraft_doc::Paragraph) -> Option<(Prefix, usize, usize)> {
    let mut live = String::new();
    // `ends[live byte offset]` is the original byte offset immediately after that live byte.
    // A char boundary must keep the value written by the previous char: the next live char may
    // start later in the original text when tracked-deleted text sits between them.
    let mut ends = vec![0usize];
    for (range, props) in p.run_ranges() {
        if props.del.is_some() {
            continue;
        }
        let start = range.start;
        for (at, ch) in p.text[range].char_indices() {
            let byte_start = live.len();
            live.push(ch);
            ends.resize(live.len() + 1, 0);
            for k in 1..ch.len_utf8() {
                ends[byte_start + k] = start + at + k;
            }
            ends[live.len()] = start + at + ch.len_utf8();
        }
    }
    let prefix = parse_prefix(&live)?;
    let end = ends.get(prefix.bytes).copied().unwrap_or(p.text.len());
    Some((prefix, end, live.len()))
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

fn heading_style_id(s: &Session, level: u8) -> Option<String> {
    // A style whose name says "Heading 4" but whose resolved outline is empty is not a heading
    // in this document: applying it would report a new heading the navigation pane cannot show.
    let eligible = |st: &wordcraft_doc::Style| {
        // A customized TOC style may carry an outline level, but it is never a valid heading
        // target: assigning it would make Clean Manual Numbering skip the paragraph (#10126 review).
        st.kind == StyleKind::Paragraph
            && !is_toc_style(&st.id, &st.name)
            && resolved_level(s, &st.id) == Some(level)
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
    use wordcraft_doc::section::NumFormat;
    let n = s.doc.styles.resolve_para(props).numbering?;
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
        // (finding 4897064570). Only paragraphs with no explicit row reach this skip: Apply still
        // processes explicit rows and clears numbering overrides, so their lock checks stay
        // (#10126 round-3/5 review). Apply and preflight share this one decision.
        if mapped.is_none()
            && use_map
            && s.replaying
            && s.heading_applied.get(&s.document_id()).is_some_and(|h| {
                h.map_sig == sig && h.paths.contains(&path)
            })
        {
            continue;
        }
        // A style absent from the map (including an empty `map: []`) still falls through to the
        // numbering-prefix path in apply_heading_styles, so validate the derived target too.
        let derived = mapped.or_else(|| {
            live_prefix(p)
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
        if let Some(level) = live_prefix(p).and_then(|(prefix, _, _)| prefix.level) {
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
    Ok(json!({
        "styles": styles,
        "headingLevels": 9,
        "availableHeadingLevels": available_levels,
        "bodyBlocked": body_blocked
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
        rows.iter()
            .map(|row| {
                let id = row.get("styleId").and_then(Value::as_str).ok_or_else(|| {
                    CmdError::Params("`map` rows need a string `styleId`".into())
                })?;
                let target = row.get("target").and_then(Value::as_str).and_then(parse_target).ok_or_else(|| {
                    CmdError::Params(format!("invalid `target` for style `{id}`"))
                })?;
                Ok((id.to_string(), target))
            })
            .collect::<Result<BTreeMap<String, Target>, CmdError>>()?
    } else {
        BTreeMap::new()
    };
    // A typo in a script's `styleId` must not silently drop the row and fall through to prefix
    // promotion. Valid partial maps still omit styles on purpose and keep inference for them
    // (#10126 review).
    if use_map {
        let known = source_style_ids(s);
        for id in map.keys() {
            if !known.contains(id) {
                return Err(CmdError::Params(format!("unknown `styleId` in map: `{id}`")));
            }
        }
    }
    let sig = map_signature(use_map, &map);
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
    let applied_paths: BTreeSet<Path> = if s.replaying {
        s.heading_applied.get(&doc)
            .filter(|h| h.map_sig == sig)
            .map(|h| h.paths.clone())
            .unwrap_or_default()
    } else { BTreeSet::new() };
    // Paths this call actually writes, recorded for a later repeat. A replay starts from the
    // recorded set so a no-op replay cannot clear it (a second Repeat would otherwise re-infer
    // the paragraph and replace the approved target). A fresh application starts empty and
    // captures every heading and body write (#10126 round-6, findings 4897064567 / 4897075174).
    let mut written: BTreeSet<Path> = applied_paths.clone();

    let paths = s.doc.para_paths(StoryRef::Body);
    let field_paths = field_path_set(s);
    for path in paths {
        if skip_para(s, &path, &field_paths) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let heading = is_heading(s, p);
        let prefix = live_prefix(p).map(|(prefix, _, _)| prefix);

        // In map mode the style's chosen target wins over the paragraph's numbering prefix.
        if use_map {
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
                        written.insert(path.clone());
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
                        written.insert(path.clone());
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
                    // A paragraph this map's earlier application wrote is its own product: keep the
                    // target the person approved instead of re-promoting from its numbering prefix.
                    // Key on the recorded paragraph, not on its style id: a `Heading1 -> body` target
                    // becomes Normal, which a style-based guard cannot distinguish from an
                    // independent existing Normal paragraph that still needs prefix inference
                    // (#10126 round-5 review). On a first call `applied_paths` is empty, so both an
                    // existing Heading1 and an existing Normal keep their prefix treatment.
                    if applied_paths.contains(&path) {
                        unchanged += 1;
                        continue;
                    }
                    // A style absent from the submitted map keeps its numbering-prefix treatment.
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
                written.insert(path.clone());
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
        std::sync::Arc::new(crate::session::HeadingApplied { map_sig: sig, paths: written }),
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

fn empty_rendered_number_paths(s: &Session) -> BTreeSet<Path> {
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
        let Some(n) = s.doc.styles.resolve_para(&p.props).numbering else { continue };
        if n.num == 0 || s.doc.numbering.level(n.num, n.level).is_none() {
            continue;
        }
        let Some((label, def)) = counters.next_label(&s.doc.numbering, n.num, n.level) else { continue };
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
    let mut spans: Vec<(Pos, Pos, u8)> = Vec::new();
    for path in paths {
        if skip_para(s, &path, &field_paths) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let auto = resolved_numbering_is_automatic(s, p) && !empty_numbers.contains(&path);
        if !is_heading(s, p) && !auto {
            continue;
        }
        checked += 1;
        // Only live text identifies a prefix: tracked-deleted digits were already accepted away.
        let Some((prefix, end, live_len)) = live_prefix(p) else { continue };
        // The whole-paragraph guard compares the live prefix length with the live text length.
        // `end` is a stored offset and grows past `live_len` when tracked-deleted text precedes
        // the surviving suffix: `1.x1 S` (x deleted) has live text `1.1 S`, a four-byte live
        // prefix and a stored endpoint of five. Comparing `end` would skip it although `S`
        // remains (#10126 review). `end` stays the deletion span's stored endpoint below.
        if prefix.bytes == 0 || prefix.bytes >= live_len {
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
        assert!(parse_prefix("第1章 % 概述").is_none(), "chapter prefixes share the guard as well");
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
        assert!(parse_prefix("1.25 Scope").is_some(), "a real title after the number still works");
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
            styles.styles.push(Style {
                id: "MarkerBody".into(),
                name: "Marker body".into(),
                kind: StyleKind::Paragraph,
                ..Default::default()
            });
        }
        for (i, path) in s.doc.para_paths(StoryRef::Body).into_iter().enumerate() {
            let level = if i == 1 { 0 } else { 1 };
            let p = s.doc.para_mut(StoryRef::Body, &path).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level });
            if i == 1 {
                p.props.style = Some("MarkerBody".into());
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
}
