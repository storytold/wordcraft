//! WordCraft's own clipboard format, "WordCraft Fragment": a copy with what it needs to paste the
//! same in another WordCraft window — each window is a process of its own, and a copy's rich
//! fragment lives only in the window it was made in. Beside the text, HTML and RTF, Copy puts the
//! fragment on the system clipboard as JSON: its blocks and text box stories, and the styles,
//! lists, tracked changes and pictures of the document it came from.
//!
//! Pasting it in another window keeps the source formatting the way Word's Keep Source
//! Formatting does: styles the destination lacks come with it, and where a style it uses means
//! something else there (that document's Normal is another font, its Heading 1 another size, its
//! defaults another spacing), its look is given to the pasted paragraphs and runs as direct
//! formatting. Styles that mean the same in both documents are left alone.
//!
//! The JSON comes from another program as far as we know: it is size-capped, read leniently and
//! repaired like any document opened from JSON.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use wordcraft_doc::edit::Fragment;
use wordcraft_doc::{Block, CharProps, Document, ParaProps, StyleKind, StyleSheet};

use super::insert::{base64_decode, base64_encode};
use super::paste::each_para;
use crate::Session;

/// The clipboard format's name on Windows (a registered format).
pub const FORMAT_NAME: &str = "WordCraft Fragment";
/// The clipboard format's MIME type (Wayland).
pub const MIME: &str = "application/x-wordcraft-fragment";
/// Largest payload written or read, in bytes (pictures travel in it, base64).
pub const MAX_NATIVE_BYTES: usize = 64 << 20;
/// What the payload's `format` says.
const MAGIC: &str = "wordcraft-fragment";
/// The payload's version.
const VERSION: u32 = 1;
/// Deepest style chain or table nesting followed.
const MAX_DEPTH: usize = 64;

#[derive(Serialize, Deserialize)]
struct Payload {
    /// [`MAGIC`]; first, so [`looks_native`] can tell a payload by its start.
    format: String,
    version: u32,
    /// The copy's text, as the system clipboard's text beside it.
    #[serde(default)]
    text: String,
    /// The copy as a document: its body is the fragment's blocks, its parts the text box stories
    /// they show; styles, lists and tracked changes are the source document's. Pictures go in
    /// [`Payload::media`].
    doc: Document,
    /// The pictures the copy shows, base64, by the source document's media key.
    #[serde(default)]
    media: BTreeMap<String, String>,
    /// The copy is whole paragraphs (see `Session::clipboard_whole`).
    #[serde(default)]
    whole: bool,
}

/// A payload read back: the copy's text, the copy as a document, and whether it is whole
/// paragraphs.
pub struct Decoded {
    pub text: String,
    pub doc: Document,
    pub whole: bool,
}

/// The copy `f` as a document of its own: the fragment's blocks and text box stories with the
/// session document's styles, lists, tracked changes and the pictures it shows. What Copy exports
/// as HTML, RTF and WordCraft Fragment, so other programs and windows see it as it looks here (not
/// in the built-in styles).
pub fn copy_document(s: &Session, f: &Fragment) -> Document {
    let mut d = f.to_document();
    d.styles = s.doc.styles.clone();
    d.numbering = s.doc.numbering.clone();
    d.revisions = s.doc.revisions.clone();
    if d.media.is_empty() {
        d.media = used_media(f, &s.doc.media);
    }
    d
}

/// The pictures of `media` that the fragment refers to (by key, anywhere in its blocks or text
/// box stories): one walk over the fragment's strings, whatever the number of pictures.
fn used_media(f: &Fragment, media: &BTreeMap<String, Arc<Vec<u8>>>) -> BTreeMap<String, Arc<Vec<u8>>> {
    if media.is_empty() {
        return BTreeMap::new();
    }
    let Ok(value) = serde_json::to_value(f) else { return BTreeMap::new() };
    let mut used = BTreeMap::new();
    // Iterative, so a deeply nested fragment can't exhaust the stack.
    let mut stack = vec![&value];
    while let Some(v) = stack.pop() {
        match v {
            Value::String(s) => {
                if let Some((k, data)) = media.get_key_value(s.as_str()) {
                    used.insert(k.clone(), data.clone());
                }
            }
            Value::Array(items) => stack.extend(items),
            Value::Object(fields) => stack.extend(fields.values()),
            _ => {}
        }
    }
    used
}

/// The copy `doc` (see [`copy_document`]), whose clipboard text is `text`, as a WordCraft Fragment
/// payload; `None` when it is larger than [`MAX_NATIVE_BYTES`]. `whole`: see
/// `Session::clipboard_whole`.
pub fn encode(doc: &Document, text: &str, whole: bool) -> Option<String> {
    let mut doc = doc.clone();
    let media = std::mem::take(&mut doc.media).iter().map(|(k, v)| (k.clone(), base64_encode(v))).collect();
    // Only the revisions the copy refers to travel: the rest are the source document's own
    // history (authors, dates, move names), which another window's paste would append.
    let doc = keep_referenced_revisions(&doc)?;
    let payload = Payload { format: MAGIC.into(), version: VERSION, text: text.to_string(), doc, media, whole };
    let json = serde_json::to_string(&payload).ok()?;
    (json.len() <= MAX_NATIVE_BYTES).then_some(json)
}

/// `doc` with a revision table of only the records its content refers to (tracked insertions,
/// deletions and formatting changes by their index into it), those ids renumbered to match. An
/// index the table doesn't have becomes one that no table has, so it can't name another record
/// later. `None` when `doc` can't be rewritten.
fn keep_referenced_revisions(doc: &Document) -> Option<Document> {
    let mut doc = doc.clone();
    let table = std::mem::take(&mut doc.revisions);
    if table.is_empty() {
        return Some(doc);
    }
    let mut value = serde_json::to_value(&doc).ok()?;
    // Revision ids are the numbers under `ins` and `del` (a run's or paragraph mark's tracked
    // text) and `rev` (a tracked change of formatting or of a cell merge).
    let is_ref = |key: &str, v: &Value| matches!(key, "ins" | "del" | "rev") && v.is_u64();
    let mut used = std::collections::BTreeSet::new();
    // Iterative, so a deeply nested document can't exhaust the stack.
    let mut stack = vec![&value];
    while let Some(v) = stack.pop() {
        match v {
            Value::Array(items) => stack.extend(items),
            Value::Object(fields) => {
                for (k, x) in fields {
                    match x.as_u64() {
                        Some(n) if is_ref(k, x) => {
                            if usize::try_from(n).is_ok_and(|n| n < table.len()) {
                                used.insert(n);
                            }
                        }
                        _ => stack.push(x),
                    }
                }
            }
            _ => {}
        }
    }
    let renumbered: BTreeMap<u64, u64> = used.iter().enumerate().filter_map(|(new, old)| Some((*old, u64::try_from(new).ok()?))).collect();
    let mut stack = vec![&mut value];
    while let Some(v) = stack.pop() {
        match v {
            Value::Array(items) => stack.extend(items.iter_mut()),
            Value::Object(fields) => {
                for (k, x) in fields.iter_mut() {
                    if is_ref(k, x) {
                        let old = x.as_u64().unwrap_or(u64::MAX);
                        *x = Value::from(renumbered.get(&old).copied().unwrap_or(u64::from(u32::MAX)));
                    } else {
                        stack.push(x);
                    }
                }
            }
            _ => {}
        }
    }
    let mut kept: Document = serde_json::from_value(value).ok()?;
    kept.revisions = used.iter().filter_map(|i| table.get(usize::try_from(*i).ok()?).cloned()).collect();
    Some(kept)
}

/// Whether `json` starts like a WordCraft Fragment payload (a cheap test; [`decode`] reads it).
pub fn looks_native(json: &str) -> bool {
    json.len() <= MAX_NATIVE_BYTES && json.trim_start().starts_with(&format!("{{\"format\":\"{MAGIC}\""))
}

/// A payload's text and document, its pictures restored and its runs repaired; `None` for
/// anything that isn't a payload we can read.
pub fn decode(json: &str) -> Option<Decoded> {
    // A Windows clipboard block may come back padded with NUL bytes.
    let json = json.trim_end_matches('\0');
    if !looks_native(json) {
        return None;
    }
    let p: Payload = serde_json::from_str(json).ok()?;
    if p.format != MAGIC || p.version != VERSION {
        return None;
    }
    let mut doc = p.doc;
    doc.media = p.media.iter().filter_map(|(k, b64)| Some((k.clone(), Arc::new(base64_decode(b64)?)))).collect();
    doc.normalize_runs();
    Some(Decoded { text: p.text, doc, whole: p.whole })
}

/// A short id of a payload, to tell the window's own copy from another window's. It is only a
/// fast path, compared with the id Copy kept in this window's session: `DefaultHasher` isn't stable
/// across Rust versions, so the id must not be persisted or trusted between builds. Two windows of
/// different builds hashing alike or not only decides whether the copy is pasted as this window's
/// own or adopted as another's, and both give the same document.
pub fn id(json: &str) -> u64 {
    let json = json.trim_end_matches('\0');
    let mut h = std::collections::hash_map::DefaultHasher::new();
    json.hash(&mut h);
    // 0 means "no copy" in the session.
    h.finish().max(1)
}

/// The table styles the copied `blocks` and text box stories `parts` use, as `src` defines them,
/// come to the document `s` (the paste's destination), so a pasted table keeps its fills, borders
/// and text formatting: a table style the document lacks is added, with the styles it is based on;
/// one it has by that id with another definition is added under a new id (`Name (Id1)`), and the
/// copied tables take it, so both definitions stay.
pub(crate) fn carry_table_styles<'a>(
    s: &mut Session,
    src: &StyleSheet,
    blocks: impl IntoIterator<Item = &'a mut Block>,
    parts: impl IntoIterator<Item = &'a mut Vec<Arc<Block>>>,
) {
    let mut here = (*s.doc.styles).clone();
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    let mut changed = false;
    let mut todo: Vec<&mut Block> = blocks.into_iter().collect();
    for part in parts {
        todo.extend(part.iter_mut().map(Arc::make_mut));
    }
    while let Some(b) = todo.pop() {
        let Block::Table(t) = b else { continue };
        if let Some(id) = t.props.style.clone() {
            let new = match map.get(&id) {
                Some(new) => new.clone(),
                None => {
                    let new = bring_table_style(&mut here, src, &id, &mut map, &mut changed);
                    map.insert(id.clone(), new.clone());
                    new
                }
            };
            if new != id {
                t.props.style = Some(new);
            }
        }
        for row in &mut t.rows {
            for cell in &mut row.cells {
                todo.extend(cell.blocks.iter_mut().map(Arc::make_mut));
            }
        }
    }
    if changed {
        s.doc.styles = Arc::new(here);
    }
}

/// Table style `id` of `src` in `here`, and the id it has there: the same one when `here` has it
/// with the same definition or lacks it, a new one when `here` has another definition under it.
fn bring_table_style(here: &mut StyleSheet, src: &StyleSheet, id: &str, map: &mut BTreeMap<String, String>, changed: &mut bool) -> String {
    let Some(style) = src.get(id).filter(|st| st.kind == StyleKind::Table) else { return id.to_string() };
    let mut style = style.clone();
    // The style it is based on first, so this one can name where that went.
    if let Some(base) = style.based_on.clone() {
        let new = match map.get(&base) {
            Some(new) => new.clone(),
            None => {
                // Guards a based-on cycle: the base counts as itself while it is brought.
                map.insert(base.clone(), base.clone());
                let new = bring_table_style(here, src, &base, map, changed);
                map.insert(base.clone(), new.clone());
                new
            }
        };
        style.based_on = Some(new);
    }
    match here.get(id) {
        None => {
            here.upsert(style);
            *changed = true;
            id.to_string()
        }
        Some(have) if *have == style => id.to_string(),
        Some(_) => {
            let fresh = (1..).map(|n| format!("{id}{n}")).find(|f| here.get(f).is_none() && src.get(f).is_none()).unwrap_or_else(|| id.to_string());
            style.name = format!("{} ({fresh})", style.name);
            style.id = fresh.clone();
            style.default = false;
            here.upsert(style);
            *changed = true;
            fresh
        }
    }
}

/// Another window's copy as a fragment of this document, keeping its look (see the module docs).
pub(crate) fn adopt(s: &mut Session, mut src: Document) -> Fragment {
    let styles = src.styles.clone();
    let mut body: Vec<Block> = src.body.iter().map(|b| (**b).clone()).collect();
    carry_table_styles(s, &styles, body.iter_mut(), src.parts.values_mut().map(|p| &mut p.blocks));
    src.body = body.into_iter().map(Arc::new).collect();
    // The styles here once the paste brings in those this document lacks, as `paste::adopt` does.
    let mut here = (*s.doc.styles).clone();
    for st in &src.styles.styles {
        if here.get(&st.id).is_none() {
            here.upsert(st.clone());
        }
    }
    keep_source_look(&src.styles, &here, &mut src.body);
    for part in src.parts.values_mut() {
        keep_source_look(&src.styles, &here, &mut part.blocks);
    }
    super::paste::adopt(s, src)
}

/// Paragraph properties that aren't formatting a style gives (or that refer to the source
/// document's own ids): never copied from a style into direct formatting.
const PARA_SKIP: [&str; 4] = ["style", "numbering", "numChange", "fmtChange"];
/// The same for character properties.
const CHAR_SKIP: [&str; 5] = ["style", "link", "ins", "del", "fmtChange"];

/// Give `blocks` (from a document styled by `src`) the look they had there in a document styled
/// by `here`: where the style chain (with the document defaults) of a paragraph, its mark or a
/// run gives other formatting here, the source's goes in as direct formatting, unless the
/// paragraph or run sets that property itself.
pub(crate) fn keep_source_look(src: &StyleSheet, here: &StyleSheet, blocks: &mut [Arc<Block>]) {
    let para_neutral = neutral(&StyleSheet::empty().resolve_para(&ParaProps::default()), |o| serde_json::from_value::<ParaProps>(o).is_ok());
    let char_neutral = neutral(&StyleSheet::empty().resolve_char(None, &CharProps::default()), |o| serde_json::from_value::<CharProps>(o).is_ok());
    let mut para_patches: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut char_patches: BTreeMap<(String, Option<String>), Map<String, Value>> = BTreeMap::new();
    for b in blocks.iter_mut() {
        each_para(Arc::make_mut(b), 0, &mut |p| {
            let style = p.props.style.clone().unwrap_or_else(|| "Normal".into());
            let mut changed = false;
            let patch = para_patches.entry(style.clone()).or_insert_with(|| {
                let (sp, _) = src.para_style_props(&style);
                let (hp, _) = here.para_style_props(&style);
                diff(&object(&sp), &object(&hp), &para_neutral, &PARA_SKIP)
            });
            changed |= fill(&mut p.props, patch);
            let mut char_patch = |c: &mut CharProps| {
                let key = (style.clone(), c.style.clone());
                let patch = char_patches.entry(key).or_insert_with(|| {
                    let s = char_base(src, &style, c.style.as_deref());
                    let h = char_base(here, &style, c.style.as_deref());
                    diff(&object(&s), &object(&h), &char_neutral, &CHAR_SKIP)
                });
                fill(c, patch)
            };
            changed |= char_patch(&mut p.mark);
            for run in &mut p.runs {
                changed |= char_patch(&mut run.props);
            }
            if changed {
                p.normalize();
                p.touch();
            }
        });
    }
}

/// The character formatting a run gets from the document defaults, its paragraph's style chain
/// and its character style chain (the order `StyleSheet::resolve_char` applies them in).
fn char_base(styles: &StyleSheet, para_style: &str, char_style: Option<&str>) -> CharProps {
    let (_, mut cp) = styles.para_style_props(para_style);
    if let Some(cs) = char_style {
        for st in styles.chain(cs).into_iter().take(MAX_DEPTH) {
            if matches!(st.kind, StyleKind::Character | StyleKind::Paragraph) {
                cp.overlay(&st.chr);
            }
        }
    }
    cp.style = None;
    cp
}

/// `v` as a JSON object (properties that are set; an unset one is absent).
fn object<T: Serialize>(v: &T) -> Map<String, Value> {
    match serde_json::to_value(v) {
        Ok(Value::Object(o)) => o,
        _ => Map::new(),
    }
}

/// What a property resolves to when nothing sets it, for the properties `fits` takes (a resolved
/// value of another type than the property's is left out).
fn neutral<T: Serialize>(resolved: &T, fits: impl Fn(Value) -> bool) -> Map<String, Value> {
    object(resolved)
        .into_iter()
        .filter(|(k, v)| {
            let mut one = Map::new();
            one.insert(k.clone(), v.clone());
            fits(Value::Object(one))
        })
        .collect()
}

/// The properties to set so formatting `here` looks like formatting `src`: those `src` sets to
/// another value, and those only `here` sets, back to what they are when unset (where known).
fn diff(src: &Map<String, Value>, here: &Map<String, Value>, neutral: &Map<String, Value>, skip: &[&str]) -> Map<String, Value> {
    let mut out = Map::new();
    for (k, v) in src {
        if !skip.contains(&k.as_str()) && here.get(k) != Some(v) {
            out.insert(k.clone(), v.clone());
        }
    }
    for (k, v) in here {
        if skip.contains(&k.as_str()) || src.contains_key(k) {
            continue;
        }
        if let Some(n) = neutral.get(k)
            && n != v
        {
            out.insert(k.clone(), n.clone());
        }
    }
    out
}

/// Set the properties of `patch` that `props` doesn't set itself. `true` when something changed.
fn fill<T: Serialize + DeserializeOwned>(props: &mut T, patch: &Map<String, Value>) -> bool {
    if patch.is_empty() {
        return false;
    }
    let mut o = object(&*props);
    let before = o.len();
    for (k, v) in patch {
        if !o.contains_key(k) {
            o.insert(k.clone(), v.clone());
        }
    }
    if o.len() == before {
        return false;
    }
    match serde_json::from_value::<T>(Value::Object(o)) {
        Ok(t) => {
            *props = t;
            true
        }
        Err(e) => {
            log::warn!("keep source formatting: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::StyleSheet;

    use super::*;

    /// A session whose document styles Normal unlike the built-in one: Georgia 14 pt, no space
    /// after, 1.5 lines; with a heading, then an indented paragraph in bold.
    fn source() -> Session {
        let mut doc = Document::from_text("Title\nIndented body\nSecond");
        if let Some(n) = Arc::make_mut(&mut doc.styles).get_mut("Normal") {
            n.chr.font = Some("Georgia".into());
            n.chr.size = Some(14.0);
            n.para.space_after = Some(0.0);
            n.para.line_spacing = Some(wordcraft_doc::props::LineSpacing::Multiple(1.5));
        }
        if let Some(Block::Para(p)) = doc.body.get_mut(0).map(Arc::make_mut) {
            p.props.style = Some("Heading1".into());
        }
        if let Some(Block::Para(p)) = doc.body.get_mut(1).map(Arc::make_mut) {
            p.props.indent_left = Some(36.0);
            for r in &mut p.runs {
                r.props.bold = Some(true);
            }
        }
        Session::new(doc)
    }

    fn body_para(s: &Session, i: usize) -> wordcraft_doc::Paragraph {
        match s.doc.body.get(i).map(|b| &**b) {
            Some(Block::Para(p)) => p.clone(),
            _ => panic!("no paragraph {i}"),
        }
    }

    fn select_all_and_copy(s: &mut Session) -> Value {
        s.run("select.all", &json!({})).unwrap();
        s.run("edit.copy", &json!({})).unwrap()
    }

    #[test]
    fn a_copy_carries_a_payload_that_reads_back() {
        let mut a = source();
        let r = select_all_and_copy(&mut a);
        let payload = r["wordcraft"].as_str().expect("the copy has a WordCraft Fragment");
        assert!(looks_native(payload));
        let Decoded { text, doc, .. } = decode(payload).expect("it reads back");
        assert_eq!(text, a.clipboard_text);
        assert_eq!(doc.styles.get("Normal").and_then(|n| n.chr.font.clone()).as_deref(), Some("Georgia"));
        assert_eq!(a.clipboard_native_id, id(payload));
    }

    #[test]
    fn pasting_in_another_window_keeps_the_source_look() {
        let mut a = source();
        let r = select_all_and_copy(&mut a);
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": r["text"], "html": r["html"], "wordcraft": r["wordcraft"]})).unwrap();
        let here = &b.doc.styles;
        for i in 0..3 {
            let p = body_para(&b, i);
            let src = body_para(&a, i);
            assert_eq!(p.text, src.text);
            let pa = a.doc.styles.resolve_para(&src.props);
            let pb = here.resolve_para(&p.props);
            assert_eq!(pb.space_after, pa.space_after, "paragraph {i} spacing after");
            assert_eq!(pb.line_spacing, pa.line_spacing, "paragraph {i} line spacing");
            assert_eq!(pb.indent_left, pa.indent_left, "paragraph {i} indent");
            let ca = a.doc.styles.resolve_char(src.props.style.as_deref(), &src.runs.first().map(|r| r.props.clone()).unwrap_or_default());
            let cb = here.resolve_char(p.props.style.as_deref(), &p.runs.first().map(|r| r.props.clone()).unwrap_or_default());
            assert_eq!((cb.font, cb.size, cb.bold), (ca.font, ca.size, ca.bold), "paragraph {i} characters");
        }
        // The heading stays a heading; the destination's own Normal is untouched.
        assert_eq!(body_para(&b, 0).props.style.as_deref(), Some("Heading1"));
        assert_eq!(here.get("Normal"), StyleSheet::builtin().get("Normal"));
    }

    #[test]
    fn the_same_styles_paste_without_direct_formatting() {
        let mut a = Session::new(Document::new());
        a.run("text.insert", &json!({"text": "Plain words"})).unwrap();
        let r = select_all_and_copy(&mut a);
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        let p = body_para(&b, 0);
        assert_eq!(p.text, "Plain words");
        assert!(p.runs.iter().all(|r| r.props.font.is_none() && r.props.size.is_none()), "{:?}", p.runs);
    }

    #[test]
    fn the_window_s_own_copy_pastes_as_copied() {
        let mut a = source();
        a.run("select.all", &json!({})).unwrap();
        a.run("para.bullets", &json!({})).unwrap();
        let lists = a.doc.numbering.nums.len();
        assert!(lists > 0);
        let r = select_all_and_copy(&mut a);
        a.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        // This window's copy, not another document's: its lists aren't brought in again.
        assert_eq!(a.doc.numbering.nums.len(), lists);
        // Another window's paste brings them, numbered there.
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        assert!(!b.doc.numbering.nums.is_empty());
        assert!(body_para(&b, 1).props.numbering.is_some_and(|n| b.doc.numbering.nums.iter().any(|x| x.id == n.num)));
    }

    #[test]
    fn a_stale_payload_gives_way_to_the_clipboard_text() {
        let mut a = source();
        let r = select_all_and_copy(&mut a);
        let mut b = Session::new(Document::new());
        // Another program copied since: the text isn't the payload's.
        b.run("edit.paste", &json!({"text": "Something else", "wordcraft": r["wordcraft"]})).unwrap();
        assert_eq!(body_para(&b, 0).text, "Something else");
    }

    #[test]
    fn hostile_payloads_never_panic() {
        let mut deep = String::from("{\"format\":\"wordcraft-fragment\",\"version\":1,\"doc\":");
        deep.push_str(&"[".repeat(5000));
        let junk = [
            "",
            "{",
            "{\"format\":\"wordcraft-fragment\"}",
            "{\"format\":\"wordcraft-fragment\",\"version\":2,\"doc\":{}}",
            "{\"format\":\"wordcraft-fragment\",\"version\":1,\"doc\":{\"body\":[{\"Para\":{\"text\":\"abc\",\"runs\":[{\"len\":99999}]}}]}}",
            "{\"format\":\"wordcraft-fragment\",\"version\":1,\"doc\":{},\"media\":{\"x\":\"!!!\"}}",
            deep.as_str(),
        ];
        // A valid payload followed by NUL bytes (a Windows block's padding) still reads.
        let mut a = source();
        let good = select_all_and_copy(&mut a)["wordcraft"].as_str().unwrap().to_string();
        let padded = format!("{good}\0\0\0");
        assert!(decode(&padded).is_some());
        assert_eq!(id(&padded), id(&good));
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": a.clipboard_text, "wordcraft": padded})).unwrap();
        assert_eq!(b.doc.body.len(), a.doc.body.len());
        for j in junk {
            let mut b = Session::new(Document::new());
            let _ = b.run("edit.paste", &json!({"text": "abc", "wordcraft": j}));
            let _ = b.run("edit.pasteSpecial", &json!({"as": "formatted", "text": "abc", "wordcraft": j}));
            let _ = b.run("edit.pasteMerge", &json!({"text": "abc", "wordcraft": j}));
        }
    }

    #[test]
    fn only_the_exact_version_is_read() {
        let a = source();
        let mut s = a;
        let payload = select_all_and_copy(&mut s)["wordcraft"].as_str().unwrap().to_string();
        assert!(decode(&payload).is_some());
        for v in [0, 2, 99] {
            let other = payload.replacen("\"version\":1", &format!("\"version\":{v}"), 1);
            assert!(decode(&other).is_none(), "version {v}");
        }
    }

    #[test]
    fn paste_special_offers_only_a_fragment_it_can_paste() {
        let mut a = source();
        let r = select_all_and_copy(&mut a);
        let good = r["wordcraft"].as_str().unwrap().to_string();
        let mut b = Session::new(Document::new());
        let formats = |b: &Session, p: &Value| super::super::paste::available(b, p);
        let ok = json!({"text": r["text"], "wordcraft": good});
        assert!(formats(&b, &ok).contains(&"formatted"));
        // Looks native but does not read.
        let broken = json!({"text": "abc", "html": "<p>abc</p>", "wordcraft": "{\"format\":\"wordcraft-fragment\",\"version\":1,\"doc\":5}"});
        let list = formats(&b, &broken);
        assert!(!list.contains(&"formatted"), "{list:?}");
        assert!(list.contains(&"html") && list.contains(&"text"));
        // Another program copied since: the fragment's text is stale.
        let stale = json!({"text": "something else", "wordcraft": good});
        assert!(!formats(&b, &stale).contains(&"formatted"));
        assert!(b.run("edit.pasteSpecial", &json!({"as": "text", "text": "something else", "wordcraft": good})).is_ok());
    }

    #[test]
    fn a_copy_carries_only_the_revisions_it_uses() {
        use wordcraft_doc::{Revision, RevisionKind};
        let mut doc = Document::from_text("keep\nplain");
        doc.revisions.push(Revision::new(RevisionKind::Insert, "Unrelated Author", "2026-01-01T00:00:00Z"));
        doc.revisions.push(Revision::new(RevisionKind::Insert, "Used Author", "2026-02-02T00:00:00Z"));
        if let Some(Block::Para(p)) = doc.body.get_mut(0).map(Arc::make_mut) {
            for r in &mut p.runs {
                r.props.ins = Some(1);
            }
        }
        let mut a = Session::new(doc);
        let payload = select_all_and_copy(&mut a)["wordcraft"].as_str().unwrap().to_string();
        assert!(!payload.contains("Unrelated Author"));
        let copied = decode(&payload).unwrap().doc;
        assert_eq!(copied.revisions.len(), 1);
        assert_eq!(copied.revisions[0].author, "Used Author");
        let Some(Block::Para(p)) = copied.body.first().map(|b| &**b) else { panic!("a paragraph") };
        assert!(p.runs.iter().all(|r| r.props.ins == Some(0)), "the id follows its record");
        // Another window's paste brings only that record.
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": "keep\nplain", "wordcraft": payload})).unwrap();
        assert_eq!(b.doc.revisions.len(), 1);
        assert_eq!(b.doc.revisions[0].author, "Used Author");
    }

    #[test]
    fn pictures_travel_with_the_copy() {
        let mut a = Session::new(Document::new());
        let png = wordcraft_render::Rendered { width: 2, height: 2, pixels: vec![255; 16] }.to_png();
        a.run("insert.picture", &json!({"data": base64_encode(&png)})).unwrap();
        let r = select_all_and_copy(&mut a);
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        assert_eq!(b.doc.media.len(), 1, "the picture came with the paste");
        assert!(b.doc.media.values().any(|d| **d == png));
    }

    /// Spacing before and after and line spacing come with a copy, as with Word's Keep Source
    /// Formatting: the first pasted paragraph keeps its own though the paragraph it joins has
    /// formatting of its own, and a whole paragraph pasted into an empty one brings its
    /// formatting; a piece of a paragraph pasted into text takes that paragraph's.
    #[test]
    fn paragraph_spacing_comes_with_the_copy() {
        use wordcraft_doc::props::LineSpacing;
        let spaced = |d: &mut Document| {
            for b in d.body.iter_mut() {
                if let Block::Para(p) = Arc::make_mut(b) {
                    p.props.space_before = Some(18.0);
                    p.props.space_after = Some(30.0);
                    p.props.line_spacing = Some(LineSpacing::Multiple(2.0));
                }
            }
        };
        // The destination's paragraphs state spacing of their own, as a DOCX's often do.
        let dest = || {
            let mut d = Document::from_text("Here\n");
            for b in d.body.iter_mut() {
                if let Block::Para(p) = Arc::make_mut(b) {
                    p.props.space_before = Some(0.0);
                    p.props.space_after = Some(0.0);
                }
            }
            Session::new(d)
        };
        let spacing = |s: &Session, i: usize| {
            let p = body_para(s, i);
            (p.props.space_before, p.props.space_after, p.props.line_spacing)
        };
        let want = (Some(18.0), Some(30.0), Some(LineSpacing::Multiple(2.0)));
        let mut src = Document::from_text("One\nTwo\nThree");
        spaced(&mut src);
        let mut a = Session::new(src);
        let copy = |a: &mut Session, from: (usize, usize), to: (usize, usize)| {
            a.run("select.range", &json!({"anchor": {"block": from.0, "off": from.1}, "focus": {"block": to.0, "off": to.1}})).unwrap();
            a.run("edit.copy", &json!({})).unwrap()
        };
        let paste_at = |b: &mut Session, r: &Value, block: usize, off: usize| {
            b.run("select.range", &json!({"anchor": {"block": block, "off": off}, "focus": {"block": block, "off": off}})).unwrap();
            b.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        };
        // Two whole paragraphs into the empty last line.
        let r = copy(&mut a, (0, 0), (1, 3));
        let mut b = dest();
        paste_at(&mut b, &r, 1, 0);
        assert_eq!(body_para(&b, 1).text, "One");
        assert_eq!(spacing(&b, 1), want, "the first pasted paragraph");
        assert_eq!(spacing(&b, 2), want, "the last pasted paragraph");
        assert_eq!(spacing(&b, 0), (Some(0.0), Some(0.0), None), "the paragraph before is untouched");
        // One whole paragraph into an empty line.
        let r = copy(&mut a, (2, 0), (2, 5));
        let mut b = dest();
        paste_at(&mut b, &r, 1, 0);
        assert_eq!(body_para(&b, 1).text, "Three");
        assert_eq!(spacing(&b, 1), want);
        // A piece of a paragraph into text: the paragraph there keeps its own.
        let r = copy(&mut a, (2, 1), (2, 4));
        let mut b = dest();
        paste_at(&mut b, &r, 0, 2);
        assert_eq!(body_para(&b, 0).text, "Hehrere");
        assert_eq!(spacing(&b, 0), (Some(0.0), Some(0.0), None));
        // The window's own copy behaves the same.
        let r = copy(&mut a, (0, 0), (1, 3));
        a.run("select.range", &json!({"anchor": {"block": 2, "off": 5}, "focus": {"block": 2, "off": 5}})).unwrap();
        a.run("edit.paste", &json!({"text": r["text"], "wordcraft": r["wordcraft"]})).unwrap();
        assert_eq!(spacing(&a, 2), want);
    }

    /// Paste Special's dialog gets the WordCraft Fragment with the formats it lists, so its
    /// Formatted Text pastes another window's copy.
    #[test]
    fn the_paste_special_dialog_keeps_the_fragment() {
        let mut a = source();
        let r = select_all_and_copy(&mut a);
        let mut b = Session::new(Document::new());
        b.run("edit.pasteSpecial", &json!({"text": r["text"], "html": r["html"], "wordcraft": r["wordcraft"]})).unwrap();
        let req = b.ui_requests.last().cloned().unwrap();
        assert_eq!(req["open"], "pasteSpecial");
        assert_eq!(req["formats"].get(0).and_then(Value::as_str), Some("formatted"));
        // OK in the dialog sends the request's clipboard back with the chosen format.
        let mut params = json!({"as": "formatted"});
        for k in ["text", "html", "rtf", "picture", "wordcraft"] {
            if let Some(v) = req.get(k) {
                params[k] = v.clone();
            }
        }
        assert!(params["wordcraft"].as_str().is_some_and(looks_native));
        let out = b.run("edit.pasteSpecial", &params).unwrap();
        assert_eq!(out["pastedAs"], "formatted");
        assert_eq!(body_para(&b, 0).props.style.as_deref(), Some("Heading1"));
    }

    /// The Clipboard pane pastes an item as a piece of a paragraph would go in, whatever the last
    /// copy was: whether an item is whole paragraphs isn't kept.
    #[test]
    fn a_clipboard_pane_item_doesnt_take_the_last_copy_s_wholeness() {
        let mut doc = Document::from_text("Three\n");
        if let Some(Block::Para(p)) = doc.body.get_mut(0).map(Arc::make_mut) {
            p.props.space_before = Some(18.0);
            p.props.space_after = Some(30.0);
        }
        if let Some(Block::Para(p)) = doc.body.get_mut(1).map(Arc::make_mut) {
            p.props.space_before = Some(0.0);
            p.props.space_after = Some(0.0);
        }
        let mut a = Session::new(doc);
        let range = |a: &mut Session, from: usize, to: usize| {
            a.run("select.range", &json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}})).unwrap();
        };
        // A piece, then the whole paragraph: the piece is item 1.
        range(&mut a, 1, 4);
        a.run("edit.copy", &json!({})).unwrap();
        range(&mut a, 0, 5);
        a.run("edit.copy", &json!({})).unwrap();
        assert!(a.clipboard_whole);
        a.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        a.run("edit.pasteClipboardItem", &json!({"index": 1})).unwrap();
        let p = body_para(&a, 1);
        assert_eq!(p.text, "hre");
        assert_eq!((p.props.space_before, p.props.space_after), (Some(0.0), Some(0.0)), "the line keeps its own");
        assert!(a.clipboard_whole, "the clipboard's own copy is still whole paragraphs");
    }

    /// Only the pictures the copy shows travel with it, not every picture of its document.
    #[test]
    fn only_the_copy_s_pictures_travel() {
        let png = |v: u8| wordcraft_render::Rendered { width: 2, height: 2, pixels: vec![v; 16] }.to_png();
        let mut a = Session::new(Document::new());
        a.run("insert.picture", &json!({"data": base64_encode(&png(10))})).unwrap();
        // A picture the document holds but the copy doesn't show.
        a.doc.add_media(png(200), "png");
        assert_eq!(a.doc.media.len(), 2);
        let r = select_all_and_copy(&mut a);
        let Decoded { doc, .. } = decode(r["wordcraft"].as_str().unwrap()).unwrap();
        assert_eq!(doc.media.len(), 1);
        assert!(doc.media.values().any(|d| **d == png(10)));
    }
}

#[cfg(test)]
mod table_style_tests {
    use serde_json::json;
    use wordcraft_doc::props::Rgb;
    use wordcraft_doc::styles::{Style, TableStyleParts};

    use super::*;

    /// A document whose table uses a table style that fills its cells yellow.
    fn source() -> Session {
        let mut doc = Document::from_text("After");
        Arc::make_mut(&mut doc.styles).upsert(Style {
            id: "ClipboardYellow".into(),
            name: "Clipboard Yellow".into(),
            kind: StyleKind::Table,
            table: Some(TableStyleParts { fill: Some(Rgb(255, 255, 0)), ..Default::default() }),
            ..Default::default()
        });
        let mut table = wordcraft_doc::Table::new(2, 2, 300.0);
        table.props.style = Some("ClipboardYellow".into());
        doc.body.insert(0, Arc::new(Block::Table(table)));
        Session::new(doc)
    }

    /// The fill the pasted table gets from its table style, whatever the style's id became.
    fn pasted_fill(s: &Session) -> Option<Rgb> {
        let table = s.doc.body.iter().find_map(|b| if let Block::Table(t) = b.as_ref() { Some(t) } else { None })?;
        s.doc.styles.table_style(table.props.style.as_deref()?)?.parts.fill
    }

    /// The copied table keeps its table style's definition in a new document and in another
    /// window (through its WordCraft Fragment); a program or window that only gets the HTML and
    /// text of the copy keeps the look as the cells' own shading, as the HTML writer gives it.
    #[test]
    fn clipboard_table_style_survives_new_document_and_html_only_transport() {
        let mut a = source();
        a.run("select.all", &json!({})).unwrap();
        let copied = a.run("edit.copy", &json!({})).unwrap();
        a.run("file.new", &json!({})).unwrap();
        a.run("edit.paste", &json!({})).unwrap();
        assert_eq!(pasted_fill(&a), Some(Rgb(255, 255, 0)));
        let mut b = Session::new(Document::new());
        b.run("edit.paste", &json!({"text": copied["text"], "html": copied["html"], "wordcraft": copied["wordcraft"]})).unwrap();
        assert_eq!(pasted_fill(&b), Some(Rgb(255, 255, 0)));
        assert!(b.doc.styles.get("ClipboardYellow").is_some());
        let mut c = Session::new(Document::new());
        c.run("edit.paste", &json!({"text": copied["text"], "html": copied["html"]})).unwrap();
        let Some(Block::Table(t)) = c.doc.body.iter().map(|b| b.as_ref()).find(|b| matches!(b, Block::Table(_))) else { panic!("no table pasted") };
        assert!(t.rows.iter().flat_map(|r| &r.cells).all(|cell| cell.props.shading == Some(Rgb(255, 255, 0))));
    }

    /// A destination that already has a table style of that name keeps its own definition, and
    /// the pasted table gets the copied one under another name.
    #[test]
    fn clipboard_table_style_collision_preserves_both_definitions() {
        let mut a = source();
        a.run("select.all", &json!({})).unwrap();
        let copied = a.run("edit.copy", &json!({})).unwrap();
        let mut destination = Document::new();
        destination.styles = a.doc.styles.clone();
        let mut b = Session::new(destination);
        Arc::make_mut(&mut b.doc.styles).get_mut("ClipboardYellow").unwrap().table.as_mut().unwrap().fill = Some(Rgb(0, 255, 0));
        b.run("select.all", &json!({})).unwrap();
        b.run("edit.paste", &json!({"text": copied["text"], "html": copied["html"], "wordcraft": copied["wordcraft"]})).unwrap();
        assert_eq!(pasted_fill(&b), Some(Rgb(255, 255, 0)));
        assert_eq!(b.doc.styles.table_style("ClipboardYellow").unwrap().parts.fill, Some(Rgb(0, 255, 0)));
    }
}
