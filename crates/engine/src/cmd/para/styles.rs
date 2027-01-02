use super::format::fmt;
use super::lists::touch_all;
use super::{CharProps, CmdError, CmdResult, ParaProps, Pos, Session, Style, StyleKind, Value, json, p, sel_result};
use std::sync::Arc;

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
    apply_named_style(s, p::req_str(v, "style")?, true)
}

/// The dedicated paragraph style shortcuts always target paragraphs.
pub(super) fn apply_paragraph_style(s: &mut Session, v: &Value, name: &str) -> CmdResult {
    p::only_keys(v, &[])?;
    apply_named_style(s, name, false)
}

fn apply_named_style(s: &mut Session, name: &str, use_linked_char: bool) -> CmdResult {
    let id = style_id(s, name)?;
    let style = s.doc.styles.get(&id);
    let kind = style.map(|x| x.kind).unwrap_or_default();
    if kind == StyleKind::Character {
        return crate::cmd::format::apply(s, &|c| c.style = Some(id.clone()));
    }
    let (a, b) = s.sel.ordered();
    if use_linked_char
        && kind == StyleKind::Paragraph
        && let Some(linked) = style.and_then(|st| st.linked.as_deref()).and_then(|id| s.doc.styles.get(id))
        && linked.kind == StyleKind::Character
        && partial_text_selection(s, &a, &b)
    {
        let id = linked.id.clone();
        // The outer command checks the requested style. Check the character style it will apply as well.
        crate::cmd::protect::check_before(s, "format.charStyle", &json!({"style": id}))?;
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

/// A nonempty stream of text within one paragraph, short of selecting all its text.
fn partial_text_selection(s: &Session, a: &Pos, b: &Pos) -> bool {
    a.story == b.story
        && a.path == b.path
        && a.off < b.off
        && s.column_segments().is_none()
        && s.cell_range().is_none()
        && crate::cmd::objects::object_selection(s).is_none()
        && s.doc.para_at(a).is_some_and(|p| b.off <= p.len() && (a.off > 0 || b.off < p.len()))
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
    let story = s.sel.focus.story;
    let (a, b) = s.sel.ordered();
    let paths = crate::cmd::selected_paths(s);
    let Some(first) = paths.first() else { return Ok(()) };
    let all: Vec<fn(&mut CharProps)> = RESETS.iter().map(|(_, clear)| *clear).collect();
    if a != b && a.path == b.path && paths.len() == 1 {
        let para = s.doc.para_mut(story, first)?;
        let (from, to) = (para.clamp(a.off), para.clamp(b.off));
        if from > 0 || to < para.len() {
            return clear_resets(para, from, to, false, &all);
        }
    }
    // Characters of the first paragraph from `start`, the mark included, and how many of them set
    // each property.
    let para = s.doc.para(story, first).ok_or_else(|| CmdError::Failed("the selected paragraph is gone".into()))?;
    let start = if a != b && a.path == *first { para.clamp(a.off) } else { 0 };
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
    for path in &paths {
        let para = s.doc.para_mut(story, path)?;
        let len = para.len();
        clear_resets(para, 0, len, true, &reset)?;
    }
    Ok(())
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
    let based = match v.get("basedOn") {
        None | Some(Value::Null) => "Normal".into(),
        Some(_) => {
            // A style stored with padding in its name or ID is found as written; the trimmed text is the fallback.
            let parent = p::req_str(v, "basedOn")?;
            if parent.trim().is_empty() {
                return Err(CmdError::Params("`basedOn` must not be empty".into()));
            }
            style_id(s, parent).or_else(|_| style_id(s, parent.trim()))?
        }
    };
    let mut st = Style {
        id: id.clone(),
        name,
        kind: StyleKind::Paragraph,
        based_on: Some(based),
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
    // Enter looks up the following style by ID. Resolve names before mutating the style,
    // so an invalid target also refuses the other changes in this command.
    let next = match v.get("next") {
        None | Some(Value::Null) => None,
        Some(_) => {
            let name = p::req_str(v, "next")?;
            let target = s.doc.styles.find(name).ok_or_else(|| CmdError::Params(format!("no style `{name}` for `next`")))?;
            if target.kind != StyleKind::Paragraph {
                return Err(CmdError::Params(format!("`next` must be a paragraph style, got `{name}`")));
            }
            Some(target.id.clone())
        }
    };
    let name = p::str(v, "name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    // A new name can't be another style's, nor, for a table style, Normal Table's (as in
    // `table.modifyStyle`).
    if let Some(n) = name.as_deref() {
        if s.doc.styles.name_taken(&id, n) {
            return Err(CmdError::Failed(format!("a style named `{n}` already exists")));
        }
        if s.doc.styles.get(&id).is_some_and(|x| x.kind == StyleKind::Table) {
            crate::cmd::table_style::check_normal_table_name(s, n, Some(&id))?;
        }
    }
    // The space before/after given in points wins over the style's spacing in lines, its own or
    // inherited, unless the lines are given too: as for a paragraph, `w:beforeLines="0"`.
    let cancel = para.as_ref().map(|pp| {
        let inherited = s.doc.styles.para_style_props(&id).0;
        let points_only = |pt: Option<f32>, lines: Option<f32>, have: Option<f32>| pt.is_some() && lines.is_none() && have.is_some_and(|l| l != 0.0);
        (
            points_only(pp.space_before, pp.space_before_lines, inherited.space_before_lines),
            points_only(pp.space_after, pp.space_after_lines, inherited.space_after_lines),
        )
    });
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
    let mut numbering_changed = false;
    if let Some(pp) = para {
        if pp.numbering.is_some() {
            st.numbering_from_base = false;
            numbering_changed = true;
        }
        st.para.overlay(&pp);
        st.para.cancel_char_indents(
            pp.indent_left.is_some() && pp.indent_left_chars.is_none(),
            pp.indent_right.is_some() && pp.indent_right_chars.is_none(),
            pp.indent_first.is_some() && pp.indent_first_chars.is_none(),
        );
    }
    if let Some((before, after)) = cancel {
        if before {
            st.para.space_before_lines = Some(0.0);
        }
        if after {
            st.para.space_after_lines = Some(0.0);
        }
    }
    if let Some(n) = next {
        st.next = Some(n);
    }
    if let Some(n) = name {
        st.name = n;
    }
    if numbering_changed {
        crate::cmd::fmt_revisions::recompute_inherited_numbering(Arc::make_mut(&mut s.doc.styles));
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
    // What its based_on chain supplies without the style's own fields.
    let parent = target.based_on.as_deref().filter(|b| sheet.get(b).is_some() && !sheet.chain(b).iter().any(|st| st.id == id));
    let (base_p, base_c) = match target.kind {
        StyleKind::Character => {
            let (pp, mut cc) = sheet.para_style_props(&para_style);
            char_chain(&mut cc, parent);
            (pp, cc)
        }
        _ => match parent {
            Some(base) => sheet.para_style_props(base),
            None => (ParaProps { style: None, ..sheet.default_para.clone() }, CharProps { fmt_change: None, ..sheet.default_chr.clone() }),
        },
    };
    let chr = retarget(&target.chr, &base_c, &have_c, &want_c, CHAR_KEEP, |k, _| neutral_char(k, &want_c))?;
    let pp = if target.kind == StyleKind::Paragraph {
        // Numbered styles keep the list level's indents when the selection sets no point indent,
        // unless this style's parent chain already overrides them over the list; an explicit
        // opt-out (`num == 0`) has no active list. When the selection sets a point indent, allow
        // neutralizing any inherited character-unit indent so the point indent wins.
        let (cancel_left, cancel_first) = if have_p.numbering.is_none_or(|n| n.num == 0) {
            (true, true)
        } else if target.para.numbering.is_some() {
            (false, false)
        } else {
            parent.map_or((false, false), |base| sheet.indents_over_list(base))
        };
        let mut pp = retarget(&target.para, &base_p, &have_p, &want_p, PARA_RETARGET_KEEP, |k, bv| {
            if (!cancel_left && want_p.indent_left.is_none() && matches!(k, "indentLeft" | "indentLeftChars"))
                || (!cancel_first && want_p.indent_first.is_none() && matches!(k, "indentFirst" | "indentFirstChars"))
            {
                return None;
            }
            neutral_para(k, bv)
        })?;
        // When the target style's list level would win over an inherited indent (`!cancel_*`),
        // `retarget` skips writing an indent that happens to equal the parent chain's value,
        // leaving the list level in charge. Copy the selection's wanted indent explicitly whenever
        // the selection's own layout indent wasn't overridden by a list (or list opt-out `num: 0`).
        let sel_list_overrides = para.props.numbering.is_some() || want_p.numbering.is_some_and(|n| n.num != 0);
        let (sel_left, sel_first) = if para.props.numbering.is_some() { (false, false) } else { sheet.indents_over_list(&para_style) };
        let sel_own_left = para.props.indent_left.is_some() || para.props.indent_left_chars.is_some_and(|c| c != 0.0);
        let sel_own_first = para.props.indent_first.is_some() || para.props.indent_first_chars.is_some_and(|c| c != 0.0);
        if !cancel_left && (!sel_list_overrides || sel_own_left || sel_left) {
            if pp.indent_left.is_none() {
                pp.indent_left = want_p.indent_left;
            }
            if pp.indent_left.is_none() && pp.indent_left_chars.is_none_or(|c| c == 0.0) && want_p.indent_left_chars.is_some_and(|c| c != 0.0) {
                pp.indent_left_chars = want_p.indent_left_chars;
            }
        }
        if !cancel_first && (!sel_list_overrides || sel_own_first || sel_first) {
            if pp.indent_first.is_none() {
                pp.indent_first = want_p.indent_first;
            }
            if pp.indent_first.is_none() && pp.indent_first_chars.is_none_or(|c| c == 0.0) && want_p.indent_first_chars.is_some_and(|c| c != 0.0) {
                pp.indent_first_chars = want_p.indent_first_chars;
            }
        }
        let have_stops = sheet.resolve_para(&ParaProps { style: Some(id.clone()), ..Default::default() }).tabs;
        let want_stops = sheet.resolve_para(&para.props).tabs;
        if have_stops != want_stops {
            pp.tabs = retarget_tabs(base_p.tabs.as_deref().unwrap_or(&[]), &want_stops);
        }
        pp
    } else {
        target.para.clone()
    };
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

/// Paragraph properties [`retarget`] skips because they are preserved or handled separately (`tabs`).
const PARA_RETARGET_KEEP: &[&str] = &["style", "outlineLevel", "numbering", "numChange", "fmtChange", "tabs"];

fn props_map<T: serde::Serialize>(t: &T) -> serde_json::Map<String, Value> {
    match serde_json::to_value(t) {
        Ok(Value::Object(m)) => m,
        _ => serde_json::Map::new(),
    }
}

/// The explicit value on a derived style that cancels an inherited character property when the
/// selection leaves it unset (matching `ResolvedChar::from`).
fn neutral_char(key: &str, want: &CharProps) -> Option<Value> {
    use wordcraft_doc::props::{Border, DEFAULT_FONT_SIZE, EmphasisMark, Highlight, Ligatures, TextColor, Underline, VertAlign};
    match key {
        "bold" | "italic" | "strike" | "doubleStrike" | "caps" | "smallCaps" | "hidden" | "webHidden" | "outline" | "shadow" | "emboss"
        | "engrave" | "noProof" | "rtl" | "cs" => Some(json!(false)),
        "boldCs" => Some(json!(want.bold.filter(|_| want.cs != Some(true)).unwrap_or(false))),
        "italicCs" => Some(json!(want.italic.filter(|_| want.cs != Some(true)).unwrap_or(false))),
        "snapToGrid" => Some(json!(true)),
        "color" => serde_json::to_value(TextColor::Auto).ok(),
        "underline" => serde_json::to_value(Underline::None).ok(),
        "highlight" => serde_json::to_value(Highlight::None).ok(),
        "vertAlign" => serde_json::to_value(VertAlign::Baseline).ok(),
        "emphasis" => serde_json::to_value(EmphasisMark::None).ok(),
        "ligatures" => serde_json::to_value(Ligatures { standard: true, contextual: true, historical: false, discretional: false }).ok(),
        "border" => serde_json::to_value(Border::default()).ok(),
        "spacing" | "position" | "kern" => Some(json!(0.0)),
        "scale" => Some(json!(100.0)),
        "size" => Some(json!(DEFAULT_FONT_SIZE)),
        "sizeCs" => Some(json!(want.size.unwrap_or(DEFAULT_FONT_SIZE))),
        "fontCs" => want.font.as_ref().map(|f| json!(f)),
        _ => None,
    }
}

/// The explicit value on a derived style that cancels an inherited paragraph property when the
/// selection leaves it unset (matching `ResolvedPara::from`).
fn neutral_para(key: &str, base_val: &Value) -> Option<Value> {
    use wordcraft_doc::props::{Align, Border, Borders, LineSpacing, ParagraphTextDirection, TextAlignment, TextFrame};
    match key {
        "keepNext"
        | "keepLines"
        | "pageBreakBefore"
        | "contextualSpacing"
        | "mirrorIndents"
        | "spaceBeforeAuto"
        | "spaceAfterAuto"
        | "suppressHyphens"
        | "suppressLineNumbers"
        | "bidi"
        | "dropCapMargin"
        | "topLinePunct" => Some(json!(false)),
        "widowControl" | "adjustRightIndent" | "kinsoku" | "wordWrap" | "overflowPunct" | "autoSpaceDE" | "autoSpaceDN" | "snapToGrid" => {
            Some(json!(true))
        }
        "align" => serde_json::to_value(Align::Left).ok(),
        "textDirection" => serde_json::to_value(ParagraphTextDirection::LrTb).ok(),
        "textAlignment" => serde_json::to_value(TextAlignment::Auto).ok(),
        "indentLeft" | "indentRight" | "indentFirst" | "indentLeftChars" | "indentRightChars" | "indentFirstChars" | "spaceBefore" | "spaceAfter"
        | "spaceBeforeLines" | "spaceAfterLines" | "dropCapDistance" => Some(json!(0.0)),
        "dropCap" => Some(json!(0)),
        "lineSpacing" => serde_json::to_value(LineSpacing::default()).ok(),
        "frame" => {
            let f: TextFrame = serde_json::from_value(base_val.clone()).ok()?;
            if f.w == Some(0.0) && f.h == Some(0.0) {
                return None;
            }
            serde_json::to_value(TextFrame {
                w: Some(0.0),
                h: Some(0.0),
                wrap: "auto".into(),
                h_anchor: "text".into(),
                v_anchor: "text".into(),
                ..Default::default()
            })
            .ok()
        }
        "borders" => {
            let mut b: Borders = serde_json::from_value(base_val.clone()).ok()?;
            for side in [&mut b.top, &mut b.left, &mut b.bottom, &mut b.right, &mut b.between, &mut b.inside_v] {
                if side.is_some() {
                    *side = Some(Border::default());
                }
            }
            serde_json::to_value(b).ok()
        }
        _ => None,
    }
}

/// Own tab stops for a paragraph style so its merged stops equal `want` over `base`: inherited
/// stops absent from `want` get `TabAlign::Clear`, and stops already matching `base` stay inherited.
fn retarget_tabs(base: &[wordcraft_doc::props::TabStop], want: &[wordcraft_doc::props::TabStop]) -> Option<Vec<wordcraft_doc::props::TabStop>> {
    use wordcraft_doc::props::{TAB_POS_EPS, TabAlign, TabLeader, TabStop};
    let near = |a: f32, b: f32| (a - b).abs() < TAB_POS_EPS;
    let base_active: Vec<TabStop> = base.iter().copied().filter(|t| t.align != TabAlign::Clear && t.pos.is_finite()).collect();
    let mut clears = Vec::new();
    for b in &base_active {
        if !want.iter().any(|w| near(w.pos, b.pos)) {
            clears.push(TabStop { pos: b.pos, align: TabAlign::Clear, leader: TabLeader::None });
        }
    }
    let mut list = clears.clone();
    for (i, w) in want.iter().enumerate() {
        let mut close = base_active.iter().filter(|b| near(b.pos, w.pos));
        let inherited = close.next().filter(|_| close.next().is_none()).is_some_and(|b| {
            b.align == w.align
                && b.leader == w.leader
                && !clears.iter().any(|c| near(c.pos, b.pos))
                && !want.iter().enumerate().any(|(j, other)| j != i && (near(other.pos, b.pos) || near(other.pos, w.pos)))
        });
        if !inherited {
            list.push(*w);
        }
    }
    list.sort_by(|a, b| a.pos.total_cmp(&b.pos));
    (!list.is_empty()).then_some(list)
}

/// A style's own properties `own`, changed so that its chain gives `want` where it gave `have`
/// over `base`: a property that differs is set to the wanted value; when the selection leaves it
/// unset, an inherited value from `base` is overridden with `neutral` rather than left active.
fn retarget<T: serde::Serialize + serde::de::DeserializeOwned>(
    own: &T,
    base: &T,
    have: &T,
    want: &T,
    keep: &[&str],
    neutral: impl Fn(&str, &Value) -> Option<Value>,
) -> Result<T, CmdError> {
    let (mut out, base, have, want) = (props_map(own), props_map(base), props_map(have), props_map(want));
    let keys: std::collections::BTreeSet<&String> = have.keys().chain(want.keys()).collect();
    for k in keys {
        if keep.contains(&k.as_str()) || have.get(k) == want.get(k) {
            continue;
        }
        match want.get(k) {
            Some(v) => {
                out.insert(k.clone(), v.clone());
            }
            None => match base.get(k).and_then(|bv| neutral(k, bv).map(|c| (bv, c))) {
                Some((bv, cancel)) if *bv != cancel => {
                    out.insert(k.clone(), cancel);
                }
                _ => {
                    out.remove(k);
                }
            },
        }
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

    #[test]
    fn nested_type_and_enum_errors_include_full_path() {
        let err = deserialize_strict::<ParaProps>("para", &json!({"lineSpacing": {"rule": "bogus"}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.lineSpacing.rule`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"borders": {"top": {"width": "bad"}}})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.borders.top.width`")), "{err:?}");

        let err = deserialize_strict::<ParaProps>("para", &json!({"tabs": [{"pos": "bad"}]})).unwrap_err();
        assert!(matches!(err, CmdError::Params(ref msg) if msg.contains("`para.tabs[0].pos`")), "{err:?}");
    }
}
