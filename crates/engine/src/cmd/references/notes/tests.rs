use super::*;
use wordcraft_doc::{Document, Path};

fn marked(objects: Vec<InlineObject>) -> Session {
    let mut doc = Document::from_text("é tail");
    let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text = format!("é{} tail", "\u{fffc}".repeat(objects.len()));
    p.runs.first_mut().unwrap().len = p.text.len();
    p.objects = objects;
    Session::new(doc)
}

fn reference(kind: NoteKind, id: u32) -> InlineObject {
    InlineObject::NoteRef { kind, id, custom: String::new() }
}

fn marker_heavy(n: usize) -> Session {
    let mut objects: Vec<_> = (0..n).map(|id| InlineObject::BookmarkEnd { name: id.to_string() }).collect();
    objects.push(reference(NoteKind::Footnote, 7));
    marked(objects)
}

#[test]
fn reference_scan_scales_without_rescanning_object_prefixes() {
    let measure = |n| {
        let s = marker_heavy(n);
        wordcraft_doc::work::count(|| {
            let refs = note_refs(&s, Some(NoteKind::Footnote));
            assert_eq!(refs, [Pos::body(0, "é".len() + n * wordcraft_doc::para::OBJ.len_utf8())]);
        })
    };
    let (small, large) = (measure(2_048), measure(16_384));
    assert!(small > 0 && large <= 12 * small, "lookup steps for 8x markers grew from {small} to {large}");
}

#[test]
fn reference_scan_preserves_kinds_unicode_order_and_missing_objects() {
    let objects = vec![
        reference(NoteKind::Endnote, 1),
        InlineObject::BookmarkEnd { name: "unrelated".into() },
        reference(NoteKind::Footnote, 7),
        reference(NoteKind::Footnote, 7),
        reference(NoteKind::Endnote, 2),
    ];
    let mut s = marked(objects);
    let positions = |offsets: &[usize]| offsets.iter().map(|&off| Pos::body(0, off)).collect::<Vec<_>>();
    assert_eq!(note_refs(&s, None), positions(&[2, 8, 11, 14]));
    assert_eq!(note_refs(&s, Some(NoteKind::Footnote)), positions(&[8, 11]));
    assert_eq!(note_refs(&s, Some(NoteKind::Endnote)), positions(&[2, 14]));
    // An unmatched text marker has no object; an extra object has no position. Neither is
    // synthesized into a reference, and a reference to an absent note part still has its position.
    let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text.push('\u{fffc}');
    p.runs.first_mut().unwrap().len = p.text.len();
    assert_eq!(note_refs(&s, None), positions(&[2, 8, 11, 14]));
    let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.text.truncate(14);
    p.runs.first_mut().unwrap().len = p.text.len();
    assert_eq!(note_refs(&s, None), positions(&[2, 8, 11]));
}

#[test]
fn next_footnote_keeps_wraparound_and_empty_document_state() {
    let mut s = marked(vec![reference(NoteKind::Endnote, 1), reference(NoteKind::Footnote, 7), reference(NoteKind::Footnote, 9)]);
    let before = s.doc.clone();
    let rev = s.rev();
    s.sel = Selection::caret(Pos::body(0, 0));
    for off in [5, 8, 5] {
        s.run("references.nextFootnote", &json!({})).unwrap();
        assert_eq!(s.sel, Selection::caret(Pos::body(0, off)));
    }
    assert_eq!(s.doc, before);
    assert_eq!(s.rev(), rev);
    let mut empty = Session::new(Document::from_text("Only text."));
    let selection = empty.sel.clone();
    empty.run("references.nextFootnote", &json!({})).unwrap();
    assert_eq!(empty.sel, selection);
}

#[test]
fn next_footnote_visits_table_cells_in_body_order_and_skips_note_stories() {
    use wordcraft_doc::{Block, Table};
    let anchor = |id| {
        let mut p = Paragraph::with_text("é", CharProps::default());
        p.insert_object(p.len(), reference(NoteKind::Footnote, id), &CharProps::default()).unwrap();
        para_block(p)
    };
    let mut doc = Document::new();
    let mut table = Table::new(1, 2, 400.0);
    let mut anchor_with_note = || {
        let id = doc.try_add_part(PartKind::Footnote, Vec::new()).unwrap();
        doc.set_story(StoryRef::Part(id), vec![anchor(id)]).unwrap();
        anchor(id)
    };
    let before = anchor_with_note();
    for cell in &mut table.rows[0].cells {
        cell.blocks = vec![anchor_with_note()];
    }
    let after = anchor_with_note();
    doc.body = vec![before, std::sync::Arc::new(Block::Table(table)), after];
    let mut s = Session::new(doc);
    s.sel = Selection::caret(Pos::body(0, 2));
    for at in
        [Pos::new(StoryRef::Body, Path(vec![1, 0, 0, 0]), 2), Pos::new(StoryRef::Body, Path(vec![1, 0, 1, 0]), 2), Pos::body(2, 2), Pos::body(0, 2)]
    {
        s.run("references.nextFootnote", &json!({})).unwrap();
        assert_eq!(s.sel, Selection::caret(at));
    }
}
