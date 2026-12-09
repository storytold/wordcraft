use super::format::fmt;
use super::lists::touch_all;
use super::{CharProps, CmdError, CmdResult, ParaProps, Session, Style, StyleKind, Value, json, p, sel_result};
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

/// `styles.setPriority`: where a style comes in the recommended order, which the Styles gallery
/// and Manage Styles follow (`w:uiPriority`). Either `priority` gives the value, or `move` takes
/// the style one place up or down that order, or to its start or end.
///
/// A move keeps every value between 0 and 99 and writes few styles: see [`plan_move`]. `changed`
/// lists every style whose value was written, the other half of a linked pair included.
pub(super) fn set_priority(s: &mut Session, v: &Value) -> CmdResult {
    let id = style_id(s, p::req_str(v, "style")?)?;
    let (value, mv) = (v.get("priority").filter(|x| !x.is_null()), p::str(v, "move"));
    let mut changed: Vec<(String, u32)> = Vec::new();
    match (value, mv) {
        (Some(x), None) => {
            let n = x.as_u64().filter(|n| *n <= 99).ok_or_else(|| CmdError::Params("`priority` is a whole number from 0 to 99".into()))?;
            // Always planned: the write below skips a style that has the value already, and still brings a linked
            // half that differs into step.
            changed.push((id.clone(), n as u32));
        }
        (None, Some(dir)) => {
            let sheet = &s.doc.styles;
            let mut order = super::lists::managed_styles(sheet);
            order.sort_by_cached_key(|st| super::lists::recommended_key(st));
            let Some(at) = order.iter().position(|st| st.id == id) else {
                return Err(CmdError::Params(format!("`{id}` is not in the list of styles: move the style it is linked to")));
            };
            let to = match dir {
                "up" => at.saturating_sub(1),
                "down" => (at + 1).min(order.len() - 1),
                "first" => 0,
                "last" => order.len() - 1,
                _ => return Err(CmdError::Params(format!("unknown move `{dir}` (up|down|first|last)"))),
            };
            if to != at {
                let moved = order.remove(at);
                order.insert(to, moved);
                changed = plan_move(&order, to)
                    .ok_or_else(|| CmdError::Params("the styles have no room left between priorities 0 and 99 for this order".into()))?;
            }
        }
        _ => return Err(CmdError::Params("give `priority` or `move`".into())),
    }
    let sheet = Arc::make_mut(&mut s.doc.styles);
    // Every style written, a linked half included.
    let mut written: Vec<String> = Vec::new();
    for (sid, pri) in &changed {
        // A linked pair is one entry in the list: its other half keeps the same value.
        let linked = sheet.get(sid).and_then(|st| st.linked.clone());
        for x in std::iter::once(sid.clone()).chain(linked) {
            if let Some(st) = sheet.get_mut(&x)
                && st.priority != Some(*pri)
            {
                st.priority = Some(*pri);
                written.push(x);
            }
        }
    }
    let out = json!({"style": id, "priority": sheet.get(&id).and_then(|st| st.priority), "changed": written});
    if !written.is_empty() {
        touch_all(s);
    }
    Ok(out)
}

/// The priorities to write so that `order` (the recommended list with the style at `to` just
/// moved there) is the order the list and the gallery show: each style's id and new value.
/// `None` when the order needs more than the values 0 to 99.
///
/// A style keeps its value where it can. Styles are pushed either down the list (later styles
/// take higher values) or up it (earlier styles take lower ones), whichever stays in range and
/// writes fewer; when neither does, every style is numbered again from 0.
fn plan_move(order: &[&Style], to: usize) -> Option<Vec<(String, u32)>> {
    let value = |k: usize| i64::from(order[k].priority.unwrap_or(99));
    // Whether the style at `k` may share a value with the one after it and still come first. The
    // list compares names without case and the gallery with it: beside the moved style both must
    // agree, so the two show the same order.
    let ties = |k: usize| {
        let (a, b) = (order[k], order[k + 1]);
        a.name.to_lowercase() < b.name.to_lowercase() && (a.name < b.name || (k != to && k + 1 != to))
    };
    let n = order.len();
    let down = |keep: bool| {
        let mut out = vec![0i64; n];
        for k in 0..n {
            let prev = k.checked_sub(1).map(|j| out[j]);
            // The moved style starts from the lowest value its place allows.
            let mut pri = if keep && k != to { value(k) } else { prev.unwrap_or(0) };
            if let Some(pp) = prev
                && (pri < pp || (pri == pp && !ties(k - 1)))
            {
                pri = if ties(k - 1) { pp } else { pp + 1 };
            }
            out[k] = pri;
        }
        out
    };
    let up = || {
        let mut out = vec![0i64; n];
        for k in (0..n).rev() {
            let next = (k + 1 < n).then(|| out[k + 1]);
            // The moved style starts from the highest value its place allows.
            let mut pri = if k == to { next.unwrap_or(99) } else { value(k) };
            if let Some(np) = next
                && (pri > np || (pri == np && !ties(k)))
            {
                pri = if ties(k) { np } else { np - 1 };
            }
            out[k] = pri;
        }
        out
    };
    let writes = |plan: &[i64]| -> Vec<(String, u32)> {
        (0..n)
            // The moved style always has its value stored; another only when its value changes.
            .filter(|&k| if k == to { order[k].priority.map(i64::from) != Some(plan[k]) } else { plan[k] != value(k) })
            .map(|k| (order[k].id.clone(), plan[k] as u32))
            .collect()
    };
    let in_range = |plan: &[i64]| plan.iter().all(|p| (0..=99).contains(p));
    let mut best: Option<Vec<(String, u32)>> = None;
    for plan in [down(true), up()] {
        if in_range(&plan) {
            let w = writes(&plan);
            if best.as_ref().is_none_or(|b| w.len() < b.len()) {
                best = Some(w);
            }
        }
    }
    best.or_else(|| Some(down(false)).filter(|p| in_range(p)).map(|p| writes(&p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recommended(s: &Session) -> Vec<String> {
        super::super::lists::manage_list(s, false).as_array().unwrap().iter().map(|x| x["name"].as_str().unwrap().to_string()).collect()
    }

    /// #9454: a style can be moved in the recommended order, which the Styles gallery follows.
    /// Each move takes it exactly one place, the rest keep their order, and undo puts it back.
    #[test]
    fn set_priority_moves_a_style_one_place_and_keeps_the_rest_in_order() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let before = recommended(&s);
        let at = before.iter().position(|n| n == "Heading 2").unwrap();
        assert!(at >= 3, "{before:?}");
        // Up, three times, then back down: also through styles that share a value.
        let mut want = before.clone();
        let mut k = at;
        for dir in ["up", "up", "up", "down", "down", "down", "down"] {
            let to = if dir == "up" { k - 1 } else { k + 1 };
            want.swap(k, to);
            k = to;
            s.run("styles.setPriority", &json!({"style": "Heading 2", "move": dir})).unwrap();
            assert_eq!(recommended(&s), want, "after {dir}");
        }
        assert!(s.undo());
        want.swap(k, k - 1);
        assert_eq!(recommended(&s), want, "one undo step per move");

        // To the start and the end; the gallery follows.
        s.run("styles.setPriority", &json!({"style": "Heading 2", "move": "first"})).unwrap();
        assert_eq!(recommended(&s).first().map(String::as_str), Some("Heading 2"));
        assert_eq!(s.doc.styles.gallery().first().map(|st| st.name.as_str()), Some("Heading 2"));
        let rest: Vec<String> = recommended(&s).into_iter().filter(|n| n != "Heading 2").collect();
        assert_eq!(rest, before.iter().filter(|n| *n != "Heading 2").cloned().collect::<Vec<_>>(), "the others keep their order");
        s.run("styles.setPriority", &json!({"style": "Heading 2", "move": "last"})).unwrap();
        assert_eq!(recommended(&s).last().map(String::as_str), Some("Heading 2"));
        // At an end, a further move changes nothing.
        let r = s.run("styles.setPriority", &json!({"style": "Heading 2", "move": "down"})).unwrap();
        assert_eq!(r["changed"], json!([]));
    }

    /// A value can be given outright; a linked style's character half takes it too.
    #[test]
    fn set_priority_moves_stay_between_0_and_99() {
        // #10097 review: a move into or within the styles that count as 99 wrote 100 and more.
        let in_range = |s: &Session| s.doc.styles.styles.iter().all(|st| st.priority.is_none_or(|p| p <= 99));
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("styles.create", &json!({"name": "aaa"})).unwrap();
        s.run("styles.setPriority", &json!({"style": "aaa", "move": "last"})).unwrap();
        assert_eq!(recommended(&s).last().map(String::as_str), Some("aaa"));
        assert!(in_range(&s));
        // Up and down through the end of the list, where the styles share 99.
        let mut want = recommended(&s);
        let mut k = want.len() - 1;
        for dir in ["up", "up", "up", "up", "down", "down", "up", "down", "down", "down"] {
            let to = if dir == "up" { k - 1 } else { k + 1 };
            want.swap(k, to);
            k = to;
            s.run("styles.setPriority", &json!({"style": "aaa", "move": dir})).unwrap();
            assert_eq!(recommended(&s), want, "after {dir}");
            assert!(in_range(&s), "after {dir}");
        }
    }

    #[test]
    fn set_priority_reports_a_linked_half_and_keeps_the_gallery_in_step() {
        // #10097 review: `changed` names every style written, the other half of a linked pair too.
        let mut s = Session::new(wordcraft_doc::Document::new());
        {
            let sheet = Arc::make_mut(&mut s.doc.styles);
            let mut half = sheet.get("Hyperlink").unwrap().clone();
            (half.id, half.name, half.linked) = ("Heading1Char".into(), "Heading 1 Char".into(), Some("Heading1".into()));
            sheet.styles.retain(|st| st.id != "Heading1Char");
            sheet.styles.push(half);
            sheet.get_mut("Heading1").unwrap().linked = Some("Heading1Char".into());
        }
        let r = s.run("styles.setPriority", &json!({"style": "Heading 1", "priority": 3})).unwrap();
        assert_eq!(r["changed"], json!(["Heading1", "Heading1Char"]));
        assert_eq!(s.doc.styles.get("Heading1Char").unwrap().priority, Some(3));
        // The same value again writes nothing.
        let r = s.run("styles.setPriority", &json!({"style": "Heading 1", "priority": 3})).unwrap();
        assert_eq!(r["changed"], json!([]));
        // A pair read with two values: the same value again brings the other half into step.
        Arc::make_mut(&mut s.doc.styles).get_mut("Heading1Char").unwrap().priority = Some(7);
        let r = s.run("styles.setPriority", &json!({"style": "Heading 1", "priority": 3})).unwrap();
        assert_eq!(r["changed"], json!(["Heading1Char"]));
        assert_eq!(s.doc.styles.get("Heading1Char").unwrap().priority, Some(3));

        // The list compares names without case and the gallery with it: after a move both show
        // the moved style on the same side of its neighbour.
        s.run("styles.create", &json!({"name": "alpha"})).unwrap();
        s.run("styles.create", &json!({"name": "Bravo"})).unwrap();
        for st in ["alpha", "Bravo"] {
            s.run("styles.setPriority", &json!({"style": st, "priority": 50})).unwrap();
            s.run("styles.addToGallery", &json!({"style": st})).unwrap();
        }
        let place = |names: Vec<String>, n: &str| names.iter().position(|x| x == n).unwrap();
        let gallery = |s: &Session| s.doc.styles.gallery().iter().map(|st| st.name.clone()).collect::<Vec<_>>();
        assert!(place(recommended(&s), "alpha") < place(recommended(&s), "Bravo"));
        s.run("styles.setPriority", &json!({"style": "Bravo", "move": "up"})).unwrap();
        assert!(place(recommended(&s), "Bravo") < place(recommended(&s), "alpha"));
        assert!(place(gallery(&s), "Bravo") < place(gallery(&s), "alpha"));
        s.run("styles.setPriority", &json!({"style": "Bravo", "move": "down"})).unwrap();
        assert!(place(recommended(&s), "alpha") < place(recommended(&s), "Bravo"));
        assert!(place(gallery(&s), "alpha") < place(gallery(&s), "Bravo"), "{:?}", gallery(&s));
    }

    #[test]
    fn set_priority_assigns_a_value() {
        let mut s = Session::new(wordcraft_doc::Document::new());
        let r = s.run("styles.setPriority", &json!({"style": "Heading 1", "priority": 0})).unwrap();
        assert_eq!(r["priority"], 0);
        let h1 = s.doc.styles.find("Heading 1").unwrap().clone();
        assert_eq!(h1.priority, Some(0));
        if let Some(l) = h1.linked.as_deref().and_then(|l| s.doc.styles.get(l)) {
            assert_eq!(l.priority, Some(0));
        }
        // Heading 1 and Normal now share 0: name order.
        let order = recommended(&s);
        assert!(order.iter().position(|n| n == "Heading 1") < order.iter().position(|n| n == "Normal"));
        for bad in [
            json!({"style": "Heading 1"}),
            json!({"style": "Heading 1", "priority": 100}),
            json!({"style": "Heading 1", "priority": 1, "move": "up"}),
            json!({"style": "Heading 1", "move": "sideways"}),
            json!({"style": "Nope", "priority": 1}),
        ] {
            assert!(s.run("styles.setPriority", &bad).is_err(), "{bad}");
        }
    }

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
