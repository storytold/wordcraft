use super::format::fmt;
use super::lists::touch_all;
use super::{CharProps, CmdError, CmdResult, ParaProps, Session, Style, StyleKind, Value, json, p, sel_result};
use crate::Selection;
use std::sync::Arc;
use wordcraft_doc::{Path, StoryRef};

pub(super) fn style_id(s: &Session, name: &str) -> Result<String, CmdError> {
    s.doc.styles.find(name).map(|x| x.id.clone()).ok_or_else(|| CmdError::Params(format!("no style `{name}`")))
}

/// Apply Styles. Pure itself: with a `style` it runs `para.style` as its own command (so undo,
/// protection, macro recording and Repeat see a real edit); without one it only shows the
/// styles pane, which is view state and never an edit.
pub(super) fn apply_styles(s: &mut Session, v: &Value) -> CmdResult {
    match v.get("style") {
        None => {
            s.view.styles_pane = true;
            Ok(json!({"pane": true}))
        }
        Some(Value::String(name)) if !name.trim().is_empty() => s.run("para.style", &json!({"style": name})),
        Some(Value::String(_)) => Err(CmdError::Params("`style` must not be empty".into())),
        Some(_) => Err(CmdError::Params("`style` must be a string (name or id)".into())),
    }
}

pub(super) fn apply_style(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "style")?;
    let id = style_id(s, name)?;
    let kind = s.doc.styles.get(&id).map(|x| x.kind).unwrap_or_default();
    if kind == StyleKind::Character {
        return crate::cmd::format::apply(s, &|c| c.style = Some(id.clone()));
    }
    // A style linked to a list level (a heading in a numbered-headings list) brings its number.
    let numbered = s.doc.styles.resolve_para(&ParaProps { style: Some(id.clone()), ..Default::default() }).numbering.is_some();
    fmt(s, &|p| {
        p.style = Some(id.clone());
        // Applying a heading or Normal removes direct list numbering (except list styles); a
        // numbered style's own number replaces any direct numbering, even numbering switched off.
        if numbered || ((id.starts_with("Heading") || id == "Title" || id == "Normal") && p.numbering.is_some_and(|n| n.num != 0)) {
            p.numbering = None;
        }
    })?;
    reset_direct_formatting(s)?;
    s.pending = None;
    sel_result(s)
}

/// A character property a paragraph style can reset: whether a run sets it directly, and how to
/// clear it.
type Reset = (fn(&CharProps) -> bool, fn(&mut CharProps));

/// The direct character formatting applying a paragraph style can reset, as observed in Word.
/// Word keeps highlight, superscript and subscript, scale, shading, borders, the underline's
/// colour, language, no-proof and the character style whatever they cover, so they are not here.
const RESETS: [Reset; 24] = [
    (|c| c.font.is_some(), |c| c.font = None),
    (|c| c.font_cs.is_some(), |c| c.font_cs = None),
    (
        |c| c.font_ea.is_some() || c.font_ea_theme.is_some(),
        |c| {
            c.font_ea = None;
            c.font_ea_theme = None;
        },
    ),
    (|c| c.size.is_some(), |c| c.size = None),
    (|c| c.size_cs.is_some(), |c| c.size_cs = None),
    (|c| c.color.is_some(), |c| c.color = None),
    (|c| c.bold.is_some(), |c| c.bold = None),
    (|c| c.bold_cs.is_some(), |c| c.bold_cs = None),
    (|c| c.italic.is_some(), |c| c.italic = None),
    (|c| c.italic_cs.is_some(), |c| c.italic_cs = None),
    (|c| c.underline.is_some(), |c| c.underline = None),
    (|c| c.strike.is_some(), |c| c.strike = None),
    (|c| c.double_strike.is_some(), |c| c.double_strike = None),
    (|c| c.caps.is_some(), |c| c.caps = None),
    (|c| c.small_caps.is_some(), |c| c.small_caps = None),
    (|c| c.spacing.is_some(), |c| c.spacing = None),
    (|c| c.position.is_some(), |c| c.position = None),
    (|c| c.kern.is_some(), |c| c.kern = None),
    (|c| c.hidden.is_some(), |c| c.hidden = None),
    (|c| c.emboss.is_some(), |c| c.emboss = None),
    (|c| c.engrave.is_some(), |c| c.engrave = None),
    (|c| c.outline.is_some(), |c| c.outline = None),
    (|c| c.shadow.is_some(), |c| c.shadow = None),
    (|c| c.emphasis.is_some(), |c| c.emphasis = None),
];

/// Clear `resets` in `a..b` of `para` (bytes), and in its mark when `mark`.
fn clear_resets(para: &mut wordcraft_doc::Paragraph, a: usize, b: usize, mark: bool, resets: &[fn(&mut CharProps)]) -> Result<(), CmdError> {
    if resets.is_empty() {
        return Ok(());
    }
    let reset = |c: &mut CharProps| {
        for f in resets {
            f(c);
        }
    };
    para.format(a, b, &reset)?;
    if mark {
        reset(&mut para.mark);
    }
    para.touch();
    Ok(())
}

/// What applying a paragraph style does to direct character formatting, as observed in Word:
/// - A caret, or a selection of a whole paragraph or of several paragraphs: the selection from its
///   start to the end of its first paragraph decides, the paragraph mark counted as one character
///   (the whole paragraph for a caret). Each property in [`RESETS`] set directly on at least half
///   of those characters is reset in every selected paragraph, text and mark. One set on less
///   stays everywhere, even where it covers a whole later paragraph.
/// - A selection inside one paragraph: only the selection loses that formatting. Outside it,
///   nothing changes, however much of the paragraph it covers.
fn reset_direct_formatting(s: &mut Session) -> Result<(), CmdError> {
    let (a, b) = s.sel.ordered();
    // A disjoint selection can span stories (a body table and a header table at the same cell
    // coordinates). Resolve every paragraph with its own story, never the focus story.
    let positions = crate::cmd::selected_positions(s);
    let Some(first) = positions.first() else { return Ok(()) };
    let first_story = first.story;
    let all: Vec<fn(&mut CharProps)> = RESETS.iter().map(|(_, clear)| *clear).collect();
    // A disjoint column can hold several ranges of one paragraph (every use of a character style,
    // or the line pieces of a block). The single-paragraph rule must clear every one of them:
    // clearing just the first range and returning left the other instances formatted.
    let segments = s.column_segments().map(<[(wordcraft_doc::Pos, wordcraft_doc::Pos)]>::to_vec);
    if a != b && a.story == b.story && a.path == b.path && positions.len() == 1 {
        let ranges: Vec<(usize, usize)> = match &segments {
            Some(segs) => segs
                .iter()
                .filter(|(sa, _)| sa.story == first_story && sa.path == first.path)
                .map(|(sa, sb)| (sa.off, sb.off))
                .collect(),
            None => vec![(a.off, b.off)],
        };
        let para = s.doc.para_mut(first_story, &first.path)?;
        if ranges.iter().any(|&(x, y)| {
            let (from, to) = (para.clamp(x), para.clamp(y));
            from > 0 || to < para.len()
        }) {
            for (x, y) in ranges {
                let (from, to) = (para.clamp(x), para.clamp(y));
                clear_resets(para, from, to, false, &all)?;
            }
            return Ok(());
        }
    }
    // Characters of the first paragraph from `start`, the mark included, and how many of them set
    // each property.
    let para = s.doc.para(first_story, &first.path).ok_or_else(|| CmdError::Failed("the selected paragraph is gone".into()))?;
    let start = if a != b && a.story == first_story && a.path == first.path { para.clamp(a.off) } else { 0 };
    let total = para.text.get(start..).map_or(0, |t| t.chars().count()).saturating_add(1);
    let mut set = [0usize; RESETS.len()];
    let runs = para.run_ranges().map(|(r, c)| (para.text.get(r.start.max(start)..r.end.max(start)).map_or(0, |t| t.chars().count()), c));
    for (n, c) in runs.chain(std::iter::once((1, &para.mark))) {
        for (count, (has, _)) in set.iter_mut().zip(RESETS.iter()) {
            if has(c) {
                *count = count.saturating_add(n);
            }
        }
    }
    let reset: Vec<fn(&mut CharProps)> =
        set.iter().zip(RESETS.iter()).filter(|(count, _)| count.saturating_mul(2) >= total).map(|(_, (_, clear))| *clear).collect();
    for at in &positions {
        let para = s.doc.para_mut(at.story, &at.path)?;
        let len = para.len();
        clear_resets(para, 0, len, true, &reset)?;
    }
    Ok(())
}

/// Every place that uses `id`: whole paragraphs for paragraph styles, exact runs for character
/// styles. This walks the body and every part story, matching the stories `style_use_counts()`
/// counts, so a header/footer use is not reported as used but skipped by Select All / Reapply.
fn styled_ranges(s: &Session, id: &str, kind: StyleKind) -> Vec<(StoryRef, Path, usize, usize)> {
    let mut out = Vec::new();
    // A paragraph with no explicit style is Normal in Word. resolve_para() makes the same
    // substitution, and style usage counts it as Normal, so Select All / Reapply must too.
    let default_id = style_id(s, "Normal").unwrap_or_else(|_| "Normal".into());
    let stories = [StoryRef::Body].into_iter().chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k)));
    for story in stories {
        for path in s.doc.para_paths(story) {
            let Some(p) = s.doc.para(story, &path) else { continue };
            if kind == StyleKind::Character {
                let mut at = 0;
                for run in &p.runs {
                    if run.len > 0 && run.props.style.as_deref() == Some(id) {
                        out.push((story, path.clone(), at, at + run.len));
                    }
                    at += run.len;
                }
            } else if p.props.style.as_deref().unwrap_or(&default_id) == id {
                out.push((story, path, 0, p.len()));
            }
        }
    }
    out
}

/// Word's Styles pane "Select All Instances": select every use of the style, not one continuous
/// span from the first to the last. WordCraft already carries disjoint line pieces in a
/// `ColumnBlock`; reuse that path so copying, formatting and the UI highlight see only the actual
/// paragraph/run instances (V1.13 bug). The ordinary selection is left on the first instance as
/// the block's anchor.
pub(super) fn select_all_of_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let kind = s.doc.styles.get(&id).map(|x| x.kind).unwrap_or_default();
    let ranges = styled_ranges(s, &id, kind);
    // With no instance to select, leave the whole prior selection alone — including a disjoint
    // column block. Dropping the block here would strand `sel` on its first segment only.
    if let Some(first) = ranges.first() {
        s.column = None;
        s.sel = Selection {
            anchor: wordcraft_doc::Pos { story: first.0, path: first.1.clone(), off: first.2 },
            focus: wordcraft_doc::Pos { story: first.0, path: first.1.clone(), off: first.3 },
        };
        let segments = ranges
            .iter()
            .map(|(story, path, from, to)| {
                (
                    wordcraft_doc::Pos { story: *story, path: path.clone(), off: *from },
                    wordcraft_doc::Pos { story: *story, path: path.clone(), off: *to },
                )
            })
            .collect();
        s.column = Some(crate::ColumnBlock {
            sel: s.sel.clone(),
            anchor_x: 0.0,
            focus_x: 0.0,
            segments,
            cells: None,
        });
        s.column_mode = false;
        s.widened = None;
        s.goal_x = None;
        s.pending = None;
    }
    let mut out = sel_result(s)?;
    out["count"] = json!(ranges.len());
    Ok(out)
}

/// Word's "Reapply Style": put the style back on every instance and drop the direct font,
/// size and colour that was layered on top of it. Unlike selecting a span, this changes only the
/// paragraphs/runs that actually use the style, so other styles in between are left alone.
pub(super) fn reapply_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    // Reapplying clears direct formatting, which is forbidden for locked styles under
    // "Limit formatting to a selection of styles". Check before changing any instance.
    if s.doc.settings.protect_formatting {
        crate::cmd::protect::check_formatting(s, "styles.reapply", v)?;
    }
    let kind = s.doc.styles.get(&id).map(|x| x.kind).unwrap_or_default();
    let ranges = styled_ranges(s, &id, kind);
    let count = ranges.len();
    for (story, path, from, to) in ranges {
        let para = s.doc.para_mut(story, &path)?;
        if kind == StyleKind::Paragraph {
            // Reapplying a paragraph style puts the paragraph back under that style: direct
            // indent, spacing, alignment and outline overrides must not survive. Keep the style
            // reference and tracked-change metadata; numbering and outline come from the style.
            let style = para.props.style.clone();
            let num_change = para.props.num_change.clone();
            let fmt_change = para.props.fmt_change.clone();
            para.props = ParaProps { style, num_change, fmt_change, ..Default::default() };
        }
        para.format(from, to, &|c| {
            // Reapply clears direct formatting (bold, size, colour, …) but keeps a character
            // style layered on top of the paragraph style, just as Word does.
            let style = c.style.clone();
            let mut cleared = c.cleared();
            cleared.style = style;
            *c = cleared;
        })?;
        if kind == StyleKind::Paragraph {
            // A character-style run does not use the paragraph mark: clearing the mark here would
            // remove direct bold/size/colour the mark never got from the reapplied style.
            let style = para.mark.style.clone();
            para.mark = para.mark.cleared();
            para.mark.style = style;
        }
    }
    if count == 0 {
        let mut out = sel_result(s)?;
        out["count"] = json!(0);
        return Ok(out);
    }
    touch_all(s);
    let mut out = sel_result(s)?;
    out["count"] = json!(count);
    Ok(out)
}

pub(super) fn create_style(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "name")?.trim().to_string();
    if name.is_empty() {
        return Err(CmdError::Params("name is empty".into()));
    }
    if s.doc.styles.find(&name).is_some() {
        return Err(CmdError::Failed(format!("a style named `{name}` already exists")));
    }
    let id = s.doc.styles.new_id(&name);
    let based = p::str(v, "basedOn").and_then(|b| s.doc.styles.find(b).map(|x| x.id.clone())).or(Some("Normal".into()));
    let mut st = Style {
        id: id.clone(),
        name,
        kind: StyleKind::Paragraph,
        based_on: based,
        next: Some(id.clone()),
        quick: true,
        priority: Some(50),
        ..Default::default()
    };
    if p::bool(v, "fromSelection").unwrap_or(true)
        && let Some(para) = s.doc.para_at(&s.sel.focus)
    {
        st.para = para.props.clone();
        st.para.style = None;
        st.para.numbering = None;
        // A symbol's own font is the symbol's, not the style's.
        st.chr = para.props_at(s.sel.focus.off).clone().without_symbol();
        st.chr.style = None;
        st.chr.link = None;
        st.chr.ins = None;
        st.chr.del = None;
        st.chr.fmt_change = None;
        st.para = st.para.formatting();
    }
    Arc::make_mut(&mut s.doc.styles).upsert(st);
    apply_style(s, &json!({"style": id}))?;
    Ok(json!({"id": id}))
}

/// Deserialize `T` from `v`, rejecting unknown fields on `T` and any nested structs (#9203, #9291).
fn deserialize_strict<T: serde::de::DeserializeOwned>(section: &str, v: &Value) -> Result<T, CmdError> {
    use serde::de::{DeserializeSeed, EnumAccess, IntoDeserializer, MapAccess, SeqAccess, VariantAccess, Visitor};

    struct StrictDe<'a> {
        value: &'a Value,
        path: String,
    }
    struct StrictSeq<'a> {
        iter: std::slice::Iter<'a, Value>,
        path: &'a str,
        index: usize,
    }
    struct StrictMap<'a> {
        iter: serde_json::map::Iter<'a>,
        path: &'a str,
        current_key: Option<&'a str>,
        pending: Option<&'a Value>,
    }
    struct StrictEnum<'a> {
        variant: &'a str,
        value: &'a Value,
        path: String,
    }

    fn format_expected(fields: &[&str]) -> String {
        match fields {
            [] => "there are no fields".into(),
            [one] => format!("expected `{one}`"),
            [a, b] => format!("expected `{a}` or `{b}`"),
            _ => {
                let list = fields.iter().map(|f| format!("`{f}`")).collect::<Vec<_>>().join(", ");
                format!("expected one of {list}")
            }
        }
    }

    // Internally tagged enums buffer their fields before decoding them, bypassing StrictMap.
    fn validate_text_fill(path: &str, fill: &Value) -> Result<(), serde_json::Error> {
        let fill_path = format!("{path}.fill");
        let tag = fill.get("type").or_else(|| fill.get(0));
        // Serde's numeric variant indices follow the TextFill declaration order.
        let fields: &[_] = match (tag.and_then(Value::as_str), tag.and_then(Value::as_u64)) {
            (Some("none"), _) | (_, Some(0)) => &["type"],
            (Some("solid"), _) | (_, Some(1)) => &["type", "color", "transparency"],
            (Some("gradient"), _) | (_, Some(2)) => &["type", "stops", "angle"],
            _ => return Ok(()), // The regular decoder reports missing or unknown tags.
        };
        let stops = if let Some(map) = fill.as_object() {
            if let Some(key) = map.keys().find(|key| !fields.contains(&key.as_str())) {
                return Err(serde::de::Error::custom(format!("`{fill_path}`: unknown field `{key}`, {}", format_expected(fields))));
            }
            map.get("stops")
        } else if fields.contains(&"stops") {
            fill.get(1)
        } else {
            None
        };
        if let Some(stops) = stops.and_then(Value::as_array) {
            for (i, stop) in stops.iter().enumerate() {
                let stop_path = format!("{fill_path}.stops[{i}]");
                <wordcraft_doc::wordart::GradStop as serde::Deserialize>::deserialize(StrictDe { value: stop, path: stop_path.clone() })
                    .map_err(|e| with_path(&stop_path, e))?;
            }
        }
        Ok(())
    }

    fn has_path_prefix(msg: &str, path: &str) -> bool {
        msg.strip_prefix('`').and_then(|rest| rest.strip_prefix(path)).is_some_and(|rest| matches!(rest.chars().next(), Some('`' | '.' | '[')))
    }

    fn with_path(path: &str, err: serde_json::Error) -> serde_json::Error {
        let msg = err.to_string();
        if has_path_prefix(&msg, path) { err } else { serde::de::Error::custom(format!("`{path}`: {msg}")) }
    }

    impl<'de> SeqAccess<'de> for StrictSeq<'_> {
        type Error = serde_json::Error;
        fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, Self::Error> {
            let Some(v) = self.iter.next() else { return Ok(None) };
            let idx = self.index;
            self.index += 1;
            let child = format!("{}[{idx}]", self.path);
            seed.deserialize(StrictDe { value: v, path: child.clone() }).map(Some).map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> MapAccess<'de> for StrictMap<'_> {
        type Error = serde_json::Error;
        fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Self::Error> {
            let Some((k, v)) = self.iter.next() else { return Ok(None) };
            self.current_key = Some(k.as_str());
            self.pending = Some(v);
            seed.deserialize(k.as_str().into_deserializer()).map(Some)
        }
        fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Self::Error> {
            let v = self.pending.take().ok_or_else(|| serde::de::Error::custom("missing map value"))?;
            let key = self.current_key.take().unwrap_or("");
            let child = format!("{}.{key}", self.path);
            seed.deserialize(StrictDe { value: v, path: child.clone() }).map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> VariantAccess<'de> for StrictEnum<'_> {
        type Error = serde_json::Error;
        fn unit_variant(self) -> Result<(), Self::Error> {
            serde::Deserialize::deserialize(self.value)
        }
        fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            seed.deserialize(StrictDe { value: self.value, path: child.clone() }).map_err(|e| with_path(&child, e))
        }
        fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            serde::Deserializer::deserialize_tuple(StrictDe { value: self.value, path: child.clone() }, len, visitor)
                .map_err(|e| with_path(&child, e))
        }
        fn struct_variant<V: Visitor<'de>>(self, fields: &'static [&'static str], visitor: V) -> Result<V::Value, Self::Error> {
            let child = format!("{}.{}", self.path, self.variant);
            serde::Deserializer::deserialize_struct(StrictDe { value: self.value, path: child.clone() }, "", fields, visitor)
                .map_err(|e| with_path(&child, e))
        }
    }

    impl<'de> EnumAccess<'de> for StrictEnum<'_> {
        type Error = serde_json::Error;
        type Variant = Self;
        fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, Self::Variant), Self::Error> {
            let val = seed.deserialize(self.variant.into_deserializer()).map_err(|e| with_path(&self.path, e))?;
            Ok((val, self))
        }
    }

    impl<'de> serde::Deserializer<'de> for StrictDe<'_> {
        type Error = serde_json::Error;

        fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            match self.value {
                Value::Null => visitor.visit_unit(),
                Value::Bool(b) => visitor.visit_bool(*b),
                Value::Number(n) => n.deserialize_any(visitor),
                Value::String(s) => visitor.visit_str(s),
                Value::Array(arr) => visitor.visit_seq(StrictSeq { iter: arr.iter(), path: &self.path, index: 0 }),
                Value::Object(map) => visitor.visit_map(StrictMap { iter: map.iter(), path: &self.path, current_key: None, pending: None }),
            }
        }

        fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Self::Error> {
            if self.value.is_null() { visitor.visit_none() } else { visitor.visit_some(self) }
        }

        fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Self::Error> {
            visitor.visit_newtype_struct(self)
        }

        fn deserialize_enum<V: Visitor<'de>>(
            self,
            _name: &'static str,
            _variants: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            match self.value {
                Value::String(s) => visitor.visit_enum(s.as_str().into_deserializer()).map_err(|e| with_path(&self.path, e)),
                Value::Object(map) if map.len() == 1 => {
                    if let Some((k, v)) = map.iter().next() {
                        visitor.visit_enum(StrictEnum { variant: k, value: v, path: self.path })
                    } else {
                        self.deserialize_any(visitor)
                    }
                }
                _ => self.deserialize_any(visitor),
            }
        }

        fn deserialize_struct<V: Visitor<'de>>(
            self,
            name: &'static str,
            fields: &'static [&'static str],
            visitor: V,
        ) -> Result<V::Value, Self::Error> {
            if name == "TextEffects" {
                let fill = match self.value {
                    Value::Array(values) => fields.iter().position(|&field| field == "fill").and_then(|index| values.get(index)),
                    _ => self.value.get("fill"),
                };
                if let Some(fill) = fill {
                    validate_text_fill(&self.path, fill)?;
                }
            }
            if let Value::Object(map) = self.value {
                for key in map.keys() {
                    if !fields.contains(&key.as_str()) {
                        return Err(serde::de::Error::custom(format!("`{}`: unknown field `{key}`, {}", self.path, format_expected(fields))));
                    }
                }
                return visitor.visit_map(StrictMap { iter: map.iter(), path: &self.path, current_key: None, pending: None });
            }
            self.deserialize_any(visitor)
        }

        serde::forward_to_deserialize_any! {
            bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf
            unit unit_struct seq tuple tuple_struct map identifier ignored_any
        }
    }

    T::deserialize(StrictDe { value: v, path: section.to_string() }).map_err(|e| {
        let msg = e.to_string();
        if has_path_prefix(&msg, section) { CmdError::Params(msg) } else { CmdError::Params(format!("`{section}`: {msg}")) }
    })
}

/// Modify a style's character and paragraph formatting, display name or next-paragraph style.
pub(super) fn modify_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let chr: Option<CharProps> = v.get("chr").map(|c| deserialize_strict("chr", c)).transpose()?;
    let para: Option<ParaProps> = v.get("para").map(|c| deserialize_strict("para", c)).transpose()?;
    let next = p::str(v, "next").map(str::to_string);
    let name = p::str(v, "name").map(str::to_string);
    let d = &s.doc.styles.default_chr;
    let (eff_b, eff_b_cs, eff_i, eff_i_cs) =
        s.doc.styles.chain(&id).into_iter().fold((d.bold, d.bold_cs, d.italic, d.italic_cs), |(b, b_cs, i, i_cs), st| {
            (st.chr.bold.or(b), st.chr.bold_cs.or(b_cs), st.chr.italic.or(i), st.chr.italic_cs.or(i_cs))
        });
    let st = Arc::make_mut(&mut s.doc.styles).get_mut(&id).ok_or_else(|| CmdError::Params("no such style".into()))?;
    if let Some(mut c) = chr {
        if eff_b_cs.filter(|&cs| Some(cs) != eff_b).is_none() {
            c.bold_cs = c.bold_cs.or(c.bold);
        }
        if eff_i_cs.filter(|&cs| Some(cs) != eff_i).is_none() {
            c.italic_cs = c.italic_cs.or(c.italic);
        }
        st.chr.overlay(&c);
    }
    if let Some(pp) = para {
        st.para.overlay(&pp);
    }
    if let Some(n) = next {
        st.next = Some(n);
    }
    if let Some(n) = name.filter(|n| !n.trim().is_empty()) {
        st.name = n;
    }
    // Every paragraph's layout depends on styles: bump all revisions.
    touch_all(s);
    sel_result(s)
}

/// Update Style to Match Selection: the style takes on how the selection looks — its paragraph
/// style, character style and direct formatting, read at the start of the selection — so every
/// paragraph using the style changes. A paragraph style is then applied to the selected
/// paragraphs, whose direct formatting the style now carries is dropped (other direct formatting,
/// a bold word say, stays). The style keeps its outline level and list numbering.
pub(super) fn update_to_match(s: &mut Session, v: &Value) -> CmdResult {
    let (a, b) = s.sel.ordered();
    let Some(para) = s.doc.para_at(&a).cloned() else { return sel_result(s) };
    let id = match p::str(v, "style") {
        Some(n) => style_id(s, n)?,
        None => para.props.style.clone().unwrap_or_else(|| "Normal".into()),
    };
    let sheet = &s.doc.styles;
    let Some(target) = sheet.get(&id).cloned() else { return Err(CmdError::Params(format!("no style `{id}`"))) };
    if !matches!(target.kind, StyleKind::Paragraph | StyleKind::Character) {
        return Err(CmdError::Failed(format!("`{}` can't be updated to match the selection", target.name)));
    }
    // A symbol's own font is the symbol's, not the style's.
    let direct = if s.sel.is_collapsed() { para.props_at(a.off) } else { para.props_of_char(a.off) }.clone().without_symbol();
    let para_style = para.props.style.clone().unwrap_or_else(|| "Normal".into());
    // How the selection looks: document defaults, its paragraph style chain, its character
    // style chain, direct formatting (the resolve order, before defaults are filled in).
    let (mut want_p, mut want_c) = sheet.para_style_props(&para_style);
    let char_chain = |c: &mut CharProps, style: Option<&str>| {
        for st in style.map(|cs| sheet.chain(cs)).unwrap_or_default() {
            if matches!(st.kind, StyleKind::Character | StyleKind::Paragraph) {
                c.overlay(&st.chr);
            }
        }
    };
    char_chain(&mut want_c, direct.style.as_deref());
    want_c.overlay(&CharProps { style: None, ..direct.formatting() });
    want_p.overlay(&ParaProps { style: None, numbering: None, ..para.props.formatting() });
    // How the style looks now, in the same terms.
    let (have_p, have_c) = match target.kind {
        StyleKind::Character => {
            let (pp, mut cc) = sheet.para_style_props(&para_style);
            char_chain(&mut cc, Some(&id));
            (pp, cc)
        }
        _ => sheet.para_style_props(&id),
    };
    let chr = retarget(&target.chr, &have_c, &want_c, CHAR_KEEP)?;
    let pp = if target.kind == StyleKind::Paragraph { retarget(&target.para, &have_p, &want_p, PARA_KEEP)? } else { target.para.clone() };
    if let Some(st) = Arc::make_mut(&mut s.doc.styles).get_mut(&id) {
        st.chr = chr;
        st.para = pp;
    }
    if target.kind == StyleKind::Paragraph {
        // The selected paragraphs take the style; what it now gives them needn't stay direct.
        let paths = s.doc.paths_between(&a, &b);
        for path in paths {
            let p = s.doc.para_mut(a.story, &path)?;
            p.props.style = Some(id.clone());
            p.props = strip_matching(&p.props, &want_p, PARA_KEEP);
            let len = p.len();
            p.format(0, len, &|c| *c = strip_matching(c, &want_c, CHAR_KEEP))?;
            p.mark = strip_matching(&p.mark, &want_c, CHAR_KEEP);
        }
    }
    s.pending = None;
    touch_all(s);
    sel_result(s)
}

/// Character properties Update to Match leaves alone: the character style, links and revisions.
const CHAR_KEEP: &[&str] = &["style", "link", "ins", "del", "fmtChange"];

/// Paragraph properties Update to Match leaves alone: the style, its outline level (a heading
/// stays a heading), list numbering and revisions.
const PARA_KEEP: &[&str] = &["style", "outlineLevel", "numbering", "numChange", "fmtChange"];

fn props_map<T: serde::Serialize>(t: &T) -> serde_json::Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

/// A style's own properties `own`, changed so that its chain gives `want` where it gave `have`:
/// a property that differs is set to the wanted value, or dropped (inherited again) when the
/// selection doesn't set it at all.
fn retarget<T: serde::Serialize + serde::de::DeserializeOwned>(own: &T, have: &T, want: &T, keep: &[&str]) -> Result<T, CmdError> {
    let (mut out, have, want) = (props_map(own), props_map(have), props_map(want));
    let keys: std::collections::BTreeSet<&String> = have.keys().chain(want.keys()).collect();
    for k in keys {
        if keep.contains(&k.as_str()) || have.get(k) == want.get(k) {
            continue;
        }
        match want.get(k) {
            Some(v) => out.insert(k.clone(), v.clone()),
            None => out.remove(k),
        };
    }
    serde_json::from_value(Value::Object(out)).map_err(|e| CmdError::Failed(e.to_string()))
}

/// `direct` without the properties that have the same value in `inherited` (outside `keep`).
fn strip_matching<T: serde::Serialize + serde::de::DeserializeOwned + Clone>(direct: &T, inherited: &T, keep: &[&str]) -> T {
    let (mut out, inherited) = (props_map(direct), props_map(inherited));
    out.retain(|k, v| keep.contains(&k.as_str()) || inherited.get(k) != Some(v));
    serde_json::from_value(Value::Object(out)).unwrap_or_else(|_| direct.clone())
}

/// Delete a custom style. Text that uses it falls back to the style it was based on (or the
/// default style), styles based on it are rebased, and a custom character style linked to it
/// goes with it. Built-in styles are refused.
pub(super) fn delete_style(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let Some(st) = s.doc.styles.get(&id).cloned() else { return Err(CmdError::Params(format!("no style `{id}`"))) };
    // Table styles: their tables take Table Grid and styles based on them keep their look.
    if st.kind == StyleKind::Table {
        let mut out = crate::cmd::table_style::delete(s, &id)?;
        if let Some(o) = out.as_object_mut() {
            let tables = o.get("tables").cloned().unwrap_or(json!(0));
            o.insert("deleted".into(), json!([id]));
            o.insert("restyled".into(), tables);
        }
        return Ok(out);
    }
    if st.builtin {
        return Err(CmdError::Failed(format!("`{}` is a built-in style and can't be deleted", st.name)));
    }
    let mut gone = vec![st.clone()];
    if let Some(partner) = st.linked.as_deref().and_then(|l| s.doc.styles.get(l))
        && !partner.builtin
        && partner.linked.as_deref() == Some(id.as_str())
    {
        gone.push(partner.clone());
    }
    let mut changed = 0;
    for g in &gone {
        Arc::make_mut(&mut s.doc.styles).remove(&g.id);
        // Fall back to the base only while it is a style of the same kind that still exists.
        let base = g.based_on.clone().filter(|b| s.doc.styles.get(b).is_some_and(|x| x.kind == g.kind));
        changed += s.doc.restyle(&g.id, base);
    }
    touch_all(s);
    Ok(json!({"deleted": gone.iter().map(|g| g.id.clone()).collect::<Vec<_>>(), "restyled": changed}))
}

/// Styles gallery and style list visibility (`w:qFormat` / `w:semiHidden`).
pub(super) fn set_visibility(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let (gallery, hidden) = (p::bool(v, "gallery"), p::bool(v, "hidden"));
    if gallery.is_none() && hidden.is_none() {
        return Err(CmdError::Params("give `gallery` and/or `hidden`".into()));
    }
    let st = Arc::make_mut(&mut s.doc.styles).get_mut(&id).ok_or_else(|| CmdError::Params(format!("no style `{id}`")))?;
    if let Some(h) = hidden {
        st.hidden = h;
    }
    if let Some(g) = gallery {
        st.quick = g;
        // Showing a style in the gallery unhides it.
        if g {
            st.hidden = false;
        }
    }
    let out = json!({"style": st.id, "inGallery": st.quick && !st.hidden && st.kind != StyleKind::Table, "hidden": st.hidden});
    touch_all(s);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wordcraft_doc::Pos;

    #[test]
    fn nested_type_and_enum_errors_include_full_path() {
        let err = deserialize_strict::<ParaProps>("para", &json!({"lineSpacing": {"rule": "bogus"}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.lineSpacing.rule`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"borders": {"top": {"width": "bad"}}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.borders.top.width`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"tabs": [{"pos": "bad"}]})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.tabs[0].pos`")), "{err:?}");
    }

    #[test]
    fn select_all_with_no_instance_keeps_the_whole_disjoint_selection() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBody\nGamma"));
        for block in [0, 2] {
            s.run("select.range", &json!({"anchor": {"block": block, "off": 0}, "focus": {"block": block, "off": 0}})).unwrap();
            s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        }
        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(2), "{picked}");
        let before = s.column_segments().unwrap().to_vec();
        assert_eq!(before.len(), 2);

        // Title is a built-in style no paragraph uses: nothing to select.
        let none = s.run("styles.selectAll", &json!({"style": "Title"})).unwrap();
        assert_eq!(none["count"], json!(0), "{none}");
        assert_eq!(s.column_segments(), Some(&before[..]), "no match leaves the whole disjoint selection intact");
    }

    #[test]
    fn applying_a_style_clears_direct_bold_on_every_disjoint_range() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("abcdefgh"));
        // Bold on both instances and on the text between them: only the instances are ranges of the column.
        for (from, to) in [(0, 2), (4, 6), (2, 4)] {
            s.run("select.range", &json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}})).unwrap();
            s.run("format.bold", &json!({})).unwrap();
        }
        let bold = |s: &Session, off: usize| {
            s.doc.para_at(&wordcraft_doc::Pos::body(0, off)).and_then(|p| p.props_of_char(off).bold).unwrap_or(false)
        };
        for off in [0, 2, 4] {
            assert!(bold(&s, off), "direct bold was set at {off}");
        }

        // Two disjoint ranges of one paragraph, with `sel` on the first as the block's anchor.
        let sel = Selection { anchor: wordcraft_doc::Pos::body(0, 0), focus: wordcraft_doc::Pos::body(0, 2) };
        s.sel = sel.clone();
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: vec![
                (wordcraft_doc::Pos::body(0, 0), wordcraft_doc::Pos::body(0, 2)),
                (wordcraft_doc::Pos::body(0, 4), wordcraft_doc::Pos::body(0, 6)),
            ],
            cells: None,
        });
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();

        assert!(!bold(&s, 0) && !bold(&s, 1), "the first range lost its direct bold");
        assert!(!bold(&s, 4) && !bold(&s, 5), "the second disjoint range lost its direct bold too");
        assert!(bold(&s, 2) && bold(&s, 3), "text between the ranges was not selected and keeps its bold");
    }

    #[test]
    fn select_all_and_reapply_include_a_style_used_only_in_a_header() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        s.run("insert.editHeader", &json!({})).unwrap();
        let story = s.sel.focus.story;
        assert!(matches!(story, StoryRef::Part(_)), "the header story is a document part");

        let id = style_id(&s, "Heading1").unwrap();
        s.doc.para_mut(story, &Path::top(0)).unwrap().props.style = Some(id);
        s.touch();

        let picked = s.run("styles.selectAll", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(picked["count"], json!(1), "{picked}");
        assert_eq!(s.sel.focus.story, story, "the selected instance is the header paragraph");

        let reapplied = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(reapplied["count"], json!(1), "{reapplied}");
    }

    #[test]
    fn applying_a_style_to_two_stories_clears_each_storys_own_paragraph() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Body"));
        s.run("insert.editHeader", &json!({})).unwrap();
        let header = s.sel.focus.story;
        assert!(matches!(header, StoryRef::Part(_)), "the second story is a header part");
        s.run("text.insert", &json!({"text": "Header"})).unwrap();
        s.doc.format_range(&Pos::body(0, 0), &Pos::body(0, 4), &|c| c.bold = Some(true)).unwrap();
        let at = |off| Pos { story: header, path: Path::top(0), off };
        s.doc.format_range(&at(0), &at(6), &|c| c.bold = Some(true)).unwrap();

        let sel = Selection { anchor: Pos::body(0, 0), focus: at(6) };
        s.sel = sel.clone();
        s.column = Some(crate::ColumnBlock {
            sel,
            anchor_x: 0.0,
            focus_x: 0.0,
            segments: vec![(Pos::body(0, 0), Pos::body(0, 4)), (at(0), at(6))],
            cells: None,
        });
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();

        let bold = |p: &wordcraft_doc::Paragraph| p.runs.iter().any(|r| r.props.bold == Some(true)) || p.mark.bold == Some(true);
        assert!(!bold(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap()), "body direct bold was cleared");
        assert!(!bold(s.doc.para(header, &Path::top(0)).unwrap()), "the header paragraph was cleared in its own story");
    }

    #[test]
    fn reapply_clears_direct_paragraph_formatting_but_not_a_character_mark() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.props.indent_left = Some(72.0);
        p.props.space_after = Some(18.0);
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.props.indent_left, None, "direct indent is gone after reapply");
        assert_eq!(p.props.space_after, None, "direct spacing is gone after reapply");
        assert_eq!(p.props.style.as_deref(), Some("Heading1"), "the style itself stays");
    }

    #[test]
    fn reapplying_a_character_style_does_not_clear_the_paragraph_mark() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Emphasis here"));
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 8}})).unwrap();
        s.run("para.style", &json!({"style": "Emphasis"})).unwrap();
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.mark.bold = Some(true);
        s.touch();

        let out = s.run("styles.reapply", &json!({"style": "Emphasis"})).unwrap();
        assert_eq!(out["count"], json!(1), "{out}");
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        assert_eq!(p.mark.bold, Some(true), "a character-style run does not own the paragraph mark");
    }

    #[test]
    fn reapplying_an_unused_style_reports_zero_count() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        let out = s.run("styles.reapply", &json!({"style": "Title"})).unwrap();
        assert_eq!(out["count"], json!(0), "{out}");
    }

    #[test]
    fn reapplying_a_locked_style_is_refused_under_formatting_restriction() {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha"));
        s.run("para.style", &json!({"style": "Heading1"})).unwrap();
        std::sync::Arc::make_mut(&mut s.doc.styles).get_mut("Heading1").unwrap().locked = true;
        s.doc.settings.protect_formatting = true;
        let err = s.run("styles.reapply", &json!({"style": "Heading1"})).unwrap_err().to_string();
        assert!(err.contains("locked"), "{err}");
        assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props.style.as_deref(), Some("Heading1"));
    }
}
