//! The two heading clean-up tools ported from the user's Word VBA template:
//! `tools.applyHeadingStyles` reads a manual numbering prefix at the start of each paragraph and
//! puts the document's own heading style on it; `tools.cleanManualNumbering` removes such a prefix
//! only from paragraphs that are headings or carry automatic numbering. Both are document-wide and
//! deliberately conservative: tables, fields, TOC paragraphs and ordinary body numbering are left
//! alone.

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::{Path, Pos, StoryRef};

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
        .params("{} → {styles: [{id, name, count, suggested, reason, sample}], headingLevels}"),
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
                return Some(bytes[i] - b'0');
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

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\u{3000}' | '\t' | '\u{000B}' | '\u{00A0}')
}

fn is_digit(c: char) -> bool {
    c.is_ascii_digit() || ('０'..='９').contains(&c)
}

fn is_chinese_numeral(c: char) -> bool {
    matches!(c, '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十' | '百')
}

fn skip_spaces(chars: &[char], mut i: usize) -> usize {
    while i < chars.len() && is_space(chars[i]) {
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
    let make = |end: usize, level: Option<u8>, form: u8| Prefix { bytes: byte_at(&chars, text, end), level, form };

    // 第X章 / 第X篇 / 第X部分 → 1；第X节 → 2.
    if chars[i] == '第' {
        let mut j = i + 1;
        while j < chars.len() && (is_digit(chars[j]) || is_chinese_numeral(chars[j])) {
            j += 1;
        }
        if j > i + 1 {
            if j + 1 < chars.len() && chars[j] == '部' && chars[j + 1] == '分' {
                return Some(make(skip_spaces(&chars, j + 2), Some(1), 1));
            }
            if j < chars.len() && matches!(chars[j], '章' | '篇') {
                return Some(make(skip_spaces(&chars, j + 1), Some(1), 1));
            }
            if j < chars.len() && chars[j] == '节' {
                return Some(make(skip_spaces(&chars, j + 1), Some(2), 2));
            }
        }
    }

    // （一）→ 2；（1）→ 3. Both half-width and full-width parentheses are accepted.
    if matches!(chars[i], '（' | '(') && i + 2 < chars.len() {
        let (close, form) = if chars[i] == '（' { ('）', 3) } else { (')', 4) };
        if chars[i + 2] == close {
            if is_chinese_numeral(chars[i + 1]) {
                return Some(make(skip_spaces(&chars, i + 3), Some(2), form));
            }
            if is_digit(chars[i + 1]) {
                return Some(make(skip_spaces(&chars, i + 3), Some(3), form));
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
            return Some(make(skip_spaces(&chars, j + 1), Some(1), 5));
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
            if j < chars.len()
                && matches!(chars[j], '.' | '．')
                && (j + 1 >= chars.len() || !is_digit(chars[j + 1]))
            {
                j += 1;
            }
            let level = segments.min(9);
            return Some(make(skip_spaces(&chars, j), Some(level), 4 + level));
        }
        if segments == 1 && j < chars.len() {
            let sep = chars[j];
            let single = sep == '、'
                || ((sep == '.' || sep == '．') && (j + 1 >= chars.len() || !is_digit(chars[j + 1])));
            if single {
                return Some(make(skip_spaces(&chars, j + 1), None, 14));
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

fn skip_para(s: &Session, path: &Path) -> bool {
    if path.cell().is_some() {
        return true;
    }
    let Some(p) = s.doc.para(StoryRef::Body, path) else { return true };
    if has_field(p) {
        return true;
    }
    let resolved = s.doc.styles.resolve_para(&p.props);
    let name = style_name(s, &resolved.style);
    resolved.style.to_ascii_lowercase().starts_with("toc")
        || name.to_ascii_lowercase().starts_with("toc")
        || name.contains("目录")
}

fn is_heading(s: &Session, p: &wordcraft_doc::Paragraph) -> bool {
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

/// A style is only really applied when no direct outline override still wins over it.
fn style_applied(s: &Session, p: &wordcraft_doc::Paragraph, id: &str) -> bool {
    s.doc.styles.resolve_para(&p.props).style == id && p.props.outline_level.is_none()
}

/// Validate every target the command would apply before changing any paragraph. Format-only
/// protection does not run a protected-region post-check, so a locked style would otherwise be
/// changed silently.
fn check_locked_targets(s: &Session, map: &std::collections::BTreeMap<String, Target>, use_map: bool) -> Result<(), CmdError> {
    if !s.doc.settings.protect_formatting {
        return Ok(());
    }
    let mut targets = std::collections::BTreeSet::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        if skip_para(s, &path) {
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        if use_map {
            match map.get(&paragraph_style_id(s, p)).copied() {
                Some(Target::Body) => {
                    targets.insert("Normal".to_string());
                }
                Some(Target::Heading(level)) => {
                    if let Some(id) = super::nav::heading_style_id(s, level) {
                        targets.insert(id);
                    }
                }
                _ => {}
            }
        } else if let Some(level) = parse_prefix(&p.text).and_then(|x| x.level).filter(|l| (1..=9).contains(l))
            && let Some(id) = super::nav::heading_style_id(s, level)
        {
            targets.insert(id);
        }
    }
    for id in targets {
        crate::cmd::protect::check_formatting(s, "para.style", &json!({"style": id}))?;
    }
    Ok(())
}

fn set_style(s: &mut Session, path: &Path, id: &str) {
    let linked = s
        .doc
        .styles
        .resolve_para(&ParaProps { style: Some(id.to_string()), ..Default::default() })
        .numbering
        .is_some_and(|n| n.num != 0);
    let Ok(p) = s.doc.para_mut(StoryRef::Body, path) else { return };
    p.props.style = Some(id.to_string());
    // The target style must decide the outline role; a stale direct override would still show
    // the old level in navigation after the style changed.
    p.props.outline_level = None;
    // As with the navigation-pane promote/demote commands, a style-linked list owns the number;
    // direct numbering would produce a second, contradictory number.
    if (linked || id == "Normal" || id.starts_with("Heading") || id.starts_with("标题"))
        && p.props.numbering.is_some_and(|n| n.num != 0)
    {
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

/// Read-only scan of every paragraph style actually used in the body. Each row gets a suggested
/// target computed from three signals (style name, resolved outline level, manual prefixes on its
/// paragraphs), so cover/title/caption styles default to "keep" and are never auto-demoted.
fn preview_heading_style_map(s: &mut Session, _v: &Value) -> CmdResult {
    use std::collections::BTreeMap;

    let mut stats: BTreeMap<String, (String, usize, BTreeMap<u8, usize>, String)> = BTreeMap::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        if skip_para(s, &path) {
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let id = paragraph_style_id(s, p);
        let name = style_name(s, &id);
        let entry = stats.entry(id.clone()).or_insert_with(|| (name, 0, BTreeMap::new(), String::new()));
        entry.1 += 1;
        if entry.3.is_empty() {
            entry.3 = p.text.chars().take(18).collect();
        }
        if let Some(level) = parse_prefix(&p.text).and_then(|x| x.level) {
            *entry.2.entry(level).or_default() += 1;
        }
    }

    let mut styles = Vec::new();
    for (id, (name, count, votes, sample)) in stats {
        let (suggested, reason) = if let Some(level) = heading_level_in_name(&name).or_else(|| heading_level_in_name(&id)) {
            (target_heading(level), "name")
        } else {
            let outline = s
                .doc
                .styles
                .resolve_para(&ParaProps { style: Some(id.clone()), ..Default::default() })
                .outline_level
                .filter(|l| *l < 9)
                .map(|l| l + 1);
            if let Some(level) = outline {
                (target_heading(level), "outline")
            } else if votes.values().sum::<usize>() * 3 >= count * 2 {
                // Suggest a heading level only when at least two thirds of this style's paragraphs
                // actually carry a manual number. Mixed styles such as Normal stay on "keep" so the
                // mapping dialog never proposes turning ordinary body text into headings.
                let best = votes.iter().max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0))).map(|(l, _)| *l);
                best.map_or((TARGET_KEEP.to_string(), "keep"), |level| (target_heading(level), "prefix"))
            } else {
                (TARGET_KEEP.to_string(), "keep")
            }
        };
        styles.push(json!({
            "id": id,
            "name": name,
            "count": count,
            "suggested": suggested,
            "reason": reason,
            "sample": sample,
        }));
    }
    Ok(json!({"styles": styles, "headingLevels": 9}))
}

fn apply_heading_styles(s: &mut Session, v: &Value) -> CmdResult {
    let mut forms = form_counts();
    let mut new_headings = 0u64;
    let mut releveled = 0u64;
    let mut unchanged = 0u64;
    let mut set_body = 0u64;
    let mut skipped = 0u64;

    // The preview dialog sends `map: [{styleId, target}]` so the person decides which style goes
    // where. Scripts/agents omit it and get VBA v1.4 behaviour: apply by numbering prefix only,
    // never demote anything to body text.
    let map: std::collections::BTreeMap<String, Target> = v
        .get("map")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|row| {
                    let id = row.get("styleId")?.as_str()?;
                    let target = parse_target(row.get("target")?.as_str()?)?;
                    Some((id.to_string(), target))
                })
                .collect()
        })
        .unwrap_or_default();
    let use_map = v.get("map").is_some();
    check_locked_targets(s, &map, use_map)?;

    let paths = s.doc.para_paths(StoryRef::Body);
    for path in paths {
        if skip_para(s, &path) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let heading = is_heading(s, p);
        let prefix = parse_prefix(&p.text);

        // In map mode the style's chosen target wins over the paragraph's numbering prefix.
        if use_map {
            let id = paragraph_style_id(s, p);
            match map.get(&id).copied() {
                Some(Target::Keep) => {
                    unchanged += 1;
                    continue;
                }
                Some(Target::Body) => {
                    if style_applied(s, p, "Normal") {
                        unchanged += 1;
                    } else {
                        set_style(s, &path, "Normal");
                        set_body += 1;
                    }
                    continue;
                }
                Some(Target::Heading(level)) => {
                    let Some(style_id) = super::nav::heading_style_id(s, level) else {
                        skipped += 1;
                        continue;
                    };
                    if style_applied(s, p, &style_id) {
                        unchanged += 1;
                    } else {
                        set_style(s, &path, &style_id);
                        if heading { releveled += 1 } else { new_headings += 1 }
                    }
                    if let Some(prefix) = prefix {
                        bump(&mut forms, prefix.form);
                    }
                    continue;
                }
                None => {
                    // A style absent from the submitted map keeps its numbering-prefix treatment.
                }
            }
        }

        let target_level = prefix.and_then(|x| x.level).filter(|l| (1..=9).contains(l));
        if let Some(level) = target_level {
            let Some(id) = super::nav::heading_style_id(s, level) else {
                skipped += 1;
                continue;
            };
            if style_applied(s, p, &id) {
                unchanged += 1;
            } else {
                let form = prefix.map(|x| x.form);
                set_style(s, &path, &id);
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

fn clean_manual_numbering(s: &mut Session, _v: &Value) -> CmdResult {
    let mut forms = form_counts();
    let mut cleaned = 0u64;
    let mut checked = 0u64;
    let mut skipped = 0u64;

    let paths = s.doc.para_paths(StoryRef::Body);
    for path in paths {
        if skip_para(s, &path) {
            skipped += 1;
            continue;
        }
        let Some(p) = s.doc.para(StoryRef::Body, &path) else { continue };
        let auto = s.doc.styles.resolve_para(&p.props).numbering.is_some_and(|n| n.num != 0);
        if !is_heading(s, p) && !auto {
            continue;
        }
        checked += 1;
        let Some(prefix) = parse_prefix(&p.text) else { continue };
        if prefix.bytes == 0 || prefix.bytes >= p.text.len() {
            continue;
        }
        let from = Pos { story: StoryRef::Body, path: path.clone(), off: 0 };
        let to = Pos { story: StoryRef::Body, path: path.clone(), off: prefix.bytes };
        // A rich-text control can start in the previous paragraph and lock this one. The normal
        // deletion path checks that; this direct prefix removal must too. With Track Changes on
        // the removed prefix has to be a revision so Reject can bring it back.
        crate::cmd::controls::check_delete(s, &from, &to)?;
        if s.doc.settings.track_changes {
            crate::cmd::track_delete(s, &from, &to)?;
        } else {
            s.doc.delete_range(&from, &to)?;
        }
        cleaned += 1;
        bump(&mut forms, prefix.form);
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
        assert!(super::skip_para(&s, &Path::top(1)));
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

        // User forces 封面标题 → 标题1 only for that style; others keep their preview treatment.
        let map = json!({"map": [{"styleId": "CoverTitle", "target": "h1"}]});
        let applied = s.run("tools.applyHeadingStyles", &map).unwrap();
        assert_eq!(applied["newHeadings"], json!(1), "{applied}");
        assert_eq!(style(&s, 0), "Heading1", "explicit mapping wins");
        assert_eq!(style(&s, 2), "Normal", "other styles are untouched");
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
    fn heading_level_is_found_by_contains_not_prefix() {
        assert_eq!(super::heading_level_in_name("标题 2"), Some(2));
        assert_eq!(super::heading_level_in_name("Heading3"), Some(3));
        assert_eq!(super::heading_level_in_name("封面标题"), None, "no number after 标题");
        assert_eq!(super::heading_level_in_name("Custom Heading 4 Mark"), Some(4));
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
    fn applying_a_target_clears_a_direct_outline_override() {
        let mut s = session("1.1 Scope");
        s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.outline_level = Some(0);
        s.run("tools.applyHeadingStyles", &json!({})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(style(&s, 0), "Heading2");
        assert_eq!(p.props.outline_level, None, "the target style must own the outline level");
    }
}
