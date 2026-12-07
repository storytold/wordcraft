//! Whether a document has right-to-left content, for Home › Paragraph's text-direction buttons.

use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;

use wordcraft_doc::props::ParaProps;
use wordcraft_doc::{Block, Blocks, Paragraph, StyleSheet};

use crate::Session;

/// What [`uses_rtl`] has found in the open documents, by document id.
#[derive(Default)]
pub(crate) struct RtlUse {
    docs: HashMap<u64, Seen>,
}

/// What [`uses_rtl`] has found in one document.
#[derive(Default)]
struct Seen {
    /// Right-to-left content was found: kept from then on, whatever happens to that content.
    found: bool,
    /// The revision last looked at; `None` before the first look.
    rev: Option<u64>,
    /// What paragraphs that set no direction themselves took it from then ([`style_directions`]).
    styles: u64,
    /// The change counters ([`Paragraph::rev`]) of the paragraphs then, none of them right to left:
    /// a paragraph that still has one of these hasn't changed since, so it isn't read again.
    clean: HashSet<u64>,
}

/// Whether the active document has right-to-left content, or has had it since it was opened: a
/// paragraph that reads right to left (set on it or by its style) or text in a right-to-left script,
/// in any of its stories. Home › Paragraph shows its text-direction buttons while it does. Once found
/// it stays found until the document closes, so the buttons don't come and go as it is edited.
///
/// Asked every frame, so at the revision it last looked at it reads nothing. After an edit it reads
/// only the paragraphs whose change counter it hasn't seen (edited, new, pasted or brought back by an
/// undo); a change to what the styles give paragraphs as their direction (a style's own direction,
/// the style it is based on, the document defaults) reads them all again.
///
/// Ask it between commands, as the ribbon does, not inside one: a command that changes nothing or
/// fails puts the revision back, so a look at the revision it reached would answer for the next edit.
pub fn uses_rtl(s: &Session) -> bool {
    let (id, rev) = (s.document_id(), s.rev());
    let mut all = s.rtl_use.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(seen) = all.docs.get(&id)
        && seen.rev == Some(rev)
    {
        return seen.found;
    }
    // The first look at this revision: what was found in documents closed since goes with them.
    all.docs.retain(|doc, _| s.is_open(*doc));
    let seen = all.docs.entry(id).or_default();
    if seen.found {
        seen.rev = Some(rev);
        return true;
    }
    let styles = style_directions(&s.doc.styles);
    if seen.styles != styles {
        seen.styles = styles;
        seen.clean.clear();
    }
    let mut by_style = HashMap::new();
    let mut clean = HashSet::with_capacity(seen.clean.len());
    // A step for each paragraph looked at and another for each one read (`wordcraft_doc::work`, counted in tests).
    let mut read = |p: &Paragraph| {
        wordcraft_doc::work::steps(1);
        if !seen.clean.contains(&p.rev) {
            wordcraft_doc::work::steps(1);
            if reads_rtl(&s.doc.styles, &mut by_style, p) {
                return true;
            }
        }
        clean.insert(p.rev);
        false
    };
    let found = any_para(&s.doc.body, 0, &mut read) || s.doc.parts.values().any(|part| any_para(&part.blocks, 0, &mut read));
    seen.found = found;
    seen.rev = Some(rev);
    seen.clean = if found { HashSet::new() } else { clean };
    found
}

/// A fingerprint of everything a paragraph that sets no direction itself takes its direction from
/// ([`StyleSheet::resolve_para`]): the document defaults' direction and, for each style, its id
/// (which paragraphs and based-on links name), its kind (only paragraph styles give one), the style
/// it is based on and its own direction. Modifying or deleting a style, Copy Styles and Update
/// Styles from Template change these without changing any paragraph's change counter.
fn style_directions(styles: &StyleSheet) -> u64 {
    use std::hash::{Hash as _, Hasher as _};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    styles.default_para.bidi.hash(&mut h);
    for style in &styles.styles {
        (&style.id, style.kind, &style.based_on, style.para.bidi).hash(&mut h);
    }
    h.finish()
}

/// Whether `p` reads right to left, by its own direction or its style's, or holds right-to-left
/// text. `by_style` keeps each style's direction once worked out.
fn reads_rtl(styles: &StyleSheet, by_style: &mut HashMap<String, bool>, p: &Paragraph) -> bool {
    let rtl = match p.props.bidi {
        Some(rtl) => rtl,
        None => {
            let style = p.props.style.as_deref().unwrap_or("Normal");
            match by_style.get(style) {
                Some(rtl) => *rtl,
                None => {
                    let rtl = styles.resolve_para(&ParaProps { style: Some(style.to_string()), ..ParaProps::default() }).bidi;
                    by_style.insert(style.to_string(), rtl);
                    rtl
                }
            }
        }
    };
    rtl || wordcraft_doc::bidi::has_rtl(&p.text)
}

/// Whether `f` holds for a paragraph of `blocks`, in table cells as deep as
/// [`wordcraft_doc::PARA_WALK_DEPTH`] (as [`wordcraft_doc::Document::para_paths`] goes).
fn any_para(blocks: &Blocks, depth: usize, f: &mut impl FnMut(&Paragraph) -> bool) -> bool {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return false;
    }
    for block in blocks {
        match &**block {
            Block::Para(p) => {
                if f(p) {
                    return true;
                }
            }
            Block::Table(t) => {
                for cell in t.rows.iter().flat_map(|row| &row.cells) {
                    if any_para(&cell.blocks, depth + 1, f) {
                        return true;
                    }
                }
            }
        }
    }
    false
}
