use super::lay;
use crate::{Placed, StoryRef};
use std::sync::Arc;
use wordcraft_doc::para::{Anchor, InlineObject, NoteKind};
use wordcraft_doc::props::{ParaProps, TableFloat};
use wordcraft_doc::{Block, Document, Paragraph, PartKind, Table, para_block};

fn note_pages(d: &Document, note_id: u32) -> Vec<usize> {
    let l = lay(d);
    l.pages
        .iter()
        .enumerate()
        .filter_map(|(pi, pg)| {
            pg.items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Part(id), .. } if *id == note_id)).then_some(pi)
        })
        .collect()
}

fn table_page(d: &Document) -> usize {
    let l = lay(d);
    l.pages
        .iter()
        .enumerate()
        .find_map(|(pi, pg)| pg.items.iter().any(|it| matches!(it, Placed::Cell { story: StoryRef::Body, .. })).then_some(pi))
        .expect("floating table cell placed")
}

fn floating_table_doc(note_text: Option<&str>) -> (Document, Option<u32>) {
    let mut d = Document::new();
    let note_id = note_text.map(|text| d.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text(text, Default::default()))]));
    let mut cell_p = Paragraph::with_text("Cell", Default::default());
    if let Some(id) = note_id {
        cell_p.insert_object(4, InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default()).unwrap();
    }
    let mut t = Table::new(1, 1, 180.0);
    t.rows[0].cells[0].blocks = vec![para_block(cell_p)];
    t.props.float = Some(TableFloat { h_rel: Anchor::Margin, v_rel: Anchor::Paragraph, ..Default::default() });
    d.body = vec![Arc::new(Block::Table(t)), para_block(Paragraph::with_text("Anchor", Default::default()))];
    (d, note_id)
}

/// #12796: a single-page floating table lays out footnotes referenced in its cells.
#[test]
fn single_page_floating_table_places_cell_footnotes() {
    let (d, note_id) = floating_table_doc(Some("Table footnote"));
    assert_eq!(note_pages(&d, note_id.unwrap()), vec![table_page(&d)]);
}

/// #12796: a paragraph-anchored floating table that fits before the empty bottom margin, but no
/// longer fits once its own footnote claims bottom space, moves with its footnote to the next page.
#[test]
fn single_page_floating_table_moves_with_footnote_when_room_is_too_tight() {
    let with_filler = |note_text: Option<&str>| {
        let (mut d, note_id) = floating_table_doc(note_text);
        let mut filler = Paragraph::with_text("Before", Default::default());
        filler.props = ParaProps { space_after: Some(595.0), ..Default::default() };
        let anchor = d.body.pop().unwrap();
        let table = d.body.pop().unwrap();
        d.body = vec![para_block(filler), table, anchor];
        (d, note_id)
    };
    let (plain, _) = with_filler(None);
    assert_eq!(table_page(&plain), 0, "without a footnote the floating table fits on page 1");
    let (with_note, note_id) = with_filler(Some("Table footnote"));
    let l = lay(&with_note);
    let tp = table_page(&with_note);
    assert_eq!(tp, 1, "table should advance to page 2 once its footnote reduces pb.bottom");
    assert_eq!(note_pages(&with_note, note_id.unwrap()), vec![tp]);
    assert_eq!(l.pages.len(), 2);
}
