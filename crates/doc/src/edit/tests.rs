use super::*;
use crate::{StoryRef, Table};

fn doc(lines: &[&str]) -> Document {
    Document::from_text(&lines.join("\n"))
}

/// Paths between two positions are those of all the story's paragraphs between them.
#[test]
fn paths_between_matches_every_path_filtered() {
    let mut d = doc(&["a", "b", "c", "d", "e"]);
    let mut inner = Table::new(2, 2, 100.0);
    inner.rows[1].cells[0].blocks.push(crate::para_block(crate::Paragraph::new()));
    let mut t = Table::new(3, 2, 200.0);
    t.rows[1].cells[1].blocks.insert(0, Arc::new(Block::Table(inner)));
    d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(t)).unwrap();
    d.insert_block(StoryRef::Body, &Path::top(4), Block::Table(Table::new(1, 3, 200.0))).unwrap();
    let all = d.para_paths(StoryRef::Body);
    for a in &all {
        for b in &all {
            let (pa, pb) = (Pos { story: StoryRef::Body, path: a.clone(), off: 0 }, Pos { story: StoryRef::Body, path: b.clone(), off: 0 });
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            let want: Vec<Path> = all.iter().filter(|p| *p >= lo && *p <= hi).cloned().collect();
            assert_eq!(d.paths_between(&pa, &pb), want, "{a:?} {b:?}");
        }
    }
}

#[test]
fn split_and_join() {
    let mut d = doc(&["Hello world"]);
    let p = d.split_paragraph(&Pos::body(0, 5)).unwrap();
    assert_eq!(p, Pos::body(1, 0));
    assert_eq!(d.plain_text(StoryRef::Body), "Hello\n world");
    let at = d.delete_range(&Pos::body(0, 5), &Pos::body(1, 0)).unwrap();
    assert_eq!(at, Pos::body(0, 5));
    assert_eq!(d.plain_text(StoryRef::Body), "Hello world");
}

#[test]
fn delete_range_with_bad_end_leaves_document_unchanged() {
    let mut d = doc(&["one", "two", "three"]);
    let before = d.plain_text(StoryRef::Body);
    // Missing paragraph as the second end.
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(9, 0)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
    // Offset past the end of the second paragraph.
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(1, 99)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
    // Offset inside a multi-byte character.
    let mut d = doc(&["abc", "\u{e9}x"]);
    assert!(d.delete_range(&Pos::body(0, 1), &Pos::body(1, 1)).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), "abc\n\u{e9}x");
    // Range entering a table with a bad offset at its start: the cell text stays.
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(2, 1, 200.0))).unwrap();
    d.insert_text(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }, "x", &CharProps::default()).unwrap();
    let before = d.plain_text(StoryRef::Body);
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 1, 0, 0]), off: 0 };
    assert!(d.delete_range(&Pos::body(0, 99), &cell).is_err());
    assert_eq!(d.plain_text(StoryRef::Body), before);
}

#[test]
fn delete_multi() {
    let mut d = doc(&["one", "two", "three"]);
    d.delete_range(&Pos::body(2, 2), &Pos::body(0, 1)).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "oree");
    assert_eq!(d.body.len(), 1);
}

/// #2127: a range over two section breaks joins three sections into the last; the headers
/// and footers it showed by linking to earlier ones stay, each from the nearest section that
/// named it, as they resolved before the delete.
#[test]
fn delete_over_two_section_breaks_keeps_the_linked_headers() {
    let mut d = doc(&["A", "B", "C"]);
    let set = |default| crate::section::HeaderSet { default: Some(default), ..Default::default() };
    let s1 = crate::section::SectionProps { headers: set(1), footers: set(5), ..Default::default() };
    let s2 = crate::section::SectionProps { headers: set(2), ..Default::default() };
    let s3 = crate::section::SectionProps { margin_left: 99.0, ..Default::default() };
    for (i, s) in [(0, s1), (1, s2), (2, s3.clone())] {
        if let Some(Block::Para(p)) = d.body.get_mut(i).map(Arc::make_mut) {
            p.section = Some(Box::new(s));
        }
    }
    assert_eq!(d.sections().len(), 4);
    d.delete_range(&Pos::body(0, 1), &Pos::body(2, 0)).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "AC");
    let sections = d.sections();
    assert_eq!(sections.len(), 2);
    assert_eq!(*sections[0].1, crate::section::SectionProps { headers: set(2), footers: set(5), ..s3 });
}

#[test]
fn format_across() {
    let mut d = doc(&["abc", "def"]);
    d.format_range(&Pos::body(0, 1), &Pos::body(1, 2), &|c| c.bold = Some(true)).unwrap();
    let p0 = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p0.props_of_char(0).bold, None);
    assert_eq!(p0.props_of_char(1).bold, Some(true));
    let p1 = d.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert_eq!(p1.props_of_char(1).bold, Some(true));
    assert_eq!(p1.props_of_char(2).bold, None);
}

#[test]
fn copy_paste_round_trip() {
    let mut d = doc(&["alpha", "beta", "gamma"]);
    let f = d.copy_range(&Pos::body(0, 2), &Pos::body(2, 3));
    assert_eq!(f.plain_text(), "pha\nbeta\ngam");
    let end = d.insert_fragment(&Pos::body(2, 5), &f).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "alpha\nbeta\ngammapha\nbeta\ngam");
    assert_eq!(end, Pos::body(4, 3));
    let one = Fragment::from_text("XY");
    let e = d.insert_fragment(&Pos::body(0, 0), &one).unwrap();
    assert_eq!(e, Pos::body(0, 2));
    assert!(d.plain_text(StoryRef::Body).starts_with("XYalpha"));
}

/// `range_text` gives the first characters of a copied range's plain text, U+FFFC left out, and
/// says when there is more: multibyte text, an object's text, a table with empty paragraphs at
/// the end of a cell and a table nested in a cell, for every pair of positions in one block list
/// and several limits. Positions in different block lists give `None`.
#[test]
fn range_text_is_the_start_of_the_copied_text() {
    let mut d = doc(&["añ😀b", "", "zé"]);
    let field = InlineObject::Field { instr: "AUTHOR".into(), result: "Ünï".into(), locked: false, dirty: false, code: false, form: String::new() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().insert_object(1, field, &CharProps::default()).unwrap();
    let mut inner = Table::new(1, 2, 100.0);
    inner.rows[0].cells[1].blocks = vec![crate::para_block(Paragraph::with_text("in", CharProps::default()))];
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![
        crate::para_block(Paragraph::with_text("c😀", CharProps::default())),
        crate::para_block(Paragraph::new()),
        crate::para_block(Paragraph::new()),
    ];
    t.rows[1].cells[1].blocks.insert(0, Arc::new(Block::Table(inner)));
    t.rows[1].cells[1].blocks.push(crate::para_block(Paragraph::with_text("d", CharProps::default())));
    d.insert_block(StoryRef::Body, &Path::top(2), Block::Table(t)).unwrap();
    assert_range_text_is_the_copied_text(&d);
    // A range holding only a text box gives the box's text, as its copy does; body text next to
    // a box gives the body text.
    let mut d = doc(&["", "x"]);
    text_box(&mut d, &Pos::body(0, 0), "Bøx one");
    text_box(&mut d, &Pos::body(1, 1), "Box two");
    assert_eq!(d.range_text(&Pos::body(0, 0), &Pos::body(0, 3), 3), Some(("Bøx".into(), true)));
    assert_eq!(d.range_text(&Pos::body(1, 0), &Pos::body(1, 4), 9), Some(("x".into(), false)));
    assert_range_text_is_the_copied_text(&d);
    // A box longer than a range field's 2000-character limit gives its first 2000 characters.
    let mut d = doc(&[""]);
    text_box(&mut d, &Pos::body(0, 0), &"b".repeat(2500));
    assert_eq!(d.range_text(&Pos::body(0, 0), &Pos::body(0, 3), 2000), Some(("b".repeat(2000), true)));
    // More spaces than the limit before a box still give the box's text; real text after them
    // gives the body's.
    let mut d = doc(&["   ", "  y"]);
    text_box(&mut d, &Pos::body(0, 3), "Box");
    text_box(&mut d, &Pos::body(1, 3), "Other");
    assert_eq!(d.range_text(&Pos::body(0, 0), &Pos::body(0, 6), 2), Some(("Bo".into(), true)));
    assert_eq!(d.range_text(&Pos::body(1, 0), &Pos::body(1, 6), 1), Some((" ".into(), true)));
    assert_range_text_is_the_copied_text(&d);
    // A box whose only text is a field result of U+FFFC still counts as a box with text.
    let mut d = doc(&[""]);
    let mut p = Paragraph::new();
    let obj =
        InlineObject::Field { instr: "AUTHOR".into(), result: "\u{FFFC}".into(), locked: false, dirty: false, code: false, form: String::new() };
    p.insert_object(0, obj, &CharProps::default()).unwrap();
    let mut cell = Table::new(1, 1, 100.0);
    cell.rows[0].cells[0].blocks = vec![para_block(p.clone())];
    let id = d.add_part(PartKind::TextBox, vec![para_block(p)]);
    d.insert_object(&Pos::body(0, 0), box_shape(Some(id)), &CharProps::default()).unwrap();
    // The same in a one-cell table.
    let id = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Table(cell))]);
    d.insert_object(&Pos::body(0, 3), box_shape(Some(id)), &CharProps::default()).unwrap();
    // A one-cell table holding only a soft line break has no text: the cell drops it.
    let mut soft = Table::new(1, 1, 100.0);
    soft.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("\n", CharProps::default()))];
    let id = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Table(soft))]);
    d.insert_object(&Pos::body(0, 6), box_shape(Some(id)), &CharProps::default()).unwrap();
    // So has a one-cell table holding an empty two-row table: the cell drops its row breaks.
    let mut outer = Table::new(1, 1, 100.0);
    outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(Table::new(2, 1, 50.0)))];
    let id = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Table(outer))]);
    d.insert_object(&Pos::body(0, 9), box_shape(Some(id)), &CharProps::default()).unwrap();
    text_box(&mut d, &Pos::body(0, 12), "abc");
    assert_eq!(d.range_text(&Pos::body(0, 0), &Pos::body(0, 15), 9), Some(("\n\nabc".into(), false)));
    assert_range_text_is_the_copied_text(&d);
}

fn assert_range_text_is_the_copied_text(d: &Document) {
    let mut at = Vec::new();
    for path in d.para_paths(StoryRef::Body) {
        let text = d.para(StoryRef::Body, &path).unwrap().text.clone();
        for (off, _) in text.char_indices().chain([(text.len(), ' ')]) {
            at.push(Pos { story: StoryRef::Body, path: path.clone(), off });
        }
    }
    for a in &at {
        for b in &at {
            if a.path.parent() != b.path.parent() {
                assert_eq!(d.range_text(a, b, 5), None, "{a:?} {b:?}");
                continue;
            }
            let full: String = d.copy_range(a, b).plain_text().chars().filter(|c| *c != crate::para::OBJ).collect();
            let n = full.chars().count();
            for max in [0, 1, 2, 5, n.saturating_sub(1), n, n + 1] {
                let want: String = full.chars().take(max).collect();
                assert_eq!(d.range_text(a, b, max), Some((want, n > max)), "{a:?} {b:?} {max}");
            }
        }
    }
}

/// `range_text` stops reading at its limit: a range 8x as long costs no more.
#[test]
fn range_text_reads_no_further_than_its_limit() {
    let cost = |n: usize| {
        let d = doc(&[&"é".repeat(n), "tail"]);
        let (a, b) = (Pos::body(0, 0), Pos::body(1, 4));
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&a, &b, 2000).unwrap_or_default());
        assert_eq!((got.0.chars().count(), got.0.len(), got.1), (2000, 4000, true));
        steps
    };
    assert_eq!(cost(80_000), cost(10_000));
    // So does a range of spaces in a document without text boxes.
    let space_cost = |n: usize| {
        let d = doc(&[&" ".repeat(n)]);
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, n), 2000).unwrap_or_default());
        assert_eq!((got.0.chars().count(), got.1), (2000, true));
        steps
    };
    assert_eq!(space_cost(80_000), space_cost(10_000));
    // So does a range holding only a text box, read from the box.
    let box_cost = |n: usize| {
        let mut d = doc(&[""]);
        text_box(&mut d, &Pos::body(0, 0), &"é".repeat(n));
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, 3), 2000).unwrap_or_default());
        assert_eq!((got.0.chars().count(), got.1), (2000, true));
        steps
    };
    assert_eq!(box_cost(80_000), box_cost(10_000));

    let unrelated_box_cost = |len: usize| {
        let mut d = doc(&[&" ".repeat(len), ""]);
        text_box(&mut d, &Pos::body(1, 0), "Elsewhere");
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, len), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(unrelated_box_cost(80_000), unrelated_box_cost(10_000));

    let box_after_range_cost = |tail: usize| {
        let mut d = doc(&[&format!("{}{}", " ".repeat(10_000), "x".repeat(tail)), ""]);
        text_box(&mut d, &Pos::body(0, 10_000 + tail), "Elsewhere");
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, 10_000), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    // A text box after the range in the same paragraph has the range read once more, and
    // nothing after it.
    assert_eq!(box_after_range_cost(80_000), box_after_range_cost(10_000));
    assert!(box_after_range_cost(10_000) <= unrelated_box_cost(10_000) + 10_100);

    // Real text in that paragraph ends the look for a text box: the text after it is not read.
    let text_then_box_cost = |tail: usize| {
        let mut d = doc(&[&format!("{}x{}", " ".repeat(10_000), "y".repeat(tail)), ""]);
        text_box(&mut d, &Pos::body(0, 10_001 + tail), "Elsewhere");
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, 10_001 + tail), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(text_then_box_cost(80_000), text_then_box_cost(10_000));

    // A paragraph in the range with no text box is not read while looking for one.
    let box_free_para_cost = |len: usize| {
        let mut d = doc(&[&" ".repeat(10_000), &" ".repeat(len), ""]);
        text_box(&mut d, &Pos::body(2, 0), "Elsewhere");
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(2, 0), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(box_free_para_cost(80_000), box_free_para_cost(3000));

    // A caller that already knows whether the document has text boxes does not have every part
    // visited again for each range; with no text boxes, nothing past the cap is walked.
    let unrelated_parts_cost = |parts: u32, paras: usize| {
        let mut lines = vec![" ".repeat(10_000)];
        lines.extend((0..paras).map(|_| " ".to_string()));
        let mut d = doc(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        for id in 0..parts {
            d.parts.insert(id, Part { kind: PartKind::Header, ..Part::default() });
        }
        let end = if paras == 0 { Pos::body(0, 10_000) } else { Pos::body(paras, 1) };
        crate::work::count(|| {
            for _ in 0..8 {
                assert_eq!(d.range_text_with_hints(&Pos::body(0, 0), &end, 2000, None, Some(false), None), Some((" ".repeat(2000), true)));
            }
            assert_eq!(d.range_text(&Pos::body(0, 0), &end, 2000), Some((" ".repeat(2000), true)));
        })
    };
    assert_eq!(unrelated_parts_cost(10_000, 0), unrelated_parts_cost(0, 0) + 10_000);
    assert_eq!(unrelated_parts_cost(0, 10_000), unrelated_parts_cost(0, 10));

    // An object index hint past the paragraph's objects is ignored.
    let mut d = doc(&["ab"]);
    text_box(&mut d, &Pos::body(0, 1), "Box");
    let end = Pos::body(0, 100);
    assert_eq!(d.range_text_with_hints(&Pos::body(0, 0), &end, 2000, Some(usize::MAX), None, None), d.range_text(&Pos::body(0, 0), &end, 2000));
    // So is one given for a start inside an object marker, which moves back to the marker.
    let mut d = doc(&[""]);
    let props = CharProps::default();
    for (at, result) in [(0, "First"), (OBJ.len_utf8(), "Second")] {
        let field =
            InlineObject::Field { instr: "AUTHOR".into(), result: result.into(), locked: false, dirty: false, code: false, form: String::new() };
        d.insert_object(&Pos::body(0, at), field, &props).unwrap();
    }
    let end = Pos::body(0, OBJ.len_utf8());
    assert!(d.range_text(&Pos::body(0, 1), &end, 2000).is_some_and(|(t, _)| t.contains("First") && !t.contains("Second")));
    assert_eq!(d.range_text_with_hints(&Pos::body(0, 1), &end, 2000, Some(1), None, None), d.range_text(&Pos::body(0, 1), &end, 2000));

    let text_after_cap_cost = |tail: usize| {
        let body = format!("{}x{}", " ".repeat(2000), "y".repeat(tail));
        let mut d = doc(&[&body, ""]);
        let field = InlineObject::Field { instr: "AUTHOR".into(), result: " ".into(), locked: false, dirty: false, code: false, form: String::new() };
        d.insert_object(&Pos::body(0, 0), field, &CharProps::default()).unwrap();
        text_box(&mut d, &Pos::body(1, 0), "Elsewhere");
        let end = Pos::body(0, d.para_at(&Pos::body(0, 0)).unwrap().len());
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &end, 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(text_after_cap_cost(80_000), text_after_cap_cost(10_000));

    let text_before_object_cost = |len: usize, paragraphs: usize, text: &str| {
        let mut lines = vec![" ".repeat(3000), text.into(), " ".repeat(len)];
        lines.extend((0..paragraphs).map(|_| String::new()));
        lines.push(String::new());
        let mut d = doc(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        let field = InlineObject::Field { instr: "AUTHOR".into(), result: " ".into(), locked: false, dirty: false, code: false, form: String::new() };
        d.insert_object(&Pos::body(2, len), field, &CharProps::default()).unwrap();
        text_box(&mut d, &Pos::body(3 + paragraphs, 0), "Box");
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(3 + paragraphs, 3), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    for text in ["x", " x"] {
        assert_eq!(text_before_object_cost(80_000, 8192, text), text_before_object_cost(10_000, 1024, text));
    }

    let short = doc(&["abc"]);
    assert_eq!(short.range_text(&Pos::body(0, 0), &Pos::body(0, 10), 2000), Some(("abc".into(), false)));

    let no_box_cost = |with_field: bool| {
        let mut d = doc(&[&" ".repeat(80_000)]);
        if with_field {
            let field =
                InlineObject::Field { instr: "AUTHOR".into(), result: "A".into(), locked: false, dirty: false, code: false, form: String::new() };
            d.insert_object(&Pos::body(0, 80_000), field, &CharProps::default()).unwrap();
        }
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, 80_000), 2000).unwrap_or_default());
        assert_eq!(got, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(no_box_cost(true), no_box_cost(false));

    let late_cost = |prefix_len: usize, text: &str| {
        let prefix = "\u{e9}".repeat(prefix_len);
        let d = doc(&[&format!("{prefix}{text}")]);
        let (a, b) = (Pos::body(0, prefix.len()), Pos::body(0, prefix.len() + text.len()));
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&a, &b, 2000).unwrap_or_default());
        assert_eq!(got, (text.chars().take(2000).collect(), text.chars().count() > 2000));
        steps
    };
    for text in ["\u{e9}".repeat(4000), " ".repeat(32)] {
        assert_eq!(late_cost(80_000, &text), late_cost(0, &text));
    }

    let late_object_cost = |prefix_len: usize, tail_len: usize, result: &str| {
        let prefix = "\u{e9}".repeat(prefix_len);
        let mut d = doc(&[&prefix]);
        let props = CharProps::default();
        let field = |result: &str| InlineObject::Field {
            instr: "AUTHOR".into(),
            result: result.into(),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        d.insert_object(&Pos::body(0, 0), field("Before"), &props).unwrap();
        let marker = prefix.len() + OBJ.len_utf8();
        d.insert_object(&Pos::body(0, marker), InlineObject::FieldStart { instr: "AUTHOR".into(), locked: false, dirty: false }, &props).unwrap();
        let start = marker + OBJ.len_utf8();
        d.insert_object(&Pos::body(0, start), field(result), &props).unwrap();
        let end = start + OBJ.len_utf8();
        d.insert_object(&Pos::body(0, end), InlineObject::FieldEnd, &props).unwrap();
        let after = end + OBJ.len_utf8();
        d.insert_object(&Pos::body(0, after), field("After"), &props).unwrap();
        d.insert_text(&Pos::body(0, after + OBJ.len_utf8()), &"x".repeat(tail_len), &props).unwrap();
        let ranges = d.field_ranges(StoryRef::Body);
        let range = &ranges[0];
        assert_eq!(ranges.len(), 1);
        assert_eq!(range.start.off, marker);
        assert_eq!(range.end.off, end);
        assert_eq!(range.start_object, 1);
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| {
            got = d.range_text_with_hints(&Pos::body(0, start), &range.end, 2000, Some(range.start_object + 1), None, None).unwrap_or_default();
        });
        assert_eq!(got, (result.chars().take(2000).collect(), result.chars().count() > 2000));
        assert_eq!(Some(got), d.range_text(&Pos::body(0, start), &range.end, 2000));
        steps
    };
    for result in ["\u{e9}".repeat(4000), " ".repeat(32)] {
        let cost = late_object_cost(0, 0, &result);
        assert_eq!(late_object_cost(80_000, 0, &result), cost);
        assert_eq!(late_object_cost(80_000, 80_000, &result), cost);
    }

    let trailing_table_cost = |with_table: bool, in_table: bool| {
        let mut d = doc(&[""]);
        let at = if in_table {
            d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(Table::new(1, 1, 100.0))).unwrap();
            Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 }
        } else {
            Pos::body(0, 0)
        };
        text_box(&mut d, &at, &"x".repeat(4000));
        let after_box = Pos { off: 3, ..at };
        d.insert_text(&after_box, &"x".repeat(3000), &CharProps::default()).unwrap();
        if with_table {
            let mut table = Table::new(1, 1, 100.0);
            table.rows[0].cells[0].blocks = (0..10_000).map(|_| para_block(Paragraph::new())).collect();
            if in_table {
                let outer = d.table_mut(StoryRef::Body, &Path::top(0)).unwrap();
                outer.rows[0].cells[0].blocks.push(Arc::new(Block::Table(table)));
            } else {
                d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(table)).unwrap();
            }
        }
        let end = Pos::body(d.body.len() - 1, if !in_table && !with_table { 3003 } else { 0 });
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &end, 2000).unwrap_or_default());
        assert_eq!(got, ("x".repeat(2000), true));
        let mut visited = 0;
        d.each_para_in_range(&Pos::body(0, 0), &end, &mut |_, _, _, _, _| {
            visited += 1;
            false
        });
        assert_eq!(visited, 1);
        steps
    };
    for in_table in [false, true] {
        assert_eq!(trailing_table_cost(true, in_table), trailing_table_cost(false, in_table));
    }

    let box_trailing_table_cost = |with_table: bool| {
        let mut d = doc(&[""]);
        let id = text_box(&mut d, &Pos::body(0, 0), &"x".repeat(4000));
        if with_table {
            let mut table = Table::new(1, 1, 100.0);
            table.rows[0].cells[0].blocks = (0..10_000).map(|_| para_block(Paragraph::new())).collect();
            d.parts.get_mut(&id).unwrap().blocks.push(Arc::new(Block::Table(table)));
        }
        let mut got = (String::new(), false);
        let steps = crate::work::count(|| got = d.range_text(&Pos::body(0, 0), &Pos::body(0, 3), 2000).unwrap_or_default());
        assert_eq!(got, ("x".repeat(2000), true));
        steps
    };
    assert_eq!(box_trailing_table_cost(true), box_trailing_table_cost(false));
}

#[test]
fn range_text_bounds_box_probes_at_field_end_objects() {
    let cost = |spaces: usize, multiple_paragraphs: bool| {
        let mut d = doc(&[""]);
        let props = CharProps::default();
        let mut p = Paragraph::new();
        for _ in 0..8 {
            p.insert_object(p.len(), InlineObject::FieldStart { instr: "TOC".into(), locked: false, dirty: false }, &props).unwrap();
        }
        if multiple_paragraphs {
            d.body[0] = para_block(p);
            p = Paragraph::new();
        }
        p.insert_text(p.len(), &" ".repeat(spaces), &props).unwrap();
        for _ in 0..8 {
            p.insert_object(p.len(), InlineObject::FieldEnd, &props).unwrap();
        }
        let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Outside", props.clone()))]);
        p.insert_object(p.len(), box_shape(Some(id)), &props).unwrap();
        if multiple_paragraphs {
            d.body.push(para_block(p));
        } else {
            d.body[0] = para_block(p);
        }
        let mut hints = RangeTextHints { text_boxes: Some(true), ..Default::default() };
        let ranges = d.field_ranges(StoryRef::Body);
        assert_eq!(ranges.len(), 8);
        crate::work::count(|| {
            for range in &ranges {
                let from = Pos { off: range.start.off + OBJ.len_utf8(), ..range.start.clone() };
                hints.start_object = Some(range.start_object + 1);
                hints.end_object = Some(range.end_object);
                let prefix = if multiple_paragraphs { format!("\n{}", " ".repeat(1999)) } else { " ".repeat(2000) };
                assert_eq!(d.range_text_with_cache(&from, &range.end, 2000, &mut hints), Some((prefix, true)));
            }
        })
    };
    for multiple_paragraphs in [false, true] {
        assert_eq!(cost(24_000, multiple_paragraphs), cost(3000, multiple_paragraphs));
    }
}

#[test]
fn range_text_work_does_not_grow_with_objects_outside_fields() {
    let cost = |outside: usize, inside_box: bool| {
        let mut d = doc(&[""]);
        let props = CharProps::default();
        let field =
            InlineObject::Field { instr: "AUTHOR".into(), result: "Outside".into(), locked: false, dirty: false, code: false, form: String::new() };
        let mut at = 0;
        for _ in 0..outside {
            d.insert_object(&Pos::body(0, at), field.clone(), &props).unwrap();
            at += OBJ.len_utf8();
        }
        for _ in 0..8 {
            d.insert_object(&Pos::body(0, at), InlineObject::FieldStart { instr: "TOC".into(), locked: false, dirty: false }, &props).unwrap();
            at += OBJ.len_utf8();
            d.insert_text(&Pos::body(0, at), &" ".repeat(3000), &props).unwrap();
            at += 3000;
            if inside_box {
                text_box(&mut d, &Pos::body(0, at), "Inside");
                at += OBJ.len_utf8();
            }
            d.insert_object(&Pos::body(0, at), InlineObject::FieldEnd, &props).unwrap();
            at += OBJ.len_utf8();
        }
        for _ in 0..outside {
            d.insert_object(&Pos::body(0, at), field.clone(), &props).unwrap();
            at += OBJ.len_utf8();
        }
        text_box(&mut d, &Pos::body(0, at), "Outside");
        let ranges = d.field_ranges(StoryRef::Body);
        assert_eq!(ranges.len(), 8);
        let want = if inside_box { ("Inside".into(), false) } else { (" ".repeat(2000), true) };
        crate::work::count(|| {
            for range in &ranges {
                let from = Pos { off: range.start.off + OBJ.len_utf8(), ..range.start.clone() };
                assert_eq!(d.range_text_with_hints(&from, &range.end, 2000, Some(range.start_object + 1), Some(true), None), Some(want.clone()));
            }
        })
    };
    for inside_box in [false, true] {
        assert_eq!(cost(8192, inside_box), cost(4096, inside_box));
    }
}

/// Spaces in a paragraph whose objects hold no text box cost the same however many there are,
/// with few or many objects outside the range and a text box elsewhere in the document.
#[test]
fn range_text_skips_spaces_in_a_paragraph_without_boxes() {
    let cost = |n: usize, outside: usize| {
        let mut d = doc(&["", "after"]);
        let props = CharProps::default();
        let field =
            InlineObject::Field { instr: "AUTHOR".into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() };
        d.insert_object(&Pos::body(0, 0), field.clone(), &props).unwrap();
        d.insert_text(&Pos::body(0, OBJ.len_utf8()), &" ".repeat(n), &props).unwrap();
        for i in 0..outside {
            d.insert_object(&Pos::body(0, OBJ.len_utf8() * (1 + i) + n), field.clone(), &props).unwrap();
        }
        text_box(&mut d, &Pos::body(1, 5), "Elsewhere");
        let end = Pos::body(0, OBJ.len_utf8() + n);
        let steps = crate::work::count(|| assert_eq!(d.range_text(&Pos::body(0, 0), &end, 2000), Some((" ".repeat(2000), true))));
        assert!(steps < n as u64, "{steps} steps examined a range of {n} spaces");
        steps
    };
    for outside in [0, 100] {
        assert_eq!(cost(24_000, outside), cost(3000, outside));
    }
}

#[test]
fn range_text_stops_at_visible_field_overflow_before_a_text_box() {
    let cost = |suffix: usize| {
        let mut d = doc(&[""]);
        let props = CharProps::default();
        let field = InlineObject::Field {
            instr: "AUTHOR".into(),
            result: format!("{}x", " ".repeat(2000)),
            locked: false,
            dirty: false,
            code: false,
            form: String::new(),
        };
        let mut p = Paragraph::new();
        p.insert_object(0, field, &props).unwrap();
        p.insert_text(p.len(), &" ".repeat(suffix), &props).unwrap();
        let box_at = Pos::body(0, p.len());
        d.body[0] = para_block(p);
        text_box(&mut d, &box_at, "Box");
        let from = Pos::body(0, 0);
        let end = Pos::body(0, box_at.off + OBJ.len_utf8());
        let full = d.copy_range(&from, &end).plain_text();
        let want = (full.chars().take(2000).collect(), full.chars().count() > 2000);
        assert_eq!(want, (" ".repeat(2000), true));
        crate::work::count(|| assert_eq!(d.range_text(&from, &end, 2000), Some(want.clone())))
    };
    assert_eq!(cost(24_000), cost(3000));
}

#[test]
fn range_text_bounds_empty_object_suffix_and_whitespace_objects() {
    let cost = |spaces: usize, suffix: usize, tab: bool| {
        let mut d = doc(&["", ""]);
        let props = CharProps::default();
        let mut p = Paragraph::with_text(&" ".repeat(spaces), props.clone());
        let object = if tab {
            InlineObject::PositionalTab { align: Default::default(), relative_to: Default::default(), leader: Default::default() }
        } else {
            InlineObject::FieldEnd
        };
        p.insert_object(p.len(), object, &props).unwrap();
        let end = Pos::body(0, p.len());
        for _ in 0..suffix {
            p.insert_object(p.len(), InlineObject::FieldEnd, &props).unwrap();
        }
        d.body[0] = para_block(p);
        text_box(&mut d, &Pos::body(1, 0), "Elsewhere");
        let from = Pos::body(0, 0);
        let full = d.copy_range(&from, &end).plain_text();
        let want = (full.chars().take(2000).collect(), full.chars().count() > 2000);
        let steps = crate::work::count(|| assert_eq!(d.range_text(&from, &end, 2000), Some(want.clone())));
        assert_eq!(want, (" ".repeat(2000), true));
        steps
    };
    assert_eq!(cost(3000, 8192, false), cost(3000, 4096, false));
    assert_eq!(cost(24_000, 0, true), cost(3000, 0, true));
}

/// Body text before a run of objects settles the result, so objects after it are not read,
/// whether they are fields with blank results or empty field ends.
#[test]
fn range_text_stops_at_body_text_before_objects() {
    let cost = |objects: usize, result: usize, blank_fields: bool| {
        let mut d = doc(&["", ""]);
        let props = CharProps::default();
        let mut p = Paragraph::with_text(&" ".repeat(3000), props.clone());
        p.insert_object(p.len(), InlineObject::FieldEnd, &props).unwrap();
        p.insert_text(p.len(), "x", &props).unwrap();
        for _ in 0..objects {
            let object = if blank_fields {
                InlineObject::Field {
                    instr: "AUTHOR".into(),
                    result: " ".repeat(result),
                    locked: false,
                    dirty: false,
                    code: false,
                    form: String::new(),
                }
            } else {
                InlineObject::FieldEnd
            };
            p.insert_object(p.len(), object, &props).unwrap();
        }
        let end = Pos::body(0, p.len());
        d.body[0] = para_block(p);
        text_box(&mut d, &Pos::body(1, 0), "Elsewhere");
        let from = Pos::body(0, 0);
        let full = d.copy_range(&from, &end).plain_text();
        let want: (String, bool) = (full.chars().take(2000).collect(), full.chars().count() > 2000);
        assert_eq!(want, (" ".repeat(2000), true));
        crate::work::count(|| assert_eq!(d.range_text(&from, &end, 2000), Some(want.clone())))
    };
    assert_eq!(cost(8192, 0, false), cost(4096, 0, false));
    assert_eq!(cost(8192, 64, true), cost(4096, 8, true));
}

/// A text box the caller reports as empty is not a candidate, so the spaces after it are not read.
#[test]
fn range_text_skips_text_boxes_known_to_be_empty() {
    let cost = |n: usize| {
        let mut d = doc(&[""]);
        let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::new())]);
        let props = CharProps::default();
        let mut p = Paragraph::new();
        p.insert_object(0, box_shape(Some(id)), &props).unwrap();
        p.insert_text(p.len(), &" ".repeat(n), &props).unwrap();
        let end = Pos::body(0, p.len());
        d.body[0] = para_block(p);
        let hints = BTreeMap::from([(id, false)]);
        crate::work::count(|| {
            assert_eq!(d.range_text_with_hints(&Pos::body(0, 0), &end, 2000, None, Some(true), Some(&hints)), Some((" ".repeat(2000), true)))
        })
    };
    assert_eq!(cost(24_000), cost(3000));
}

#[test]
fn range_text_does_not_index_objects_before_an_object_free_range() {
    let cost = |prefix: usize| {
        let mut d = doc(&[&format!("{}{}", "x".repeat(prefix), " ".repeat(3000))]);
        text_box(&mut d, &Pos::body(0, 0), "Outside");
        let from = Pos::body(0, OBJ.len_utf8() + prefix);
        let end = Pos::body(0, from.off + 3000);
        assert_eq!(d.copy_range(&from, &end).plain_text(), " ".repeat(3000));
        crate::work::count(|| assert_eq!(d.range_text(&from, &end, 2000), Some((" ".repeat(2000), true))))
    };
    assert_eq!(cost(24_000), cost(3000));
}

#[test]
fn range_text_reuses_shared_nonempty_box_prefixes() {
    let cost = |fields: usize, paragraphs: usize, max_chars: usize| {
        let mut d = doc(&[""]);
        let props = CharProps::default();
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0].blocks = (0..paragraphs).map(|_| para_block(Paragraph::new())).collect();
        table.rows[0].cells[0].blocks.push(para_block(Paragraph::with_text("Result", props.clone())));
        let id = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let mut p = Paragraph::new();
        p.insert_object(0, InlineObject::FieldStart { instr: "TOC".into(), locked: false, dirty: false }, &props).unwrap();
        p.insert_object(p.len(), box_shape(Some(id)), &props).unwrap();
        p.insert_object(p.len(), InlineObject::FieldEnd, &props).unwrap();
        d.body = vec![para_block(p); fields];
        let nonempty = BTreeMap::from([(id, true)]);
        let mut hints = RangeTextHints { text_boxes: Some(true), nonempty_boxes: Some(&nonempty), ..Default::default() };
        let ranges = d.field_ranges(StoryRef::Body);
        let full = format!("{}Result", " ".repeat(paragraphs));
        let want = (full.chars().take(max_chars).collect(), full.chars().count() > max_chars);
        crate::work::count(|| {
            for range in &ranges {
                let from = Pos { off: range.start.off + OBJ.len_utf8(), ..range.start.clone() };
                hints.start_object = Some(range.start_object + 1);
                hints.end_object = Some(range.end_object);
                assert_eq!(d.range_text_with_cache(&from, &range.end, max_chars, &mut hints), Some(want.clone()));
            }
        })
    };
    for max_chars in [512, 2000] {
        let small = cost(8, 128, max_chars);
        let large = cost(64, 1024, max_chars);
        assert!(large <= small * 10, "{max_chars}: {small} -> {large}");
    }
}

#[test]
fn range_text_probes_a_shared_empty_box_once_without_hints() {
    let cost = |references: usize, blocks: usize| {
        let mut d = doc(&[""]);
        let mut table = Table::new(1, 1, 100.0);
        table.rows[0].cells[0].blocks = (0..blocks).map(|_| para_block(Paragraph::new())).collect();
        let id = d.add_part(PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let props = CharProps::default();
        let mut p = Paragraph::new();
        for _ in 0..references {
            p.insert_object(p.len(), box_shape(Some(id)), &props).unwrap();
        }
        let end = Pos::body(0, p.len());
        d.body[0] = para_block(p);
        assert_eq!(d.copy_range(&Pos::body(0, 0), &end).plain_text(), "");
        crate::work::count(|| assert_eq!(d.range_text(&Pos::body(0, 0), &end, 2000), Some((String::new(), false))))
    };
    let small = cost(8, 128);
    let large = cost(64, 1024);
    assert!(large <= small * 10, "{small} -> {large}");
}

#[test]
fn range_text_uses_extraction_depth_for_body_text_only() {
    for depth in [16, 17] {
        for field in [false, true] {
            let mut d = doc(&[&" ".repeat(3000), ""]);
            let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Box", CharProps::default()))]);
            let mut p = Paragraph::new();
            if field {
                let object =
                    InlineObject::Field { instr: "AUTHOR".into(), result: "x".into(), locked: false, dirty: false, code: false, form: String::new() };
                p.insert_object(0, object, &CharProps::default()).unwrap();
            } else {
                p = Paragraph::with_text("x", CharProps::default());
            }
            p.insert_object(p.len(), box_shape(Some(id)), &CharProps::default()).unwrap();
            let mut block = Block::Para(p);
            for _ in 0..depth {
                let mut table = Table::new(1, 1, 100.0);
                table.rows[0].cells[0].blocks = vec![Arc::new(block)];
                block = Block::Table(table);
            }
            d.insert_block(StoryRef::Body, &Path::top(1), block).unwrap();
            let (a, b) = (Pos::body(0, 0), Pos::body(2, 0));
            let copied = d.copy_range(&a, &b).plain_text();
            let want = if depth > 16 { "Box".into() } else { " ".repeat(2000) };
            assert_eq!(copied.chars().take(2000).collect::<String>(), want);
            assert_eq!(d.range_text(&a, &b, 2000), Some((want, depth <= 16)));
        }
    }
}

#[test]
fn range_text_normalizes_byte_offsets_like_copy_range() {
    let mut body = doc(&["\u{e9}x\u{1f642}", "\u{e9}"]);
    text_box(&mut body, &Pos::body(1, 2), "Box");
    let mut boxes = doc(&["\u{2003}"]);
    text_box(&mut boxes, &Pos::body(0, 3), "Box");
    for d in [&body, &boxes] {
        let paths = d.para_paths(StoryRef::Body);
        for ap in &paths {
            for bp in &paths {
                let alen = d.para(StoryRef::Body, ap).unwrap().len();
                let blen = d.para(StoryRef::Body, bp).unwrap().len();
                for ao in 0..=alen + 1 {
                    for bo in 0..=blen + 1 {
                        let a = Pos { story: StoryRef::Body, path: ap.clone(), off: ao };
                        let b = Pos { story: StoryRef::Body, path: bp.clone(), off: bo };
                        let full: String = d.copy_range(&a, &b).plain_text().chars().filter(|c| *c != OBJ).collect();
                        for max in [0, 1, 3, 20] {
                            let want = full.chars().take(max).collect();
                            assert_eq!(d.range_text(&a, &b, max), Some((want, full.chars().count() > max)), "{a:?} {b:?} {max}");
                        }
                    }
                }
            }
        }
    }
}

/// Shading a pasted paragraph gets from its style is kept as direct shading on an empty unshaded destination (#6157).
#[test]
fn paste_keeps_source_style_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut src = Paragraph::with_text("X", CharProps::default());
    src.props.style = Some("SourceShaded".into());
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 0), &one).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x33, 0x33, 0x33)), "source style shading is kept on empty destination");
}

/// A one-line paste without a paragraph mark into a non-empty paragraph leaves destination shading unshaded (#6157).
#[test]
fn single_block_paste_into_non_empty_paragraph_leaves_destination_unshaded() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut src = Paragraph::with_text("X", CharProps::default());
    src.props.style = Some("SourceShaded".into());
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &one).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, None, "one-line paste without a paragraph mark must not shade destination paragraph");
}

/// An empty destination with direct properties keeps the first pasted paragraph's style shading (#6157).
#[test]
fn multi_block_paste_keeps_source_style_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.para_mut(StoryRef::Body, &Path::top(0)).unwrap().props.align = Some(crate::props::Align::Center);
    d.insert_fragment(&Pos::body(0, 0), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x33, 0x33, 0x33)), "first pasted paragraph keeps its style shading");
}

/// The destination's resolved (default) shading is not replaced by the source's direct shading (#6157).
#[test]
fn multi_block_paste_keeps_destination_default_shading() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).default_para.shading = Some(crate::Rgb(0x22, 0x22, 0x22));
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.shading = Some(crate::Rgb(0x11, 0x11, 0x11));
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, None, "source direct shading must not override the destination default");
    assert_eq!(d.styles.resolve_para(&p.props).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));
}

/// An empty destination with inherited shading keeps its shading when pasting a differently shaded source style (#6157).
#[test]
fn multi_block_paste_keeps_destination_inherited_shading_over_source_style() {
    let mut d = doc(&["plain"]);
    Arc::make_mut(&mut d.styles).default_para.shading = Some(crate::Rgb(0x22, 0x22, 0x22));
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 5), &frag).unwrap();
    let p = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props.shading, Some(crate::Rgb(0x22, 0x22, 0x22)), "destination inherited shading is preserved as a direct override");
    assert_eq!(
        d.styles.resolve_para(&p.props).shading,
        Some(crate::Rgb(0x22, 0x22, 0x22)),
        "resolved shading must match the destination background, not the source style"
    );
}

/// Multi-block paste into an empty unshaded destination keeps a shaded source style without
/// duplicating its color into direct paragraph shading (#6157).
#[test]
fn multi_block_paste_into_empty_destination_keeps_source_style_without_direct_shading() {
    let mut d = doc(&[""]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x33, 0x33, 0x33)), ..Default::default() },
        ..Default::default()
    });
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let mut b = Paragraph::with_text("B", CharProps::default());
    b.props.style = Some("SourceShaded".into());
    let frag = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 0), &frag).unwrap();
    for idx in [0, 1] {
        let p = d.para(StoryRef::Body, &Path::top(idx)).unwrap();
        assert_eq!(p.props.style.as_deref(), Some("SourceShaded"));
        assert_eq!(p.props.shading, None, "paragraph {idx} inherits from its style without redundant direct shading");
        assert_eq!(d.styles.resolve_para(&p.props).shading, Some(crate::Rgb(0x33, 0x33, 0x33)));
    }
}

/// Paragraph shading inherited from an enclosing table's style is preserved as destination shading (#6157).
#[test]
fn paste_keeps_destination_table_style_shading() {
    let mut d = doc(&["outside"]);
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "ShadedGrid".into(),
        name: "Shaded Grid".into(),
        kind: crate::StyleKind::Table,
        para: ParaProps { shading: Some(crate::Rgb(0x22, 0x22, 0x22)), ..Default::default() },
        ..Default::default()
    });
    Arc::make_mut(&mut d.styles).upsert(crate::Style {
        id: "SourceShaded".into(),
        name: "Source Shaded".into(),
        kind: crate::StyleKind::Paragraph,
        based_on: Some("Normal".into()),
        para: ParaProps { shading: Some(crate::Rgb(0x44, 0x44, 0x44)), ..Default::default() },
        ..Default::default()
    });
    let mut t = Table::new(1, 2, 200.0);
    t.props.style = Some("ShadedGrid".into());
    d.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();

    // Single-block paste into cell (0, 0): table-style paragraph shading is not overridden.
    let mut src = Paragraph::with_text("cell1", CharProps::default());
    src.props.shading = Some(crate::Rgb(0x1e, 0x1e, 0x1e));
    let one = Fragment { blocks: vec![Block::Para(src)], ..Default::default() };
    let cell0 = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 };
    d.insert_fragment(&cell0, &one).unwrap();
    let p0 = d.para(StoryRef::Body, &cell0.path).unwrap();
    assert_eq!(p0.props.shading, None);
    let tp = &d.styles.table_style("ShadedGrid").unwrap().para;
    assert_eq!(d.styles.resolve_para_in(&p0.props, Some(tp)).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));

    // Multi-block paste with a differently shaded source style into empty cell (0, 1).
    let mut a = Paragraph::with_text("A", CharProps::default());
    a.props.style = Some("SourceShaded".into());
    let b = Paragraph::with_text("B", CharProps::default());
    let multi = Fragment { blocks: vec![Block::Para(a), Block::Para(b)], ..Default::default() };
    let cell1 = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 0 };
    d.insert_fragment(&cell1, &multi).unwrap();
    let p1 = d.para(StoryRef::Body, &cell1.path).unwrap();
    assert_eq!(d.styles.resolve_para_in(&p1.props, Some(tp)).shading, Some(crate::Rgb(0x22, 0x22, 0x22)));
}

/// The first paragraph of the deepest cell, following the first table at each level.
fn deepest(d: &Document) -> Path {
    let (mut path, mut blocks) = (Vec::new(), &d.body);
    while let Some((i, t)) = blocks.iter().enumerate().find_map(|(i, b)| if let Block::Table(t) = &**b { Some((i, t)) } else { None }) {
        path.extend([i as u32, 0, 0]);
        blocks = &t.rows[0].cells[0].blocks;
    }
    path.push(0);
    Path(path)
}

fn body_height(d: &Document) -> usize {
    d.body.iter().filter_map(|b| if let Block::Table(t) = &**b { Some(table_height(t)) } else { None }).max().unwrap_or(0)
}

/// How many times `c` is in `blocks`, the deepest cells too.
fn count(blocks: &[Arc<Block>], c: char) -> usize {
    blocks
        .iter()
        .map(|b| match &**b {
            Block::Para(p) => p.text.matches(c).count(),
            Block::Table(t) => t.rows.iter().flat_map(|r| &r.cells).map(|cell| count(&cell.blocks, c)).sum(),
        })
        .sum()
}

#[test]
fn tables_nest_at_most_max_table_depth() {
    let mut d = doc(&["x", ""]);
    for _ in 0..MAX_TABLE_DEPTH {
        let at = deepest(&d);
        d.insert_block(StoryRef::Body, &at, Block::Table(Table::new(1, 1, 100.0))).unwrap();
    }
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
    // One more in the deepest cell is refused and changes nothing; a paragraph is fine.
    let (at, before) = (deepest(&d), d.clone());
    assert_eq!(at.depth(), MAX_TABLE_DEPTH);
    assert!(d.insert_block(StoryRef::Body, &at, Block::Table(Table::new(1, 1, 100.0))).is_err());
    assert_eq!(d, before);
    d.insert_block(StoryRef::Body, &at, Block::Para(Paragraph::new())).unwrap();
    // One level up, a table fits but a table holding a table doesn't.
    let up = Path(at.0[..at.0.len() - 3].to_vec());
    let mut two = Table::new(1, 1, 100.0);
    two.rows[0].cells[0].blocks.insert(0, Arc::new(Block::Table(Table::new(1, 1, 100.0))));
    assert!(d.insert_block(StoryRef::Body, &up, Block::Table(two)).is_err());
    d.insert_block(StoryRef::Body, &up, Block::Table(Table::new(1, 1, 100.0))).unwrap();
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
}

#[test]
fn pasting_a_table_into_its_own_cell_stops_at_max_table_depth() {
    // #1596: copy everything and paste it into the deepest cell, again and again: each round
    // doubled the nesting, until saving, copying or closing the document overflowed the stack.
    let mut d = doc(&["x", ""]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 100.0))).unwrap();
    d.insert_text(&Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }, "a", &CharProps::default()).unwrap();
    for _ in 0..8 {
        let all = d.copy_range(&Pos::body(0, 0), &Pos::body(d.body.len() - 1, 0));
        let at = deepest(&d);
        let off = d.para(StoryRef::Body, &at).map_or(0, Paragraph::len);
        d.insert_fragment(&Pos { story: StoryRef::Body, path: at, off }, &all).unwrap();
    }
    assert_eq!(body_height(&d), MAX_TABLE_DEPTH);
    // Nothing is lost: every copy's text is there, below the limit as paragraphs.
    assert_eq!((count(&d.body, 'x'), count(&d.body, 'a')), (256, 256));
}

fn text_box(d: &mut Document, pos: &Pos, text: &str) -> u32 {
    let id = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(text, CharProps::default()))]);
    d.insert_object(pos, box_shape(Some(id)), &CharProps::default()).unwrap();
    id
}

fn box_shape(story: Option<u32>) -> InlineObject {
    InlineObject::Shape {
        kind: crate::para::ShapeKind::TextBox,
        w: 144.0,
        h: 72.0,
        fill: None,
        stroke: None,
        stroke_width: 0.75,
        float: Default::default(),
        story,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    }
}

/// Story ids of the boxes in a body paragraph, in order.
fn boxes_in(d: &Document, path: &Path) -> Vec<Option<u32>> {
    let p = d.para(StoryRef::Body, path).unwrap();
    p.objects.iter().filter_map(|o| if let InlineObject::Shape { story, .. } = o { Some(*story) } else { None }).collect()
}

#[test]
fn pasted_text_box_gets_its_own_story() {
    let mut d = doc(&["ab", "cd"]);
    let id = text_box(&mut d, &Pos::body(0, 1), "Inside");
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(0, 5));
    assert_eq!(f.parts.keys().copied().collect::<Vec<_>>(), vec![id]);
    // Edit the original after copying: the paste keeps the copied text.
    d.insert_text(&Pos { story: StoryRef::Part(id), path: Path::top(0), off: 6 }, " later", &CharProps::default()).unwrap();
    d.insert_fragment(&Pos::body(1, 2), &f).unwrap();
    let pasted = boxes_in(&d, &Path::top(1));
    let [Some(new)] = pasted[..] else { panic!("{pasted:?}") };
    assert_ne!(new, id);
    assert_eq!(d.parts.get(&new).map(|p| p.kind), Some(PartKind::TextBox));
    assert_eq!(d.plain_text(StoryRef::Part(new)), "Inside");
    assert_eq!(d.plain_text(StoryRef::Part(id)), "Inside later");
    // Editing the copy leaves the original alone; a second paste is a third story.
    d.insert_text(&Pos { story: StoryRef::Part(new), path: Path::top(0), off: 0 }, "Copy: ", &CharProps::default()).unwrap();
    assert_eq!(d.plain_text(StoryRef::Part(id)), "Inside later");
    d.insert_fragment(&Pos::body(1, 0), &f).unwrap();
    let again = boxes_in(&d, &Path::top(1));
    assert_eq!(again.len(), 2);
    assert!(again.iter().all(|s| s.is_some_and(|s| s != id)) && again[0] != again[1], "{again:?}");
    // Multi-paragraph pastes too.
    let f2 = d.copy_range(&Pos::body(0, 0), &Pos::body(1, 1));
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(1, 0), &f2).unwrap();
    assert_eq!(d.parts.len(), before + 1);
}

#[test]
fn text_box_pasted_into_another_document_brings_its_text() {
    let mut src = doc(&["x"]);
    let id = text_box(&mut src, &Pos::body(0, 1), "From the source");
    let f = src.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3));
    // The target already has a header with the same part id.
    let mut dst = doc(&["target"]);
    let hdr = dst.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Header text", CharProps::default()))]);
    assert_eq!(hdr, id);
    dst.insert_fragment(&Pos::body(0, 6), &f).unwrap();
    let [Some(new)] = boxes_in(&dst, &Path::top(0))[..] else { panic!() };
    assert_ne!(new, hdr);
    assert_eq!(dst.plain_text(StoryRef::Part(new)), "From the source");
    assert_eq!(dst.plain_text(StoryRef::Part(hdr)), "Header text");
    // The whole body of a document, as Insert › Text from File uses it.
    let mut dst2 = doc(&["t"]);
    dst2.insert_fragment(&Pos::body(0, 1), &src.body_fragment()).unwrap();
    let [Some(n2)] = boxes_in(&dst2, &Path::top(0))[..] else { panic!() };
    assert_eq!(dst2.plain_text(StoryRef::Part(n2)), "From the source");
}

#[test]
fn text_box_in_a_copied_table_gets_its_own_story() {
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(1, 1, 200.0))).unwrap();
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 };
    let id = text_box(&mut d, &cell, "In a cell");
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(2, 5));
    assert!(f.parts.contains_key(&id));
    d.insert_fragment(&Pos::body(2, 5), &f).unwrap();
    let ids: Vec<u32> = d
        .para_paths(StoryRef::Body)
        .iter()
        .filter_map(|p| d.para(StoryRef::Body, p))
        .flat_map(|p| p.objects.iter())
        .filter_map(|o| if let InlineObject::Shape { story, .. } = o { *story } else { None })
        .collect();
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert_ne!(ids[0], ids[1]);
    assert!(ids.iter().all(|i| d.plain_text(StoryRef::Part(*i)) == "In a cell"));
}

#[test]
fn fragment_without_parts_never_shows_an_unrelated_story() {
    let mut d = doc(&["x"]);
    let hdr = d.add_part(PartKind::Header, Vec::new());
    let own = d.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("Mine", CharProps::default()))]);
    let mut p = Paragraph::new();
    p.insert_object(0, box_shape(Some(hdr)), &CharProps::default()).unwrap();
    p.insert_object(0, box_shape(Some(own)), &CharProps::default()).unwrap();
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = Fragment { blocks: vec![Block::Para(p)], ..Default::default() };
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.len(), 3);
    assert_eq!(got[0], None, "missing story");
    let Some(copy) = got[1] else { panic!("{got:?}") };
    assert_ne!(copy, own);
    assert_eq!(d.plain_text(StoryRef::Part(copy)), "Mine");
    assert_eq!(got[2], None, "a header isn't a text box");
}

#[test]
fn fragment_extracts_text_box_stories_in_object_order() {
    let mut p = Paragraph::new();
    p.insert_object(0, box_shape(Some(20)), &CharProps::default()).unwrap();
    p.insert_object(p.text.len(), box_shape(Some(10)), &CharProps::default()).unwrap();
    let mut parts = BTreeMap::new();
    parts.insert(
        10,
        crate::Part {
            kind: PartKind::TextBox,
            blocks: vec![para_block(Paragraph::with_text("Second", CharProps::default()))],
            body: Default::default(),
        },
    );
    parts.insert(
        20,
        crate::Part {
            kind: PartKind::TextBox,
            blocks: vec![para_block(Paragraph::with_text("First", CharProps::default()))],
            body: Default::default(),
        },
    );
    let f = Fragment { blocks: vec![Block::Para(p)], parts, ..Default::default() };
    assert_eq!(f.plain_text(), "First\nSecond");
    assert_eq!(f.clipboard_text(), "First\nSecond");
}

#[test]
fn self_nested_text_box_paste_is_bounded() {
    let mut d = doc(&["x"]);
    let id = text_box(&mut d, &Pos::body(0, 1), "loop");
    // The box contains a box showing itself.
    d.insert_object(&Pos { story: StoryRef::Part(id), path: Path::top(0), off: 0 }, box_shape(Some(id)), &CharProps::default()).unwrap();
    let f = d.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3));
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 0), &f).unwrap();
    let added = d.parts.len() - before;
    // The copy's inner box would show the story being copied: a cycle, so it gets none.
    assert_eq!(added, 1);
}

/// A fragment whose body is one paragraph of `refs` text boxes all showing story 1.
fn fan_out(story: Vec<Arc<Block>>, refs: usize) -> Fragment {
    let mut p = Paragraph::new();
    for _ in 0..refs {
        p.insert_object(0, box_shape(Some(1)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: story, body: Default::default() });
    Fragment { blocks: vec![Block::Para(p)], parts, ..Default::default() }
}

#[test]
fn pasted_boxes_share_the_blocks_they_need_not_copy() {
    let big = para_block(Paragraph::with_text(&"x".repeat(100_000), CharProps::default()));
    let f = fan_out(vec![big.clone()], 3);
    let mut d = doc(&["x"]);
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.len(), 3);
    let ids: Vec<u32> = got.into_iter().flatten().collect();
    assert_eq!(ids.len(), 3, "each box has a story");
    assert!(ids.windows(2).all(|w| w[0] != w[1]), "stories of their own: {ids:?}");
    for id in ids {
        let b = d.parts[&id].blocks.first().unwrap();
        assert!(Arc::ptr_eq(b, &big), "no text box inside: shared, not copied");
    }
}

#[test]
fn a_box_over_the_budget_leaves_later_smaller_boxes_their_stories() {
    // Review of #3874: once one story didn't fit, every later box in the paste was left
    // empty, however small its story. Only the box that doesn't fit is.
    // (Story 1 holds a text box, so each box showing it needs a real copy.)
    let mut bp = Paragraph::with_text(&"x".repeat(100_000), CharProps::default());
    bp.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let big = para_block(bp);
    let small = para_block(Paragraph::with_text("small", CharProps::default()));
    let mut p = Paragraph::new();
    for story in [2, 1, 2, 1] {
        p.insert_object(0, box_shape(Some(story)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: vec![big], body: Default::default() });
    parts.insert(2, crate::Part { kind: PartKind::TextBox, blocks: vec![small], body: Default::default() });
    let mut blocks = vec![Block::Para(p)];
    let mut d = doc(&["x"]);
    let mut budget = BoxBudget { bytes: 50_000, ..BoxBudget::new() };
    d.adopt_text_boxes(&mut blocks, &parts, 0, &mut budget);
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let got: Vec<Option<u32>> = p.objects.iter().map(|o| if let InlineObject::Shape { story, .. } = o { *story } else { None }).collect();
    assert_eq!(got.iter().map(Option::is_some).collect::<Vec<_>>(), [false, true, false, true], "{got:?}");
    assert_eq!(budget.skipped, 2);
    assert_eq!(budget.costs.len(), 2, "each story costed once");
}

#[test]
fn part_allocation_failure_warns_once_per_paste_with_adopt_text_box_label() {
    let small = para_block(Paragraph::with_text("small", CharProps::default()));
    let mut p = Paragraph::new();
    for _ in 0..3 {
        p.insert_object(0, box_shape(Some(1)), &CharProps::default()).unwrap();
    }
    let mut parts = BTreeMap::new();
    parts.insert(1, crate::Part { kind: PartKind::TextBox, blocks: vec![small], body: Default::default() });
    let mut blocks = vec![Block::Para(p)];
    let mut d = doc(&["x"]);
    let mut budget = BoxBudget::new();
    let mut remaining = 1usize;
    let (_, during) = crate::test_log::warnings(|| {
        d.adopt_text_boxes_with(&mut blocks, &parts, 0, &mut budget, &mut |doc, bl| {
            if remaining > 0 {
                remaining -= 1;
                doc.try_add_part(PartKind::TextBox, bl)
            } else {
                Err(DocError::Invalid("no free part id".into()))
            }
        });
    });
    assert!(during.is_empty(), "must not log once per failing box: {during:?}");
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let got: Vec<bool> = p.objects.iter().map(|o| matches!(o, InlineObject::Shape { story: Some(_), .. })).collect();
    assert_eq!(got, [true, false, false], "first box allocates, remaining two stay empty");
    assert_eq!(budget.alloc.failed, 2);

    let (_, summary) = crate::test_log::warnings(|| budget.alloc.warn());
    assert_eq!(summary.len(), 1, "must log one summary warning: {summary:?}");
    assert!(summary[0].starts_with("adopt_text_box:"), "{summary:?}");
    assert!(summary[0].contains("2 text boxes are left empty"), "{summary:?}");
    assert!(summary[0].contains("no free part id"), "{summary:?}");
}

#[test]
fn cross_document_paste_combines_note_and_body_alloc_warnings_into_one() {
    let make_src = || {
        let mut src = Document::new();
        let tb1 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("note box", CharProps::default()))]);
        let tb2 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("body box 1", CharProps::default()))]);
        let tb3 = src.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("body box 2", CharProps::default()))]);
        let mut note_para = Paragraph::with_text("fn", CharProps::default());
        note_para.insert_object(2, box_shape(Some(tb1)), &CharProps::default()).unwrap();
        let fn_id = src.add_part(PartKind::Footnote, vec![para_block(note_para)]);
        let mut body_para = Paragraph::with_text("hi", CharProps::default());
        body_para
            .insert_object(
                2,
                InlineObject::NoteRef { kind: crate::para::NoteKind::Footnote, id: fn_id, custom: String::new() },
                &CharProps::default(),
            )
            .unwrap();
        body_para.insert_object(0, box_shape(Some(tb2)), &CharProps::default()).unwrap();
        body_para.insert_object(0, box_shape(Some(tb3)), &CharProps::default()).unwrap();
        src.body = vec![para_block(body_para)];
        src
    };

    // adopt_blocks: note + body failures combine into one summary warning.
    let mut d = doc(&["x"]);
    let mut perms = 1;
    let (_, warned) = crate::test_log::warnings(|| {
        d.adopt_blocks_with(make_src(), false, &mut perms, &mut |_, _| Err(DocError::Invalid("no free part id".into())))
    });
    assert_eq!(warned.len(), 1, "adopt_blocks must log once across notes and body: {warned:?}");
    assert!(warned[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{warned:?}");

    // adopt_with + insert_fragment: zero warnings during adopt_with, one combined warning on insert_fragment.
    let mut d = doc(&["x"]);
    let (frag, during_adopt) =
        crate::test_log::warnings(|| d.adopt_with_allocator(make_src(), false, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert!(during_adopt.is_empty(), "adopt_with must defer note alloc warnings to paste: {during_adopt:?}");
    let (_, during_insert) = crate::test_log::warnings(|| {
        d.insert_fragment_with(&Pos::body(0, 1), &frag, &mut |_, _| Err(DocError::Invalid("no free part id".into()))).unwrap()
    });
    assert_eq!(during_insert.len(), 1, "insert_fragment must log one combined warning: {during_insert:?}");
    assert!(during_insert[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{during_insert:?}");

    // adopt_with + adopt_fragment: one combined warning, and pending count is drained.
    let mut d = doc(&["x"]);
    let (frag, during_adopt) =
        crate::test_log::warnings(|| d.adopt_with_allocator(make_src(), false, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert!(during_adopt.is_empty(), "{during_adopt:?}");
    let (_, during_frag) = crate::test_log::warnings(|| d.adopt_fragment_with(&frag, &mut |_, _| Err(DocError::Invalid("no free part id".into()))));
    assert_eq!(during_frag.len(), 1, "adopt_fragment must log one combined warning: {during_frag:?}");
    assert!(during_frag[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{during_frag:?}");
    // A subsequent paste with no failures must not re-log the drained note failures.
    let (_, after) = crate::test_log::warnings(|| d.adopt_fragment(&Fragment::from_text("ok")));
    assert!(after.is_empty(), "{after:?}");
}

fn source_with_boxed_note(note_boxes: usize, body_boxes: usize) -> Document {
    let mut source = Document::new();
    let textbox = source.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("box", CharProps::default()))]);
    let mut note = Paragraph::with_text("note", CharProps::default());
    for _ in 0..note_boxes {
        note.insert_object(note.len(), box_shape(Some(textbox)), &CharProps::default()).unwrap();
    }
    let note_id = source.add_part(PartKind::Footnote, vec![para_block(note)]);
    let mut body = Paragraph::with_text("body", CharProps::default());
    body.insert_object(
        body.len(),
        InlineObject::NoteRef { kind: crate::para::NoteKind::Footnote, id: note_id, custom: String::new() },
        &CharProps::default(),
    )
    .unwrap();
    for _ in 0..body_boxes {
        body.insert_object(body.len(), box_shape(Some(textbox)), &CharProps::default()).unwrap();
    }
    source.body = vec![para_block(body)];
    source
}

#[test]
fn deferred_adoptions_warn_only_for_the_fragment_inserted() {
    let mut d = doc(&["destination"]);
    let ((first, second), during_adopt) = crate::test_log::warnings(|| {
        let first = d.adopt_with_allocator(source_with_boxed_note(1, 1), false, &mut |_, _| Err(DocError::Invalid("first note".into())));
        let second = d.adopt_with_allocator(source_with_boxed_note(2, 1), false, &mut |_, _| Err(DocError::Invalid("second note".into())));
        (first, second)
    });
    assert!(during_adopt.is_empty(), "{during_adopt:?}");

    let (_, first_paste) =
        crate::test_log::warnings(|| d.insert_fragment_with(&Pos::body(0, 0), &first, &mut |_, _| Err(DocError::Invalid("body".into()))).unwrap());
    assert_eq!(first_paste.len(), 1, "{first_paste:?}");
    assert!(first_paste[0].starts_with("adopt_text_box: 2 text boxes are left empty"), "{first_paste:?}");
    assert!(first_paste[0].contains("first note"), "{first_paste:?}");

    let (_, second_paste) = crate::test_log::warnings(|| d.adopt_fragment_with(&second.clone(), &mut |_, _| Err(DocError::Invalid("body".into()))));
    assert_eq!(second_paste.len(), 1, "{second_paste:?}");
    assert!(second_paste[0].starts_with("adopt_text_box: 3 text boxes are left empty"), "{second_paste:?}");
    assert!(second_paste[0].contains("second note"), "{second_paste:?}");

    let (_, discarded) = crate::test_log::warnings(|| drop((first, second)));
    assert!(discarded.is_empty(), "consumed reports must stay consumed across clones: {discarded:?}");
}

#[test]
fn an_abandoned_fragment_warns_after_a_real_insert_failure() {
    let mut d = doc(&["destination"]);
    let (result, failed_insert) = crate::test_log::warnings(|| {
        let frag = d.adopt_with_allocator(source_with_boxed_note(1, 0), false, &mut |_, _| Err(DocError::Invalid("abandoned note".into())));
        d.insert_fragment(&Pos::body(10, 0), &frag)
    });
    assert!(matches!(result, Err(DocError::BadPath(_))), "{result:?}");
    assert_eq!(failed_insert.len(), 1, "{failed_insert:?}");
    assert!(failed_insert[0].starts_with("adopt_text_box: 1 text box is left empty"), "{failed_insert:?}");
    assert!(failed_insert[0].contains("abandoned note"), "{failed_insert:?}");

    let (_, unrelated) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 0), &Fragment::from_text("unrelated ")).unwrap());
    assert!(unrelated.is_empty(), "{unrelated:?}");
    assert_eq!(d.plain_text(crate::StoryRef::Body), "unrelated destination");
}

#[test]
fn many_boxes_sharing_one_story_paste_with_their_text() {
    // Review of #3874: a document converted from PDF has thousands of boxes showing story
    // data they share. 64 boxes x a 1 MiB block is 64 MiB counted per box (over the 32 MiB
    // cap) but the block is shared, not copied, so every box keeps its text.
    let big = para_block(Paragraph::with_text(&"x".repeat(1 << 20), CharProps::default()));
    let f = fan_out(vec![big.clone()], 64);
    let mut d = doc(&["x"]);
    let (_, warned) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 1), &f).unwrap());
    assert!(!warned.iter().any(|w| w.contains("text boxes are left empty")), "{warned:?}");
    let ids: Vec<u32> = boxes_in(&d, &Path::top(0)).into_iter().flatten().collect();
    assert_eq!(ids.len(), 64, "every box keeps a story");
    for id in ids {
        let b = d.parts[&id].blocks.first().unwrap();
        assert!(Arc::ptr_eq(b, &big), "shared, so not charged per box");
        assert_eq!(d.parts[&id].blocks.len(), 1);
    }
}

#[test]
fn pasted_box_copies_are_capped_in_bytes() {
    // Story 1 is a 1 MiB paragraph that holds a text box itself, so each box showing it needs
    // its own copy; 64 of them used to copy 64 MiB.
    let mut p = Paragraph::with_text(&"x".repeat(1 << 20), CharProps::default());
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    let (_, warned) = crate::test_log::warnings(|| d.insert_fragment(&Pos::body(0, 1), &f).unwrap());
    let added = d.parts.len() - before;
    // The boxes left empty are said to be, once for the paste (review of #3874).
    let empty: Vec<_> = warned.iter().filter(|w| w.contains("text boxes are left empty")).collect();
    assert_eq!(empty.len(), 1, "{warned:?}");
    assert!(empty[0].starts_with(&format!("paste: {} text boxes", 64 - added)), "{empty:?}");
    let copied: usize = d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { p.text.len() } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
    // The boxes past the cap keep no story rather than a shared one.
    let got = boxes_in(&d, &Path::top(0));
    assert_eq!(got.iter().flatten().count(), added);
}

#[test]
fn pasted_box_copies_count_the_formatting_they_copy() {
    // A story holding a text box and a run whose font name is 1 MiB: each copy clones the
    // formatting too, so 64 copies used to copy 64 MiB of it past the 32 MiB cap.
    let props = CharProps { font: Some("f".repeat(1 << 20)), ..CharProps::default() };
    let mut p = Paragraph::with_text("x", props);
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let added = d.parts.len() - before;
    let font = |p: &Paragraph| p.runs.iter().map(|r| r.props.font.as_ref().map_or(0, String::len)).sum::<usize>();
    let copied: usize = d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { font(p) } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
}

#[test]
fn pasted_box_copies_count_the_objects_they_copy() {
    // #3614 review: a story holding a text box and a 1 MiB kept-for-round-trip object costs
    // the object's XML too, not only its slot: 64 copies used to copy 64 MiB of it.
    let mut p = Paragraph::with_text("x", CharProps::default());
    p.insert_object(0, box_shape(Some(999)), &CharProps::default()).unwrap();
    let opaque = InlineObject::Opaque { format: "docx".into(), xml: "x".repeat(1 << 20), text: String::new() };
    p.insert_object(0, opaque, &CharProps::default()).unwrap();
    let f = fan_out(vec![para_block(p)], 64);
    let mut d = doc(&["x"]);
    let before = d.parts.len();
    d.insert_fragment(&Pos::body(0, 1), &f).unwrap();
    let added = d.parts.len() - before;
    let xml = |o: &InlineObject| if let InlineObject::Opaque { xml, .. } = o { xml.len() } else { 0 };
    let copied: usize =
        d.parts.values().flat_map(|p| p.blocks.iter()).map(|b| if let Block::Para(p) = &**b { p.objects.iter().map(xml).sum() } else { 0 }).sum();
    assert!((1..64).contains(&added), "{added}");
    assert!(copied <= MAX_PASTED_BOX_BYTES, "{copied}");
    // Nested group members and equations count too.
    let member = |obj| crate::para::GroupChild { x: 0.0, y: 0.0, obj };
    let deep = InlineObject::Opaque { format: String::new(), xml: "y".repeat(5000), text: String::new() };
    let inner = InlineObject::Group { w: 1.0, h: 1.0, float: Default::default(), ch_w: 1.0, ch_h: 1.0, children: vec![member(deep)], canvas: None };
    let outer = InlineObject::Group { w: 1.0, h: 1.0, float: Default::default(), ch_w: 1.0, ch_h: 1.0, children: vec![member(inner)], canvas: None };
    assert!(object_cost(&outer) >= 5000);
    let eq = InlineObject::Equation {
        linear: String::new(),
        display: false,
        math: crate::math::Math { nodes: crate::math::parse_linear(&"z".repeat(5000)), ..Default::default() },
    };
    assert!(object_cost(&eq) >= 5000);
}

#[test]
fn tables_in_paths() {
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(Table::new(2, 2, 200.0))).unwrap();
    let paths = d.para_paths(StoryRef::Body);
    assert_eq!(paths.len(), 6);
    assert_eq!(paths[1], Path(vec![1, 0, 0, 0]));
    let cell = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 0]), off: 0 };
    let e = d.insert_text(&cell, "x", &CharProps::default()).unwrap();
    assert_eq!(e.off, 1);
    assert_eq!(d.next_para(StoryRef::Body, &Path(vec![1, 0, 1, 0])), Some(Path(vec![1, 1, 0, 0])));
    assert!(d.plain_text(StoryRef::Body).contains("\tx"));
    // Delete from before the table into a cell: text cleared, table kept (partially covered).
    d.delete_range(&Pos::body(0, 2), &cell).unwrap();
    assert_eq!(d.para(StoryRef::Body, &Path::top(0)).unwrap().text, "be");
    assert!(d.container(StoryRef::Body, &Path(vec![1, 0, 0, 0])).is_some());
    assert_eq!(Path(vec![1, 0, 1, 0]).cell(), Some((Path::top(1), 0, 1)));
}

fn para(text: &str) -> Block {
    Block::Para(Paragraph::with_text(text, CharProps::default()))
}

#[test]
fn appended_pieces_are_each_followed_by_one_paragraph_mark() {
    let mut spike = Fragment::default();
    spike.append_piece(Fragment { blocks: vec![para("a")], ..Default::default() });
    spike.append_piece(Fragment { blocks: vec![para("b")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\nb\n");
    // A piece that already ends with its paragraph mark gets no second one.
    let mut spike = Fragment::default();
    spike.append_piece(Fragment { blocks: vec![para("a"), para("")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\n");
    spike.append_piece(Fragment { blocks: vec![para("b"), para("c")], ..Default::default() });
    assert_eq!(spike.plain_text(), "a\nb\nc\n");
}

#[test]
fn appended_pieces_keep_their_own_text_boxes() {
    // Two documents give their first text box the same id.
    let mut one = doc(&["x"]);
    let id1 = text_box(&mut one, &Pos::body(0, 1), "One");
    let mut two = doc(&["y"]);
    let id2 = text_box(&mut two, &Pos::body(0, 1), "Two");
    assert_eq!(id1, id2);
    let mut spike = Fragment::default();
    spike.append_piece(one.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3)));
    spike.append_piece(two.copy_range(&Pos::body(0, 0), &Pos::body(0, 1 + 3)));
    let mut dst = doc(&[""]);
    dst.insert_fragment(&Pos::body(0, 0), &spike).unwrap();
    let texts: Vec<String> = [0, 1].iter().flat_map(|i| boxes_in(&dst, &Path::top(*i))).map(|b| dst.plain_text(StoryRef::Part(b.unwrap()))).collect();
    assert_eq!(texts, ["One", "Two"]);
}

#[test]
fn bad_positions_error() {
    let mut d = doc(&["é"]);
    assert!(d.insert_text(&Pos::body(0, 1), "x", &CharProps::default()).is_err());
    assert!(d.insert_text(&Pos::body(5, 0), "x", &CharProps::default()).is_err());
    assert!(d.split_paragraph(&Pos::body(0, 99)).is_err());
    let c = d.clamp(&Pos::body(9, 9));
    assert_eq!(c, Pos::body(0, 2));
    assert!(d.delete_range(&Pos { story: StoryRef::Part(3), path: Path::top(0), off: 0 }, &Pos::body(0, 0)).is_err());
}

// delete_range over whole tables (#1844), in the body, a header and a footnote.

/// A document whose story (the body, or a header or footnote part) holds `lines`.
fn story_doc(kind: Option<PartKind>, lines: &[&str]) -> (Document, StoryRef) {
    match kind {
        None => (doc(lines), StoryRef::Body),
        Some(k) => {
            let mut d = doc(&["body"]);
            let blocks = lines.iter().map(|l| para_block(Paragraph::with_text(l, CharProps::default()))).collect();
            let id = d.add_part(k, blocks);
            (d, StoryRef::Part(id))
        }
    }
}

const STORIES: [Option<PartKind>; 3] = [None, Some(PartKind::Header), Some(PartKind::Footnote)];

fn at(story: StoryRef, path: &[u32], off: usize) -> Pos {
    Pos { story, path: Path(path.to_vec()), off }
}

/// Insert an `rows`×`cols` table at `path` whose cells hold `texts`, row by row.
fn put_table(d: &mut Document, story: StoryRef, path: &[u32], rows: usize, cols: usize, texts: &[&str]) {
    d.insert_block(story, &Path(path.to_vec()), Block::Table(Table::new(rows, cols, 200.0))).unwrap();
    for (k, t) in texts.iter().enumerate() {
        let mut p = path.to_vec();
        p.extend([(k / cols) as u32, (k % cols) as u32, 0]);
        d.insert_text(&at(story, &p, 0), t, &CharProps::default()).unwrap();
    }
}

/// The story's top-level blocks: a paragraph's text, or `[table]`.
fn shape(d: &Document, story: StoryRef) -> Vec<String> {
    d.story(story).unwrap().iter().map(|b| b.as_para().map_or("[table]".to_string(), |p| p.text.clone())).collect()
}

fn cell_text(d: &Document, story: StoryRef, table: &[u32], r: u32, c: u32) -> String {
    let mut p = table.to_vec();
    p.extend([r, c, 0]);
    d.para(story, &Path(p)).map(|p| p.text.clone()).unwrap_or_else(|| "<none>".into())
}

#[test]
fn a_range_ending_at_the_end_of_a_cell_that_isnt_the_last_keeps_the_table() {
    for kind in STORIES {
        for (r, c) in [(0, 1), (1, 0)] {
            let (mut d, st) = story_doc(kind, &["before", "after"]);
            put_table(&mut d, st, &[1], 2, 2, &["a", "b", "c", "d"]);
            d.delete_range(&at(st, &[0], 0), &at(st, &[1, r, c, 0], 1)).unwrap();
            assert_eq!(shape(&d, st), ["", "[table]", "after"], "{kind:?} ({r},{c})");
            assert_eq!(cell_text(&d, st, &[1], 1, 1), "d", "{kind:?} ({r},{c})");
        }
    }
}

#[test]
fn a_range_from_the_start_of_one_table_into_the_middle_of_the_next_removes_only_the_first() {
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["x", "mid", "y"]);
        put_table(&mut d, st, &[2], 2, 2, &["e", "f", "g", "h"]);
        put_table(&mut d, st, &[1], 2, 2, &["a", "b", "c", "d"]);
        assert_eq!(shape(&d, st), ["x", "[table]", "mid", "[table]", "y"]);
        let to = d.delete_range(&at(st, &[1, 0, 0, 0], 0), &at(st, &[3, 0, 1, 0], 1)).unwrap();
        assert_eq!(shape(&d, st), ["x", "", "[table]", "y"], "{kind:?}");
        assert_eq!([cell_text(&d, st, &[2], 0, 0), cell_text(&d, st, &[2], 0, 1), cell_text(&d, st, &[2], 1, 0)], ["", "", "g"], "{kind:?}");
        assert!(d.para(st, &to.path).is_some(), "{kind:?}: {to:?}");
    }
}

#[test]
fn a_range_from_a_cell_paragraph_to_the_end_of_a_table_nested_in_that_cell_removes_only_the_nested_table() {
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["before", "after"]);
        put_table(&mut d, st, &[1], 1, 1, &["p"]);
        put_table(&mut d, st, &[1, 0, 0, 1], 1, 1, &["n"]);
        d.insert_block(st, &Path(vec![1, 0, 0, 2]), Block::Para(Paragraph::with_text("q", CharProps::default()))).unwrap();
        let to = d.delete_range(&at(st, &[1, 0, 0, 0], 1), &at(st, &[1, 0, 0, 1, 0, 0, 0], 1)).unwrap();
        assert_eq!(shape(&d, st), ["before", "[table]", "after"], "{kind:?}");
        let cell = d.container(st, &Path(vec![1, 0, 0, 0])).unwrap();
        let cell: Vec<String> = cell.iter().map(|b| b.as_para().map_or("[table]".to_string(), |p| p.text.clone())).collect();
        assert_eq!(cell, ["pq"], "{kind:?}");
        assert_eq!(to, at(st, &[1, 0, 0, 0], 1), "{kind:?}");
    }
}

#[test]
fn two_whole_tables_at_the_end_of_a_story_leave_one_empty_paragraph() {
    for kind in STORIES {
        for trailing in [true, false] {
            let (mut d, st) = story_doc(kind, &[""]);
            put_table(&mut d, st, &[0], 1, 2, &["a", "b"]);
            put_table(&mut d, st, &[1], 2, 1, &["c", "d"]);
            if !trailing {
                // A story that ends in a table (a hostile file).
                d.story_mut(st).unwrap().pop();
            }
            let to = d.delete_range(&at(st, &[0, 0, 0, 0], 0), &at(st, &[1, 1, 0, 0], 1)).unwrap();
            assert_eq!(shape(&d, st), [""], "{kind:?} trailing {trailing}");
            assert_eq!(to, at(st, &[0], 0), "{kind:?} trailing {trailing}");
        }
    }
}

/// Content controls pair their markers within one block list (a story, or a cell), so a
/// marker in a table never has its partner outside it: a control inside a table removed whole
/// goes with it, and one the range only enters keeps both markers (the control is emptied).
#[test]
fn removing_a_whole_table_keeps_a_control_the_range_only_partly_covers() {
    use crate::control::ContentControl;
    let start = || InlineObject::ControlStart { control: Box::new(ContentControl::default()) };
    for kind in STORIES {
        let (mut d, st) = story_doc(kind, &["before", "after"]);
        put_table(&mut d, st, &[1], 1, 1, &["c"]);
        // One control around "efo" in "before", one around the cell's text.
        d.insert_object(&at(st, &[0], 4), InlineObject::ControlEnd, &CharProps::default()).unwrap();
        let in_before = d.insert_object(&at(st, &[0], 1), start(), &CharProps::default()).unwrap();
        d.insert_object(&at(st, &[1, 0, 0, 0], 1), InlineObject::ControlEnd, &CharProps::default()).unwrap();
        d.insert_object(&at(st, &[1, 0, 0, 0], 0), start(), &CharProps::default()).unwrap();
        assert_eq!(d.control_ranges(st).len(), 2, "setup");
        let end = d.para(st, &Path(vec![1, 0, 0, 0])).unwrap().len();
        // From inside the first control to the end of the table.
        d.delete_range(&Pos { off: in_before.off + 1, ..in_before }, &at(st, &[1, 0, 0, 0], end)).unwrap();
        assert_eq!(shape(&d, st), ["b\u{FFFC}e\u{FFFC}after"], "{kind:?}: the table goes, the paragraphs join");
        let ranges = d.control_ranges(st);
        assert_eq!(ranges.len(), 1, "{kind:?}: {ranges:?}");
        assert!(ranges.iter().all(|r| r.start.path == Path::top(0) && r.end.path == Path::top(0)), "{kind:?}");
        let objects = d.para(st, &Path::top(0)).map_or(0, |p| p.objects.len());
        assert_eq!(objects, 2, "{kind:?}: no orphan markers left");
    }
}

#[test]
fn a_table_nested_deeper_than_the_paragraph_walk_is_never_removed_whole() {
    // The deepest nesting allowed, each table in the first cell of the one around it, ahead of
    // that cell's paragraph: the innermost paragraphs come first in the document but the
    // paragraph walk stops short.
    const { assert!(MAX_TABLE_DEPTH > crate::PARA_WALK_DEPTH) };
    let mut t = Table::new(1, 1, 200.0);
    if let Some(cell) = t.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
        cell.blocks = vec![para_block(Paragraph::with_text("deep", CharProps::default()))];
    }
    for _ in 1..MAX_TABLE_DEPTH {
        let mut outer = Table::new(1, 1, 200.0);
        if let Some(cell) = outer.rows.get_mut(0).and_then(|r| r.cells.get_mut(0)) {
            cell.blocks.insert(0, Arc::new(Block::Table(t)));
        }
        t = outer;
    }
    let mut d = doc(&["before", "after"]);
    d.insert_block(StoryRef::Body, &Path::top(1), Block::Table(t)).unwrap();
    let first = d.para_paths(StoryRef::Body).into_iter().find(|p| p.0.first() == Some(&1)).unwrap();
    d.delete_range(&Pos { story: StoryRef::Body, path: first, off: 0 }, &Pos::body(2, 0)).unwrap();
    assert!(d.body.get(1).is_some_and(|b| b.as_table().is_some()), "a table with paragraphs the walk never saw was removed");
}
#[test]
fn adopting_a_document_renumbers_what_it_refers_to() {
    use crate::para::NoteKind;
    use crate::{Comment, Revision, RevisionKind};
    // Ours already has a footnote, a comment, a list and a revision with the ids the other's use.
    let mut ours = doc(&["ours"]);
    let our_note = ours.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("our note", CharProps::default()))]);
    ours.comments.insert(0, Comment { part: our_note, ..Comment::default() });
    let our_list = Arc::make_mut(&mut ours.numbering).add_list(crate::numbering::ListKind::Bullet);
    ours.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });

    let mut theirs = doc(&["theirs"]);
    let note = theirs.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("their note", CharProps::default()))]);
    let said = theirs.add_part(PartKind::Comment, vec![para_block(Paragraph::with_text("their comment", CharProps::default()))]);
    theirs.comments.insert(0, Comment { author: "Them".into(), part: said, durable_id: Some("0A0B0C0D".into()), ..Comment::default() });
    let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Bullet);
    assert_eq!(list, our_list);
    theirs.revisions.push(Revision { kind: RevisionKind::Delete, ..Revision::default() });
    let mut style = crate::styles::Style { id: "TheirList".into(), name: "Their List".into(), ..Default::default() };
    style.para.numbering = Some(crate::props::NumRef { num: list, level: 0 });
    Arc::make_mut(&mut theirs.styles).upsert(style);
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.numbering = Some(crate::props::NumRef { num: list, level: 0 });
    p.runs[0].props.del = Some(0);
    // An insertion naming a revision it doesn't have.
    p.runs[0].props.ins = Some(7);
    let props = p.props_of_char(0).clone();
    p.insert_object(0, InlineObject::NoteRef { kind: NoteKind::Footnote, id: note, custom: String::new() }, &props).unwrap();
    p.insert_object(0, InlineObject::CommentStart { id: 0 }, &props).unwrap();

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let new_list = p.props.numbering.unwrap().num;
    assert_ne!(new_list, our_list);
    assert!(ours.numbering.num(new_list).is_some());
    assert_eq!(ours.styles.get("TheirList").and_then(|s| s.para.numbering).map(|n| n.num), Some(new_list));
    // Their deletion is their revision, after ours.
    let del = p.runs.iter().find_map(|r| r.props.del).unwrap();
    assert_eq!(ours.revisions.get(del as usize).map(|r| r.kind), Some(RevisionKind::Delete));
    assert!(p.runs.iter().all(|r| r.props.ins.is_none()));
    // Their note and comment come along under ids of their own.
    let (note_id, comment_id) = p.objects.iter().fold((None, None), |(n, c), o| match o {
        InlineObject::NoteRef { id, .. } => (Some(*id), c),
        InlineObject::CommentStart { id } => (n, Some(*id)),
        _ => (n, c),
    });
    let text = |id: u32| {
        ours.parts
            .get(&id)
            .map(|p| p.blocks.iter().map(|b| if let Block::Para(p) = &**b { p.text.clone() } else { String::new() }).collect::<String>())
    };
    assert_eq!(text(note_id.unwrap()).as_deref(), Some("their note"));
    let comment = ours.comments.get(&comment_id.unwrap()).unwrap();
    assert_eq!((comment.author.as_str(), text(comment.part).as_deref()), ("Them", Some("their comment")));
    // Its durable id is the other document's: the writer gives the copy one of its own.
    assert_eq!(comment.durable_id, None);
    assert_eq!(text(our_note).as_deref(), Some("our note"));
}

#[test]
fn a_kept_character_style_leaves_what_it_doesnt_set_to_the_paragraph_style() {
    use crate::styles::{Style, StyleKind, StyleSheet};
    let mut ours = doc(&["ours"]);
    let mut theirs = doc(&["theirs"]);
    theirs.styles = Arc::new(StyleSheet::empty());
    Arc::make_mut(&mut theirs.styles).default_chr = CharProps { size: Some(9.0), ..Default::default() };
    let big = CharProps { size: Some(20.0), ..Default::default() };
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Big".into(), name: "Big".into(), chr: big, ..Default::default() });
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Link".into(), name: "Link".into(), kind: StyleKind::Character, ..Default::default() });
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.props.style = Some("Big".into());
    p.runs[0].props.style = Some("Link".into());

    let frag = ours.adopt_with(theirs, true);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    assert_eq!(ours.styles.resolve_char(p.props.style.as_deref(), &p.runs[0].props).size, 20.0);
}

#[test]
fn kept_styles_renamed_on_adoption_are_renamed_in_list_levels_too() {
    use crate::styles::Style;
    let mut ours = doc(&["ours"]);
    Arc::make_mut(&mut ours.styles).upsert(Style { id: "Heading1".into(), name: "heading 1".into(), ..Default::default() });
    let mut theirs = doc(&["theirs"]);
    Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Heading1".into(), name: "heading 1".into(), ..Default::default() });
    let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Numbered);
    let abs = theirs.numbering.nums.iter().find(|n| n.id == list).map(|n| n.abstract_id).unwrap();
    let a = Arc::make_mut(&mut theirs.numbering).abstracts.iter_mut().find(|a| a.id == abs).unwrap();
    a.levels[0].style = Some("Heading1".into());
    let level = a.levels[0].clone();
    Arc::make_mut(&mut theirs.numbering).nums.iter_mut().find(|n| n.id == list).unwrap().level_overrides.push((1, level));

    let before = ours.numbering.abstracts.len();
    ours.adopt_with(theirs, true);
    let copied = &ours.numbering.abstracts[before..];
    let styles: Vec<_> = copied
        .iter()
        .flat_map(|a| a.levels.iter())
        .chain(ours.numbering.nums.iter().flat_map(|n| n.level_overrides.iter().map(|(_, l)| l)))
        .filter_map(|l| l.style.clone())
        .collect();
    assert_eq!(styles.len(), 2, "{styles:?}");
    for st in &styles {
        assert_ne!(st, "Heading1");
        assert!(ours.styles.get(st).is_some(), "{st}");
    }
}

#[test]
fn an_adopted_section_breaks_tracked_change_names_its_revision() {
    use crate::{Revision, RevisionKind, SectionProps};
    let mut ours = doc(&["ours"]);
    ours.revisions.push(Revision { kind: RevisionKind::Insert, ..Revision::default() });
    let mut theirs = doc(&["theirs"]);
    theirs.revisions.push(Revision { kind: RevisionKind::Format, ..Revision::default() });
    let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.section = Some(Box::new(SectionProps { fmt_change: crate::props::PropChange::boxed(0, SectionProps::default()), ..SectionProps::default() }));

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let rev = p.section.as_ref().and_then(|s| s.fmt_change.as_ref()).map(|c| c.rev);
    assert_eq!(rev.and_then(|r| ours.revisions.get(r as usize)).map(|r| r.kind), Some(RevisionKind::Format));
}

#[test]
fn an_adopted_tracked_format_change_keeps_its_old_styles_and_list() {
    use crate::props::{NumRef, ParaProps, PropChange};
    use crate::{Revision, RevisionKind};
    for keep in [false, true] {
        let mut ours = doc(&["ours"]);
        let our_list = Arc::make_mut(&mut ours.numbering).add_list(crate::numbering::ListKind::Bullet);
        let mut theirs = doc(&["theirs"]);
        theirs.revisions.push(Revision { kind: RevisionKind::Format, ..Revision::default() });
        let list = Arc::make_mut(&mut theirs.numbering).add_list(crate::numbering::ListKind::Bullet);
        assert_eq!(list, our_list);
        let p = theirs.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        // Live and old props name the same styles (ours has them too) and their list.
        p.props.style = Some("Quote".into());
        p.props.numbering = Some(NumRef { num: list, level: 0 });
        let old = ParaProps { style: Some("Quote".into()), numbering: Some(NumRef { num: list, level: 0 }), ..ParaProps::default() };
        p.props.fmt_change = PropChange::boxed(0, old);
        p.runs[0].props.style = Some("Strong".into());
        p.runs[0].props.fmt_change = PropChange::boxed(0, CharProps { style: Some("Strong".into()), ..CharProps::default() });

        let frag = ours.adopt_with(theirs, keep);
        let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
        let old = &p.props.fmt_change.as_ref().unwrap().old;
        assert_eq!((&old.style, old.numbering), (&p.props.style, p.props.numbering), "keep_styles {keep}");
        assert_ne!(old.numbering.map(|n| n.num), Some(our_list));
        let run = &p.runs[0].props;
        assert_eq!(run.fmt_change.as_ref().unwrap().old.style, run.style, "keep_styles {keep}");
    }
}

#[test]
fn adopted_styles_never_become_our_defaults() {
    use crate::styles::{Style, StyleKind};
    for keep in [false, true] {
        let mut ours = doc(&["ours"]);
        let mut theirs = doc(&["theirs"]);
        // A localized default character style, and one whose id we have too.
        Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Absatz".into(), kind: StyleKind::Character, default: true, ..Default::default() });
        Arc::make_mut(&mut theirs.styles).upsert(Style { id: "Strong".into(), kind: StyleKind::Character, default: true, ..Default::default() });
        ours.adopt_with(theirs, keep);
        assert!(ours.styles.styles.iter().all(|s| !s.default), "keep_styles {keep}");
    }
}

#[test]
fn adopted_permission_ranges_keep_ids_of_their_own() {
    let perm = |id, editor: &str| InlineObject::PermStart { id, group: String::new(), editor: editor.into() };
    let mut ours = doc(&["ours"]);
    ours.insert_object(&Pos::body(0, 4), InlineObject::PermEnd { id: 0 }, &CharProps::default()).unwrap();
    ours.insert_object(&Pos::body(0, 0), perm(0, "us"), &CharProps::default()).unwrap();
    // Theirs: a closed range and one left open, numbered from 0 like ours.
    let mut theirs = doc(&["theirs"]);
    theirs.insert_object(&Pos::body(0, 6), perm(1, "them"), &CharProps::default()).unwrap();
    theirs.insert_object(&Pos::body(0, 6), InlineObject::PermEnd { id: 0 }, &CharProps::default()).unwrap();
    theirs.insert_object(&Pos::body(0, 0), perm(0, "them"), &CharProps::default()).unwrap();

    let frag = ours.adopt(theirs);
    let Some(Block::Para(p)) = frag.blocks.first() else { panic!() };
    let ids: Vec<u32> = p
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::PermStart { id, .. } | InlineObject::PermEnd { id } => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(!ids.contains(&0), "{ids:?}");
    assert_eq!(ids[0], ids[1], "a range's start and end still pair: {ids:?}");
    assert_ne!(ids[1], ids[2]);
}

#[test]
fn an_adopted_notes_text_box_gets_a_story_of_its_own() {
    use crate::para::NoteKind;
    // Ours has a text box under the id their note's text box has.
    let mut ours = doc(&["ours"]);
    ours.add_part(PartKind::Footnote, Vec::new());
    let our_box = text_box(&mut ours, &Pos::body(0, 0), "our box");
    let mut theirs = doc(&["theirs"]);
    let note = theirs.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text("note", CharProps::default()))]);
    let their_box = theirs.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text("their box", CharProps::default()))]);
    assert_eq!(their_box, our_box);
    theirs
        .insert_object(&Pos { story: StoryRef::Part(note), path: Path::top(0), off: 0 }, box_shape(Some(their_box)), &CharProps::default())
        .unwrap();
    theirs
        .insert_object(&Pos::body(0, 0), InlineObject::NoteRef { kind: NoteKind::Footnote, id: note, custom: String::new() }, &CharProps::default())
        .unwrap();

    let blocks = ours.adopt(theirs).blocks;
    let Some(Block::Para(p)) = blocks.first() else { panic!() };
    let new_note = p.objects.iter().find_map(|o| if let InlineObject::NoteRef { id, .. } = o { Some(*id) } else { None }).unwrap();
    let story = ours.parts[&new_note]
        .blocks
        .iter()
        .find_map(|b| if let Block::Para(p) = &**b { p.objects.iter().find_map(|o| o.text_boxes().first().copied()) } else { None })
        .unwrap();
    assert_ne!(story, our_box);
    let part = &ours.parts[&story];
    assert_eq!(part.kind, PartKind::TextBox);
    assert!(matches!(part.blocks.first().map(|b| &**b), Some(Block::Para(p)) if p.text == "their box"));
}

#[test]
fn media_of_blocks_collects_graphic_and_group_images() {
    let mut d = doc(&["test"]);
    d.media.insert("graphic_img.png".into(), Arc::new(vec![1, 2, 3]));
    d.media.insert("group_img.png".into(), Arc::new(vec![4, 5, 6]));

    let graphic = crate::graphic::Graphic {
        kind: crate::graphic::GraphicKind::Diagram,
        items: vec![crate::graphic::GraphicItem::Image { rect: [0.0, 0.0, 10.0, 10.0], media: "graphic_img.png".into() }],
        ..Default::default()
    };
    let group = InlineObject::Group {
        w: 50.0,
        h: 50.0,
        float: Default::default(),
        ch_w: 50.0,
        ch_h: 50.0,
        canvas: None,
        children: vec![crate::para::GroupChild {
            x: 0.0,
            y: 0.0,
            obj: InlineObject::Image {
                media: "group_img.png".into(),
                w: 10.0,
                h: 10.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            },
        }],
    };
    let mut p = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    p.objects.push(InlineObject::Graphic { w: 100.0, h: 100.0, float: Default::default(), alt: String::new(), graphic: Arc::new(graphic) });
    p.objects.push(group);
    let blocks = vec![Block::Para(p)];
    let collected = d.media_of_blocks(&blocks);
    assert!(collected.contains_key("graphic_img.png"));
    assert!(collected.contains_key("group_img.png"));
}

#[test]
fn insert_fragment_remaps_conflicting_media_keys() {
    let mut d = doc(&["destination"]);
    d.media.insert("image1.png".into(), Arc::new(vec![1, 1, 1]));

    let mut frag_media = std::collections::BTreeMap::new();
    frag_media.insert("image1.png".into(), Arc::new(vec![2, 2, 2]));

    let mut p = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    p.objects.push(InlineObject::Image {
        media: "image1.png".into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    });
    let frag = Fragment::new(vec![Block::Para(p)], Default::default(), frag_media);

    let pos = Pos::body(0, 0);
    d.insert_fragment(&pos, &frag).unwrap();
    // The original destination media is preserved.
    assert_eq!(d.media["image1.png"].as_slice(), &[1, 1, 1]);
    // A second media key was created for the conflicting fragment media.
    assert_eq!(d.media.len(), 2);
    let other_key = d.media.keys().find(|k| k.as_str() != "image1.png").unwrap();
    assert_eq!(d.media[other_key].as_slice(), &[2, 2, 2]);
    // The inserted paragraph references the remapped key.
    let para = d.para(StoryRef::Body, &Path::top(0)).unwrap();
    let remapped = para.objects.iter().find_map(|o| if let InlineObject::Image { media, .. } = o { Some(media.as_str()) } else { None }).unwrap();
    assert_eq!(remapped, other_key);
}

#[test]
fn adopt_fragment_copies_and_remaps_conflicting_media_in_blocks_and_text_boxes() {
    let mut d = doc(&["destination"]);
    d.media.insert("image1.png".into(), Arc::new(vec![1, 1, 1]));

    let mut frag_media = std::collections::BTreeMap::new();
    frag_media.insert("image1.png".into(), Arc::new(vec![2, 2, 2]));
    frag_media.insert("missing.png".into(), Arc::new(vec![3, 3, 3]));

    let img = |key: &str| InlineObject::Image {
        media: key.into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };

    let mut tb_para = Paragraph::with_text(&crate::para::OBJ.to_string(), CharProps::default());
    tb_para.objects.push(img("image1.png"));
    let mut parts = std::collections::BTreeMap::new();
    parts.insert(7, Part { kind: PartKind::TextBox, blocks: vec![para_block(tb_para)], body: Default::default() });

    let mut top_para = Paragraph::with_text(&format!("{}{}", crate::para::OBJ, crate::para::OBJ), CharProps::default());
    top_para.objects.push(img("missing.png"));
    top_para.objects.push(InlineObject::Shape {
        kind: crate::para::ShapeKind::TextBox,
        w: 40.0,
        h: 40.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: Default::default(),
        story: Some(7),
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    });
    let frag = Fragment::new(vec![Block::Para(top_para)], parts, frag_media);

    let adopted = d.adopt_fragment(&frag);
    assert_eq!(d.media["image1.png"].as_slice(), &[1, 1, 1]);
    assert_eq!(d.media["missing.png"].as_slice(), &[3, 3, 3]);
    let remapped_key = d.media.keys().find(|k| k.as_str() != "image1.png" && k.as_str() != "missing.png").unwrap();
    assert_eq!(d.media[remapped_key].as_slice(), &[2, 2, 2]);

    let adopted_para = adopted[0].as_para().unwrap();
    assert!(matches!(&adopted_para.objects[0], InlineObject::Image { media, .. } if media == "missing.png"));
    let adopted_tb_id = adopted_para.objects[1].text_box().unwrap();
    let adopted_tb_para = d.parts[&adopted_tb_id].blocks[0].as_para().unwrap();
    assert!(matches!(&adopted_tb_para.objects[0], InlineObject::Image { media, .. } if media == remapped_key));
}

/// #6788: splitting a paragraph after its first letters leaves the drop cap on the first
/// paragraph only; the new one (also when it is empty) is plain. A split at offset 0 is unchanged.
#[test]
fn split_paragraph_keeps_the_drop_cap_on_the_first_paragraph_only() {
    let drop_cap = |d: &Document, i: usize| {
        let p = d.body.get(i).and_then(|b| b.as_para()).map(|p| p.props.clone()).unwrap_or_default();
        (p.drop_cap, p.drop_cap_margin, p.drop_cap_distance, p.drop_cap_font)
    };
    let capped = |text: &str| {
        let mut d = doc(&[text]);
        if let Ok(p) = d.para_mut(StoryRef::Body, &Path::top(0)) {
            p.props.drop_cap = Some(3);
            p.props.drop_cap_margin = Some(true);
            p.props.drop_cap_distance = Some(4.0);
            p.props.drop_cap_font = Some("Serif".into());
        }
        d
    };
    let cap = (Some(3), Some(true), Some(4.0), Some("Serif".to_string()));
    let plain = (None, None, None, None);

    let mut d = capped("Sugar and knowledge");
    d.split_paragraph(&Pos::body(0, 10)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), plain.clone()));

    let mut d = capped("Sugar");
    d.split_paragraph(&Pos::body(0, 5)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), plain.clone()));

    // At offset 0 nothing changes: both paragraphs keep the properties, as before.
    let mut d = capped("Sugar");
    d.split_paragraph(&Pos::body(0, 0)).unwrap();
    assert_eq!((drop_cap(&d, 0), drop_cap(&d, 1)), (cap.clone(), cap));
}

/// #5906: Copying a range spanning from inside a table to an outside paragraph preserves the table.
#[test]
fn copy_range_preserves_table_structure_across_blocks() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("A1", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("B1", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("A2", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("B2", CharProps::default()))];
    d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::with_text("Trailing", CharProps::default())))];
    let start = d.start_of(StoryRef::Body);
    let end = d.end_of(StoryRef::Body);
    let frag = d.copy_range(&start, &end);
    assert_eq!(frag.blocks.len(), 2, "expected table and trailing paragraph, got {:?}", frag.blocks);
    let Block::Table(tbl) = &frag.blocks[0] else { panic!("first block should be Table") };
    assert_eq!(tbl.rows.len(), 2, "copied table row count");
    assert_eq!(tbl.cols(), 2, "copied table col count");
    let c00 = tbl.rows[0].cells[0].blocks.first().and_then(|b| match &**b {
        Block::Para(p) => Some(p.text.as_str()),
        _ => None,
    });
    assert_eq!(c00, Some("A1"), "cell (0, 0) text");
    let Block::Para(trail) = &frag.blocks[1] else { panic!("second block should be Para") };
    assert_eq!(trail.text.as_str(), "Trailing");
}

/// #5906: Copying a range enclosing a table between paragraphs preserves the table block.
#[test]
fn copy_range_preserves_table_between_paragraphs() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("A1", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("B1", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("A2", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("B2", CharProps::default()))];
    d.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Intro", CharProps::default()))),
        Arc::new(Block::Table(t)),
        Arc::new(Block::Para(Paragraph::with_text("Outro", CharProps::default()))),
    ];
    let start = Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 };
    let end = d.end_of(StoryRef::Body);
    let frag = d.copy_range(&start, &end);
    assert_eq!(frag.blocks.len(), 3, "expected intro, table, and outro, got {:?}", frag.blocks);
    assert!(matches!(&frag.blocks[0], Block::Para(p) if p.text == "Intro"));
    let Block::Table(tbl) = &frag.blocks[1] else { panic!("second block should be Table") };
    assert_eq!(tbl.rows.len(), 2, "copied table row count");
    assert_eq!(tbl.cols(), 2, "copied table col count");
    assert!(matches!(&frag.blocks[2], Block::Para(p) if p.text == "Outro"));
}

/// #5906: Copy range across cells inside a table preserves all traversed paragraphs in linear order.
#[test]
fn copy_range_linear_cross_cells_preserves_all_traversed_paragraphs() {
    let mut d = Document::new();
    let mut t = Table::new(3, 3, 300.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = vec![para_block(Paragraph::with_text(&format!("R{r}C{c}"), CharProps::default()))];
        }
    }
    d.body = vec![Arc::new(Block::Table(t))];
    // Start at (0, 1) offset 1 ("0C1"), end at (1, 1) offset 3 ("R1C")
    let a = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 1 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![0, 1, 1, 0]), off: 3 };
    let frag = d.copy_range(&a, &b);
    assert_eq!(frag.blocks.len(), 4, "all 4 traversed cells in linear order");
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["0C1", "R0C2", "R1C0", "R1C"]);
}

/// #5906: Copy range from paragraph before table into non-corner cell preserves all traversed text in linear order.
#[test]
fn copy_range_from_para_before_table_to_non_corner_cell() {
    let mut d = Document::new();
    let mut t = Table::new(3, 3, 300.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for (c, cell) in row.cells.iter_mut().enumerate() {
            cell.blocks = vec![para_block(Paragraph::with_text(&format!("R{r}C{c}"), CharProps::default()))];
        }
    }
    d.body = vec![Arc::new(Block::Para(Paragraph::with_text("LeadingText", CharProps::default()))), Arc::new(Block::Table(t))];
    let a = Pos { story: StoryRef::Body, path: Path(vec![0]), off: 7 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![1, 1, 1, 0]), off: 3 };
    let frag = d.copy_range(&a, &b);
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["Text", "R0C0", "R0C1", "R0C2", "R1C0", "R1C"]);
}

/// #5906: Copy range from non-corner cell into following paragraph preserves all traversed text in linear order.
#[test]
fn copy_range_from_cell_into_para_after_table() {
    let mut d = Document::new();
    let mut t = Table::new(2, 2, 200.0);
    t.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("Hello", CharProps::default()))];
    t.rows[0].cells[1].blocks = vec![para_block(Paragraph::with_text("World", CharProps::default()))];
    t.rows[1].cells[0].blocks = vec![para_block(Paragraph::with_text("Foo", CharProps::default()))];
    t.rows[1].cells[1].blocks = vec![para_block(Paragraph::with_text("Bar", CharProps::default()))];
    d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::with_text("Trailing", CharProps::default())))];
    let a = Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 1 };
    let b = Pos { story: StoryRef::Body, path: Path(vec![1]), off: 5 };
    let frag = d.copy_range(&a, &b);
    let texts: Vec<&str> = frag
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Para(p) => Some(p.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["orld", "Foo", "Bar", "Trail"]);
}
