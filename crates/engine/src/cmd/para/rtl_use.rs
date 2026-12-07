//! Whether a document has right-to-left content, for Home › Paragraph's text-direction buttons.

use std::collections::{HashMap, HashSet};
use std::sync::PoisonError;

use wordcraft_doc::props::ParaProps;
use wordcraft_doc::{Block, Blocks};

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
    /// The change counters ([`wordcraft_doc::Paragraph::rev`]) of the paragraphs then, none of them with
    /// right-to-left text: a paragraph that still has one of these hasn't changed since, so its text isn't
    /// read again.
    clean: HashSet<u64>,
}

/// Whether the active document has right-to-left content, or had it when this was asked before: a
/// paragraph that reads right to left (set on it or by its style), text in a right-to-left script or a
/// table whose table style makes its paragraphs right to left, in any of its stories. Home › Paragraph
/// shows its text-direction buttons while it does. Once found it stays found until the document closes,
/// so the buttons don't come and go as it is edited; content that comes and goes between two looks
/// isn't seen.
///
/// Asked every frame, so at the revision it last looked at it reads nothing. After an edit it reads each
/// paragraph's own direction and style and each table's style, which can change without a paragraph's
/// change counter moving, but the text only of paragraphs whose change counter it hasn't seen (edited,
/// new, pasted or brought back by an undo).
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
    let styles = &s.doc.styles;
    // What each style gives is worked out again at each look, once for each style.
    let normal = styles.resolve_para(&ParaProps::default()).bidi;
    let (mut para_styles, mut table_styles) = (HashMap::new(), HashMap::new());
    let mut para_style = |style: &str| {
        style_rtl(&mut para_styles, style, || styles.resolve_para(&ParaProps { style: Some(style.to_string()), ..ParaProps::default() }).bidi)
    };
    let mut table_style = |style: &str| style_rtl(&mut table_styles, style, || styles.table_style(style).is_some_and(|t| t.para.bidi == Some(true)));
    let mut clean = HashSet::with_capacity(seen.clean.len());
    // A step for each block looked at and another for each paragraph's text read (`wordcraft_doc::work`, counted in tests).
    let mut read = |block: &Block| {
        wordcraft_doc::work::steps(1);
        match block {
            Block::Para(p) => {
                let rtl = match (p.props.bidi, p.props.style.as_deref()) {
                    (Some(rtl), _) => rtl,
                    (None, None) => normal,
                    (None, Some(style)) => para_style(style),
                };
                if rtl {
                    return true;
                }
                if !seen.clean.contains(&p.rev) {
                    wordcraft_doc::work::steps(1);
                    if wordcraft_doc::bidi::has_rtl(&p.text) {
                        return true;
                    }
                }
                clean.insert(p.rev);
                false
            }
            // A table counts by its style whatever its cells set themselves: the style is right-to-left
            // formatting in use, and a paragraph added to the table takes it.
            Block::Table(t) => t.props.style.as_deref().is_some_and(&mut table_style),
        }
    };
    let found = any_block(&s.doc.body, 0, &mut read) || s.doc.parts.values().any(|part| any_block(&part.blocks, 0, &mut read));
    seen.found = found;
    seen.rev = Some(rev);
    seen.clean = if found { HashSet::new() } else { clean };
    found
}

/// Whether `style` gives right to left, from `known` or else by `rtl`, which `known` then keeps.
fn style_rtl(known: &mut HashMap<String, bool>, style: &str, rtl: impl FnOnce() -> bool) -> bool {
    if let Some(rtl) = known.get(style) {
        return *rtl;
    }
    let rtl = rtl();
    known.insert(style.to_string(), rtl);
    rtl
}

/// Whether `f` holds for a block of `blocks`, a paragraph or a table, in table cells as deep as
/// [`wordcraft_doc::PARA_WALK_DEPTH`] (as [`wordcraft_doc::Document::para_paths`] goes).
fn any_block(blocks: &Blocks, depth: usize, f: &mut impl FnMut(&Block) -> bool) -> bool {
    if depth > wordcraft_doc::PARA_WALK_DEPTH {
        return false;
    }
    for block in blocks {
        let block = &**block;
        if f(block) {
            return true;
        }
        if let Block::Table(t) = block {
            for cell in t.rows.iter().flat_map(|row| &row.cells) {
                if any_block(&cell.blocks, depth + 1, f) {
                    return true;
                }
            }
        }
    }
    false
}
