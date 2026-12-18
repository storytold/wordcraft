//! Zotero's fields and preferences as WordCraft stores them (the Word plugin's layout).
//!
//! A citation is a range field with code `ADDIN ZOTERO_ITEM CSL_CITATION {…}`; Zotero itself
//! sees the code without the `ADDIN ZOTERO_` prefix (`ITEM CSL_CITATION {…}`). Fields in
//! footnotes and endnotes are listed at their note reference, with the note's number.

use wordcraft_doc::para::{NoteKind, OBJ};
use wordcraft_doc::{Document, InlineObject, Paragraph, PartKind, Pos, StoryRef};

/// The stored code prefix.
pub const PREFIX: &str = "ADDIN ZOTERO_";
/// Custom property names holding the document preferences, numbered from 1.
pub const PREF_NAME: &str = "ZOTERO_PREF_";
/// Longest chunk per preference property (Word's custom property limit).
pub const PREF_CHUNK: usize = 255;
/// Most preference chunks read back.
const MAX_PREF_CHUNKS: usize = 10_000;

/// A Zotero field.
#[derive(Clone, Debug, PartialEq)]
pub struct ZField {
    /// Position of the `FieldStart` marker.
    pub start: Pos,
    /// Position of the `FieldEnd` marker.
    pub end: Pos,
    /// Zotero's code (without the stored prefix).
    pub code: String,
    /// The note number for fields in a footnote or endnote, else 0.
    pub note_index: u32,
}

impl ZField {
    /// Where the result begins (just after the start marker).
    pub fn content_start(&self) -> Pos {
        Pos { off: self.start.off + OBJ.len_utf8(), ..self.start.clone() }
    }
    /// Just after the end marker.
    pub fn after(&self) -> Pos {
        Pos { off: self.end.off + OBJ.len_utf8(), ..self.end.clone() }
    }
    /// Whether `p` is inside the field (after its start marker, up to its end marker).
    pub fn contains(&self, p: &Pos) -> bool {
        p.story == self.start.story && *p >= self.content_start() && *p <= self.end
    }
    /// The byte range of the result's only visible character, when the result is one character
    /// in one paragraph (a numeric citation such as `7`), zero-width markers aside. The caret has
    /// no stop inside such a result, only at its edges (#11386).
    pub fn lone_character(&self, doc: &Document) -> Option<(usize, usize)> {
        if self.start.story != self.end.story || self.start.path != self.end.path {
            return None;
        }
        let para = doc.para(self.start.story, &self.start.path)?;
        let (from, to) = (self.content_start().off, self.end.off);
        let first = para.text.get(from..to)?.char_indices().map(|(i, _)| from + i).find(|&off| !is_marker(para, off))?;
        let next = para.next_boundary(first);
        (next <= to && only_markers(para, next, to)).then_some((first, next))
    }
}

/// Whether the character at byte `off` is a zero-width marker (a field, bookmark or comment
/// boundary), which takes no room and so no caret stop of its own.
fn is_marker(para: &Paragraph, off: usize) -> bool {
    para.object_at(off).is_some_and(InlineObject::is_marker)
}

/// Whether `para.text[from..to]` holds only zero-width markers (true when empty).
fn only_markers(para: &Paragraph, from: usize, to: usize) -> bool {
    para.text.get(from..to).is_some_and(|t| t.char_indices().all(|(i, _)| is_marker(para, from + i)))
}

/// The index in `list` of the field a collapsed caret at `p` is beside: one whose result is a
/// single visible character ([`ZField::lone_character`]) with only zero-width markers between
/// it and the caret, its own start or end marker among them. A click on either half of such a
/// character puts the caret at one of these places, never inside the result, so that is where
/// the user edits it from (#11386). Between two such fields, the one before the caret wins.
pub fn beside_caret(doc: &Document, list: &[ZField], p: &Pos) -> Option<usize> {
    let para = doc.para(p.story, &p.path)?;
    let mut after_caret = None;
    for (k, f) in list.iter().enumerate() {
        if f.start.story != p.story || f.start.path != p.path {
            continue;
        }
        let Some((first, next)) = f.lone_character(doc) else { continue };
        if next <= p.off && only_markers(para, next, p.off) {
            return Some(k);
        }
        if after_caret.is_none() && p.off <= first && only_markers(para, p.off, first) {
            after_caret = Some(k);
        }
    }
    after_caret
}

/// Zotero's code for a stored field code, if it is a Zotero field.
pub fn zotero_code(instr: &str) -> Option<&str> {
    let t = instr.trim_start();
    let head = t.get(..PREFIX.len())?;
    head.eq_ignore_ascii_case(PREFIX).then(|| t.get(PREFIX.len()..).unwrap_or("").trim())
}

/// The stored field code for Zotero's code.
pub fn stored_code(code: &str) -> String {
    format!("{PREFIX}{}", code.trim())
}

fn story_fields(doc: &Document, story: StoryRef, note_index: u32) -> Vec<ZField> {
    doc.field_ranges(story)
        .into_iter()
        .filter_map(|r| zotero_code(&r.instr).map(|c| ZField { start: r.start, end: r.end, code: c.to_string(), note_index }))
        .collect()
}

/// Most fields [`list`] hands Zotero (no real document comes near it).
pub const MAX_FIELDS: usize = 100_000;
/// Most bytes of field codes [`list`] hands Zotero, all fields together.
pub const MAX_CODE_BYTES: usize = 64 * 1024 * 1024;

/// Every Zotero field in document order: the body's, with each note's fields at its reference.
/// A note the body references more than once (a crafted file) is listed at its first reference
/// only. Past [`MAX_FIELDS`] fields or [`MAX_CODE_BYTES`] of codes the rest are left out.
pub fn list(doc: &Document) -> Vec<ZField> {
    enum Ev {
        Field(ZField),
        Note(u32, u32),
    }
    let mut evs: Vec<(Pos, Ev)> = story_fields(doc, StoryRef::Body, 0).into_iter().map(|f| (f.start.clone(), Ev::Field(f))).collect();
    let (mut foot, mut end) = (0u32, 0u32);
    let mut seen = std::collections::HashSet::new();
    for path in doc.para_paths(StoryRef::Body) {
        let Some(p) = doc.para(StoryRef::Body, &path) else { continue };
        // The k-th object marker holds the k-th object.
        for (off, obj) in p.object_offsets().into_iter().zip(&p.objects) {
            if let InlineObject::NoteRef { kind, id, custom } = obj {
                let n = match kind {
                    NoteKind::Footnote => &mut foot,
                    NoteKind::Endnote => &mut end,
                };
                if custom.is_empty() {
                    *n = n.saturating_add(1);
                }
                if seen.insert(*id) {
                    evs.push((Pos::new(StoryRef::Body, path.clone(), off), Ev::Note(*id, (*n).max(1))));
                }
            }
        }
    }
    evs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    let mut bytes = 0usize;
    let mut take = |f: ZField, out: &mut Vec<ZField>| {
        bytes = bytes.saturating_add(f.code.len());
        let fits = out.len() < MAX_FIELDS && bytes <= MAX_CODE_BYTES;
        if fits {
            out.push(f);
        }
        fits
    };
    for (_, ev) in evs {
        let fits = match ev {
            Ev::Field(f) => take(f, &mut out),
            Ev::Note(id, n) => story_fields(doc, StoryRef::Part(id), n).into_iter().all(|f| take(f, &mut out)),
        };
        if !fits {
            log::warn!("Zotero: the document has more citation fields than WordCraft hands Zotero; the rest are left out");
            break;
        }
    }
    out
}

/// Whether a citation can go at `p`: the body, a footnote or an endnote.
pub fn can_insert_at(doc: &Document, p: &Pos) -> bool {
    match p.story {
        StoryRef::Body => true,
        StoryRef::Part(id) => doc.parts.get(&id).is_some_and(|part| matches!(part.kind, PartKind::Footnote | PartKind::Endnote)),
    }
}

fn pref_index(name: &str) -> Option<usize> {
    let head = name.get(..PREF_NAME.len())?;
    if !head.eq_ignore_ascii_case(PREF_NAME) {
        return None;
    }
    name.get(PREF_NAME.len()..)?.parse().ok()
}

/// The document preferences Zotero stored, or `""`.
pub fn get_prefs(doc: &Document) -> String {
    let mut out = String::new();
    for i in 1..=MAX_PREF_CHUNKS {
        match doc.custom_prop(&format!("{PREF_NAME}{i}")) {
            Some(v) => out.push_str(v),
            None => break,
        }
    }
    // Zotero sees the field type it knows this protocol by; the file keeps Word's.
    out.replace(r#"name="fieldType" value="Field""#, r#"name="fieldType" value="ReferenceMark""#)
}

/// Store Zotero's document preferences in `ZOTERO_PREF_1…n`.
pub fn set_prefs(doc: &mut Document, data: &str) {
    let data = data.replace(r#"name="fieldType" value="ReferenceMark""#, r#"name="fieldType" value="Field""#);
    doc.custom_props.retain(|p| pref_index(&p.name).is_none());
    let chars: Vec<char> = data.chars().collect();
    for (i, chunk) in chars.chunks(PREF_CHUNK).take(MAX_PREF_CHUNKS).enumerate() {
        doc.set_custom_prop(&format!("{PREF_NAME}{}", i + 1), &chunk.iter().collect::<String>());
    }
}
