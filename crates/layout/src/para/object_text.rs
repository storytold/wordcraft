//! The text an inline object draws, and the formatting it is drawn in: what the paragraph
//! builder shows for a field, a note reference, an opaque object and a ruby
//! (`paragraph::Shaped::object`), shared with the accessibility checker, which judges that text.

use super::builder::{enclosed_text_format, enclosed_text_size, widest_atomic_alone};
use super::{CharProps, Document, FIELD_SHADING, FieldCtx, InlineObject, NoteKind, NumeralMode, ResolvedChar, field_code_text, field_text_on};

/// What a field shows, with View › Field Codes `field_codes` ([`field_shows`]).
pub enum FieldShows<'o> {
    /// A legacy check box: a square as tall as the line (`size` points when set), no text.
    CheckBox(Option<f32>),
    /// A legacy drop-down's selected entry, whatever result was saved.
    Entry(String),
    /// Its code in braces, on field shading ([`field_code_format`]).
    Code(String),
    /// A locked page reference's saved result, as Word prints and exports it.
    Locked(&'o str),
    /// Its result: an `EQ \o` overstrike, or the text [`field_text_on`] gives.
    Result,
}

/// What field `o` shows with View › Field Codes `field_codes`: its code where that or the field's
/// own toggle asks for it, else its form, locked result or result. `None` for anything else.
pub fn field_shows(o: &InlineObject, field_codes: bool) -> Option<FieldShows<'_>> {
    let InlineObject::Field { instr, result, code, locked, .. } = o else { return None };
    let form = if field_codes != *code { None } else { o.legacy_form() };
    Some(if let Some(wordcraft_doc::legacy_form::LegacyForm::CheckBox { size, .. }) = form {
        FieldShows::CheckBox(size)
    } else if let Some(text) = form.as_ref().and_then(|f| f.shown_text()) {
        FieldShows::Entry(text.to_owned())
    } else if field_codes != *code {
        FieldShows::Code(field_code_text(instr))
    } else if *locked && crate::fields::field_name(instr) == "PAGEREF" {
        FieldShows::Locked(result)
    } else {
        FieldShows::Result
    })
}

/// Whether inline object `o` draws a legacy check box with View › Field Codes `field_codes`
/// ([`FieldShows::CheckBox`]): a square, and an X when checked, in its run's colour. It draws no
/// text ([`object_texts`]).
pub fn draws_check_box(o: &InlineObject, field_codes: bool) -> bool {
    matches!(field_shows(o, field_codes), Some(FieldShows::CheckBox(_)))
}

/// The formatting a field's code is drawn in, in a run formatted `rc`: on grey, like Word's field
/// shading, unless the run has its own highlight or shading.
pub fn field_code_format(rc: &ResolvedChar) -> ResolvedChar {
    let mut shaded = rc.clone();
    if shaded.highlight.is_none() && shaded.shading.is_none() {
        shaded.shading = Some(FIELD_SHADING);
    }
    shaded
}

/// The mark of a note reference to note `id` of `kind` (`custom` when it has its own), as
/// `fields` numbers the notes.
pub fn note_mark(doc: &Document, fields: &FieldCtx, (kind, id, custom): (NoteKind, u32, &str)) -> String {
    if !custom.is_empty() {
        return custom.into();
    }
    let fmt = match kind {
        NoteKind::Footnote => doc.settings.footnote_format,
        NoteKind::Endnote => doc.settings.endnote_format,
    };
    fields.note_mark(id, fmt)
}

/// The formatting a note reference's mark is drawn in, in a run formatted `rc`: raised.
pub fn note_mark_format(rc: &ResolvedChar) -> ResolvedChar {
    let mut sup = rc.clone();
    sup.vert_align = wordcraft_doc::props::VertAlign::Superscript;
    sup
}

/// The formatting a ruby's annotation is drawn in: `rr`, its run's formatting with the ruby's
/// own over it, at the ruby's `size` (half the base text's `rc` when that is not a number), on
/// the baseline.
pub fn ruby_format(mut rr: ResolvedChar, rc: &ResolvedChar, size: f32) -> ResolvedChar {
    let size = if size.is_finite() { size.clamp(1.0, 1584.0) } else { rc.size * 0.5 };
    (rr.size, rr.size_cs, rr.position) = (size, size, 0.0);
    rr.vert_align = wordcraft_doc::props::VertAlign::Baseline;
    rr
}

/// What layout takes an object's text from: the document, the fields' context (page numbers,
/// note numbers, the title…), View › Field Codes and how digits are shown.
#[derive(Clone, Copy)]
pub struct ObjectEnv<'a> {
    pub doc: &'a Document,
    pub fields: &'a FieldCtx,
    pub field_codes: bool,
    pub numeral: NumeralMode,
}

/// A text an inline object draws ([`object_texts`]).
#[derive(Clone, Debug)]
pub struct ObjectText {
    pub text: String,
    /// The formatting it is drawn in.
    pub format: ResolvedChar,
    /// Laid out as an isolate in the paragraph's bidi (`Builder::shape_atomic`): its direction is
    /// its first strong letter's, else the text's around the object, and Numeral › Context shows
    /// its digits by its own bidi levels (`isolate_levels`). Else it is shaped on its own with no
    /// bidi levels, so Context shows Western digits: a ruby's annotation (`Builder::ruby`).
    pub isolate: bool,
}

impl ObjectText {
    fn isolate(text: String, format: ResolvedChar) -> ObjectText {
        ObjectText { text, format, isolate: true }
    }
}

/// The text inline object `o` draws, each piece with the formatting it is drawn in, as layout
/// lays it out in a run formatted `rc` whose direct formatting is `props` (`resolve` resolves
/// direct formatting as the run's is), with the text around the object right to left when
/// `around_rtl`: a field's drop-down entry, code or result ([`field_shows`]), a note reference's
/// mark, an opaque object's text, a ruby's base text and its annotation. An `EQ \o` field draws
/// each of its texts, inside an enclosing shape at the size that fits the text as layout shapes
/// it (`builder::overstrike`). Drawings, check boxes, equations (laid out by `crate::math`), note
/// separators, tabs and markers draw no text.
pub fn object_texts(
    o: &InlineObject,
    rc: &ResolvedChar,
    (props, resolve): (&CharProps, &dyn Fn(&CharProps) -> ResolvedChar),
    env: ObjectEnv,
    around_rtl: bool,
) -> Vec<ObjectText> {
    if o.is_drawing() {
        return Vec::new();
    }
    match o {
        InlineObject::Field { instr, result, .. } => match field_shows(o, env.field_codes) {
            Some(FieldShows::Entry(text)) => vec![ObjectText::isolate(text, rc.clone())],
            Some(FieldShows::Code(text)) => vec![ObjectText::isolate(text, field_code_format(rc))],
            Some(FieldShows::Locked(text)) => vec![ObjectText::isolate(text.to_owned(), rc.clone())],
            Some(FieldShows::Result) => match wordcraft_doc::eq::parse_overstrike(instr) {
                Some(over) => overstruck_texts(env, &over, instr, rc, around_rtl),
                None => vec![ObjectText::isolate(field_text_on(instr, result, env.fields, env.fields.page).0, rc.clone())],
            },
            Some(FieldShows::CheckBox(_)) | None => Vec::new(),
        },
        InlineObject::NoteRef { kind, id, custom } => {
            vec![ObjectText::isolate(note_mark(env.doc, env.fields, (*kind, *id, custom)), note_mark_format(rc))]
        }
        InlineObject::Opaque { text, .. } => vec![ObjectText::isolate(text.clone(), rc.clone())],
        InlineObject::Ruby { base, ruby, size, props: ruby_props, .. } => {
            let rr = ruby_format(resolve(&props.clone().overlaid(ruby_props)), rc, *size);
            vec![ObjectText::isolate(base.clone(), rc.clone()), ObjectText { text: ruby.clone(), format: rr, isolate: false }]
        }
        _ => Vec::new(),
    }
}

/// The texts of an `EQ \o` field `over` (code `instr`) in a run formatted `rc`, each in the
/// formatting `builder::overstrike` draws it in: inside an enclosure, at the size that fits the
/// widest text as layout shapes it ([`widest_atomic_alone`]), with the text around it right to
/// left when `around_rtl`.
fn overstruck_texts(env: ObjectEnv, over: &wordcraft_doc::eq::Overstrike, instr: &str, rc: &ResolvedChar, around_rtl: bool) -> Vec<ObjectText> {
    use wordcraft_doc::eq::{EncloseShape, Enclosure};
    let texts: Vec<&str> = over.args.iter().filter(|a| !a.is_empty() && EncloseShape::from_symbol(a).is_none()).map(String::as_str).collect();
    let trc = match over.args.iter().find_map(|a| EncloseShape::from_symbol(a)) {
        Some(shape) => {
            let style = Enclosure::parse(instr).map(|e| e.style).unwrap_or_default();
            let s = rc.size.clamp(1.0, 1638.0);
            let w0 = widest_atomic_alone(env, &texts, rc, around_rtl);
            enclosed_text_format(rc, enclosed_text_size(shape, style, s, w0).2)
        }
        None => rc.clone(),
    };
    texts.into_iter().map(|t| ObjectText::isolate(t.to_owned(), trc.clone())).collect()
}
