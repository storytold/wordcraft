use super::*;
use wordcraft_doc::section::NumFormat;

fn doc() -> Session {
    Session::new(wordcraft_doc::Document::from_text("one\ntwo\nthree"))
}

fn with_section(f: impl Fn(&mut Value)) -> Value {
    let mut v = serde_json::to_value(SectionProps::default()).unwrap();
    f(&mut v);
    json!({"section": v})
}

/// `layout.pageSetup {section}` checks the values like the dedicated commands do.
#[test]
fn page_setup_section_is_validated() {
    let mut s = doc();
    let before = sect(&s);
    // Refused with an error, nothing changes: non-finite (overflowing), margins that leave no text room.
    for (what, p) in [
        ("inf width", with_section(|v| v["pageW"] = json!(1e300))),
        ("inf margin", with_section(|v| v["marginTop"] = json!(1e300))),
        ("inf header", with_section(|v| v["header"] = json!(1e300))),
        ("inf column space", with_section(|v| v["columns"]["space"] = json!(1e300))),
        ("inf column width", with_section(|v| v["columns"]["widths"] = json!([[1e300, 0.0], [100.0, 0.0]]))),
        ("inf line number distance", with_section(|v| v["lineNumbers"] = json!({"distance": 1e300}))),
        ("inf grid pitch", with_section(|v| v["docGrid"] = json!({"type": "lines", "linePitch": 1e300, "charSpace": 0}))),
        ("inf border space", with_section(|v| v["pageBorders"] = json!({"top": {"style": "single", "width": 1.0, "space": 1e300}}))),
        ("inf border width", with_section(|v| v["pageBorders"] = json!({"top": {"style": "single", "width": 1e300, "space": 1.0}}))),
        ("margins > page", with_section(|v| v["marginLeft"] = json!(5000.0))),
        ("margins eat the height", with_section(|v| v["marginTop"] = json!(700.0))),
        ("gutter eats the width", with_section(|v| v["gutter"] = json!(600.0))),
        ("negative page", with_section(|v| v["pageW"] = json!(-5.0))),
        ("zero page height", with_section(|v| v["pageH"] = json!(0.0))),
    ] {
        assert!(s.run("layout.pageSetup", &p).is_err(), "{what}");
        assert_eq!(sect(&s), before, "{what}");
    }
    // Clamped.
    s.run(
        "layout.pageSetup",
        &with_section(|v| {
            v["pageW"] = json!(100.0);
            v["pageH"] = json!(100.0);
            v["marginTop"] = json!(-10.0);
            v["marginBottom"] = json!(0.0);
            v["marginLeft"] = json!(-10.0);
            v["marginRight"] = json!(0.0);
            v["header"] = json!(-3.0);
            v["footer"] = json!(1e6);
            v["columns"]["count"] = json!(1000);
            v["columns"]["space"] = json!(-4.0);
            v["lineNumbers"] = json!({"countBy": 0, "start": 0, "distance": 1e6, "restart": "page"});
            v["docGrid"] = json!({"type": "lines", "linePitch": 1e9, "charSpace": 2_000_000_000});
            v["pageNumStart"] = json!(4_000_000_000u64);
            v["footnotePr"] = json!({"numStart": 4_000_000_000u64});
            v["endnotePr"] = json!({"numStart": 0});
            v["pageBorders"] =
                json!({"top": {"style": "single", "width": 1e6, "space": -5.0}, "left": {"style": "single", "width": 0.0, "space": 1e6}});
        }),
    )
    .unwrap();
    let x = sect(&s);
    assert_eq!((x.page_w, x.page_h), (100.0, 100.0));
    assert_eq!(x.margin_top, -10.0);
    assert_eq!(x.margin_left, 0.0);
    assert_eq!(x.header, 0.0);
    assert_eq!(x.footer, x.page_h, "a footer distance stays on the page");
    assert_eq!(x.columns.count, 12);
    assert_eq!(x.columns.space, 0.0);
    let l = x.line_numbers.unwrap();
    assert_eq!((l.count_by, l.start, l.distance), (1, 1, 1584.0));
    let g = x.doc_grid.unwrap();
    assert_eq!((g.line_pitch, g.char_space), (wordcraft_doc::section::MAX_GRID_PITCH, wordcraft_doc::section::MAX_CHAR_SPACE));
    assert_eq!(x.page_num_start, Some(100_000));
    assert_eq!(x.footnote_pr.num_start, Some(wordcraft_doc::section::MAX_NOTE_START));
    assert_eq!(x.endnote_pr.num_start, Some(1));
    let b = x.page_borders.unwrap();
    let (t, lf) = (b.top.unwrap(), b.left.unwrap());
    assert_eq!((t.width, t.space), (6.0, 0.0));
    assert_eq!((lf.width, lf.space), (0.25, 31.0));
    // Huge pages clamp; columns and widths agree; orientation follows the sides.
    let mut s = doc();
    s.run(
        "layout.pageSetup",
        &with_section(|v| {
            v["pageW"] = json!(1e5);
            v["pageH"] = json!(792.0);
            v["landscape"] = json!(false);
            v["columns"]["count"] = json!(3);
            v["columns"]["widths"] = json!(vec![json!([1.0, 1e5]); 40]);
        }),
    )
    .unwrap();
    let x = sect(&s);
    assert_eq!(x.page_w, 1584.0);
    assert!(x.landscape, "wider than tall is landscape");
    assert_eq!(x.columns.widths.len(), 12);
    assert_eq!(x.columns.count, 12, "the count follows the widths");
    assert!(x.columns.widths.iter().all(|(w, sp)| *w >= 18.0 && (0.0..=300.0).contains(sp)));
    // One width is no custom layout: equal columns.
    s.run("layout.pageSetup", &with_section(|v| v["columns"]["widths"] = json!([[200.0, 0.0]]))).unwrap();
    assert!(sect(&s).columns.widths.is_empty());
}

/// A valid section still applies as given.
#[test]
fn page_setup_section_applies_a_valid_one() {
    let mut s = doc();
    s.run(
        "layout.pageSetup",
        &with_section(|v| {
            v["pageW"] = json!(595.0);
            v["pageH"] = json!(842.0);
            v["marginLeft"] = json!(50.0);
            v["columns"]["count"] = json!(2);
        }),
    )
    .unwrap();
    let x = sect(&s);
    assert_eq!((x.page_w, x.page_h, x.margin_left, x.columns.count), (595.0, 842.0, 50.0, 2));
}

/// A page smaller than the usual 36 pt of text room is fine with no margins; any margin or
/// gutter on it is refused.
#[test]
fn page_setup_section_allows_a_tiny_page_without_margins() {
    let tiny = |m: f32, g: f32| {
        with_section(|v| {
            v["pageW"] = json!(7.2);
            v["pageH"] = json!(20.0);
            for k in ["marginTop", "marginBottom", "marginLeft", "marginRight"] {
                v[k] = json!(m);
            }
            v["gutter"] = json!(g);
        })
    };
    let mut s = doc();
    let before = sect(&s);
    assert!(s.run("layout.pageSetup", &tiny(1.0, 0.0)).is_err(), "a margin on a tiny page");
    assert!(s.run("layout.pageSetup", &tiny(0.0, 1.0)).is_err(), "a gutter on a tiny page");
    assert_eq!(sect(&s), before);
    s.run("layout.pageSetup", &tiny(0.0, 0.0)).unwrap();
    assert_eq!((sect(&s).page_w, sect(&s).page_h), (7.2, 20.0));
}

#[test]
fn page_setup_section_keeps_exact_vertical_margins_and_checks_their_sizes() {
    let mut s = doc();
    s.doc.last_section.margin_top = -54.0;
    s.doc.last_section.margin_bottom = -48.0;

    let mut roundtrip = s.run("layout.pageSetup", &json!({})).unwrap();
    roundtrip["marginLeft"] = json!(60.0);
    s.run("layout.pageSetup", &json!({"section": roundtrip})).unwrap();
    let x = sect(&s);
    assert_eq!((x.margin_top, x.margin_bottom, x.margin_left), (-54.0, -48.0, 60.0));

    let too_tall = with_section(|v| {
        v["pageH"] = json!(100.0);
        v["marginTop"] = json!(-40.0);
        v["marginBottom"] = json!(-40.0);
    });
    assert!(s.run("layout.pageSetup", &too_tall).is_err(), "exact vertical margins whose sizes leave too little room must be refused");
}

/// Layout › Text Direction turns the section, or the table cell the caret is in; one undo step.
#[test]
fn text_direction_turns_the_section_or_the_cell() {
    use wordcraft_doc::props::TextDirection;
    let mut s = doc();
    s.run("layout.textDirection", &json!({"value": "down"})).unwrap();
    assert_eq!(sect(&s).text_direction, TextDirection::Down);
    assert_eq!(text_direction_at(&s), TextDirection::Down);
    // Without a value: the next one, like Word's button.
    s.run("layout.textDirection", &json!({})).unwrap();
    assert_eq!(sect(&s).text_direction, TextDirection::Up);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(sect(&s).text_direction, TextDirection::Down);
    assert!(s.run("layout.textDirection", &json!({"value": "diagonal"})).is_err());
    assert_eq!(sect(&s).text_direction, TextDirection::Down);
    // In a table cell it turns the cell, not the section.
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(s.sel.focus.path.cell().is_some());
    s.run("layout.textDirection", &json!({"value": "btLr"})).unwrap();
    assert_eq!(text_direction_at(&s), TextDirection::Up);
    assert_eq!(sect(&s).text_direction, TextDirection::Down);
}

/// #1206: each Margins and Columns preset is recognised after it's applied (Mirrored and
/// Office 2003 share three margins; mirror margins tell them apart), and a value no preset
/// gives is none of them.
#[test]
fn page_setup_presets_are_recognised() {
    let mut s = doc();
    for (id, _) in MARGIN_PRESETS {
        s.run("layout.margins", &json!({"preset": id})).unwrap();
        assert_eq!(margins_preset_at(&s), Some(id));
    }
    s.run("layout.margins", &json!({"left": 80.0})).unwrap();
    assert_eq!(margins_preset_at(&s), None);
    for (params, id) in [
        (json!({"count": 2}), "two"),
        (json!({"preset": "left"}), "left"),
        (json!({"count": 3}), "three"),
        (json!({"preset": "right"}), "right"),
        (json!({"count": 1}), "one"),
    ] {
        s.run("layout.columns", &params).unwrap();
        assert_eq!(columns_preset_at(&s), Some(id), "{params}");
    }
    s.run("layout.columns", &json!({"count": 4})).unwrap();
    assert_eq!(columns_preset_at(&s), None);
}

/// #852: a continuous section break with text selected goes before the selection and keeps
/// it, as in Word; it used to delete the text, so the first section came out empty. Saved and
/// opened again, both sections' text lays out on page 1, the second below the first.
#[test]
fn section_break_keeps_the_selected_text() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\ntwo"));
    s.run("select.text", &json!({"text": "one"})).unwrap();
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    assert_eq!(s.selected_text(), "one");
    assert_eq!(s.doc.sections().len(), 2);
    let texts = |d: &wordcraft_doc::Document| -> Vec<String> {
        d.body.iter().filter_map(|b| if let Block::Para(p) = &**b { Some(p.plain_text().to_string()) } else { None }).collect()
    };
    assert_eq!(texts(&s.doc), ["", "one", "two"]);
    // A backward selection in the middle of a paragraph keeps its text and direction too.
    let mut s = Session::new(wordcraft_doc::Document::from_text("alpha beta\ngamma"));
    let p = |off| Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off };
    s.sel = Selection { anchor: p(10), focus: p(6) };
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    assert_eq!(s.selected_text(), "beta");
    assert!(s.sel.anchor > s.sel.focus);
    assert_eq!(texts(&s.doc), ["alpha ", "beta", "gamma"]);

    // The issue's document: "one", a continuous break, "two" — both on page 1 after a round trip.
    let mut s = Session::new(wordcraft_doc::Document::from_text("one\ntwo"));
    s.run("select.text", &json!({"text": "one"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(back.sections().len(), 2);
    assert_eq!(back.last_section.start, SectionStart::Continuous);
    let mut s = Session::new(back);
    let l = s.layout();
    assert_eq!(l.pages.len(), 1);
    let mut lines: Vec<(String, f32)> = l.pages[0]
        .items
        .iter()
        .filter_map(|it| match it {
            crate::layout::Placed::Lines { path, y, .. } => {
                let Some(Block::Para(p)) = s.doc.body.get(path.last()).map(|b| &**b) else { return None };
                (!p.plain_text().is_empty()).then(|| (p.plain_text().to_string(), *y))
            }
            _ => None,
        })
        .collect();
    lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    let order: Vec<&str> = lines.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(order, ["one", "two"]);
}

/// More Columns: unequal widths with a line between, as one undo step.
#[test]
fn unequal_columns_with_a_line_between() {
    let mut s = doc();
    let tw = sect(&s).text_width();
    s.run("layout.columns", &json!({"widths": [[150.0, 24.0], [tw - 174.0, 0.0]], "separator": true})).unwrap();
    let c = sect(&s).columns;
    assert_eq!((c.count, c.separator, c.widths.len()), (2, true, 2));
    assert_eq!(c.widths.first(), Some(&(150.0, 24.0)));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(sect(&s).columns, Columns::default());
    // Too wide, too narrow, too many, or nonsense: refused.
    for bad in [json!([[tw, 36.0], [100.0, 0.0]]), json!([[5.0, 0.0], [100.0, 0.0]]), json!(vec![[40.0, 0.0]; 13]), json!("x")] {
        assert!(s.run("layout.columns", &json!({"widths": bad})).is_err(), "{bad}");
    }
}

/// Apply to: the whole document, or from the caret on (a continuous section break first).
#[test]
fn columns_apply_to_the_document_or_from_the_caret_on() {
    let mut s = doc();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.columns", &json!({"count": 3, "apply": "document"})).unwrap();
    assert!(s.doc.sections().iter().all(|(_, x)| x.columns.count == 3));
    let mut s = doc();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.columns", &json!({"count": 2, "apply": "forward"})).unwrap();
    let counts: Vec<u32> = s.doc.sections().iter().map(|(_, x)| x.columns.count).collect();
    assert_eq!(counts, vec![1, 2]);
    assert_eq!(s.doc.last_section.start, SectionStart::Continuous);
    assert!(s.run("layout.columns", &json!({"count": 2, "apply": "elsewhere"})).is_err());
}

/// Each section's paragraphs (a section break's own paragraph shows as "") and column count.
fn sections_of(s: &Session) -> Vec<(Vec<String>, u32)> {
    let mut from = 0;
    let mut out = Vec::new();
    for (end, x) in s.doc.sections() {
        let paras = (from..=end).map(|i| s.doc.para_at(&Pos::body(i, 0)).map(|p| p.text.clone()).unwrap_or_default()).collect();
        out.push((paras, x.columns.count));
        from = end + 1;
    }
    out
}

fn select(s: &mut Session, from: (usize, usize), to: (usize, usize)) {
    s.sel = Selection { anchor: Pos::body(from.0, from.1), focus: Pos::body(to.0, to.1) };
}

fn strs(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// Columns on selected text (#2024), as observed in Word: a continuous section break before
/// and after the selection, the columns on the section between, the rest left alone.
#[test]
fn columns_apply_to_the_selected_text() {
    let five = || Session::new(wordcraft_doc::Document::from_text("p1\np2\nalpha beta gamma\np4\np5"));
    // A whole paragraph (a triple-click takes its mark): each break gets a paragraph of its own.
    let mut s = five();
    select(&mut s, (2, 0), (3, 0));
    let whole = s.selected_text();
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", "p2", ""]), 1), (strs(&["alpha beta gamma", ""]), 2), (strs(&["p4", "p5"]), 1)]);
    assert!(s.doc.sections().iter().skip(1).all(|(_, x)| x.start == SectionStart::Continuous));
    assert_eq!(s.selected_text(), whole, "the paragraph stays selected");
    // The same paragraph again: its section changes, no new breaks.
    select(&mut s, (3, 0), (4, 0));
    s.run("layout.columns", &json!({"count": 3})).unwrap();
    assert_eq!(sections_of(&s).iter().map(|(_, n)| *n).collect::<Vec<_>>(), vec![1, 3, 1]);
    // Taking the section break along changes nothing more.
    select(&mut s, (3, 0), (5, 0));
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s).iter().map(|(_, n)| *n).collect::<Vec<_>>(), vec![1, 2, 1]);
    // One undo step takes the breaks and the columns away.
    let mut s = five();
    select(&mut s, (2, 0), (3, 0));
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", "p2", "alpha beta gamma", "p4", "p5"]), 1)]);

    // Words inside a paragraph: the breaks split it there.
    let mut s = five();
    select(&mut s, (2, 10), (2, 6));
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", "p2", "alpha "]), 1), (strs(&["beta"]), 2), (strs(&[" gamma", "p4", "p5"]), 1)]);
    assert_eq!(s.selected_text(), "beta");
    assert!(s.sel.anchor > s.sel.focus, "a backward selection stays backward");

    // At the document's start no break goes before it, at its end none after.
    let mut s = five();
    select(&mut s, (0, 0), (1, 0));
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", ""]), 2), (strs(&["p2", "alpha beta gamma", "p4", "p5"]), 1)]);
    let mut s = five();
    select(&mut s, (4, 0), (4, 2));
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", "p2", "alpha beta gamma", "p4", ""]), 1), (strs(&["p5"]), 2)]);
    // Select All: the whole document, no breaks.
    let mut s = five();
    s.run("select.all", &json!({})).unwrap();
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s), vec![(strs(&["p1", "p2", "alpha beta gamma", "p4", "p5"]), 2)]);

    // Without a selection the caret's section changes; "selection" then needs one.
    let mut s = five();
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    assert_eq!(sections_of(&s).len(), 1);
    assert!(s.run("layout.columns", &json!({"count": 2, "apply": "selection"})).is_err());
}

/// Each section's paragraphs and whether it is landscape.
fn orientations_of(s: &Session) -> Vec<(Vec<String>, bool)> {
    let mut from = 0;
    let mut out = Vec::new();
    for (end, x) in s.doc.sections() {
        let paras = (from..=end).map(|i| s.doc.para_at(&Pos::body(i, 0)).map(|p| p.text.clone()).unwrap_or_default()).collect();
        out.push((paras, x.landscape));
        from = end + 1;
    }
    out
}

fn landscape_flags(d: &wordcraft_doc::Document) -> Vec<bool> {
    d.sections().iter().map(|(_, x)| x.landscape).collect()
}

#[test]
fn orientation_defaults_to_existing_sections_with_body_selection() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("First\nMiddle paragraph\nLast"));
    select(&mut s, (1, 0), (1, 6));
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert_eq!(s.selected_text(), "Middle");
    assert_eq!(landscape_flags(&s.doc), vec![true]);
    assert_eq!(s.layout().pages.iter().map(|p| p.w > p.h).collect::<Vec<_>>(), vec![true]);
}

/// #6421: Explicit selected-text orientation puts next-page section breaks around the text.
#[test]
fn orientation_applies_to_the_selected_text() {
    let five = || Session::new(wordcraft_doc::Document::from_text("p1\np2\nalpha beta gamma\np4\np5"));
    let mut s = five();
    select(&mut s, (2, 0), (3, 0));
    let whole = s.selected_text();
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!(orientations_of(&s), vec![(strs(&["p1", "p2", ""]), false), (strs(&["alpha beta gamma", ""]), true), (strs(&["p4", "p5"]), false)]);
    assert!(s.doc.sections().iter().skip(1).all(|(_, x)| x.start == SectionStart::NextPage));
    assert_eq!(s.selected_text(), whole, "the paragraph stays selected");
    // Saved and opened again, the section breaks and their orientation stay.
    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(landscape_flags(&back), vec![false, true, false]);
    assert!(back.sections().iter().skip(1).all(|(_, x)| x.start == SectionStart::NextPage));
    // The same text again: nothing changes, no more breaks, no undo step.
    let depth = s.undo_depth();
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!((s.doc.sections().len(), s.undo_depth()), (3, depth));
    // And back to portrait: the section stays, turned.
    s.run("layout.orientation", &json!({"value": "portrait", "apply": "selection"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), vec![false, false, false]);

    // One undo step takes the breaks and the orientation away.
    let mut s = five();
    select(&mut s, (2, 0), (3, 0));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(orientations_of(&s), vec![(strs(&["p1", "p2", "alpha beta gamma", "p4", "p5"]), false)]);

    // Words inside a paragraph: the breaks split it there.
    let mut s = five();
    select(&mut s, (2, 10), (2, 6));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!(orientations_of(&s), vec![(strs(&["p1", "p2", "alpha "]), false), (strs(&["beta"]), true), (strs(&[" gamma", "p4", "p5"]), false)]);
    assert_eq!(s.selected_text(), "beta");

    // Without a value the selected text's own orientation flips.
    let mut s = five();
    select(&mut s, (2, 0), (3, 0));
    s.run("layout.orientation", &json!({"apply": "selection"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), vec![false, true, false]);

    // Select All: the whole document, no breaks.
    let mut s = five();
    s.run("select.all", &json!({})).unwrap();
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!(orientations_of(&s), vec![(strs(&["p1", "p2", "alpha beta gamma", "p4", "p5"]), true)]);
}

/// #6421 with #7107: selected text turned with an exact (negative) top and bottom margin. The
/// sections around keep the exact margins; the turned one gets their sizes as its sides, as
/// Page Setup's orientation does, and none of the three goes negative on a side.
#[test]
fn orientation_of_selected_text_keeps_exact_margins_around_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("p1\np2\nalpha beta gamma\np4\np5"));
    s.doc.last_section.margin_top = -60.0;
    s.doc.last_section.margin_bottom = -40.0;
    select(&mut s, (2, 0), (3, 0));
    let whole = s.selected_text();
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), vec![false, true, false]);
    let sections = s.doc.sections();
    let (before, turned, after) = (&sections[0].1, &sections[1].1, &sections[2].1);
    for x in [before, after] {
        assert_eq!((x.margin_top, x.margin_bottom), (-60.0, -40.0), "{x:?}");
    }
    assert!(turned.margin_top >= 0.0 && turned.margin_bottom >= 0.0, "{turned:?}");
    let mut sides = [turned.margin_left, turned.margin_right];
    sides.sort_by(f32::total_cmp);
    assert_eq!(sides, [40.0, 60.0], "the exact margins' sizes go to the sides of the turned text");
    assert_eq!(s.selected_text(), whole, "the paragraph stays selected");
    assert_eq!(s.layout().pages.iter().map(|p| p.w > p.h).collect::<Vec<_>>(), vec![false, true, false]);
}

/// #6421: the pages follow: portrait, landscape, portrait, each section on a page of its own.
#[test]
fn orientation_of_selected_text_shows_on_the_pages() {
    let mut s = Session::new(wordcraft_doc::Document::from_text(
        "p1
p2
alpha beta gamma
p4
p5",
    ));
    select(&mut s, (2, 0), (3, 0));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    let l = s.layout();
    let shape: Vec<bool> = l.pages.iter().map(|pg| pg.w > pg.h).collect();
    assert_eq!(shape, vec![false, true, false]);
}

/// #6421: a selection that starts at an existing section boundary gets no break of its own; the
/// section that starts continuous there starts a new page once its orientation differs, as in
/// Word, so a landscape section never shares a page with a portrait one.
#[test]
fn orientation_starts_a_new_page_at_a_continuous_boundary() {
    let mut s = Session::new(wordcraft_doc::Document::from_text(
        "a1
a2
b1
b2
c1",
    ));
    select(&mut s, (1, 0), (1, 0));
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    select(&mut s, (4, 0), (4, 0));
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    let ends: Vec<usize> = s.doc.sections().iter().map(|(e, _)| *e).collect();
    assert!(s.doc.sections()[1].1.start == SectionStart::Continuous);
    // The whole second section, from its first line to its break.
    select(&mut s, (ends[0] + 1, 0), (ends[1], 0));
    let result = s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    let props: wordcraft_doc::SectionProps = serde_json::from_value(result).unwrap();
    assert_eq!(props.start, SectionStart::NextPage, "the returned section matches its final boundary");
    assert_eq!(s.doc.sections().len(), 3, "no breaks added");
    assert_eq!(landscape_flags(&s.doc), vec![false, true, false]);
    assert_eq!(s.doc.sections()[1].1.start, SectionStart::NextPage);
    // Back to portrait: the break stays, the section stays on its own page.
    s.run("layout.orientation", &json!({"value": "portrait", "apply": "selection"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), vec![false, false, false]);
}

#[test]
fn section_scoped_orientation_separates_the_turned_section_on_both_sides() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("First\nSecond\nThird"));
    for at in [2, 1] {
        select(&mut s, (at, 0), (at, 0));
        s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    }
    let ends: Vec<_> = s.doc.sections().iter().map(|(end, _)| *end).collect();
    select(&mut s, (ends[0] + 1, 0), (ends[0] + 1, 0));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "section"})).unwrap();
    let sections = s.doc.sections();
    assert_eq!(sections.len(), 3);
    assert_eq!(landscape_flags(&s.doc), [false, true, false]);
    assert!(sections.iter().skip(1).all(|(_, x)| x.start == SectionStart::NextPage));
}

#[test]
fn section_scoped_orientation_preserves_boundaries_outside_the_turned_sections() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("First\nSecond\nThird"));
    for at in [2, 1] {
        select(&mut s, (at, 0), (at, 0));
        s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    }
    let ends: Vec<_> = s.doc.sections().iter().map(|(end, _)| *end).collect();
    s.doc.section_mut(ends[1]).set_landscape(true);
    select(&mut s, (0, 0), (ends[1], 0));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "section"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), [true, true, false]);
    assert_eq!(s.doc.sections()[2].1.start, SectionStart::Continuous);
}

/// #6421 (review): a selection that ends at the start of the next section does not include it.
/// Landscape section, then a portrait one: selecting from inside the first to the start of the
/// second and asking for landscape changes nothing (no section break, no undo step), and turning
/// without a value flips the selected landscape text, not the portrait section the end sits in.
#[test]
fn orientation_ignores_the_section_a_selection_only_touches_at_its_start() {
    let two = || {
        let mut s = Session::new(wordcraft_doc::Document::from_text(
            "a1
a2
b1
b2",
        ));
        select(&mut s, (2, 0), (2, 0));
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        select(&mut s, (0, 0), (0, 0));
        s.run("layout.orientation", &json!({"value": "landscape", "apply": "section"})).unwrap();
        assert_eq!(landscape_flags(&s.doc), vec![true, false]);
        s
    };
    let mut s = two();
    let next = s.doc.sections().first().map_or(0, |(e, _)| e + 1);
    select(&mut s, (0, 1), (next, 0));
    let (sections, depth) = (s.doc.sections().len(), s.undo_depth());
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    assert_eq!((s.doc.sections().len(), s.undo_depth()), (sections, depth), "already landscape: nothing changes");
    assert_eq!(landscape_flags(&s.doc), vec![true, false]);

    // Toggling reads the selected text (landscape), so it turns portrait and leaves the next
    // section alone.
    let mut s = two();
    select(&mut s, (0, 1), (next, 0));
    s.run("layout.orientation", &json!({"apply": "selection"})).unwrap();
    assert_eq!(landscape_flags(&s.doc), vec![true, false, false]);
    assert_eq!(s.doc.sections().len(), 3, "the text from the selection start turned portrait");
}

/// #6421 (review): the sections made at the selection's edges carry on the page numbers; only the
/// part before keeps an explicit start, so the numbering does not restart inside or after the
/// turned text.
#[test]
fn orientation_and_columns_for_selected_text_do_not_restart_page_numbers() {
    for (command, params) in
        [("layout.orientation", json!({"value": "landscape", "apply": "selection"})), ("layout.columns", json!({"count": 2, "apply": "selection"}))]
    {
        let mut s = Session::new(wordcraft_doc::Document::from_text("p1\np2\nalpha beta gamma\np4\np5"));
        s.run("layout.pageNumberFormat", &json!({"start": 5})).unwrap();
        select(&mut s, (2, 0), (3, 0));
        s.run(command, &params).unwrap();
        let starts: Vec<_> = s.doc.sections().iter().map(|(_, x)| x.page_num_start).collect();
        assert_eq!(starts, [Some(5), None, None], "{command}");
    }
    // The text from the document's start keeps the section's own start.
    let mut s = Session::new(wordcraft_doc::Document::from_text(
        "p1
p2
alpha beta gamma
p4
p5",
    ));
    s.run("layout.pageNumberFormat", &json!({"start": 5})).unwrap();
    select(&mut s, (0, 0), (1, 2));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).unwrap();
    let starts: Vec<Option<u32>> = s.doc.sections().iter().map(|(_, x)| x.page_num_start).collect();
    assert_eq!(starts, vec![Some(5), None]);
}

/// #6421: a selection across sections turns each of them; a caret alone, `apply: "section"` and a
/// selection outside the main text's top level keep turning the section as before. Junk is
/// refused or ignored, never a panic.
#[test]
fn orientation_keeps_its_section_scope_without_selected_body_text() {
    let three = || {
        let mut s = Session::new(wordcraft_doc::Document::from_text("a1\na2\nb1\nb2\nc1"));
        select(&mut s, (1, 0), (1, 0));
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        select(&mut s, (4, 0), (4, 0));
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        s
    };
    // A caret: the caret's section only, no breaks.
    let mut s = three();
    let n = s.doc.sections().len();
    select(&mut s, (0, 0), (0, 0));
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert_eq!(s.doc.sections().len(), n);
    assert_eq!(landscape_flags(&s.doc).iter().filter(|l| **l).count(), 1);
    assert!(landscape_flags(&s.doc)[0]);
    // apply "section" with text selected: no breaks either.
    let mut s = three();
    let n = s.doc.sections().len();
    select(&mut s, (0, 1), (0, 2));
    s.run("layout.orientation", &json!({"value": "landscape", "apply": "section"})).unwrap();
    assert_eq!(s.doc.sections().len(), n);
    assert_eq!(landscape_flags(&s.doc).iter().filter(|l| **l).count(), 1);
    // A selection across the first two sections turns both whole sections.
    let mut s = three();
    let end1 = s.doc.sections().get(1).map(|(e, _)| *e).unwrap_or(0);
    select(&mut s, (0, 0), (end1, 0));
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    let flags = landscape_flags(&s.doc);
    assert!(flags[0] && flags[1], "both sections the selection touches turn");
    assert!(!flags[2], "the section after the selection stays portrait");
    // "selection" needs selected text; junk values never panic.
    let mut s = three();
    select(&mut s, (0, 0), (0, 0));
    assert!(s.run("layout.orientation", &json!({"value": "landscape", "apply": "selection"})).is_err());
    assert!(s.run("layout.orientation", &json!({"value": "landscape", "apply": "elsewhere"})).is_err());
    for junk in [json!({"value": 7}), json!({"value": null, "apply": 3}), json!({"value": "sideways"}), json!([1, 2])] {
        let _ = s.run("layout.orientation", &junk);
    }
    // Text selected in a table cell: the section turns, no breaks inside a table.
    let mut s = Session::new(wordcraft_doc::Document::from_text("x"));
    s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    s.run("text.insert", &json!({"text": "cell text"})).unwrap();
    s.run("select.text", &json!({"text": "cell text"})).unwrap();
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert_eq!(s.doc.sections().len(), 1);
    assert!(landscape_flags(&s.doc)[0]);
    // Text selected in a header: its section turns, no breaks in the body.
    let mut s = Session::new(wordcraft_doc::Document::from_text("body"));
    s.run("insert.header", &json!({"text": "head words"})).unwrap();
    let id = sect(&s).headers.default.unwrap();
    let at = |off| Pos { story: StoryRef::Part(id), path: wordcraft_doc::Path::top(0), off };
    s.sel = Selection { anchor: at(0), focus: at(4) };
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    assert_eq!(s.doc.sections().len(), 1);
    assert!(landscape_flags(&s.doc)[0]);
}

/// #407 Line Numbers options: start, count by, distance and restart; options alone keep the
/// restart mode, `none` turns numbering off.
#[test]
fn line_numbering_options() {
    use wordcraft_doc::section::LineNumberRestart;
    let mut s = Session::new(wordcraft_doc::Document::from_text("One\nTwo"));
    s.run("layout.lineNumbers", &json!({"value": "restartSection", "start": 5, "countBy": 2, "distance": 18})).unwrap();
    let l = s.doc.last_section.line_numbers.clone().unwrap();
    assert_eq!((l.start, l.count_by, l.distance, l.restart), (5, 2, 18.0, LineNumberRestart::Section));
    s.run("layout.lineNumbers", &json!({"countBy": 1e9, "start": -3})).unwrap();
    let l = s.doc.last_section.line_numbers.clone().unwrap();
    assert_eq!((l.start, l.count_by, l.restart), (5, 100, LineNumberRestart::Section), "clamped, mode kept");
    s.run("layout.lineNumbers", &json!({"value": "none"})).unwrap();
    assert!(s.doc.last_section.line_numbers.is_none());
    assert!(s.run("layout.lineNumbers", &json!({"value": "sometimes"})).is_err());
}

/// #407 Hyphenation Options: options don't toggle automatic hyphenation; Manual finds a
/// word at a line start that would fit hyphenated on the line above, and an optional hyphen
/// there breaks the word.
#[test]
fn hyphenation_options_and_manual_hyphenation() {
    if crate::tests::no_language_data("hyphenation_options_and_manual_hyphenation") {
        return;
    }
    let mut s =
        Session::new(wordcraft_doc::Document::from_text(&"a extraordinarily be uncharacteristic of responsibilities the considerations ".repeat(12)));
    let r = s.run("layout.hyphenation", &json!({"zone": 36, "caps": false, "limit": 3})).unwrap();
    assert_eq!(r, json!({"value": false, "zone": 36.0, "caps": false, "limit": 3}));
    s.run("layout.hyphenation", &json!({})).unwrap();
    assert!(s.doc.settings.auto_hyphenation, "nothing given toggles");
    s.run("layout.hyphenation", &json!({"value": false})).unwrap();
    // Accept every candidate (which words they are depends on the fonts).
    let mut found = 0;
    let mut from = json!(null);
    while found < 5 {
        let c = s.run("layout.manualHyphenation", &json!({"from": from})).unwrap();
        if c["done"] == true {
            break;
        }
        let word = c["word"].as_str().unwrap().to_string();
        let pts = c["points"].as_array().unwrap();
        assert!(!pts.is_empty() && pts.contains(&c["suggest"]), "{c}");
        let at = c["suggest"].as_u64().unwrap() as usize;
        let mut pos = c["pos"].clone();
        let off = pos["off"].as_u64().unwrap() as usize + word.char_indices().nth(at).unwrap().0;
        pos["off"] = json!(off);
        s.run("caret.set", &json!({"pos": pos})).unwrap();
        s.run("text.optionalHyphen", &json!({})).unwrap();
        pos["off"] = json!(off + word.len());
        from = pos;
        found += 1;
    }
    // Some line of thirty or so starts with a long word that fits hyphenated above, whatever the font.
    assert!(found > 0, "no candidates");
    assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).matches('\u{ad}').count(), found);
    assert!(s.run("layout.manualHyphenation", &json!({"from": {"block": 999, "off": 0}})).unwrap()["done"] == true);
}

/// `layout.pageNumberFormat` sets the section's number format and start; a call without
/// `start` keeps it (the ribbon's old plain call cleared it), and a null `start` numbers on
/// from the section before — the Format Page Numbers dialog's "Continue from previous
/// section" (#1113).
#[test]
fn page_number_format_keeps_or_clears_the_start() {
    let mut s = doc();
    s.run("layout.pageNumberFormat", &json!({"format": "upperRoman", "start": 3})).unwrap();
    let x = sect(&s);
    assert_eq!((x.page_num_format, x.page_num_start), (NumFormat::UpperRoman, Some(3)));
    s.run("layout.pageNumberFormat", &json!({"format": "lowerLetter"})).unwrap();
    let x = sect(&s);
    assert_eq!((x.page_num_format, x.page_num_start), (NumFormat::LowerLetter, Some(3)), "a format change keeps the start");
    s.run("layout.pageNumberFormat", &json!({"start": null})).unwrap();
    let x = sect(&s);
    assert_eq!((x.page_num_format, x.page_num_start), (NumFormat::LowerLetter, None), "continue numbers on from the section before");
    // The result carries the section back (scripts read it instead of the dialog).
    let back = s.run("layout.pageNumberFormat", &json!({"format": "decimal", "start": 1})).unwrap();
    assert_eq!(back["pageNumFormat"], "decimal");
    assert_eq!(back["pageNumStart"], 1);

    // #5855: from a linked footer on a later section's page, `sect` and `layout.pageNumberFormat`
    // read and update that page's section, not the earlier section that defined the footer.
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);
    s.run("layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 5})).unwrap();
    let secs = s.doc.sections();
    assert_eq!((secs[0].1.page_num_format, secs[0].1.page_num_start), (NumFormat::Decimal, None));
    assert_eq!((secs[1].1.page_num_format, secs[1].1.page_num_start), (NumFormat::LowerRoman, Some(5)));
    assert_eq!(s.layout().pages[1].number, 5);
}

/// Section commands from an inherited footer target the active section rather than section 0.
#[test]
fn section_command_from_inherited_footer_targets_active_section() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    let secs = s.doc.sections();
    assert!(!secs[0].1.landscape);
    assert!(secs[1].1.landscape);

    // layout.size also targets the active section from an inherited footer.
    s.run("layout.size", &json!({"name": "A5"})).unwrap();
    let secs = s.doc.sections();
    let a5 = wordcraft_geom::PAPER_SIZES.iter().find(|(n, _, _)| *n == "A5").unwrap();
    assert_ne!((secs[0].1.page_w, secs[0].1.page_h), (a5.1.max(a5.2), a5.1.min(a5.2)));
    assert_eq!((secs[1].1.page_w, secs[1].1.page_h), (a5.1.max(a5.2), a5.1.min(a5.2)));
}

/// Inserting a page number while editing an inherited footer preserves the inherited content
/// and keeps both sections sharing the footer part without unlinking.
#[test]
fn inherited_footer_preserves_content_when_numbering_from_inherited_footer() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Edit the inherited footer from section 1's page.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);

    // Insert page number at bottom of page.
    s.run("insert.pageNumber", &json!({"position": "bottom", "align": "right"})).unwrap();

    // Verify footer text retains "Footer on sec 0" as well as the PAGE field.
    let secs = s.doc.sections();
    assert_eq!(secs[1].1.footers.default, None, "section 1 continues to inherit footer from section 0");
    let fid = secs[0].1.footers.default.expect("section 0 footer exists");
    let footer_text = s.doc.plain_text(wordcraft_doc::StoryRef::Part(fid));
    assert!(footer_text.contains("Footer on sec 0"), "inherited footer content was preserved");
    let has_page_field = s.doc.story(wordcraft_doc::StoryRef::Part(fid)).is_some_and(|blocks| {
        blocks.iter().any(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().any(|obj| match obj {
                wordcraft_doc::InlineObject::Field { instr, .. } | wordcraft_doc::InlineObject::FieldStart { instr, .. } => {
                    instr.split_whitespace().next().is_some_and(|name| name.eq_ignore_ascii_case("PAGE"))
                }
                _ => false,
            }),
            _ => false,
        })
    });
    assert!(has_page_field, "footer contains the PAGE field");

    // Both page 0 and page 1 render the shared footer with page numbers.
    let l = s.layout();
    assert_eq!(l.pages[0].footer_story, Some(fid));
    assert_eq!(l.pages[1].footer_story, Some(fid));
}

/// Inserting a page number into the footer while editing an inherited header preserves the
/// inherited footer content and keeps both sections sharing the footer part without unlinking.
#[test]
fn inherited_footer_preserves_content_when_numbering_from_inherited_header() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();

    // Set up header and footer in section 0.
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Header on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Edit the inherited header from section 1's page.
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);

    // Insert page number at bottom of page (into the footer).
    s.run("insert.pageNumber", &json!({"position": "bottom", "align": "right"})).unwrap();

    // Verify footer text retains "Footer on sec 0" as well as the PAGE field.
    let secs = s.doc.sections();
    assert_eq!(secs[1].1.footers.default, None, "section 1 continues to inherit footer from section 0");
    let fid = secs[0].1.footers.default.expect("section 0 footer exists");
    let footer_text = s.doc.plain_text(wordcraft_doc::StoryRef::Part(fid));
    assert!(footer_text.contains("Footer on sec 0"), "inherited footer content was preserved");
    let has_page_field = s.doc.story(wordcraft_doc::StoryRef::Part(fid)).is_some_and(|blocks| {
        blocks.iter().any(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().any(|obj| match obj {
                wordcraft_doc::InlineObject::Field { instr, .. } | wordcraft_doc::InlineObject::FieldStart { instr, .. } => {
                    instr.split_whitespace().next().is_some_and(|name| name.eq_ignore_ascii_case("PAGE"))
                }
                _ => false,
            }),
            _ => false,
        })
    });
    assert!(has_page_field, "footer contains the PAGE field");

    // Both page 0 and page 1 render the shared footer with page numbers.
    let l = s.layout();
    assert_eq!(l.pages[0].footer_story, Some(fid));
    assert_eq!(l.pages[1].footer_story, Some(fid));
}

/// When a shared footer grows and repagination causes the preceding section to expand
/// onto the hinted page, the active section being edited is preserved rather than
/// reverting to the preceding section.
#[test]
fn repagination_during_shared_footer_edit_preserves_active_section() {
    // Determine the line count that exactly fills 1 page with a single-line footer.
    let mut n_lines: usize = 10;
    while n_lines < 100 {
        let lines = (0..n_lines).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
        let mut s = Session::new(wordcraft_doc::Document::from_text(&lines));
        s.run("insert.editFooter", &json!({"page": 0})).unwrap();
        s.run("text.insert", &json!({"text": "Footer"})).unwrap();
        s.run("insert.closeHeader", &json!({})).unwrap();
        if s.layout().pages.len() == 1 {
            n_lines += 1;
        } else {
            n_lines = n_lines.saturating_sub(3);
            break;
        }
    }

    let lines = (0..n_lines).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
    let mut s = Session::new(wordcraft_doc::Document::from_text(&lines));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Section 1 body"})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Shared footer"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Verify initial layout: Section 0 is on page 0, Section 1 is on page 1.
    let l = s.layout();
    assert_eq!(l.pages.len(), 2);
    assert_eq!(l.pages[0].section, 0);
    assert_eq!(l.pages[1].section, 1);

    // Edit inherited footer from section 1's page.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);

    // Expand the shared footer so section 0 no longer fits on 1 page and spills onto page 1.
    for _ in 0..8 {
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "Expanded footer row"})).unwrap();
    }

    // Verify repagination: Section 0 now occupies page 0 and page 1; Section 1 is pushed to page 2.
    let l = s.layout();
    assert!(l.pages.len() >= 3);
    assert_eq!(l.pages[0].section, 0);
    assert_eq!(l.pages[1].section, 0, "page 1 now occupied by section 0");
    assert_eq!(l.pages[2].section, 1, "section 1 pushed to page 2");

    // The active section being edited remains section 1 despite page 1 now holding section 0.
    assert_eq!(section_index_of_focus(&s), 1);

    // Formatting page numbers updates section 1 rather than section 0.
    s.run("layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 10})).unwrap();
    let secs = s.doc.sections();
    assert_eq!((secs[0].1.page_num_format, secs[0].1.page_num_start), (NumFormat::Decimal, None));
    assert_eq!((secs[1].1.page_num_format, secs[1].1.page_num_start), (NumFormat::LowerRoman, Some(10)));
}

/// Section commands follow the page whose header or footer is open, not the body caret's section.
#[test]
fn section_commands_follow_the_page_being_edited() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    let body_end = s.doc.end_of(StoryRef::Body);
    s.sel = Selection::caret(body_end.clone());
    // Page 0 is the first section's, page 1 the second's.
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on the first section"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, Selection::caret(body_end), "close returns to the body caret");
    // Editing page 1's footer (inherited) acts on section 1...
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);
    s.run("insert.closeHeader", &json!({})).unwrap();
    // ...and going back to page 0's own footer acts on section 0, though the body caret is in 1.
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    assert_eq!(section_index_of_focus(&s), 0);
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    let secs = s.doc.sections();
    assert!(secs[0].1.landscape, "the section whose footer is open");
    assert!(!secs[1].1.landscape);
}

/// #5855: an out-of-range `insert.createFooter` page leaves the active header/footer section intact.
#[test]
fn create_footer_out_of_range_page_preserves_active_hf_section() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Shared footer"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Edit page 1's inherited footer (active section 1), then fail `insert.createFooter` with an
    // out-of-range page number.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);
    assert!(s.run("insert.createFooter", &json!({"page": 99})).is_err());

    // Section targeting still points at section 1 rather than falling back to section 0.
    assert_eq!(section_index_of_focus(&s), 1);
    s.run("layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 7})).unwrap();
    let secs = s.doc.sections();
    assert_eq!((secs[0].1.page_num_format, secs[0].1.page_num_start), (NumFormat::Decimal, None));
    assert_eq!((secs[1].1.page_num_format, secs[1].1.page_num_start), (NumFormat::LowerRoman, Some(7)));
}

/// #5855: `take_view`/`put_view` preserves `hf_section` when section structure matches, and clears
/// it when a section break is added or removed across another edit.
#[test]
fn take_view_put_view_tracks_hf_section_across_revisions_and_section_breaks() {
    // Build a two-section document whose expanded shared footer causes section 0 to spill onto
    // page 1 and push section 1 to page 2.
    let mut n_lines: usize = 10;
    while n_lines < 100 {
        let lines = (0..n_lines).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
        let mut s = Session::new(wordcraft_doc::Document::from_text(&lines));
        s.run("insert.editFooter", &json!({"page": 0})).unwrap();
        s.run("text.insert", &json!({"text": "Footer"})).unwrap();
        s.run("insert.closeHeader", &json!({})).unwrap();
        if s.layout().pages.len() == 1 {
            n_lines += 1;
        } else {
            n_lines = n_lines.saturating_sub(3);
            break;
        }
    }

    let lines = (0..n_lines).map(|i| format!("Line {i}")).collect::<Vec<_>>().join("\n");
    let mut s = Session::new(wordcraft_doc::Document::from_text(&lines));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Section 1 body"})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Shared footer"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Open section 1's inherited footer on page 1, then expand the footer so page 1 belongs to
    // section 0 while `hf_section` still targets section 1.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    for _ in 0..8 {
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "Expanded footer row"})).unwrap();
    }
    assert_eq!(s.layout().pages[1].section, 0);
    assert_eq!(section_index_of_focus(&s), 1);

    // Same revision (`current == true`): `put_view` restores `hf_section`.
    let same_rev_view = s.take_view();
    s.put_view(same_rev_view);
    assert_eq!(section_index_of_focus(&s), 1, "same-revision view swap keeps hf_section");

    // Revision changed without changing section breaks: `put_view` still preserves `hf_section`.
    let view_before_format = s.take_view();
    s.run("select.text", &json!({"text": "Line 0"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.put_view(view_before_format);
    assert_eq!(section_index_of_focus(&s), 1, "unchanged section breaks preserve hf_section across revision bump");

    // Revision changed with a section break added: stale `hf_section` is cleared and resolution
    // falls back to `page_hint` (page 1 -> section 0) once layout is refreshed.
    let view_before_added_break = s.take_view();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Section 2"})).unwrap();
    s.put_view(view_before_added_break);
    assert_eq!(s.hf_section, None);
    let _ = s.layout();
    assert_eq!(section_index_of_focus(&s), 0, "adding a section break clears stale hf_section");

    // Revision changed with a section break removed in a 3-section document: stale `hf_section`
    // (`Some(2)`) is cleared rather than clamping onto section 1, both before and after relayout.
    let mut s3 = Session::new(wordcraft_doc::Document::from_text("s0\ns1\ns2"));
    s3.run("select.text", &json!({"text": "s0"})).unwrap();
    s3.run("caret.end", &json!({})).unwrap();
    s3.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s3.run("select.text", &json!({"text": "s1"})).unwrap();
    s3.run("caret.end", &json!({})).unwrap();
    s3.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s3.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s3.run("text.insert", &json!({"text": "Shared footer"})).unwrap();
    s3.run("insert.closeHeader", &json!({})).unwrap();

    s3.run("caret.docStart", &json!({})).unwrap();
    s3.run("insert.editFooter", &json!({"page": 2})).unwrap();
    assert_eq!(section_index_of_focus(&s3), 2);
    let view3 = s3.take_view();
    s3.run("select.all", &json!({})).unwrap();
    s3.run("text.insert", &json!({"text": "a"})).unwrap();
    s3.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s3.run("text.insert", &json!({"text": "b"})).unwrap();
    s3.put_view(view3);
    assert_eq!(s3.hf_section, None);
    assert_eq!(section_index_of_focus(&s3), 0, "stale cached layout does not clamp onto section 1");
    let _ = s3.layout();
    assert_eq!(section_index_of_focus(&s3), 0, "removing a section break clears stale hf_section");
}

/// #5855: `preview_layout` copies the active header/footer section context so previews target the
/// section whose inherited footer is being edited.
#[test]
fn preview_layout_formats_active_inherited_section_footer() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("insert.pageNumber", &json!({"position": "bottom"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    let (doc, _sel, layout) = s.preview_layout("layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 7})).unwrap();
    let secs = doc.sections();
    assert_eq!((secs[0].1.page_num_format, secs[0].1.page_num_start), (NumFormat::Decimal, None));
    assert_eq!((secs[1].1.page_num_format, secs[1].1.page_num_start), (NumFormat::LowerRoman, Some(7)));
    let page1_footer: String = layout.pages[1]
        .footer
        .iter()
        .flat_map(|it| match it {
            crate::layout::Placed::Lines { para, .. } => para.shown.iter().map(|part| part.1.clone()).collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    assert!(page1_footer.contains("vii"), "preview renders section 1 footer as vii, got {page1_footer:?}");
}

/// #5855: Moving the caret into a linked footer on another page (via click or keyboard without
/// re-running `editFooter`) updates `hf_section` so section commands target that page's section.
#[test]
fn linked_footer_caret_move_updates_hf_section_without_edit_footer() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();

    // Enter footer on page 0 (section 0) and insert a page number; section 1 inherits it.
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("insert.pageNumber", &json!({"position": "bottom"})).unwrap();
    assert_eq!(s.hf_section, Some(0));
    assert_eq!(section_index_of_focus(&s), 0);

    // Move caret into the same linked footer on page 1 without calling `insert.editFooter`.
    let (x, y) = {
        let l = s.layout();
        let c = l.caret_on(&s.sel.focus, 1).expect("linked footer laid out on page 1");
        (c.x, c.top + c.height * 0.5)
    };
    let story = match s.sel.focus.story {
        wordcraft_doc::StoryRef::Part(id) => format!("part:{id}"),
        wordcraft_doc::StoryRef::Body => "body".to_string(),
    };
    s.run("caret.set", &json!({"page": 1, "x": x, "y": y, "story": story})).unwrap();
    assert_eq!(s.hf_section, Some(1));
    assert_eq!(section_index_of_focus(&s), 1);

    // Formatting page numbers now updates section 1, leaving section 0 untouched.
    s.run("layout.pageNumberFormat", &json!({"format": "lowerRoman", "start": 5})).unwrap();
    let secs = s.doc.sections();
    assert_eq!((secs[0].1.page_num_format, secs[0].1.page_num_start), (NumFormat::Decimal, None));
    assert_eq!((secs[1].1.page_num_format, secs[1].1.page_num_start), (NumFormat::LowerRoman, Some(5)));
}

/// #5855: `layout.margins` refreshes layout before reading existing edges when editing a header/footer.
#[test]
fn margins_from_inherited_footer_targets_active_section() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.margins", &json!({"top": 108.0})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Shared footer"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    s.run("layout.margins", &json!({"left": 90.0})).unwrap();
    let secs = s.doc.sections();
    assert_eq!(secs[0].1.margin_left, SectionProps::default().margin_left);
    assert_eq!(secs[1].1.margin_left, 90.0);
    assert_eq!(secs[1].1.margin_top, 108.0);
}

/// An exact (negative) top or bottom margin survives Margins and Orientation: changing another
/// margin keeps it exact, and turning the page moves its size, as a plain margin, to the side it
/// goes to.
#[test]
fn exact_margins_survive_margins_and_orientation() {
    let mut s = doc();
    s.doc.last_section.margin_top = -60.0;
    s.doc.last_section.margin_bottom = -40.0;
    s.run("layout.margins", &json!({"left": 80.0})).unwrap();
    let x = &s.doc.last_section;
    assert_eq!((x.margin_top, x.margin_bottom, x.margin_left), (-60.0, -40.0, 80.0));
    // A negative margin given still counts as zero.
    s.run("layout.margins", &json!({"top": -30.0})).unwrap();
    assert_eq!((s.doc.last_section.margin_top, s.doc.last_section.margin_bottom), (0.0, -40.0));
    s.doc.last_section.margin_top = -60.0;
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    let x = &s.doc.last_section;
    assert!(x.margin_left >= 0.0 && x.margin_right >= 0.0, "{x:?}");
    let mut sides = [x.margin_left, x.margin_right];
    sides.sort_by(f32::total_cmp);
    assert_eq!(sides, [40.0, 60.0], "the exact margins' sizes go to the sides");
}
