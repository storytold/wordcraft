//! OpenDocument Text (`.odt`, `.ott`, `.fodt`) import and export via `craft-odf`.

use std::sync::Arc;

use wordcraft_doc::para::{InlineObject, PTabAlign, PTabBase};
use wordcraft_doc::props::{TabAlign, TabLeader, TabStop};
use wordcraft_doc::styles::StyleSheet;
use wordcraft_doc::{Block, Document, PartKind, SectionProps};

use crate::shared_section;

pub use craft_odf::text::{CryptError, TEMPLATE_MIME, TEXT_MIME, decrypt, encrypt, is_encrypted};

/// Text room, points, that header and footer bands leave on a page (as Page Setup's margins must).
const MIN_TEXT_ROOM: f32 = 36.0;

/// A shared document opened as a WordCraft one, its pages keeping the text room the header and
/// footer bands leave ([`keep_text_room`]).
fn from_shared(shared: craft_wordmodel::Document) -> Result<Document, String> {
    let mut doc = wordcraft_docx::from_shared_model(shared).map_err(|e| e.to_string())?;
    keep_text_room(&mut doc);
    Ok(doc)
}

/// A page's header and footer bands grow its margins, and a band as tall as the page (to fit a
/// full-page picture, #5806) takes all the text's room: every page then draws one line below the
/// paper and the rest of the body is missing from the render and PDF. The bands grow the margins
/// only while the text keeps half an inch (Page Setup's rule for margins): the larger margin, the
/// larger band with it, gives up the excess first, so the smaller band is kept whole. The band's
/// own height is untouched: the header still draws as tall as its content.
///
/// `craft-odf` caps a band at the page's longer side rather than at the room left for text; this
/// is the guard that keeps the text on the page until the shared reader makes the same one.
fn keep_text_room(doc: &mut Document) {
    for b in &mut doc.body {
        if let Block::Para(p) = &mut *Arc::make_mut(b)
            && let Some(sec) = p.section.as_mut()
        {
            keep_section_room(sec);
        }
    }
    keep_section_room(&mut doc.last_section);
}

fn keep_section_room(sec: &mut SectionProps) {
    if !(sec.page_h.is_finite() && sec.margin_top.is_finite() && sec.margin_bottom.is_finite()) {
        return;
    }
    let mut excess = sec.margin_top + sec.margin_bottom - (sec.page_h - MIN_TEXT_ROOM);
    if excess <= 0.0 {
        return;
    }
    let (first, second) = if sec.margin_top >= sec.margin_bottom {
        (&mut sec.margin_top, &mut sec.margin_bottom)
    } else {
        (&mut sec.margin_bottom, &mut sec.margin_top)
    };
    let cut = excess.min(first.max(0.0));
    *first -= cut;
    excess -= cut;
    if excess > 0.0 {
        *second = (*second - excess).max(0.0);
    }
}

pub fn import(bytes: &[u8]) -> Result<Document, String> {
    from_shared(craft_odf::text::import(bytes)?)
}

pub fn import_on(bytes: &[u8], page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_odf::text::import_on(bytes, &shared_section(page)?)?)
}

pub fn import_flat(bytes: &[u8]) -> Result<Document, String> {
    from_shared(craft_odf::text::import_flat(bytes)?)
}

pub fn import_flat_on(bytes: &[u8], page: &SectionProps) -> Result<Document, String> {
    from_shared(craft_odf::text::import_flat_on(bytes, &shared_section(page)?)?)
}

/// The shared model an OpenDocument file is written from. ODF's `dc:date` is an instant (a `Z`
/// means UTC), so a tracked change is dated by its UTC time where it is known: its `date` is the
/// local wall-clock time Word writes in `w:date` (#6851).
fn odf_model(doc: &Document) -> Result<craft_wordmodel::Document, String> {
    let mut shared = crate::to_shared(&with_ptab_stops(doc))?;
    for r in &mut shared.revisions {
        if let Some(utc) = &r.date_utc {
            r.date = utc.clone();
        }
    }
    for c in shared.comments.values_mut() {
        if let Some(utc) = &c.date_utc {
            c.date = utc.clone();
        }
    }
    Ok(shared)
}

/// The document with a tab stop for each positional tab (`w:ptab`). ODF has no positional tab:
/// one is written as a plain `text:tab`, so without a stop where it lands the text after it moves
/// back to the next default stop and loses its alignment and leader (#7293). As Word does when it
/// saves an ODT, each paragraph that has one gets an ordinary stop at the tab's place (as
/// [`ptab_stop`] works it out), with its alignment and leader. Body paragraphs and those of
/// headers and footers are covered; a positional tab in a table cell or text box, whose width
/// isn't known here, stays a plain tab.
fn with_ptab_stops(doc: &Document) -> std::borrow::Cow<'_, Document> {
    let has_ptab = |b: &Arc<Block>| b.as_para().is_some_and(|p| p.objects.iter().any(|o| matches!(o, InlineObject::PositionalTab { .. })));
    if !doc.body.iter().any(has_ptab) && !doc.parts.values().any(|part| part.blocks.iter().any(has_ptab)) {
        return std::borrow::Cow::Borrowed(doc);
    }
    let mut out = doc.clone();
    let styles = Arc::clone(&doc.styles);
    // A body paragraph is in the section the next section break (or the last section) ends.
    let mut sec = &doc.last_section;
    for i in (0..out.body.len()).rev() {
        if let Some(s) = doc.body[i].as_para().and_then(|p| p.section.as_deref()) {
            sec = s;
        }
        if has_ptab(&out.body[i]) {
            let width = sec.column_boxes().first().map_or_else(|| sec.text_width(), |&(_, w)| w);
            add_ptab_stops(&mut out.body[i], &styles, width);
        }
    }
    let sections: Vec<&SectionProps> =
        doc.body.iter().filter_map(|b| b.as_para().and_then(|p| p.section.as_deref())).chain(std::iter::once(&doc.last_section)).collect();
    for (&id, part) in &mut out.parts {
        if !matches!(part.kind, PartKind::Header | PartKind::Footer) {
            continue;
        }
        let shows = |s: &SectionProps| [&s.headers, &s.footers].iter().any(|h| [h.default, h.first, h.even].contains(&Some(id)));
        let width = sections.iter().copied().find(|s| shows(s)).unwrap_or(&doc.last_section).text_width();
        for b in &mut part.blocks {
            if has_ptab(b) {
                add_ptab_stops(b, &styles, width);
            }
        }
    }
    std::borrow::Cow::Owned(out)
}

/// Adds to paragraph `b`, in a text column `width` points wide, a stop for each of its positional
/// tabs, replacing any stop of its own at the same place.
fn add_ptab_stops(b: &mut Arc<Block>, styles: &StyleSheet, width: f32) {
    let Block::Para(p) = Arc::make_mut(b) else { return };
    let rp = styles.resolve_para(&p.props);
    let stops: Vec<TabStop> = p
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::PositionalTab { align, relative_to, leader } => {
                Some(ptab_stop(*align, *relative_to, *leader, width, (rp.indent_left, rp.indent_right)))
            }
            _ => None,
        })
        .collect();
    let tabs = p.props.tabs.get_or_insert_with(Vec::new);
    for stop in stops {
        // Layout ignores the paragraph's own stops for a positional tab, so a stop of its own at
        // the same place gives way to the positional tab's alignment and leader.
        tabs.retain(|t| (t.pos - stop.pos).abs() >= 0.5);
        tabs.push(stop);
    }
    tabs.sort_by(|a, b| a.pos.total_cmp(&b.pos));
}

/// Where a positional tab lands in a text column `width` points wide, given the paragraph's left
/// and right indents, as layout places it: the left edge, centre or right edge of the margins or
/// of the indents.
fn ptab_stop(align: PTabAlign, base: PTabBase, leader: TabLeader, width: f32, indents: (f32, f32)) -> TabStop {
    let (lo, hi) = match base {
        PTabBase::Margin => (0.0, width),
        PTabBase::Indent => (indents.0, width - indents.1),
    };
    let (pos, align) = match align {
        PTabAlign::Left => (lo, TabAlign::Left),
        PTabAlign::Center => ((lo + hi) / 2.0, TabAlign::Center),
        PTabAlign::Right => (hi, TabAlign::Right),
    };
    TabStop { pos, align, leader }
}

pub fn export(doc: &Document) -> Result<Vec<u8>, String> {
    craft_odf::text::export(&odf_model(doc)?)
}

pub fn export_template(doc: &Document) -> Result<Vec<u8>, String> {
    craft_odf::text::export_template(&odf_model(doc)?)
}

pub fn export_flat(doc: &Document) -> Result<Vec<u8>, String> {
    craft_odf::text::export_flat(&odf_model(doc)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odf_model_prefers_date_utc_on_comments() {
        let mut doc = Document::new();
        let part = doc.add_part(
            wordcraft_doc::PartKind::Comment,
            vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::with_text("Note", Default::default()))],
        );
        doc.comments.insert(
            1,
            wordcraft_doc::Comment {
                author: "A".into(),
                date: "2026-01-01T10:00:00".into(),
                date_utc: Some("2026-01-01T13:00:00Z".into()),
                part,
                ..Default::default()
            },
        );
        let text = "\u{FFFC}Hello\u{FFFC}".to_string();
        let len = text.len();
        doc.body = vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph {
            text,
            objects: vec![wordcraft_doc::InlineObject::CommentStart { id: 1 }, wordcraft_doc::InlineObject::CommentEnd { id: 1 }],
            runs: vec![wordcraft_doc::Run { len, props: Default::default() }],
            ..wordcraft_doc::Paragraph::new()
        })];

        let fodt = String::from_utf8(export_flat(&doc).unwrap()).unwrap();
        assert!(fodt.contains("2026-01-01T13:00:00Z"), "expected UTC date in exported ODT comment: {fodt}");
        assert!(!fodt.contains("2026-01-01T10:00:00"), "local wall-clock date should be replaced by date_utc");
    }
}
