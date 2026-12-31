use super::lay;
use crate::{Placed, StoryRef};
use std::sync::Arc;
use wordcraft_doc::para::{InlineObject, NoteKind, ShapeKind};
use wordcraft_doc::props::ParaProps;
use wordcraft_doc::section::{SectionProps, SectionStart};
use wordcraft_doc::{Block, Document, Paragraph, PartKind, Table, para_block};

/// #12797: footnotes inside text boxes anchored in table cells are laid out on the page.
#[test]
fn table_cell_text_box_places_its_footnotes() {
    let mut d = Document::new();
    let note_id = d.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("Box note", Default::default()))]);
    let mut inner = Paragraph::with_text("Boxed", Default::default());
    inner.insert_object(5, InlineObject::NoteRef { kind: NoteKind::Footnote, id: note_id, custom: String::new() }, &Default::default()).unwrap();
    let box_id = d.add_part(PartKind::TextBox, vec![para_block(inner)]);
    let mut cell_p = Paragraph::with_text("Cell", Default::default());
    let shape = InlineObject::Shape {
        kind: ShapeKind::Rectangle,
        w: 80.0,
        h: 30.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(box_id),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    cell_p.insert_object(4, shape, &Default::default()).unwrap();
    let mut t = Table::new(1, 1, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(cell_p)];
    d.body = vec![Arc::new(Block::Table(t))];
    let l = lay(&d);
    assert!(
        l.pages[0].items.iter().any(|it| matches!(it, Placed::Lines { story: StoryRef::Part(id), .. } if *id == note_id)),
        "footnote inside cell text box should be laid out on page 0"
    );
}

/// #12797: in a balanced multi-column section, `table_notes` must not subtract note height from the
/// already balanced `pb.bottom` cap and prematurely push following content out of the column.
#[test]
fn table_notes_in_balanced_columns_keep_the_column_cap() {
    let mut d = Document::new();
    let note_id =
        d.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("Tall footnote 1\nLine 2\nLine 3\nLine 4", Default::default()))]);
    let mut cell_p = Paragraph::with_text("Cell", Default::default());
    cell_p.insert_object(4, InlineObject::NoteRef { kind: NoteKind::Footnote, id: note_id, custom: String::new() }, &Default::default()).unwrap();
    let mut t1 = Table::new(1, 1, 200.0);
    t1.rows[0].props.height = Some(40.0);
    t1.rows[0].props.cant_split = true;
    t1.rows[0].cells[0].blocks = vec![para_block(cell_p)];
    let mut t2 = Table::new(1, 1, 200.0);
    t2.rows[0].props.height = Some(60.0);
    t2.rows[0].props.cant_split = true;
    t2.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Col2", Default::default()))];
    let para = |text: &str, sect: Option<SectionProps>| {
        let mut p = Paragraph::with_text(text, Default::default());
        p.props = ParaProps { space_after: Some(0.0), ..Default::default() };
        p.section = sect.map(Box::new);
        para_block(p)
    };
    let mut two = SectionProps::default();
    two.columns.count = 2;
    two.columns.space = 18.0;
    d.last_section.start = SectionStart::Continuous;
    d.body = vec![Arc::new(Block::Table(t1)), para("Col1Tail", None), Arc::new(Block::Table(t2)), para("", Some(two)), para("After", None)];
    let l = lay(&d);
    let col2_x = d.last_section.margin_left + (d.last_section.text_width() - 18.0) / 2.0 + 18.0;
    let tail_x = l.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            Placed::Lines { story: StoryRef::Body, path, x, .. } if path.0 == [1] => Some(*x),
            _ => None,
        })
        .unwrap();
    assert!(tail_x < col2_x - 1.0, "Col1Tail should stay in column 1 (x={tail_x}, col2_x={col2_x})");
}
