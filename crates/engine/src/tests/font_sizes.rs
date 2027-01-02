//! Relative font sizes keep each selected run's size (#4903).

use serde_json::json;
use wordcraft_doc::{Document, Pos};

use crate::Session;

fn mixed() -> Session {
    let mut doc = Document::from_text("Large heading\nSmall detail");
    for (block, size) in [(0, 20.0), (1, 10.0)] {
        let end = doc.para_at(&Pos::body(block, 0)).unwrap().len();
        doc.format_range(&Pos::body(block, 0), &Pos::body(block, end), &|c| {
            c.size = Some(size);
            c.size_cs = Some(size);
        })
        .unwrap();
    }
    let mut s = Session::new(doc);
    s.run("select.all", &json!({})).unwrap();
    s
}

fn sizes(s: &Session) -> Vec<f32> {
    (0..2)
        .map(|block| {
            let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
            s.doc.styles.resolve_char(p.props.style.as_deref(), p.props_of_char(0)).size
        })
        .collect()
}

#[test]
fn relative_font_sizes_preserve_mixed_runs_and_one_undo() {
    for (command, expected) in [
        ("format.growFont", [22.0, 10.5]),
        ("format.shrinkFont", [18.0, 9.0]),
        ("format.growFont1", [21.0, 11.0]),
        ("format.shrinkFont1", [19.0, 9.0]),
    ] {
        let mut s = mixed();
        let before = s.doc.clone();
        let selection = s.sel.clone();
        let depth = s.undo_depth();
        s.run(command, &json!({})).unwrap();
        assert_eq!(sizes(&s), expected, "{command}");
        assert_eq!(s.sel, selection);
        assert_eq!(s.undo_depth(), depth + 1);
        let after = s.doc.clone();
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc, before);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.doc, after);
    }
}

#[test]
fn relative_font_sizes_resolve_styles_and_preserve_other_properties() {
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::styles::{Style, StyleKind};

    let mut s = mixed();
    let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
    styles.default_chr.size_cs = Some(30.0);
    styles.upsert(Style {
        id: "Large".into(),
        name: "Large".into(),
        based_on: Some("Normal".into()),
        chr: CharProps { size: Some(20.0), bold: Some(true), ..Default::default() },
        ..Default::default()
    });
    styles.upsert(Style {
        id: "Small".into(),
        name: "Small".into(),
        kind: StyleKind::Character,
        chr: CharProps { size: Some(10.0), italic: Some(true), ..Default::default() },
        ..Default::default()
    });
    for block in 0..2 {
        let p = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(block)).unwrap();
        p.props.style = Some(if block == 0 { "Large" } else { "Normal" }.into());
        for c in std::iter::once(&mut p.mark).chain(p.runs.iter_mut().map(|r| &mut r.props)) {
            c.size = None;
            c.size_cs = None;
            if block == 1 {
                c.style = Some("Small".into());
            }
        }
    }
    s.run("format.growFont", &json!({})).unwrap();
    assert_eq!(sizes(&s), [22.0, 10.5]);
    for (block, size) in [(0, 22.0), (1, 10.5)] {
        let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
        assert_eq!(p.mark.size, Some(size));
        for (_, c) in p.run_ranges() {
            assert_eq!((c.size, c.size_cs), (Some(size), Some(size)), "both scripts still get the explicit override");
            let resolved = s.doc.styles.resolve_char(p.props.style.as_deref(), c);
            assert!(if block == 0 { resolved.bold } else { resolved.italic });
        }
    }
}

#[test]
fn relative_font_sizes_change_only_the_selected_unicode_pieces() {
    let mut s = Session::new(Document::from_text("éA中Bz"));
    s.doc.format_range(&Pos::body(0, 2), &Pos::body(0, 3), &|c| c.size = Some(20.0)).unwrap();
    s.doc.format_range(&Pos::body(0, 3), &Pos::body(0, 6), &|c| c.size = Some(10.0)).unwrap();
    let before = s.doc.clone();
    s.run("select.range", &json!({"anchor": Pos::body(0, 2), "focus": Pos::body(0, 6)})).unwrap();
    s.run("format.growFont1", &json!({})).unwrap();
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let original = before.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text, "éA中Bz");
    assert_eq!(p.props_of_char(2).size, Some(21.0));
    assert_eq!(p.props_of_char(3).size, Some(11.0));
    assert_eq!(p.props_of_char(0), original.props_of_char(0));
    assert_eq!(p.props_of_char(6), original.props_of_char(6));
    assert_eq!(p.mark, original.mark, "a partial selection leaves the paragraph mark alone");
}

#[test]
fn relative_font_sizes_keep_the_caret_and_word_targets() {
    let mut s = Session::new(Document::new());
    s.run("format.size", &json!({"size": 10})).unwrap();
    for size in [11.0, 12.0] {
        s.run("format.growFont1", &json!({})).unwrap();
        assert_eq!(s.pending.as_ref().unwrap().size, Some(size));
        assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().mark.size, Some(size));
    }
    s.run("text.insert", &json!({"text": "abcd ef"})).unwrap();
    s.doc.format_range(&Pos::body(0, 0), &Pos::body(0, 2), &|c| c.size = Some(20.0)).unwrap();
    s.doc.format_range(&Pos::body(0, 2), &Pos::body(0, 4), &|c| c.size = Some(10.0)).unwrap();
    s.run("caret.set", &json!({"pos": Pos::body(0, 2)})).unwrap();
    let selection = s.sel.clone();
    s.run("format.growFont1", &json!({})).unwrap();
    assert_eq!(s.sel, selection);
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!((p.props_of_char(0).size, p.props_of_char(2).size, p.props_of_char(5).size), (Some(21.0), Some(11.0), Some(12.0)));
}

#[test]
fn relative_font_sizes_keep_column_cell_and_text_box_targets() {
    use wordcraft_doc::{Path, StoryRef};

    let mut s = super::column_doc();
    super::block(&mut s);
    for (block, size) in [(0, 20.0), (1, 10.0), (2, 14.0)] {
        s.doc.format_range(&Pos::body(block, 0), &Pos::body(block, 6), &|c| c.size = Some(size)).unwrap();
    }
    s.run("format.growFont1", &json!({})).unwrap();
    assert!(s.column_segments().is_some());
    for (block, size) in [(0, 20.0), (1, 10.0), (2, 14.0)] {
        let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
        assert_eq!((p.props_of_char(1).size, p.props_of_char(2).size, p.props_of_char(4).size), (Some(size), Some(size + 1.0), Some(size)));
        assert_eq!(p.mark.size, Some(size));
    }

    let mut s = Session::new(Document::new());
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    let paths = [Path(vec![0, 0, 0, 0]), Path(vec![0, 0, 1, 0])];
    for (path, size) in paths.iter().zip([20.0, 10.0]) {
        s.doc.para_mut(StoryRef::Body, path).unwrap().mark.size = Some(size);
    }
    s.run("table.selectTable", &json!({})).unwrap();
    let _ = s.layout();
    s.run("format.growFont1", &json!({})).unwrap();
    for (path, size) in paths.iter().zip([21.0, 11.0]) {
        assert_eq!(s.doc.para(StoryRef::Body, path).unwrap().mark.size, Some(size), "empty cells retain distinct sizes");
    }
    s.run("format.size", &json!({"size": 16})).unwrap();
    for path in &paths {
        assert_eq!(s.doc.para(StoryRef::Body, path).unwrap().mark.size, Some(16.0), "the last empty cell is selected too");
    }

    let mut s = Session::new(Document::from_text("Body"));
    let id = s.run("insert.textBox", &json!({"text": "AB"})).unwrap()["story"].as_u64().unwrap() as u32;
    let story = StoryRef::Part(id);
    let at = |off| Pos { story, path: Path::top(0), off };
    for (a, b, size) in [(0, 1, 20.0), (1, 2, 10.0)] {
        s.doc.format_range(&at(a), &at(b), &|c| c.size = Some(size)).unwrap();
    }
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, "\u{fffc}".len())})).unwrap();
    let before = s.doc.para_at(&Pos::body(0, 0)).unwrap().clone();
    s.run("format.growFont1", &json!({})).unwrap();
    assert_eq!(*s.doc.para_at(&Pos::body(0, 0)).unwrap(), before);
    let p = s.doc.para(story, &Path::top(0)).unwrap();
    assert_eq!((p.props_of_char(0).size, p.props_of_char(1).size), (Some(21.0), Some(11.0)));
}

#[test]
fn relative_font_sizes_keep_bounds_protection_and_saved_sizes() {
    for (command, values, expected) in [
        ("format.growFont", [72.0, 1638.0], [80.0, 1638.0]),
        ("format.shrinkFont", [1.0, 8.0], [1.0, 1.0]),
        ("format.growFont1", [1.0, 1638.0], [2.0, 1638.0]),
        ("format.shrinkFont1", [1.0, 1638.0], [1.0, 1637.0]),
    ] {
        let mut s = mixed();
        for (block, size) in values.into_iter().enumerate() {
            let end = s.doc.para_at(&Pos::body(block, 0)).unwrap().len();
            s.doc.format_range(&Pos::body(block, 0), &Pos::body(block, end), &|c| c.size = Some(size)).unwrap();
        }
        s.run(command, &json!({})).unwrap();
        assert_eq!(sizes(&s), expected, "{command}");
        let bytes = crate::io::save_bytes("sizes.docx", &s.doc).unwrap();
        let reopened = Session::new(crate::io::open_bytes("sizes.docx", &bytes).unwrap());
        assert_eq!(sizes(&reopened), expected, "saved {command}");
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        let before = s.doc.clone();
        let depth = s.undo_depth();
        assert!(s.run(command, &json!({})).is_err());
        assert_eq!(s.doc, before);
        assert_eq!(s.undo_depth(), depth);
    }
}

#[test]
fn relative_font_sizes_keep_paragraph_mark_link_filtering() {
    let mut s = mixed();
    for (block, style) in [(0, "Hyperlink"), (1, "CustomLink")] {
        let p = s.doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(block)).unwrap();
        p.mark.link = Some("https://example.test/mark".into());
        p.mark.style = Some(style.into());
        p.runs[0].props.link = Some("https://example.test/text".into());
        p.runs[0].props.style = Some("Hyperlink".into());
    }
    s.run("format.growFont", &json!({})).unwrap();
    assert_eq!(sizes(&s), [22.0, 10.5]);
    for block in 0..2 {
        let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
        assert_eq!(p.mark.link, None);
        assert_eq!(p.mark.style.as_deref(), if block == 0 { None } else { Some("CustomLink") });
        assert!(p.run_ranges().all(|(_, c)| c.link.as_deref() == Some("https://example.test/text") && c.style.as_deref() == Some("Hyperlink")));
    }
}

#[test]
fn paragraph_break_selection_reports_its_own_mark_size() {
    let mut s = Session::new(Document::from_text("Before\nMiddle\nAfter"));
    for (block, end, size) in [(0, 6, 12.0), (1, 6, 20.0), (2, 5, 10.0)] {
        s.run("select.range", &json!({"anchor": Pos::body(block, 0), "focus": Pos::body(block, end)})).unwrap();
        s.run("format.size", &json!({"size": size})).unwrap();
        assert_eq!(s.doc.para_at(&Pos::body(block, 0)).unwrap().mark.size, Some(size));
    }
    for (block, size) in [(0, 12.0), (1, 20.0)] {
        let a = Pos::body(block, 6);
        let b = Pos::body(block + 1, 0);
        for (anchor, focus) in [(&a, &b), (&b, &a)] {
            s.run("select.range", &json!({"anchor": anchor, "focus": focus})).unwrap();
            assert_eq!(s.run("format.state", &json!({})).unwrap()["size"], json!(size));
        }
    }
}

#[test]
fn several_selected_paragraph_breaks_report_mixed_mark_sizes() {
    let mut s = Session::new(Document::from_text("Before\n\nAfter"));
    for (block, end, size) in [(0, 6, 12.0), (1, 0, 20.0), (2, 5, 10.0)] {
        s.run("select.range", &json!({"anchor": Pos::body(block, 0), "focus": Pos::body(block, end)})).unwrap();
        s.run("format.size", &json!({"size": size})).unwrap();
    }
    s.run("select.range", &json!({"anchor": Pos::body(0, 6), "focus": Pos::body(2, 0)})).unwrap();
    assert!(s.run("format.state", &json!({})).unwrap()["size"].is_null());
}

/// Only the break after "First" is selected. An empty paragraph after it has a
/// break of its own, outside the selection (#12532).
fn resize_break(text: &str, backwards: bool) {
    let mut s = Session::new(Document::from_text(text));
    s.run("select.all", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 12})).unwrap();
    if text.ends_with('\n') {
        assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().mark.size, Some(12.0), "Select All includes the final mark");
    }
    let a = Pos::body(0, "First".len());
    let b = Pos::body(1, 0);
    let (anchor, focus) = if backwards { (&b, &a) } else { (&a, &b) };
    s.run("select.range", &json!({"anchor": anchor, "focus": focus})).unwrap();
    let before = s.doc.clone();
    let selected = s.sel.clone();
    assert_eq!(s.run("format.state", &json!({})).unwrap()["size"], json!(12.0));
    for (command, args, expected) in [("format.size", json!({"size": 16}), 16.0_f32), ("format.growFont", json!({}), 18.0)] {
        let depth = s.undo_depth();
        s.run(command, &args).unwrap();
        assert_eq!(s.sel, selected);
        assert_eq!(s.doc.para_at(&b).unwrap().mark, before.para_at(&b).unwrap().mark, "the next mark after {command}");
        assert_eq!(s.run("format.state", &json!({})).unwrap()["size"], json!(expected), "{command}");
        let mark = &s.doc.para_at(&a).unwrap().mark;
        assert_eq!((mark.size, mark.size_cs), (Some(expected), Some(expected)));
        assert_eq!(s.undo_depth(), depth + 1);
        for block in 0..s.doc.body.len() {
            let at = Pos::body(block, 0);
            assert_eq!(s.doc.para_at(&at).unwrap().runs, before.para_at(&at).unwrap().runs, "text in paragraph {block}");
        }
    }
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.run("format.state", &json!({})).unwrap()["size"], json!(16.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
}

#[test]
fn resizing_a_selected_break_leaves_both_words_alone() {
    resize_break("First\nSecond", false);
}

#[test]
fn resizing_a_selected_break_leaves_the_following_empty_paragraph_alone() {
    resize_break("First\n\nSecond", true);
    resize_break("First\n", true);
}

#[test]
fn resizing_a_selected_break_range_steps_each_mark_from_its_own_size() {
    let mut doc = Document::from_text("First\n\n\nSecond");
    for (block, size) in [(0, 16.0), (1, 20.0), (2, 12.0)] {
        let at = Pos::body(block, 0);
        doc.para_mut(at.story, &at.path).unwrap().mark.size = Some(size);
    }
    let mut s = Session::new(doc);
    // The first two breaks are selected. The third is the empty paragraph at the endpoint.
    s.run("select.range", &json!({"anchor": Pos::body(0, 5), "focus": Pos::body(2, 0)})).unwrap();
    let middle = Pos::body(1, 0);
    let height = s.layout().caret(&middle).unwrap().height;
    s.run("format.growFont", &json!({})).unwrap();
    let marks = [0, 1, 2].map(|block| s.doc.para_at(&Pos::body(block, 0)).unwrap().mark.size);
    assert_eq!(marks, [Some(18.0), Some(22.0), Some(12.0)]);
    assert!(s.layout().caret(&middle).unwrap().height > height, "the selected empty line should grow");
}

#[test]
fn formatting_a_table_resets_the_last_empty_cell_too() {
    use wordcraft_doc::{Path, StoryRef};

    let mut s = Session::new(Document::new());
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    s.run("table.selectTable", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 16})).unwrap();
    s.run("format.resetChar", &json!({})).unwrap();
    for col in 0..2 {
        let p = s.doc.para(StoryRef::Body, &Path(vec![0, 0, col, 0])).unwrap();
        assert_eq!(p.mark.size, None, "cell {col}");
    }
}

#[test]
fn formatting_a_table_row_from_above_includes_its_last_empty_cell() {
    use wordcraft_doc::{Path, StoryRef};

    let mut s = Session::new(Document::from_text("Above\n"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("caret.down", &json!({"extend": true})).unwrap();
    assert_eq!(s.sel.focus.path, Path(vec![1, 0, 1, 0]));
    let mark = |s: &Session, row| s.doc.para(StoryRef::Body, &Path(vec![1, row, 1, 0])).unwrap().mark.size;
    let below = mark(&s, 1);
    s.run("format.size", &json!({"size": 16})).unwrap();
    assert_eq!(mark(&s, 0), Some(16.0));
    assert_eq!(mark(&s, 1), below);
}

#[test]
fn the_size_state_includes_the_selected_paragraph_marks() {
    let mut doc = Document::from_text("First\nSecond");
    let at = Pos::body(0, 0);
    doc.para_mut(at.story, &at.path).unwrap().mark.size = Some(20.0);
    let mut s = Session::new(doc);
    s.run("select.range", &json!({"anchor": Pos::body(0, 1), "focus": Pos::body(1, 0)})).unwrap();
    assert!(s.run("format.state", &json!({})).unwrap()["size"].is_null(), "text 12 and break 20 are mixed");
    s.run("format.growFont", &json!({})).unwrap();
    assert!(s.run("format.state", &json!({})).unwrap()["size"].is_null(), "text 14 and break 22 are mixed");
    assert_eq!(s.doc.para_at(&at).unwrap().mark.size, Some(22.0));
}

#[test]
fn the_size_state_of_select_all_includes_the_final_empty_mark() {
    let mut doc = Document::from_text("First\n");
    let at = Pos::body(1, 0);
    doc.para_mut(at.story, &at.path).unwrap().mark.size = Some(20.0);
    let mut s = Session::new(doc);
    s.run("select.all", &json!({})).unwrap();
    assert!(s.run("format.state", &json!({})).unwrap()["size"].is_null());
    s.run("format.size", &json!({"size": 16})).unwrap();
    assert_eq!(s.run("format.state", &json!({})).unwrap()["size"], json!(16.0));
}

#[test]
fn full_paragraph_text_and_caret_state_ignore_unselected_trailing_mark() {
    // A non-empty paragraph whose text run is bold/16pt while its uncrossed trailing paragraph mark
    // still has default formatting (e.g. Markdown `**Example**` import).
    let mut doc = Document::from_text("Example");
    let at = Pos::body(0, 0);
    doc.para_mut(at.story, &at.path)
        .unwrap()
        .format(0, "Example".len(), &|c| {
            c.bold = Some(true);
            c.size = Some(16.0);
        })
        .unwrap();
    let mut s = Session::new(doc);

    // Selecting the paragraph's text (0..7) does not cross a break, so the trailing mark must not
    // clear bold or mix the size.
    s.run("select.text", &json!({"text": "Example"})).unwrap();
    let st = s.run("format.state", &json!({})).unwrap();
    assert_eq!(st["bold"], json!(true));
    assert_eq!(st["size"], json!(16.0));

    // A collapsed caret inside the one-word paragraph widens to 0..7 and must report the same.
    s.run("select.range", &json!({"anchor": Pos::body(0, 3), "focus": Pos::body(0, 3)})).unwrap();
    let st = s.run("format.state", &json!({})).unwrap();
    assert_eq!(st["bold"], json!(true));
    assert_eq!(st["size"], json!(16.0));

    // A collapsed caret without selection and with pending formatting reports the pending state.
    let mut empty = Session::new(Document::new());
    empty.run("format.bold", &json!({})).unwrap();
    assert_eq!(empty.run("format.state", &json!({})).unwrap()["bold"], json!(true));
}
