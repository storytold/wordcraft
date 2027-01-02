//! List definitions: Define New Multilevel List (`list.define`) and reading one back
//! (`list.get`). A definition is Word's abstract numbering: nine levels, each with its number
//! format, style, start, restart rule, linked paragraph style, alignment, indents, what follows
//! the number and the number's font.

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::StoryRef;
use wordcraft_doc::numbering::{Level, LevelSuffix, ListKind, levels_for};
use wordcraft_doc::props::{Align, NumRef, Rgb, TextColor};
use wordcraft_doc::section::NumFormat;

use super::sel_result;
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

/// The most levels a list has (Word's nine).
pub const LEVELS: usize = 9;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("list.define", "Define New Multilevel List", "Home › Paragraph › Multilevel List", define).params(
            r#"{"levels": [{"format"?: "decimal|lowerLetter|upperLetter|lowerRoman|upperRoman|decimalZero|ordinal|bullet|none", "text"?: "%1.%2." (%n = level n's number; the bullet character for bullet), "start"?: n, "restartAfter"?: 0-8 (0 = never; omit = the level above), "style"?: paragraph style linked to the level | null, "align"?: "left|center|right", "alignedAt"?: pt, "indentAt"?: pt, "follow"?: "tab|space|nothing", "tabAt"?: pt | null, "font"?: string | null, "bold"?: bool, "italic"?: bool, "color"?: "RRGGBB" | null, "legal"?: bool}, …] (index = level, up to 9; fields left out keep the base list's), "num"?: non-negative 32-bit JSON integer list id to change in place (default: a new list), "apply"?: bool (default true: number the selected paragraphs), "name"?: string}"#,
        ),
        CommandSpec::new("list.get", "List Definition", "Home › Paragraph › Multilevel List", get)
            .params(r#"{"num"?: non-negative 32-bit JSON integer list id (default: the caret's list)} → {"num", "levels": [as list.define]}"#)
            .pure(),
        CommandSpec::new("format.listMarker", "Format List Markers…", "Home › Paragraph", format_marker)
            .params(r#"{"props": {"font"?: family, "size"?: pt, "bold"?: bool, "italic"?: bool, "color"?: "RRGGBB|auto"}, "target"?: {"num": id, "level": 0-8} (require this list and level at the caret)} changes markers at this level of the current list only"#)
            .when(can_format_marker),
        CommandSpec::new("list.multilevelPreset", "Multilevel List Library", "Home › Paragraph › Multilevel List", preset).params(
            r#"{"preset": "headings" (1 / 1.1 / 1.1.1) | "paddedHeadings" (1 / 1.01 / 1.01.01) | "statute" (1 / 1(a) / 1(a)(1) / 1(a)(1)A / 1(a)(1)A(i)) | "article" (Article I. / Section 1.01 / (a)) | "outlineHeadings" (I. / A. / 1.) | "chapter" (Chapter 1, lower levels unnumbered)} — a new list whose nine levels are linked to Heading 1–9: every paragraph in those styles is numbered, selected paragraphs already in a Heading style keep it, and any other selected paragraph becomes Heading 1 (the first level)"#,
        ),
    ]
}

/// A level as `list.define` takes it.
pub fn level_json(l: &Level) -> Value {
    let color = match l.chr.color {
        Some(TextColor::Rgb(c)) => json!(c.hex()),
        _ => Value::Null,
    };
    json!({
        "format": l.format.ooxml(),
        "text": l.text,
        "start": l.start,
        "restartAfter": if l.restart { l.restart_after.map(Value::from).unwrap_or(Value::Null) } else { json!(0) },
        "style": l.style,
        "align": match l.align {
            Align::Center => "center",
            Align::Right => "right",
            _ => "left",
        },
        "alignedAt": l.indent - l.hanging,
        "indentAt": l.indent,
        "follow": match l.suffix {
            LevelSuffix::Tab => "tab",
            LevelSuffix::Space => "space",
            LevelSuffix::Nothing => "nothing",
        },
        "tabAt": l.tab,
        "font": l.chr.font,
        "bold": l.chr.bold.unwrap_or(false),
        "italic": l.chr.italic.unwrap_or(false),
        "color": color,
        "legal": l.legal,
    })
}

/// `base` changed by the fields `v` gives.
pub fn level_from(mut l: Level, i: usize, v: &Value) -> Level {
    let pt = |k: &str| p::f32(v, k).map(|x| x.clamp(-1584.0, 1584.0));
    if let Some(f) = p::str(v, "format") {
        l.format = NumFormat::from_ooxml(f);
    }
    if let Some(t) = p::str(v, "text") {
        l.text = t.chars().take(64).collect();
    }
    if let Some(s) = p::u64(v, "start") {
        l.start = s.min(32_767) as u32;
    }
    match v.get("restartAfter") {
        Some(Value::Null) => {
            l.restart = true;
            l.restart_after = None;
        }
        Some(r) => {
            if let Some(k) = r.as_u64() {
                l.restart = k != 0;
                // Restarting after the level just above is the default.
                l.restart_after = Some(k.min(8) as u8).filter(|k| *k != 0 && *k as usize != i);
            }
        }
        None => {}
    }
    match v.get("style") {
        Some(Value::Null) => l.style = None,
        Some(Value::String(s)) => l.style = Some(s.chars().take(253).collect()).filter(|s: &String| !s.is_empty()),
        _ => {}
    }
    if let Some(a) = p::str(v, "align") {
        l.align = match a {
            "center" => Align::Center,
            "right" => Align::Right,
            _ => Align::Left,
        };
    }
    let aligned = pt("alignedAt").unwrap_or(l.indent - l.hanging);
    if let Some(ind) = pt("indentAt") {
        l.indent = ind;
    }
    l.hanging = l.indent - aligned;
    if let Some(f) = p::str(v, "follow") {
        l.suffix = match f {
            "space" => LevelSuffix::Space,
            "nothing" => LevelSuffix::Nothing,
            _ => LevelSuffix::Tab,
        };
    }
    match v.get("tabAt") {
        Some(Value::Null) => l.tab = None,
        Some(_) => l.tab = pt("tabAt").or(l.tab),
        None => {}
    }
    match v.get("font") {
        Some(Value::Null) => l.chr.font = None,
        Some(Value::String(s)) => l.chr.font = Some(s.chars().take(64).collect()).filter(|s: &String| !s.trim().is_empty()),
        _ => {}
    }
    if let Some(b) = p::bool(v, "bold") {
        l.chr.bold = Some(b);
    }
    if let Some(b) = p::bool(v, "italic") {
        l.chr.italic = Some(b);
    }
    match v.get("color") {
        Some(Value::Null) => l.chr.color = None,
        Some(Value::String(s)) => l.chr.color = Rgb::parse(s).map(TextColor::Rgb).or(l.chr.color),
        _ => {}
    }
    if let Some(b) = p::bool(v, "legal") {
        l.legal = b;
    }
    l
}

/// The caret's list, if it is in one.
pub fn caret_list(s: &Session) -> Option<u32> {
    let para = s.doc.para_at(&s.sel.focus)?;
    para.props.numbering.or_else(|| s.doc.styles.resolve_para(&para.props).numbering).filter(|n| n.num != 0).map(|n| n.num)
}

/// The list instance and level supplying the marker beside the caret, including style numbering.
pub fn caret_marker(s: &Session) -> Option<(NumRef, &Level)> {
    let para = s.doc.para_at(&s.sel.focus)?;
    let n = para.props.numbering.or_else(|| s.doc.styles.resolve_para(&para.props).numbering)?;
    if n.num == 0 || usize::from(n.level) >= LEVELS || !s.doc.numbering.shows_label(n.num, n.level) {
        return None;
    }
    let level = s.doc.numbering.level(n.num, n.level)?;
    (level.format != NumFormat::None && !level.text.is_empty()).then_some((n, level))
}

fn can_format_marker(s: &Session) -> Option<&'static str> {
    if s.doc.settings.track_changes || s.doc.settings.protection.as_deref() == Some("trackedChanges") {
        return Some("Formatting list markers is unavailable while Track Changes is on");
    }
    caret_marker(s).is_none().then_some("Place the caret in a bulleted or numbered list")
}

/// Store a level override on this instance. Editing the abstract definition would
/// also reformat other lists, including ones restarted from this one.
fn format_marker(s: &mut Session, v: &Value) -> CmdResult {
    let (n, current) = caret_marker(s).ok_or_else(|| CmdError::Disabled("No list marker at the caret".into()))?;
    if p::props::<NumRef>(v, "target")?.is_some_and(|target| target != n) {
        return Err(CmdError::Disabled("The caret is no longer in that list level".into()));
    }
    let fields = v.get("props").and_then(Value::as_object).ok_or_else(|| CmdError::Params("`props` is required".into()))?;
    if fields.is_empty() || fields.iter().any(|(k, value)| value.is_null() || !matches!(k.as_str(), "font" | "size" | "bold" | "italic" | "color")) {
        return Err(CmdError::Params("Specify a marker font, size, bold, italic or color".into()));
    }
    let mut props: wordcraft_doc::props::CharProps = p::props(v, "props")?.ok_or_else(|| CmdError::Params("`props` is required".into()))?;
    if props.size.is_some_and(|size| !(1.0..=1638.0).contains(&size)) {
        return Err(CmdError::Params("size must be 1 to 1638 points".into()));
    }
    if props.font.as_ref().is_some_and(|font| font.trim().is_empty() || font.len() > 128) {
        return Err(CmdError::Params("font must be a family name of at most 128 bytes".into()));
    }
    props.font_cs.clone_from(&props.font);
    props.bold_cs = props.bold;
    props.italic_cs = props.italic;
    props.size_cs = props.size;
    let mut updated = current.clone();
    updated.chr.overlay(&props);
    let list =
        Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|list| list.id == n.num).ok_or_else(|| CmdError::Failed("No such list".into()))?;
    if let Some((_, level)) = list.level_overrides.iter_mut().find(|(i, _)| *i == n.level) {
        *level = updated;
    } else {
        list.level_overrides.push((n.level, updated));
    }
    let styles = s.doc.styles.clone();
    touch_where(s, &|p| p.props.numbering.or_else(|| styles.resolve_para(&p.props).numbering) == Some(n))?;
    sel_result(s)
}

/// The nine levels list `num` shows (its own level definitions over its abstract list's).
pub fn levels_of(s: &Session, num: u32) -> Option<Vec<Level>> {
    s.doc.numbering.num(num)?;
    Some((0..LEVELS).map(|i| s.doc.numbering.level(num, i as u8).cloned().unwrap_or_else(|| default_level(i))).collect())
}

/// Level `i` of a new multilevel list: 1. a. i.
fn default_level(i: usize) -> Level {
    levels_for(ListKind::Numbered).into_iter().nth(i).unwrap_or_default()
}

/// Only an omitted ID uses the command's default; numeric settings may coerce floats, IDs may not.
fn list_id(v: &Value) -> Result<Option<u32>, CmdError> {
    v.get("num")
        .map(|id| {
            id.as_u64().and_then(|n| u32::try_from(n).ok()).ok_or_else(|| CmdError::Params("`num` must be a non-negative 32-bit JSON integer".into()))
        })
        .transpose()
}

/// Define New Bullet (#2786): the selected paragraphs go into a list of their own whose bullet is
/// `char`, drawn in `font` (with `size`, `bold`, `italic` and `color` when given) and aligned by
/// `align` at every level they use. A list of its own, so
/// no other list using the same character changes, and it never toggles a bullet off the way
/// `para.bullets` does. Each paragraph keeps its level (level 1 when it wasn't in a list).
pub fn define_bullet(s: &mut Session, v: &Value) -> CmdResult {
    let ch = match v.get("char") {
        None => '★',
        Some(c) => {
            let c = c.as_str().ok_or_else(|| CmdError::Params("char must be one character".into()))?;
            let mut it = c.chars();
            match (it.next(), it.next()) {
                (Some(c), None) if !c.is_control() => c,
                _ => return Err(CmdError::Params("char must be one character".into())),
            }
        }
    };
    let font = match v.get("font") {
        None => None,
        Some(f) => {
            let f = f.as_str().map(str::trim).ok_or_else(|| CmdError::Params("font must be a family name".into()))?;
            if f.len() > 128 {
                return Err(CmdError::Params("font name too long".into()));
            }
            (!f.is_empty()).then(|| f.to_string())
        }
    };
    let size = match v.get("size") {
        None => None,
        Some(n) => match n.as_f64() {
            Some(pt) if (1.0..=1638.0).contains(&pt) => Some(pt as f32),
            _ => return Err(CmdError::Params("size must be 1 to 1638 points".into())),
        },
    };
    let flag = |k: &str| -> Result<Option<bool>, CmdError> {
        match v.get(k) {
            None => Ok(None),
            Some(b) => b.as_bool().map(Some).ok_or_else(|| CmdError::Params(format!("{k} must be true or false"))),
        }
    };
    let (bold, italic) = (flag("bold")?, flag("italic")?);
    let color = match v.get("color") {
        None => None,
        Some(c) => {
            let c = c.as_str().ok_or_else(|| CmdError::Params("color must be RRGGBB or auto".into()))?;
            Some(TextColor::parse(c).ok_or_else(|| CmdError::Params("color must be RRGGBB or auto".into()))?)
        }
    };
    let align = match p::str(v, "align") {
        None if v.get("align").is_none() => None,
        Some("left") => Some(Align::Left),
        Some("center") => Some(Align::Center),
        Some("right") => Some(Align::Right),
        _ => return Err(CmdError::Params("align must be left, center or right".into())),
    };
    // A paragraph's level, from its own numbering or its style's (List Bullet 2 numbers its
    // paragraphs at level 2 without any of their own).
    let styles = s.doc.styles.clone();
    let level_of = |pp: &wordcraft_doc::props::ParaProps| styles.resolve_para(pp).numbering.filter(|n| n.num != 0).map_or(0, |n| n.level);
    let story = s.sel.ordered().0.story;
    let (list_paths, blank_paths) = super::para::list_target_paths(s);
    let used: std::collections::BTreeSet<u8> = list_paths.iter().filter_map(|p| s.doc.para(story, p)).map(|x| level_of(&x.props)).collect();
    let mut levels = levels_for(ListKind::BulletChar(ch));
    for l in used {
        if let Some(lv) = levels.get_mut(usize::from(l)) {
            lv.text = ch.to_string();
            lv.chr.font = font.clone();
            if size.is_some() {
                lv.chr.size = size;
            }
            if bold.is_some() {
                lv.chr.bold = bold;
            }
            if italic.is_some() {
                lv.chr.italic = italic;
            }
            if color.is_some() {
                lv.chr.color = color;
            }
            if let Some(a) = align {
                lv.align = a;
            }
        }
    }
    let num = Arc::make_mut(&mut s.doc.numbering).try_add_levels(None, levels)?;
    super::para::apply_to_list_targets(s, &list_paths, &blank_paths, &|pp| {
        let level = level_of(pp);
        pp.numbering = Some(NumRef { num, level });
        pp.indent_left = None;
        pp.indent_first = None;
        pp.indent_left_chars = None;
        pp.indent_first_chars = None;
        if pp.style.is_none() || pp.style.as_deref() == Some("Normal") {
            pp.style = Some("ListParagraph".into());
        }
    })
}

fn get(s: &mut Session, v: &Value) -> CmdResult {
    let num = list_id(v)?.or_else(|| caret_list(s)).ok_or_else(|| CmdError::Failed("not in a list".into()))?;
    let levels = levels_of(s, num).ok_or_else(|| CmdError::Params("no such list".into()))?;
    Ok(json!({"num": num, "levels": levels.iter().map(level_json).collect::<Vec<_>>()}))
}

fn define(s: &mut Session, v: &Value) -> CmdResult {
    let given = v.get("levels").and_then(Value::as_array).ok_or_else(|| CmdError::Params("`levels` (array) is required".into()))?;
    let target = list_id(v)?;
    let base = match target {
        Some(n) => levels_of(s, n).ok_or_else(|| CmdError::Params("no such list".into()))?,
        None => (0..LEVELS).map(default_level).collect(),
    };
    let levels: Vec<Level> = base
        .into_iter()
        .enumerate()
        .map(|(i, l)| match given.get(i) {
            Some(lv) if lv.is_object() => level_from(l, i, lv),
            _ => l,
        })
        .collect();
    let name = p::str(v, "name").map(|n| n.chars().take(64).collect::<String>()).filter(|n| !n.trim().is_empty());
    let num = match target {
        Some(n) => {
            // Change the list in place: every list sharing its definition follows.
            let aid = s.doc.numbering.num(n).map(|x| x.abstract_id).ok_or_else(|| CmdError::Params("no such list".into()))?;
            if let Some(a) = Arc::make_mut(&mut s.doc.numbering).abstracts.iter_mut().find(|a| a.id == aid) {
                a.levels = levels.clone();
                if name.is_some() {
                    a.name = name;
                }
            }
            if let Some(x) = Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|x| x.id == n) {
                x.level_overrides.clear();
            }
            let sharing: Vec<u32> = s.doc.numbering.nums.iter().filter(|x| x.abstract_id == aid).map(|x| x.id).collect();
            touch_lists(s, &sharing)?;
            n
        }
        None => Arc::make_mut(&mut s.doc.numbering).try_add_levels(name, levels.clone())?,
    };
    // Skipped blank paragraphs that were in a list before this command: only those have numbering to
    // clear. Worked out before the styles are linked below, so a blank paragraph that is numbered
    // only by a style linked in this call is left alone (a direct "no list" would override the link).
    // Once the styles are linked, those the linked styles number in this list are dropped as well.
    let apply = p::bool(v, "apply").unwrap_or(true);
    let (list_paths, blank_paths) = if apply { super::para::list_target_paths(s) } else { Default::default() };
    let blank_paths: Vec<_> = {
        let story = s.sel.ordered().0.story;
        blank_paths
            .into_iter()
            .filter(|path| s.doc.para(story, path).is_some_and(|x| s.doc.styles.resolve_para(&x.props).numbering.is_some_and(|n| n.num != 0)))
            .collect()
    };
    // Levels linked to a paragraph style number every paragraph in that style.
    let mut linked = Vec::new();
    for (i, l) in levels.iter().enumerate() {
        let Some(id) = l.style.as_deref().map(|st| s.doc.styles.find(st).map(|x| x.id.clone()).unwrap_or_else(|| st.to_string())) else { continue };
        if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
            st.para.numbering = Some(NumRef { num, level: i as u8 });
            st.numbering_from_base = false;
            linked.push(id);
        }
    }
    if !linked.is_empty() {
        let mut inherited = super::fmt_revisions::recompute_inherited_numbering(Arc::make_mut(&mut s.doc.styles));
        linked.append(&mut inherited);
        touch_styles(s, &linked)?;
    }
    // A blank paragraph with no numbering of its own that a linked style numbers in this list now
    // follows that style, whether the link is new or was already there: leave it alone.
    let blank_paths: Vec<_> = {
        let story = s.sel.ordered().0.story;
        blank_paths
            .into_iter()
            .filter(|path| {
                s.doc.para(story, path).is_none_or(|x| {
                    x.props.numbering.is_some_and(|n| n.num != 0) || s.doc.styles.resolve_para(&x.props).numbering.is_none_or(|n| n.num != num)
                })
            })
            .collect()
    };
    if apply {
        super::para::apply_to_list_targets(s, &list_paths, &blank_paths, &|pp| {
            // Paragraphs already in a list keep their level.
            let level = pp.numbering.filter(|n| n.num != 0).map(|n| n.level).unwrap_or(0);
            pp.numbering = Some(NumRef { num, level });
            pp.indent_left = None;
            pp.indent_first = None;
            pp.indent_left_chars = None;
            pp.indent_first_chars = None;
            if pp.style.is_none() || pp.style.as_deref() == Some("Normal") {
                pp.style = Some("ListParagraph".into());
            }
        })?;
    }
    let mut r = sel_result(s)?;
    r["num"] = json!(num);
    Ok(r)
}

/// The heading-linked lists of the Multilevel List gallery's library, by preset id: level `i`
/// is linked to Heading `i + 1`.
fn preset_levels(preset: &str) -> Option<Vec<Level>> {
    use NumFormat as F;
    let levels = (0..LEVELS)
        .map(|i| {
            let n = i + 1;
            // Numbers start at the margin; each level's text a little further in.
            let at = |indent: f32| Level { indent, hanging: indent, style: Some(format!("Heading{n}")), ..Level::default() };
            let (format, text, indent) = match preset {
                "headings" | "paddedHeadings" => {
                    let format = if preset == "paddedHeadings" && i > 0 { F::DecimalZero } else { F::Decimal };
                    let indent = if preset == "paddedHeadings" { 21.6 + 14.4 * i as f32 } else { 21.6 + 7.2 * i as f32 };
                    (format, (1..=n).map(|k| format!("%{k}")).collect::<Vec<_>>().join("."), indent)
                }
                "statute" => {
                    // Keep the entire reference on each heading. After the fifth level,
                    // repeat the four sublevels for the rest of the outline.
                    let (format, text) = [
                        (F::Decimal, "%1"),
                        (F::LowerLetter, "%1(%2)"),
                        (F::Decimal, "%1(%2)(%3)"),
                        (F::UpperLetter, "%1(%2)(%3)%4"),
                        (F::LowerRoman, "%1(%2)(%3)%4(%5)"),
                        (F::LowerLetter, "%1(%2)(%3)%4(%5)(%6)"),
                        (F::Decimal, "%1(%2)(%3)%4(%5)(%6)(%7)"),
                        (F::UpperLetter, "%1(%2)(%3)%4(%5)(%6)(%7)%8"),
                        (F::LowerRoman, "%1(%2)(%3)%4(%5)(%6)(%7)%8(%9)"),
                    ]
                    .get(i)?;
                    (*format, text.to_string(), 21.6 + 18.0 * i as f32)
                }
                "article" => match i {
                    0 => (F::UpperRoman, "Article %1.".to_string(), 0.0),
                    1 => (F::DecimalZero, "Section %1.%2".to_string(), 0.0),
                    _ => {
                        let f = [F::LowerLetter, F::LowerRoman, F::Decimal, F::LowerLetter, F::LowerRoman, F::LowerLetter, F::LowerRoman];
                        let t = if i < 4 {
                            format!("(%{n})")
                        } else if i < 7 {
                            format!("%{n})")
                        } else {
                            format!("%{n}.")
                        };
                        (f.get(i - 2).copied().unwrap_or(F::Decimal), t, 36.0 + 7.2 * (i - 2) as f32)
                    }
                },
                "outlineHeadings" => {
                    let f = [
                        F::UpperRoman,
                        F::UpperLetter,
                        F::Decimal,
                        F::LowerLetter,
                        F::Decimal,
                        F::LowerLetter,
                        F::LowerRoman,
                        F::LowerLetter,
                        F::LowerRoman,
                    ];
                    let t = match i {
                        0..=2 => format!("%{n}."),
                        3 => format!("%{n})"),
                        _ => format!("(%{n})"),
                    };
                    (f.get(i).copied().unwrap_or(F::Decimal), t, 36.0 * n as f32)
                }
                "chapter" if i == 0 => (F::Decimal, "Chapter %1".to_string(), 0.0),
                "chapter" => (F::None, String::new(), 0.0),
                _ => return None,
            };
            // "Section 1.01" shows the article number in digits (legal numbering).
            Some(Level { format, text, legal: preset == "article" && i == 1, ..at(indent) })
        })
        .collect::<Option<Vec<_>>>()?;
    Some(levels)
}

/// A Multilevel List gallery preset: a new list linked to Heading 1–9. The heading styles carry
/// the number, so every heading (and every heading added later) is numbered. Paragraphs in a
/// Heading style keep their level; any other paragraph under the caret or selection (Normal,
/// Quote, Title…) becomes Heading 1, as in Word.
fn preset(s: &mut Session, v: &Value) -> CmdResult {
    let id = p::req_str(v, "preset")?;
    let levels = preset_levels(id)
        .ok_or_else(|| CmdError::Params("`preset` must be headings, paddedHeadings, statute, article, outlineHeadings or chapter".into()))?;
    let num = Arc::make_mut(&mut s.doc.numbering).try_add_levels(None, levels)?;
    let mut linked = Vec::new();
    for n in 1..=LEVELS as u8 {
        let id = super::para::ensure_heading_style(s, n);
        if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
            st.para.numbering = Some(NumRef { num, level: n - 1 });
            st.numbering_from_base = false;
            linked.push(id);
        }
    }
    let mut inherited = super::fmt_revisions::recompute_inherited_numbering(Arc::make_mut(&mut s.doc.styles));
    linked.append(&mut inherited);
    touch_styles(s, &linked)?;
    super::para::fmt(s, &|pp| {
        // A heading keeps its style and level; any other paragraph (Normal, Quote, Title…)
        // becomes the first level's heading, Heading 1. The number comes from the style.
        if !pp.style.as_ref().is_some_and(|st| linked.contains(st)) {
            pp.style = linked.first().cloned();
        }
        pp.numbering = None;
        pp.indent_left = None;
        pp.indent_first = None;
        pp.indent_left_chars = None;
        pp.indent_first_chars = None;
    })?;
    let mut r = sel_result(s)?;
    r["num"] = json!(num);
    Ok(r)
}

/// Lay out again every paragraph in one of `nums`.
fn touch_lists(s: &mut Session, nums: &[u32]) -> Result<(), CmdError> {
    touch_where(s, &|p| p.props.numbering.is_some_and(|n| nums.contains(&n.num)))
}

/// Lay out again every paragraph in one of `styles`.
fn touch_styles(s: &mut Session, styles: &[String]) -> Result<(), CmdError> {
    touch_where(s, &|p| p.props.style.as_ref().is_some_and(|st| styles.contains(st)))
}

/// Lay out again every paragraph, in every story, that `f` picks.
fn touch_where(s: &mut Session, f: &dyn Fn(&wordcraft_doc::Paragraph) -> bool) -> Result<(), CmdError> {
    let stories: Vec<StoryRef> = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k))).collect();
    for story in stories {
        for path in s.doc.para_paths(story) {
            if s.doc.para(story, &path).is_some_and(f) {
                s.doc.para_mut(story, &path)?.touch();
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::Document;
    use wordcraft_layout::Placed;

    use crate::Session;

    /// Explicit list IDs are identifiers, not numeric settings: malformed values must neither
    /// select the caret's list nor create and apply a replacement list.
    #[test]
    fn malformed_explicit_list_ids_do_not_create_or_change_lists() {
        let mut s = Session::new(Document::from_text("Keep this list"));
        let num = s.run("list.define", &json!({"levels": [{"text": "Keep %1."}]})).unwrap()["num"].clone();
        let before = serde_json::to_value(&s.doc).unwrap();
        let selection = s.sel.clone();
        let dirty = s.dirty;
        for bad in [json!(-1), json!(1.5), json!(1.0), json!("1"), serde_json::Value::Null, json!(true), json!([]), json!({})] {
            for command in ["list.get", "list.define"] {
                let error = s.run(command, &json!({"num": bad, "levels": [{"text": "Changed %1."}]}));
                assert!(matches!(error, Err(crate::CmdError::Params(_))), "{command} accepted {bad}: {error:?}");
                assert_eq!(serde_json::to_value(&s.doc).unwrap(), before, "{command} changed the document for {bad}");
                assert_eq!(s.sel, selection);
                assert_eq!(s.dirty, dirty);
            }
        }
        assert_eq!(s.run("list.get", &json!({})).unwrap()["num"], num, "omitting num still uses the caret");
        assert_eq!(s.run("list.get", &json!({"num": num})).unwrap()["levels"][0]["text"], "Keep %1.");
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let mut back = Session::new(back);
        assert_eq!(back.run("list.get", &json!({})).unwrap()["levels"][0]["text"], "Keep %1.");
        // Refused edits did not add an undo step before the original definition.
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.doc.numbering.nums.is_empty());
    }

    /// An ID above u32 must not be clamped onto the valid maximum-ID list imported in a file.
    #[test]
    fn oversized_list_ids_do_not_alias_the_maximum_list() {
        let mut s = Session::new(Document::from_text("Keep this list"));
        let num = s.run("list.define", &json!({"levels": [{"text": "Keep %1."}]})).unwrap()["num"].as_u64().unwrap() as u32;
        std::sync::Arc::make_mut(&mut s.doc.numbering).nums.iter_mut().find(|n| n.id == num).unwrap().id = u32::MAX;
        let p = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.props.numbering.as_mut().unwrap().num = u32::MAX;
        p.touch();
        s.relayout();
        let before = serde_json::to_value(&s.doc).unwrap();
        assert_eq!(s.run("list.get", &json!({"num": u32::MAX})).unwrap()["levels"][0]["text"], "Keep %1.");
        for bad in [u64::from(u32::MAX) + 1, u64::MAX] {
            for command in ["list.get", "list.define"] {
                let error = s.run(command, &json!({"num": bad, "levels": [{"text": "Changed %1."}]}));
                assert!(matches!(error, Err(crate::CmdError::Params(_))), "{command} accepted {bad}: {error:?}");
                assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
            }
        }
        s.run("list.define", &json!({"num": u32::MAX, "levels": [{"text": "Valid %1."}]})).unwrap();
        assert_eq!(s.run("list.get", &json!({"num": u32::MAX})).unwrap()["levels"][0]["text"], "Valid %1.");
        // The maximum ID remains usable in a native document too.
        let back: Document = serde_json::from_value(serde_json::to_value(&s.doc).unwrap()).unwrap();
        let mut back = Session::new(back);
        assert_eq!(back.run("list.get", &json!({"num": u32::MAX})).unwrap()["levels"][0]["text"], "Valid %1.");
    }

    fn labels(s: &mut Session) -> Vec<String> {
        let l = s.layout();
        l.pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| if let Placed::Lines { para, l0: 0, .. } = i { para.label.as_ref().map(|lb| lb.text.clone()) } else { None })
            .collect()
    }

    /// #12523: a restarted list shares its definition, but its markers are its own.
    #[test]
    fn list_marker_formatting_is_scoped_to_the_current_list_level() {
        let mut s = Session::new(Document::from_text("Item"));
        let levels = json!([{"text": "(%1)", "start": 3, "italic": true}, {"text": "%1.%2"}]);
        let num = s.run("list.define", &json!({"levels": levels})).unwrap()["num"].as_u64().unwrap() as u32;
        let nested = s.doc.numbering.level(num, 1).unwrap().clone();
        let other = std::sync::Arc::make_mut(&mut s.doc.numbering).restart(num).unwrap();
        let original = s.doc.numbering.level(other, 0).unwrap().clone();
        let before = labels(&mut s);
        let width = |s: &mut Session| {
            s.layout()
                .pages
                .iter()
                .flat_map(|p| &p.items)
                .find_map(|i| match i {
                    Placed::Lines { para, .. } => para.label.as_ref().map(|l| l.width),
                    _ => None,
                })
                .unwrap()
        };
        let old_width = width(&mut s);
        let text = s.run("format.state", &json!({})).unwrap();
        let target = json!({"num": other, "level": 0});
        assert!(s.run("format.listMarker", &json!({"target": target, "props": {"size": 42}})).is_err());
        s.run("format.listMarker", &json!({"props": {"size": 42, "bold": true, "color": "116633"}})).unwrap();
        assert!(width(&mut s) > old_width, "a cached layout must also draw the new marker");
        assert_eq!(labels(&mut s), before);
        assert_eq!(s.run("format.state", &json!({})).unwrap(), text);
        assert_eq!(s.doc.numbering.level(other, 0), Some(&original));
        assert_eq!(s.doc.numbering.level(num, 1), Some(&nested));
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let marker = &back.numbering.level(num, 0).unwrap().chr;
        assert_eq!(marker.size, Some(42.0));
        assert_eq!(marker.bold, Some(true));
        assert_eq!(marker.italic, original.chr.italic);
        assert_eq!(marker.color, wordcraft_doc::props::TextColor::parse("116633"));
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.numbering.level(num, 0), Some(&original));
        assert_eq!(width(&mut s), old_width);
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        assert!(s.run("format.listMarker", &json!({"props": {"size": 42}})).is_err(), "no untracked list edits");
    }

    /// #328: a custom three-level list numbers paragraphs 1. / 1.1. / a) and survives a save to
    /// .docx and back with every level setting.
    #[test]
    fn a_defined_multilevel_list_numbers_and_round_trips_through_docx() {
        let mut s = Session::new(Document::new());
        for (i, t) in ["One", "Two", "Three"].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
        }
        s.run("select.all", &json!({})).unwrap();
        let levels = json!([
            {"format": "decimal", "text": "%1.", "start": 1, "alignedAt": 0, "indentAt": 18, "follow": "tab", "tabAt": 24, "font": "Arial", "bold": true},
            {"format": "decimal", "text": "%1.%2.", "alignedAt": 18, "indentAt": 45, "follow": "space", "restartAfter": 1},
            {"format": "lowerLetter", "text": "%3)", "start": 1, "align": "right", "alignedAt": 54, "indentAt": 72, "follow": "nothing", "restartAfter": 0, "style": "Heading3"},
        ]);
        let r = s.run("list.define", &json!({"levels": levels, "name": "Spec"})).unwrap();
        let num = r["num"].as_u64().unwrap() as u32;
        // Second and third paragraphs one and two levels down.
        let paths = s.doc.para_paths(wordcraft_doc::StoryRef::Body);
        for (k, lvl) in [(1usize, 1u8), (2, 2)] {
            let p = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &paths[k]).unwrap();
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: lvl });
            p.touch();
        }
        s.relayout();
        assert_eq!(labels(&mut s), ["1.", "1.1.", "a)"]);

        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let mut b = Session::new(back);
        assert_eq!(labels(&mut b), ["1.", "1.1.", "a)"]);
        let got = b.run("list.get", &json!({"num": num})).unwrap();
        let want = s.run("list.get", &json!({"num": num})).unwrap();
        assert_eq!(got["levels"], want["levels"], "every level setting round-trips");
        let l = &got["levels"];
        assert_eq!((l[0]["tabAt"].as_f64(), l[0]["font"].as_str(), l[0]["bold"].as_bool()), (Some(24.0), Some("Arial"), Some(true)));
        assert_eq!((l[1]["follow"].as_str(), l[1]["alignedAt"].as_f64(), l[1]["indentAt"].as_f64()), (Some("space"), Some(18.0), Some(45.0)));
        assert_eq!((l[2]["restartAfter"].as_u64(), l[2]["align"].as_str(), l[2]["style"].as_str()), (Some(0), Some("right"), Some("Heading3")));
        assert_eq!(l[2]["follow"], "nothing");
        // Programmatic calls without levels are an error, not a dialog.
        assert!(s.run("list.define", &json!({})).is_err());
    }

    /// Each body paragraph's number as laid out (`None`: no number), and its style.
    fn numbered(s: &mut Session) -> Vec<(Option<String>, String)> {
        let l = s.layout();
        let labels: Vec<Option<String>> = l
            .pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| if let Placed::Lines { para, l0: 0, .. } = i { Some(para.label.as_ref().map(|lb| lb.text.clone())) } else { None })
            .collect();
        let styles = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.props.style.clone().unwrap_or_else(|| "Normal".into()));
        labels.into_iter().zip(styles).collect()
    }

    fn n(label: Option<&str>, style: &str) -> (Option<String>, String) {
        (label.map(str::to_string), style.to_string())
    }

    /// Paragraphs "One" (Heading 1), "Two" (Heading 2), "Three" (`third`), the caret in "One".
    fn headings(third: &str) -> Session {
        let mut s = Session::new(Document::new());
        for (i, (t, st)) in [("One", "Heading1"), ("Two", "Heading2"), ("Three", third)].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
            s.run("para.style", &json!({"style": st})).unwrap();
        }
        s.sel = crate::Selection::caret(wordcraft_doc::Pos::body(0, 0));
        s
    }

    /// #1793: the Multilevel List gallery's heading presets number headings through their styles
    /// (Word: One=1, Two=1.1, Three=2), keep the styles, and survive a save to .docx and back.
    #[test]
    fn a_heading_preset_numbers_headings_and_keeps_their_styles() {
        let mut s = headings("Heading1");
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        let want = [n(Some("1"), "Heading1"), n(Some("1.1"), "Heading2"), n(Some("2"), "Heading1")];
        assert_eq!(numbered(&mut s), want);
        // The number comes from the style, so a heading added later is numbered too.
        let h2 = s.doc.styles.get("Heading2").and_then(|st| st.para.numbering).unwrap();
        assert_eq!(h2.level, 1);
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert_eq!(back.styles.get("Heading2").and_then(|st| st.para.numbering).map(|x| x.level), Some(1), "numPr on the style");
        let mut b = Session::new(back);
        assert_eq!(numbered(&mut b), want);
    }

    /// #5757: a list numbered in Thai digits shows them on the page, with the level's text around
    /// them (`๑.`, `(๒)`), and keeps its format through a save to .docx and back.
    #[test]
    fn a_thai_numbered_list_shows_thai_digits_and_survives_docx() {
        let mut s = Session::new(Document::new());
        for (i, t) in ["หนึ่ง", "สอง", "สาม", "a", "b", "c", "d", "e", "f", "g", "h"].iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
        }
        s.run("select.all", &json!({})).unwrap();
        let levels = json!([{"format": "thaiNumbers", "text": "%1.", "start": 1}]);
        s.run("list.define", &json!({"levels": levels})).unwrap();
        let page: Vec<Option<String>> = numbered(&mut s).into_iter().map(|x| x.0).collect();
        let want: Vec<Option<String>> =
            ["๑.", "๒.", "๓.", "๔.", "๕.", "๖.", "๗.", "๘.", "๙.", "๑๐.", "๑๑."].iter().map(|l| Some(l.to_string())).collect();
        assert_eq!(page, want);
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let mut b = Session::new(back);
        let again: Vec<Option<String>> = numbered(&mut b).into_iter().map(|x| x.0).collect();
        assert_eq!(again, want, "thaiNumbers survives .docx");
        // In parentheses too.
        let mut s = Session::new(Document::new());
        s.run("text.insert", &json!({"text": "x"})).unwrap();
        s.run("select.all", &json!({})).unwrap();
        s.run("list.define", &json!({"levels": [{"format": "thaiNumbers", "text": "(%1)", "start": 2}]})).unwrap();
        assert_eq!(numbered(&mut s)[0].0.as_deref(), Some("(๒)"));
    }

    /// #7015: the library's examples are live counters, including when a parent changes
    /// and after saving the heading links and level formats in a DOCX.
    #[test]
    fn padded_and_statute_headings_renumber_and_survive_docx() {
        let show = |preset: &str, levels: &[u8]| {
            let mut s = Session::new(Document::new());
            for (i, level) in levels.iter().enumerate() {
                if i > 0 {
                    s.run("text.newParagraph", &json!({})).unwrap();
                }
                s.run("text.insert", &json!({"text": "Clause"})).unwrap();
                s.run("para.style", &json!({"style": format!("Heading{level}")})).unwrap();
            }
            s.run("list.multilevelPreset", &json!({"preset": preset})).unwrap();
            let before = labels(&mut s);
            let doc = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
            assert_eq!(labels(&mut Session::new(doc)), before, "{preset}");
            before
        };
        let padded = show("paddedHeadings", &[1, 2, 2, 2, 2, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 2, 3]);
        assert!(padded.ends_with(&["1.04.09".into(), "1.04.10".into(), "1.05".into(), "1.05.01".into()]));
        let statute = show("statute", &[1, 2, 3, 4, 5, 5, 5, 5, 3, 4, 5]);
        assert!(statute.ends_with(&["1(a)(1)A(iv)".into(), "1(a)(2)".into(), "1(a)(2)A".into(), "1(a)(2)A(i)".into()]));
    }

    /// #1793: the other heading presets of Word's List Library, level by level.
    #[test]
    fn every_heading_preset_numbers_three_heading_levels() {
        for (preset, want) in [
            ("headings", [Some("1"), Some("1.1"), Some("1.1.1")]),
            ("article", [Some("Article I."), Some("Section 1.01"), Some("(a)")]),
            ("outlineHeadings", [Some("I."), Some("A."), Some("1.")]),
            // The lower levels are "none" levels with no text: an empty label, as in Word (#4985).
            ("chapter", [Some("Chapter 1"), Some(""), Some("")]),
        ] {
            let mut s = headings("Heading3");
            s.run("list.multilevelPreset", &json!({"preset": preset})).unwrap();
            let got: Vec<Option<String>> = numbered(&mut s).into_iter().map(|x| x.0).collect();
            assert_eq!(got, want.map(|x| x.map(str::to_string)), "{preset}");
        }
        let mut s = headings("Heading3");
        assert!(s.run("list.multilevelPreset", &json!({"preset": "nope"})).is_err());
        assert!(s.run("list.multilevelPreset", &json!({})).is_err());
    }

    /// Paragraphs (text, style id), the selection from paragraph `from` to the end of `to`.
    fn doc(paras: &[(&str, &str)], from: usize, to: usize) -> Session {
        let mut s = Session::new(Document::new());
        for (i, (t, st)) in paras.iter().enumerate() {
            if i > 0 {
                s.run("text.newParagraph", &json!({})).unwrap();
            }
            s.run("text.insert", &json!({"text": t})).unwrap();
            s.run("para.style", &json!({"style": st})).unwrap();
        }
        let end = paras.get(to).map_or(0, |p| p.0.len());
        s.sel = crate::Selection { anchor: wordcraft_doc::Pos::body(from, 0), focus: wordcraft_doc::Pos::body(to, end) };
        s
    }

    /// #1793 (Word for Mac 16.113.4, 2026-10-16): with a caret or a selection, a heading preset
    /// leaves paragraphs already in a Heading style at their own style and level; every other
    /// selected paragraph (Normal, Quote, Title…) becomes Heading 1.
    #[test]
    fn a_heading_preset_keeps_headings_and_makes_other_paragraphs_heading_1() {
        let (h1, h2, h3) = ("Heading1", "Heading2", "Heading3");
        let cases: Vec<(Vec<(&str, &str)>, usize, usize, Vec<(Option<&str>, &str)>)> = vec![
            // All selected.
            (vec![("One", h1), ("Two", h2), ("Three", h3)], 0, 2, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("1.1.1"), h3)]),
            // No Heading 1 above.
            (vec![("Two", h2), ("Three", h3)], 0, 1, vec![(Some("1.1"), h2), (Some("1.1.1"), h3)]),
            (vec![("Body", "Normal"), ("Three", h3)], 0, 1, vec![(Some("1"), h1), (Some("1.1.1"), h3)]),
            (vec![("One", h1), ("Body", "Normal"), ("Two", h2)], 0, 2, vec![(Some("1"), h1), (Some("2"), h1), (Some("2.1"), h2)]),
            (vec![("One", h1), ("Two", h2), ("Body", "Normal")], 0, 2, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("2"), h1)]),
            // The caret in Two.
            (vec![("One", h1), ("Two", h2), ("Three", h3)], 1, 1, vec![(Some("1"), h1), (Some("1.1"), h2), (Some("1.1.1"), h3)]),
            (vec![("Quote", "Quote"), ("Two", h2)], 0, 1, vec![(Some("1"), h1), (Some("1.1"), h2)]),
            (vec![("Title", "Title")], 0, 0, vec![(Some("1"), h1)]),
            // Body text after the selection stays unnumbered.
            (vec![("One", h1), ("After", "Normal")], 0, 0, vec![(Some("1"), h1), (None, "Normal")]),
        ];
        for (paras, from, to, want) in cases {
            let mut s = doc(&paras, from, to);
            s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
            let want: Vec<_> = want.into_iter().map(|(l, st)| n(l, st)).collect();
            assert_eq!(numbered(&mut s), want, "{paras:?} {from}..={to}");
        }
    }

    /// #1793 (Word for Mac): the caret alone in a Normal paragraph makes it Heading 1 numbered 1.
    #[test]
    fn a_heading_preset_on_a_lone_normal_paragraph_makes_it_heading_1() {
        let mut s = doc(&[("Body", "Normal")], 0, 0);
        s.sel = crate::Selection::caret(wordcraft_doc::Pos::body(0, 2));
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        assert_eq!(numbered(&mut s), [n(Some("1"), "Heading1")]);
    }

    /// #1793: one Undo takes the preset back: paragraph styles and the heading styles' numbers.
    #[test]
    fn undo_takes_a_heading_preset_back_in_one_step() {
        let mut s = doc(&[("Body", "Normal"), ("Two", "Heading2")], 0, 1);
        let before = numbered(&mut s);
        s.run("list.multilevelPreset", &json!({"preset": "headings"})).unwrap();
        assert_ne!(numbered(&mut s), before);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(numbered(&mut s), before);
        for n in 1..=9 {
            assert_eq!(s.doc.styles.get(&format!("Heading{n}")).and_then(|st| st.para.numbering), None, "Heading{n}");
        }
    }
}
