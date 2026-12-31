//! Home › Font › Phonetic Guide: ruby text (furigana, pinyin…) over base text, kept as one
//! [`InlineObject::Ruby`] in the paragraph.

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_doc::para::{OBJ, RubyAlign, ruby_offset, ruby_raise};
use wordcraft_doc::styles::StyleSheet;
use wordcraft_doc::{Block, Blocks, Document, InlineObject, Paragraph, Pos};

use crate::{CmdError, CmdResult, CommandSpec, Selection, Session, p};

/// Longest base or ruby text, characters.
const MAX_CHARS: usize = 255;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("format.phonetic", "Phonetic Guide", "Home › Font", phonetic).params(
            r#"{"ruby"?: string | null, "align"?: "center|distributeLetter|distributeSpace|left|right|rightVertical", "size"?: number, "offset"?: number}"#,
        ),
    ]
}

/// Sets the selected text's ruby (one group over the whole selection, or the phonetic guide the
/// selection is or the caret touches); `null` or `""` removes it. Without `ruby`, opens the
/// dialog and returns the selection's phonetic guide (`base`, `ruby`, `align`, `size`, `offset`).
fn phonetic(s: &mut Session, v: &Value) -> CmdResult {
    let Some(rv) = v.get("ruby") else {
        s.push_ui_request(json!({"open": "phonetic"}));
        return Ok(state(s));
    };
    let text: String = match rv {
        Value::Null => String::new(),
        Value::String(t) => t.chars().filter(|c| !c.is_control() && *c != OBJ).take(MAX_CHARS).collect(),
        _ => return Err(CmdError::Params("`ruby` must be a string or null".into())),
    };
    let text = text.trim().to_string();
    let align = match p::str(v, "align") {
        Some(a) => Some(RubyAlign::from_ooxml(a).ok_or_else(|| CmdError::Params(format!("unknown alignment `{a}`")))?),
        None => None,
    };
    let size = p::f32(v, "size").map(|x| x.clamp(1.0, 1584.0));
    let offset = p::f32(v, "offset").map(|x| x.clamp(-1584.0, 1584.0));
    if let Some(at) = ruby_at(s) {
        let end = Pos { off: at.off + OBJ.len_utf8(), ..at.clone() };
        let bsz = base_size(s, &at);
        let para = s.doc.para_mut(at.story, &at.path)?;
        let props = para.props_of_char(at.off).clone();
        match para.object_at_mut(at.off) {
            Some(InlineObject::Ruby { base, .. }) if text.is_empty() => {
                // Remove: the base text stays, in the ruby's formatting.
                let base = base.clone();
                s.doc.delete_range(&at, &end)?;
                let stop = s.doc.insert_text(&at, &base, &props)?;
                s.sel = Selection { anchor: at, focus: stop };
                return Ok(state(s));
            }
            Some(InlineObject::Ruby { ruby, align: al, size: sz, raise, base_size, .. }) => {
                let bsz = if *base_size > 0.0 { *base_size } else { bsz };
                let keep = ruby_offset(*raise, bsz, *sz);
                *ruby = text;
                *al = align.unwrap_or(*al);
                *sz = size.unwrap_or(*sz);
                *raise = ruby_raise(offset.unwrap_or(keep), bsz, *sz).clamp(0.0, 1584.0);
                *base_size = bsz;
            }
            _ => return Err(CmdError::Failed("no phonetic guide at the selection".into())),
        }
        para.touch();
        s.sel = Selection { anchor: at, focus: end };
        return Ok(state(s));
    }
    if text.is_empty() {
        return Err(CmdError::Failed("no phonetic guide at the selection".into()));
    }
    let (a, b) = s.sel.ordered();
    if a == b || a.story != b.story || a.path != b.path {
        return Err(CmdError::Failed("select the text, within one paragraph, to set a phonetic guide over".into()));
    }
    let para = s.doc.para_at(&a).ok_or_else(|| CmdError::Failed("no paragraph at the selection".into()))?;
    let base = para.text.get(a.off..b.off).unwrap_or("").to_string();
    if base.is_empty() || base.chars().any(|c| c == OBJ || c.is_control()) {
        return Err(CmdError::Failed("a phonetic guide goes over plain text (no objects, tabs or breaks)".into()));
    }
    if base.chars().count() > MAX_CHARS {
        return Err(CmdError::Failed(format!("a phonetic guide covers at most {MAX_CHARS} characters")));
    }
    // One set of formatting draws the whole guide: a symbol font only when every base character
    // has it, else the symbol's font would turn the other letters and the guide into symbols.
    let first = para.props_of_char(a.off).clone();
    let all_symbols = base.char_indices().all(|(i, _)| para.props_of_char(a.off + i).sym_font == first.sym_font);
    let props = if all_symbols { first } else { first.without_symbol() };
    let bsz = base_size(s, &a);
    let size = size.unwrap_or_else(|| default_size(bsz));
    let raise = ruby_raise(offset.unwrap_or(0.0), bsz, size).clamp(0.0, 1584.0);
    let obj = InlineObject::Ruby {
        base,
        ruby: text,
        align: align.unwrap_or_default(),
        size,
        raise,
        base_size: bsz,
        lang: String::new(),
        props: Default::default(),
    };
    super::controls::check_delete(s, &a, &b)?;
    s.doc.delete_range(&a, &b)?;
    let end = s.doc.insert_object(&a, obj, &props)?;
    s.sel = Selection { anchor: a, focus: end };
    Ok(state(s))
}

/// The phonetic guide the selection is (exactly one ruby object) or the caret is next to.
fn ruby_at(s: &Session) -> Option<Pos> {
    let (a, b) = s.sel.ordered();
    let para = s.doc.para_at(&a)?;
    let ruby = |off: usize| matches!(para.object_at(off), Some(InlineObject::Ruby { .. })).then(|| Pos { off, ..a.clone() });
    let w = OBJ.len_utf8();
    if a == b {
        return ruby(a.off).or_else(|| a.off.checked_sub(w).and_then(ruby));
    }
    (a.story == b.story && a.path == b.path && b.off == a.off.saturating_add(w)).then(|| ruby(a.off)).flatten()
}

/// The resolved font size of the character at `at`, points.
fn base_size(s: &Session, at: &Pos) -> f32 {
    let Some(para) = s.doc.para_at(at) else { return 10.5 };
    let size = s.doc.styles.resolve_char(para.props.style.as_deref(), para.props_of_char(at.off)).size;
    if size.is_finite() { size.clamp(1.0, 1584.0) } else { 10.5 }
}

/// Ruby half the base size, rounded down to a half point (10.5 pt text gets 5 pt ruby).
fn default_size(base: f32) -> f32 {
    (base.floor() / 2.0).max(1.0)
}

/// Tables nested deeper than this keep their guides as they are (hostile documents).
const MAX_DEPTH: usize = 16;

/// After a command: a guide whose base text changed size (directly, or through a style, a theme or
/// a rejected formatting change) keeps its proportions, so its reading's size and raise change by
/// the same factor. The document from `before` the command says what the size was; the sizes a file
/// gives are never judged on their own, so opening one changes nothing.
pub(crate) fn follow_font_size(s: &mut Session, id: &str, before: &Document) {
    if id.starts_with("file.") || matches!(id, "review.compare" | "review.combine" | "edit.undo" | "edit.redo") {
        return;
    }
    let styles = s.doc.styles.clone();
    let sheets = (&*before.styles, &*styles);
    let restyled = !Arc::ptr_eq(&before.styles, &styles);
    follow_in(&before.body, &mut s.doc.body, sheets, restyled, 0);
    for (part_id, part) in &mut s.doc.parts {
        if let Some(b) = before.parts.get(part_id) {
            follow_in(&b.blocks, &mut part.blocks, sheets, restyled, 0);
        }
    }
}

fn follow_in(before: &Blocks, after: &mut Blocks, sheets: (&StyleSheet, &StyleSheet), restyled: bool, depth: usize) {
    if before.len() != after.len() || depth > MAX_DEPTH {
        return;
    }
    for (b, a) in before.iter().zip(after.iter_mut()) {
        if (!restyled && Arc::ptr_eq(b, a)) || !has_ruby(a, depth) {
            continue;
        }
        match (&**b, &**a) {
            (Block::Para(pb), Block::Para(pa)) => {
                let factors = size_factors(pb, pa, sheets);
                if !factors.is_empty()
                    && let Block::Para(pa) = Arc::make_mut(a)
                {
                    scale_rubies(pa, &factors);
                }
            }
            (Block::Table(tb), Block::Table(ta)) if tb.rows.len() == ta.rows.len() => {
                let Block::Table(ta) = Arc::make_mut(a) else { continue };
                for (rb, ra) in tb.rows.iter().zip(ta.rows.iter_mut()).filter(|(rb, ra)| rb.cells.len() == ra.cells.len()) {
                    for (cb, ca) in rb.cells.iter().zip(ra.cells.iter_mut()) {
                        follow_in(&cb.blocks, &mut ca.blocks, sheets, restyled, depth + 1);
                    }
                }
            }
            _ => {}
        }
    }
}

fn has_ruby(b: &Block, depth: usize) -> bool {
    match b {
        Block::Para(p) => p.objects.iter().any(|o| matches!(o, InlineObject::Ruby { .. })),
        Block::Table(t) => depth < MAX_DEPTH && t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks).any(|b| has_ruby(b, depth + 1)),
    }
}

/// The guides (by object index) the command left alone while their base text changed size, and by
/// what factor it did.
fn size_factors(before: &Paragraph, after: &Paragraph, (old, new): (&StyleSheet, &StyleSheet)) -> Vec<(usize, f32)> {
    if before.text != after.text {
        return Vec::new();
    }
    let size = |sheet: &StyleSheet, p: &Paragraph, off: usize| sheet.resolve_char(p.props.style.as_deref(), p.props_of_char(off)).size;
    (before.objects_with_offsets().zip(&after.objects).enumerate())
        .filter(|(_, ((_, b), a))| matches!(a, InlineObject::Ruby { .. }) && b == a)
        .map(|(k, ((off, _), _))| (k, size(new, after, off) / size(old, before, off)))
        .filter(|(_, factor)| factor.is_finite() && *factor > 0.0 && *factor != 1.0)
        .collect()
}

fn scale_rubies(p: &mut Paragraph, factors: &[(usize, f32)]) {
    for (k, factor) in factors {
        if let Some(InlineObject::Ruby { size, raise, base_size, .. }) = p.objects.get_mut(*k) {
            *size = (*size * factor).clamp(1.0, 1584.0);
            *raise = (*raise * factor).clamp(0.0, 1584.0);
            *base_size *= factor;
        }
    }
    p.touch();
}

/// What the Phonetic Guide shows for the selection: its ruby, or the selected text with defaults.
pub fn state(s: &Session) -> Value {
    if let Some(at) = ruby_at(s)
        && let Some(InlineObject::Ruby { base, ruby, align, size, raise, base_size: bs, .. }) = s.doc.para_at(&at).and_then(|p| p.object_at(at.off))
    {
        let bs = if *bs > 0.0 { *bs } else { base_size(s, &at) };
        // `+ 0.0` turns a rounded -0 into 0.
        let tenths = |x: f32| (x * 10.0).round() / 10.0 + 0.0;
        let (size, offset) = (tenths(*size), tenths(ruby_offset(*raise, bs, *size)));
        return json!({"base": base, "ruby": ruby, "align": align.ooxml(), "size": size, "offset": offset, "existing": true});
    }
    let (a, b) = s.sel.ordered();
    let base = if a.story == b.story && a.path == b.path { s.selected_text() } else { String::new() };
    let base: String = base.chars().filter(|c| !c.is_control() && *c != OBJ).take(MAX_CHARS).collect();
    json!({"base": base, "ruby": "", "align": "center", "size": default_size(base_size(s, &a)), "offset": 0.0, "existing": false})
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::{Document, InlineObject, Paragraph, StoryRef};

    use crate::Session;

    fn session(text: &str) -> Session {
        let mut d = Document::new();
        d.body = vec![wordcraft_doc::para_block(Paragraph::with_text(text, Default::default()))];
        Session::new(d)
    }

    fn para(s: &Session) -> Paragraph {
        s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).cloned().unwrap()
    }

    /// #2036: a guide over text that starts with a symbol doesn't draw the rest (and the guide)
    /// in the symbol font; a guide over symbols only keeps their font.
    #[test]
    fn a_phonetic_guide_takes_a_symbol_font_only_over_symbols() {
        for (text, kept) in [("\u{F0FC}ab", None), ("\u{F0FC}\u{F0FB}", Some("Wingdings".to_string()))] {
            let mut s = session(text);
            let end = wordcraft_doc::Pos::body(0, text.len());
            s.doc.format_range(&wordcraft_doc::Pos::body(0, 0), &end, &|c| c.sym_font = Some("Wingdings".into())).unwrap();
            if kept.is_none() {
                s.doc.format_range(&wordcraft_doc::Pos::body(0, 3), &end, &|c| c.sym_font = None).unwrap();
            }
            s.run("select.text", &json!({"text": text})).unwrap();
            s.run("format.phonetic", &json!({"ruby": "r"})).unwrap();
            assert_eq!(para(&s).props_of_char(0).sym_font, kept, "{text:?}");
        }
    }

    #[test]
    fn phonetic_guide_applies_edits_removes_and_undoes() {
        let mut s = session("I read 漢字 daily.");
        s.run("select.text", &json!({"text": "漢字"})).unwrap();
        let r = s.run("format.phonetic", &json!({"ruby": "かんじ", "align": "distributeSpace"})).unwrap();
        assert_eq!((r["base"].as_str(), r["ruby"].as_str(), r["existing"].as_bool()), (Some("漢字"), Some("かんじ"), Some(true)));
        let p = para(&s);
        assert_eq!(p.plain_text(), "I read 漢字 daily.");
        let Some(InlineObject::Ruby { ruby, size, align, .. }) = p.objects.first() else { panic!("{:?}", p.objects) };
        assert_eq!((ruby.as_str(), *size, align.ooxml()), ("かんじ", 6.0, "distributeSpace"));
        // The selection is the ruby: editing it keeps the base, changes the reading and offset.
        let r = s.run("format.phonetic", &json!({"ruby": "カンジ", "offset": 2})).unwrap();
        assert_eq!((r["ruby"].as_str(), r["offset"].as_f64()), (Some("カンジ"), Some(2.0)));
        assert_eq!(para(&s).objects.len(), 1);
        // Remove: the base text is plain text again, selected.
        s.run("format.phonetic", &json!({"ruby": null})).unwrap();
        assert!(para(&s).objects.is_empty());
        assert_eq!(s.selected_text(), "漢字");
        // Undo brings the edited ruby back, then the first one, then the plain text.
        s.run("edit.undo", &json!({})).unwrap();
        assert!(matches!(para(&s).objects.first(), Some(InlineObject::Ruby { ruby, .. }) if ruby == "カンジ"));
        s.run("edit.undo", &json!({})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        assert!(para(&s).objects.is_empty());
        assert_eq!(para(&s).plain_text(), "I read 漢字 daily.");
        // Without `ruby` it reports the selection (and asks the UI for the dialog).
        s.run("select.text", &json!({"text": "read"})).unwrap();
        let r = s.run("format.phonetic", &json!({})).unwrap();
        assert_eq!((r["base"].as_str(), r["existing"].as_bool()), (Some("read"), Some(false)));
        assert!(s.run("format.phonetic", &json!({"ruby": "x", "align": "sideways"})).is_err());
    }

    /// The guide's (base text size, reading size, raise) in body paragraph 0.
    fn sizes(s: &Session) -> (f32, f32, f32) {
        let p = para(s);
        let Some((off, InlineObject::Ruby { size, raise, .. })) = p.objects_with_offsets().next() else { panic!("{:?}", p.objects) };
        (s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(off)).size, *size, *raise)
    }

    fn assert_in_proportion(before: (f32, f32, f32), after: (f32, f32, f32), what: &str) {
        let factor = after.0 / before.0;
        assert!((factor - 1.0).abs() > 0.01, "{what}: the base text changed size: {before:?} {after:?}");
        assert!((after.1 / before.1 - factor).abs() < 0.01, "{what}: the reading follows: {before:?} {after:?}");
        assert!((after.2 / before.2 - factor).abs() < 0.01, "{what}: the raise follows: {before:?} {after:?}");
    }

    /// A guide keeps its proportions however its base text changes size, in one undo step.
    #[test]
    fn a_phonetic_guide_follows_its_base_text_size() {
        for (id, params) in [
            ("format.size", json!({"size": 96})),
            ("format.growFont", json!({})),
            ("format.shrinkFont", json!({})),
            ("para.style", json!({"style": "Title"})),
            ("styles.modify", json!({"style": "Normal", "chr": {"size": 40}})),
        ] {
            let mut s = session("漢字");
            s.run("select.all", &json!({})).unwrap();
            // A size and offset of the user's own, not the defaults.
            s.run("format.phonetic", &json!({"ruby": "かんじ", "size": 4, "offset": 3})).unwrap();
            let before = sizes(&s);
            s.run(id, &params).unwrap();
            assert_in_proportion(before, sizes(&s), id);
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(sizes(&s), before, "{id}: one undo restores both");
        }
    }

    /// Rejecting a tracked size change takes the reading back with the base text.
    #[test]
    fn rejecting_a_tracked_size_change_restores_the_phonetic_guide() {
        let mut s = session("漢字");
        s.run("select.all", &json!({})).unwrap();
        s.run("format.phonetic", &json!({"ruby": "かんじ"})).unwrap();
        let before = sizes(&s);
        s.doc.settings.track_changes = true;
        s.run("format.size", &json!({"size": 48})).unwrap();
        assert_in_proportion(before, sizes(&s), "tracked");
        s.run("review.rejectAll", &json!({})).unwrap();
        let after = sizes(&s);
        assert_eq!(after.0, before.0);
        assert!((after.1 - before.1).abs() < 0.01 && (after.2 - before.2).abs() < 0.01, "{before:?} {after:?}");
    }

    /// In a table cell too; formatting that leaves the size alone leaves the guide alone.
    #[test]
    fn a_phonetic_guide_in_a_table_follows_and_other_formatting_leaves_it() {
        let mut s = session("漢字");
        s.run("select.all", &json!({})).unwrap();
        s.run("format.phonetic", &json!({"ruby": "かんじ"})).unwrap();
        let before = sizes(&s);
        s.run("format.bold", &json!({})).unwrap();
        assert_eq!(sizes(&s), before);
        let mut table = wordcraft_doc::Table::new(1, 1, 200.0);
        table.rows[0].cells[0].blocks = s.doc.body.clone();
        s.doc.body.insert(0, std::sync::Arc::new(wordcraft_doc::Block::Table(table)));
        let mut s = Session::new(s.doc.clone());
        s.run("select.all", &json!({})).unwrap();
        s.run("format.size", &json!({"size": 48})).unwrap();
        let wordcraft_doc::Block::Table(t) = &*s.doc.body[0] else { panic!("no table") };
        let wordcraft_doc::Block::Para(p) = &*t.rows[0].cells[0].blocks[0] else { panic!("no paragraph") };
        let Some(InlineObject::Ruby { size, raise, .. }) = p.objects.first() else { panic!("{:?}", p.objects) };
        assert_in_proportion(before, (p.props_of_char(0).size.unwrap(), *size, *raise), "table cell");
    }
}
