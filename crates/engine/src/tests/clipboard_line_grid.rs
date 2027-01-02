//! #11226: clipboard HTML resolves paragraph spacing expressed in lines using each copied
//! paragraph's source section line-grid pitch, keeping the 12 pt fallback without a line grid.

use std::sync::Arc;

use serde_json::json;
use wordcraft_doc::section::{DocGrid, DocGridType};
use wordcraft_doc::{Block, CharProps, Document, ParaProps, Paragraph, Path, Pos, SectionProps, Style, StyleKind, Table, para_block};

use crate::{Selection, Session};

fn section_with_grid(kind: DocGridType, line_pitch: f32) -> SectionProps {
    SectionProps { doc_grid: Some(DocGrid { kind, line_pitch, char_space: 0 }), ..SectionProps::default() }
}

fn para_with_lines(text: &str, before: Option<f32>, after: Option<f32>, section: Option<SectionProps>) -> Arc<Block> {
    let mut p = Paragraph::with_text(text, CharProps::default());
    p.props.space_before_lines = before;
    p.props.space_after_lines = after;
    p.section = section.map(Box::new);
    para_block(p)
}

fn copy_html(s: &mut Session) -> String {
    let r = s.run("edit.copy", &json!({})).unwrap();
    r["html"].as_str().unwrap().to_string()
}

#[test]
fn clipboard_html_uses_non_12pt_section_line_grid_pitch() {
    let mut doc = Document::new();
    doc.last_section = section_with_grid(DocGridType::Lines, 20.0);
    doc.body = vec![para_with_lines("Grid paragraph", Some(1.5), Some(2.0), None)];

    let mut s = Session::new(doc);
    s.run("select.all", &json!({})).unwrap();
    let html = copy_html(&mut s);
    assert!(html.contains("margin-top:30pt"), "expected 1.5 * 20pt = 30pt, got: {html}");
    assert!(html.contains("margin-bottom:40pt"), "expected 2 * 20pt = 40pt, got: {html}");

    // The internal clipboard fragment keeps its original line units for WordCraft-to-WordCraft paste.
    let Block::Para(copied) = &s.clipboard.as_ref().unwrap().blocks[0] else {
        panic!("expected paragraph block");
    };
    assert_eq!(copied.props.space_before_lines, Some(1.5));
    assert_eq!(copied.props.space_after_lines, Some(2.0));
    assert_eq!(copied.props.space_before, None);
    assert_eq!(copied.props.space_after, None);
}

#[test]
fn clipboard_html_falls_back_to_12pt_without_line_grid() {
    for section in [SectionProps::default(), section_with_grid(DocGridType::Default, 20.0)] {
        let mut doc = Document::new();
        doc.last_section = section;
        doc.body = vec![para_with_lines("Plain paragraph", Some(1.0), Some(2.0), None)];

        let mut s = Session::new(doc);
        s.run("select.all", &json!({})).unwrap();
        let html = copy_html(&mut s);
        assert!(html.contains("margin-top:12pt"), "expected 1 * 12pt = 12pt, got: {html}");
        assert!(html.contains("margin-bottom:24pt"), "expected 2 * 12pt = 24pt, got: {html}");
    }
}

#[test]
fn clipboard_html_uses_each_sections_grid_pitch_across_section_break() {
    let mut doc = Document::new();
    doc.body = vec![
        para_with_lines("Section A", None, Some(2.0), Some(section_with_grid(DocGridType::Lines, 20.0))),
        para_with_lines("Section B", None, Some(2.0), Some(SectionProps::default())),
        para_with_lines("Section C", None, Some(2.0), None),
    ];
    doc.last_section = section_with_grid(DocGridType::Lines, 18.0);

    let mut s = Session::new(doc);
    s.run("select.all", &json!({})).unwrap();
    let html = copy_html(&mut s);

    let a = html.find("Section A").unwrap();
    let b = html.find("Section B").unwrap();
    let c = html.find("Section C").unwrap();
    assert!(html[..a].contains("margin-bottom:40pt"), "Section A should use 20pt pitch: {html}");
    assert!(html[a..b].contains("margin-bottom:24pt"), "Section B should use 12pt fallback: {html}");
    assert!(html[b..c].contains("margin-bottom:36pt"), "Section C should use 18pt pitch: {html}");
}

#[test]
fn clipboard_html_preserves_grid_pitch_for_style_and_auto_spacing() {
    let mut doc = Document::new();
    Arc::make_mut(&mut doc.styles).upsert(Style {
        id: "LineSpaced".into(),
        name: "Line Spaced".into(),
        kind: StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { space_before_lines: Some(1.0), space_after_lines: Some(2.0), ..Default::default() },
        ..Default::default()
    });
    let mut p = Paragraph::with_text("Styled auto", CharProps::default());
    p.props.style = Some("LineSpaced".into());
    p.props.space_before_auto = Some(true);
    doc.last_section = section_with_grid(DocGridType::Lines, 20.0);
    doc.body = vec![para_block(p)];

    let mut s = Session::new(doc);
    s.run("select.all", &json!({})).unwrap();
    let html = copy_html(&mut s);
    assert!(!html.contains("margin-top:20pt"), "auto spacing keeps its own size: {html}");
    assert!(html.contains("margin-bottom:40pt"), "inherited 2 lines on 20pt grid should be 40pt: {html}");
}

#[test]
fn clipboard_html_uses_grid_pitch_in_table_cell_and_cross_section_selection() {
    let mut table = Table::new(1, 1, 200.0);
    let mut cell_p = Paragraph::with_text("In cell", CharProps::default());
    cell_p.props.space_after_lines = Some(2.0);
    table.rows[0].cells[0].blocks = vec![para_block(cell_p)];

    let mut sec0 = section_with_grid(DocGridType::Lines, 20.0);
    sec0.margin_left = 72.0;
    let mut break_p = Paragraph::with_text("Break", CharProps::default());
    break_p.props.space_after_lines = Some(1.0);
    break_p.section = Some(Box::new(sec0));

    let mut doc = Document::new();
    doc.body = vec![Arc::new(Block::Table(table)), para_block(break_p), para_with_lines("After", None, Some(2.0), None)];
    doc.last_section = section_with_grid(DocGridType::Lines, 15.0);

    // Cross-section selection starting inside a table cell keeps each section's grid pitch.
    let mut s = Session::new(doc.clone());
    s.sel = Selection { anchor: Pos::new(wordcraft_doc::StoryRef::Body, Path(vec![0, 0, 0, 0]), 0), focus: Pos::body(2, "After".len()) };
    let html = copy_html(&mut s);
    let cell = html.find("In cell").unwrap();
    let brk = html.find("Break").unwrap();
    let after = html.find("After").unwrap();
    assert!(html[..cell].contains("margin-bottom:40pt"), "cell paragraph should use 20pt pitch: {html}");
    assert!(html[cell..brk].contains("margin-bottom:20pt"), "break paragraph should use 20pt pitch: {html}");
    assert!(html[brk..after].contains("margin-bottom:30pt"), "after paragraph should use 15pt pitch: {html}");

    // Single-cell copy also uses its section's 20pt grid pitch.
    let mut s2 = Session::new(doc);
    s2.sel = Selection {
        anchor: Pos::new(wordcraft_doc::StoryRef::Body, Path(vec![0, 0, 0, 0]), 0),
        focus: Pos::new(wordcraft_doc::StoryRef::Body, Path(vec![0, 0, 0, 0]), "In cell".len()),
    };
    let cell_html = copy_html(&mut s2);
    assert!(cell_html.contains("margin-bottom:40pt"), "single-cell copy should use 20pt pitch: {cell_html}");
}
