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

/// #11681: Different First Page and Different Odd & Even Pages move the caret to the header or
/// footer the page now shows (in the same undo step), and Link to Previous links/unlinks only
/// the active slot on the caret's page without leaving the caret in a deleted part.
#[test]
fn hf_options_and_link_to_previous_target_active_page_and_slot() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one"));
    assert!(s.run("layout.linkToPrevious", &json!({})).is_err(), "first section cannot link to previous");
    assert!((s.registry.get("layout.linkToPrevious").unwrap().enabled)(&s).is_some());

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "two"})).unwrap();
    assert_eq!(s.doc.sections().len(), 2);

    // Edit section 2's own header; section 1 already has a first-page header.
    s.run("insert.header", &json!({"text": "Second"})).unwrap();
    let own = s.doc.sections()[1].1.headers.default.unwrap();
    assert_eq!(hf_part(&s), Some((own, true)));
    s.layout();

    // Toggling Different First Page when no first-page header exists yet keeps it uncreated (#2826),
    // and moves the caret to an existing first-page header when one is present.
    let r = s.run("layout.differentFirstPage", &json!({})).unwrap();
    assert_eq!(r["titlePage"], true);
    assert_eq!(s.doc.sections()[0].1.headers.first, None);
    assert!(!s.doc.sections()[0].1.title_page, "section 1 stays untouched");

    // Create the first-page header on page 1 (stored in section 0 because section 1 is linked).
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    let (first_hdr, _) = hf_part(&s).unwrap();
    assert_ne!(first_hdr, own);
    assert_eq!(s.doc.sections()[0].1.headers.first, Some(first_hdr));
    s.run("text.insert", &json!({"text": "First"})).unwrap();

    // Toggling Different First Page off then back on follows the existing header on that page.
    s.run("layout.differentFirstPage", &json!({"value": false})).unwrap();
    assert_eq!(hf_part(&s), Some((own, true)));
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    assert_eq!(hf_part(&s), Some((first_hdr, true)));
    // Unlink section 2's first-page header: clones the shown header, keeps the caret in it, and leaves default intact.
    let r = s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    assert_eq!(r["linked"], false);
    let copy = s.doc.sections()[1].1.headers.first.unwrap();
    assert_ne!(copy, first_hdr);
    assert_eq!(s.doc.plain_text(StoryRef::Part(copy)), "First");
    assert_eq!(hf_part(&s), Some((copy, true)));
    assert_eq!(s.doc.sections()[1].1.headers.default, Some(own), "other slots are kept");

    // Re-link: removes the unlinked copy and puts the caret back on the inherited header.
    let r = s.run("layout.linkToPrevious", &json!({})).unwrap();
    assert_eq!(r["linked"], true);
    assert_eq!(s.doc.sections()[1].1.headers.first, None);
    assert!(!s.doc.parts.contains_key(&copy));
    assert_eq!(hf_part(&s), Some((first_hdr, true)));
}

#[test]
fn hf_navigation_stays_within_headers_or_footers_across_sections() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "two"})).unwrap();

    s.run("insert.footer", &json!({"text": "F2"})).unwrap();
    s.run("insert.header", &json!({"text": "H2"})).unwrap();
    let h2 = s.doc.sections()[1].1.headers.default.unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.footer", &json!({"text": "F1"})).unwrap();
    s.run("insert.header", &json!({"text": "H1"})).unwrap();
    let h1 = s.doc.sections()[0].1.headers.default.unwrap();
    s.layout();
    assert_eq!(hf_part(&s), Some((h1, true)));
    assert_eq!(hf_page(&s), Some(0));

    s.run("hf.next", &json!({})).unwrap();
    assert_eq!(hf_part(&s), Some((h2, true)), "hf.next stays in headers and moves to section 2");
    assert_eq!(hf_page(&s), Some(1));
    assert_eq!(section_index_of_focus(&s), 1);

    s.run("hf.previous", &json!({})).unwrap();
    assert_eq!(hf_part(&s), Some((h1, true)), "hf.previous returns to section 1 header");
    assert_eq!(hf_page(&s), Some(0));
    assert_eq!(section_index_of_focus(&s), 0);
}

#[test]
fn with_sect_returns_mutated_section_when_hf_section_is_none() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "two"})).unwrap();
    s.run("insert.header", &json!({"text": "Shared"})).unwrap();
    let shared = s.doc.sections()[1].1.headers.default.unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Section 1 has the shared header; section 2 inherits it. Point page_hint at page 1 with
    // hf_section cleared so with_sect must keep the resolved section across s.touch().
    s.doc.section_mut(0).headers.default = Some(shared);
    s.doc.last_section.headers.default = None;
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Part(shared)));
    s.page_hint = 1;
    s.hf_section = None;

    let r = s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    assert_eq!(r["titlePage"], true);
    assert!(s.doc.sections()[1].1.title_page);
    assert!(!s.doc.sections()[0].1.title_page);
}

#[test]
fn unlink_clones_header_text_boxes_and_relink_without_inherited_does_not_create_section_one_part() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "two"})).unwrap();

    // Section 1 owns a header containing a text box; section 2 inherits it.
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "H1"})).unwrap();
    let h1 = s.doc.sections()[0].1.headers.default.unwrap();
    let tb1 = s.run("insert.textBox", &json!({"text": "Box1"})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Move to section 2's inherited header (inside the text box) and unlink.
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.editHeader", &json!({})).unwrap();
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Part(tb1)));
    let r = s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    assert_eq!(r["linked"], false);

    let h2 = s.doc.sections()[1].1.headers.default.unwrap();
    assert_ne!(h2, h1);
    let StoryRef::Part(tb2) = s.sel.focus.story else { panic!("caret should stay in copied text box") };
    assert_ne!(tb2, tb1);
    s.run("text.insert", &json!({"text": " edited"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Part(tb1)), "Box1", "section 1 text box is untouched");
    assert_eq!(s.doc.plain_text(StoryRef::Part(tb2)), "Box1 edited");

    // Re-link when section 1 has no header at all: never creates a part in section 1, removes h2/tb2,
    // and exits back to the saved body selection.
    s.doc.section_mut(0).headers.default = None;
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    let body_pos = s.sel.focus.clone();
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Part(h2)));
    s.hf_return = Some(crate::Selection::caret(body_pos.clone()));
    s.page_hint = 1;
    s.hf_section = Some(1);

    let r = s.run("layout.linkToPrevious", &json!({"value": true})).unwrap();
    assert_eq!(r["linked"], true);
    assert_eq!(s.doc.sections()[0].1.headers.default, None, "section 1 stays without a header");
    assert_eq!(s.doc.sections()[1].1.headers.default, None);
    assert!(!s.doc.parts.contains_key(&h2) && !s.doc.parts.contains_key(&tb2));
    assert_eq!(s.sel.focus, body_pos);
}

#[test]
fn hf_previous_from_hidden_header_and_close_from_anchored_text_box() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one"));
    s.run("caret.docEnd", &json!({})).unwrap();
    let body_end = s.sel.focus.clone();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "two"})).unwrap();

    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "H1"})).unwrap();
    let h1 = s.doc.sections()[0].1.headers.default.unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Close Header and Footer from inside a text box anchored in a header restores hf_return.
    s.sel = crate::Selection::caret(body_end.clone());
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s.hf_return.as_ref().map(|sel| &sel.focus), Some(&body_end));
    let tb = s.run("insert.textBox", &json!({"text": "InHeader"})).unwrap()["story"].as_u64().unwrap() as u32;
    assert_eq!(s.sel.focus.story, StoryRef::Part(tb));
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel.focus, body_end, "closeHeader from anchored text box restores hf_return");

    // Section 2 owns H2 in default slot, hidden because Different First Page is on.
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "H2"})).unwrap();
    let h2 = s.doc.sections()[1].1.headers.default.unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Part(h2)));
    s.page_hint = 1;
    s.hf_section = Some(1);

    s.run("hf.previous", &json!({})).unwrap();
    assert_eq!(hf_part(&s), Some((h1, true)), "hf.previous moves from hidden H2 to visible H1");
    assert_eq!(hf_page(&s), Some(0));
}

#[test]
fn edit_header_from_first_page_footer_stays_on_first_page_slot() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("page one"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "page two"})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();

    // Set up both default header and first-page footer.
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    let default_h = s.doc.sections()[0].1.headers.default.unwrap();
    s.run("text.insert", &json!({"text": "Default"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.layout();
    assert_eq!(hf_page(&s), Some(0));
    s.run("insert.editHeader", &json!({})).unwrap();
    s.layout();
    let (h_after, true) = hf_part(&s).unwrap() else { panic!("expected header") };
    assert_ne!(h_after, default_h, "Edit Header from page 0 footer opens page 0's first-page header");
    assert_eq!(s.doc.sections()[0].1.headers.first, Some(h_after));
    assert_eq!(hf_page(&s), Some(0));
}

#[test]
fn hf_previous_resolves_active_section_and_unlink_keeps_external_chain_head_text() {
    // 1) Active section resolution in hf_nav: section 0 has default X, section 1 has
    // Different First Page Z and inherits X on page 2. With hf_section = 1 and stale
    // page_hint = 1 (on Z), hf.previous from X must move to Z, not stay at 0.
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1p1"})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "s1p2"})).unwrap();

    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "X"})).unwrap();
    let x = s.doc.sections()[0].1.headers.default.unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    let (z, _) = hf_part(&s).unwrap();
    s.run("text.insert", &json!({"text": "Z"})).unwrap();
    s.layout();

    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Part(x)));
    s.hf_section = Some(1);
    s.page_hint = 1;
    s.run("hf.previous", &json!({})).unwrap();
    assert_eq!(hf_part(&s), Some((z, true)), "hf.previous resolves active section 1 before hf_page");

    // 2) Unlinking a header containing a follower text box in a multi-box external chain
    // copies only that follower's displayed slice (not the external head or middle member text).
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let body_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Alpha\nBravo\nCharlie"})).unwrap();
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let mid_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    let hdr_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 72.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.doc.parts.get_mut(&body_box).unwrap().body.next = Some(mid_box);
    s.doc.parts.get_mut(&mid_box).unwrap().body.next = Some(hdr_box);
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": 2})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let own_s1 = s.doc.sections()[1].1.headers.default.unwrap();
    let copied_box = s.doc.parts[&own_s1]
        .blocks
        .iter()
        .find_map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().find_map(|o| o.text_boxes().into_iter().next()),
            _ => None,
        })
        .expect("copied header has a text box");
    assert_ne!(copied_box, hdr_box);
    assert_eq!(s.doc.plain_text(StoryRef::Part(copied_box)), "Charlie");
}

#[test]
fn unlink_middle_header_text_box_keeps_only_its_displayed_slice() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let head_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "HeadOnly\nMiddleHdr\nTailBody"})).unwrap();
    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let tail_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 72.0})).unwrap()["story"].as_u64().unwrap() as u32;

    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    let mid_hdr_box = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.doc.parts.get_mut(&head_box).unwrap().body.next = Some(mid_hdr_box);
    s.doc.parts.get_mut(&mid_hdr_box).unwrap().body.next = Some(tail_box);
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let own_s1 = s.doc.sections()[1].1.headers.default.unwrap();
    let copied_mid = s.doc.parts[&own_s1]
        .blocks
        .iter()
        .find_map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().find_map(|o| o.text_boxes().into_iter().next()),
            _ => None,
        })
        .expect("copied header has middle text box");
    assert_eq!(s.doc.plain_text(StoryRef::Part(copied_mid)).trim_end(), "MiddleHdr");
    assert_eq!(s.doc.parts[&copied_mid].body.next, None, "must not clone external body tail");
    assert_eq!(s.doc.parts[&mid_hdr_box].body.next, Some(tail_box), "original chain remains intact");
}

#[test]
fn link_to_previous_uses_active_section_when_inherited_variant_is_hidden() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    s.run("caret.docStart", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "S0 First"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();

    // Edit section 1's inherited first-page header, then turn off Different First Page
    // in section 1 so the caret's story is hidden in section 1 (still shown on page 0).
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": false})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();

    let s1 = &s.doc.sections()[1].1;
    assert!(s1.headers.default.is_some(), "should unlink active Default slot of section 1");
    assert_eq!(s1.headers.first, None, "must not unlink hidden First slot of section 1");
}

#[test]
fn edit_footer_from_hidden_inherited_first_header_opens_active_section_footer() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    // Section 0 has First header & First footer (F0).
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "H0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "F0"})).unwrap();
    let f0 = s.doc.sections()[0].1.footers.first.unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    // Section 1 has own Default footer F1, enables Different First Page, enters inherited H0,
    // then turns Different First Page back off (leaving caret in hidden H0 on page 1, hf_section=1).
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.footer", &json!({"text": "F1"})).unwrap();
    let f1 = s.doc.sections()[1].1.footers.default.unwrap();
    assert_ne!(f1, f0);
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": false})).unwrap();

    s.run("insert.editFooter", &json!({})).unwrap();
    assert_eq!(hf_part(&s), Some((f1, false)), "Edit Footer must stay in section 1 and open F1, not F0");
    assert_eq!(section_index_of_focus(&s), 1);
}

#[test]
fn hf_previous_from_even_fallback_page_moves_to_default() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("p1"));
    for p in ["p2", "p3", "p4"] {
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("insert.pageBreak", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": p})).unwrap();
    }
    s.run("layout.differentOddEven", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "X"})).unwrap();
    let x = s.doc.sections()[0].1.headers.default.unwrap();

    // Edit page 4 (index 3, even fallback showing Default story X).
    s.run("insert.editHeader", &json!({"page": 3})).unwrap();
    assert_eq!(s.page_hint, 3);
    assert_eq!(hf_part(&s), Some((x, true)));

    s.run("hf.previous", &json!({})).unwrap();
    assert_eq!(s.page_hint, 0, "hf.previous from even fallback page 3 must step back to Default page 0");
}

#[test]
fn relink_header_feeding_body_text_box_preserves_overflow() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();
    let body_box = s.run("insert.textBox", &json!({})).unwrap()["story"].as_u64().unwrap() as u32;

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": ""})).unwrap();
    let hdr_box = s.run("insert.textBox", &json!({"text": "Preserved from header"})).unwrap()["story"].as_u64().unwrap() as u32;
    s.doc.parts.get_mut(&hdr_box).unwrap().body.next = Some(body_box);
    s.touch();

    s.run("layout.linkToPrevious", &json!({"value": true})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Part(body_box)), "Preserved from header");
    assert!(s.doc.parts.contains_key(&body_box));
}

#[test]
fn link_to_previous_from_continuous_break_body_uses_own_section_slot() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "continuous"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    // Section 0 has First header; section 1 has Different First Page OFF and shares page 0.
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "S0 First"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docEnd", &json!({})).unwrap();
    assert_eq!(section_index_of_focus(&s), 1);
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let s1 = &s.doc.sections()[1].1;
    assert!(s1.headers.default.is_some(), "body caret in continuous section 1 should unlink Default slot");
    assert_eq!(s1.headers.first, None, "must not populate unused First slot of continuous section 1");
}

#[test]
fn re_entering_header_chain_preserves_downstream_slice() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let body_b = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;

    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    let hdr_a = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "TopHdr\nMidBody\nBottomHdr"})).unwrap();
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Part(s.doc.sections()[0].1.headers.default.unwrap())));
    let hdr_c = s.run("insert.textBox", &json!({"width": 144.0, "height": 72.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.doc.parts.get_mut(&hdr_a).unwrap().body.next = Some(body_b);
    s.doc.parts.get_mut(&body_b).unwrap().body.next = Some(hdr_c);
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let own_s1 = s.doc.sections()[1].1.headers.default.unwrap();
    let copied_boxes: Vec<u32> = s.doc.parts[&own_s1]
        .blocks
        .iter()
        .flat_map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().flat_map(|o| o.text_boxes()).collect::<Vec<_>>(),
            _ => Vec::new(),
        })
        .collect();
    assert_eq!(copied_boxes.len(), 2);
    assert_eq!(s.doc.plain_text(StoryRef::Part(copied_boxes[0])).trim_end(), "TopHdr");
    assert_eq!(s.doc.plain_text(StoryRef::Part(copied_boxes[1])), "BottomHdr");
    assert_eq!(s.doc.parts[&hdr_a].body.next, Some(body_b));
}

#[test]
fn header_head_exiting_to_body_bounds_copied_text_on_unlink() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let body_b = s.run("insert.textBox", &json!({"width": 144.0, "height": 72.0})).unwrap()["story"].as_u64().unwrap() as u32;

    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    let hdr_a = s.run("insert.textBox", &json!({"width": 144.0, "height": 18.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "HeaderSlice\nBodyOnly"})).unwrap();
    s.doc.parts.get_mut(&hdr_a).unwrap().body.next = Some(body_b);
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let own_s1 = s.doc.sections()[1].1.headers.default.unwrap();
    let copied_head = s.doc.parts[&own_s1]
        .blocks
        .iter()
        .find_map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().find_map(|o| o.text_boxes().into_iter().next()),
            _ => None,
        })
        .unwrap();
    let text = s.doc.plain_text(StoryRef::Part(copied_head));
    assert_eq!(text.trim_end(), "HeaderSlice");
    assert!(!text.contains("BodyOnly"), "body-bound continuation must not leak into unlinked header copy: {text:?}");
    assert_eq!(s.doc.parts[&copied_head].body.next, None);
    assert_eq!(s.doc.parts[&hdr_a].body.next, Some(body_b));
}

#[test]
fn link_to_previous_no_value_on_own_default_fallback_is_disabled() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("p1"));
    for p in ["p2", "p3", "p4"] {
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("insert.pageBreak", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": p})).unwrap();
    }
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "S0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1p1"})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "s1p2"})).unwrap();
    s.run("layout.differentOddEven", &json!({"value": true})).unwrap();
    let odd_s1 = s.layout().pages.iter().position(|p| p.section == 1 && !p.number.is_multiple_of(2)).unwrap();
    let even_s1 = s.layout().pages.iter().position(|p| p.section == 1 && p.number.is_multiple_of(2)).unwrap();
    s.run("insert.editHeader", &json!({"page": odd_s1})).unwrap();
    s.run("insert.header", &json!({"text": "S1Def"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": even_s1})).unwrap();
    assert!(s.run("layout.linkToPrevious", &json!({})).is_err(), "no-value toggle on own default fallback must be rejected");
    assert_eq!(s.doc.sections()[1].1.headers.even, None, "must not create an Even variant when unpressed toggle is clicked");
}

#[test]
fn follower_slice_keeps_full_line_start_when_wider_than_head() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("s0"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "s1"})).unwrap();

    s.sel = crate::Selection::caret(s.doc.start_of(StoryRef::Body));
    let head = s.run("insert.textBox", &json!({"width": 50.0, "height": 36.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "word1\nword2 word3 word4"})).unwrap();

    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    let follower = s.run("insert.textBox", &json!({"width": 220.0, "height": 72.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.doc.parts.get_mut(&head).unwrap().body.next = Some(follower);
    s.touch();
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    s.run("layout.linkToPrevious", &json!({"value": false})).unwrap();
    let own_s1 = s.doc.sections()[1].1.headers.default.unwrap();
    let copied = s.doc.parts[&own_s1]
        .blocks
        .iter()
        .find_map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => p.objects.iter().find_map(|o| o.text_boxes().into_iter().next()),
            _ => None,
        })
        .unwrap();
    let copied_text = s.doc.plain_text(StoryRef::Part(copied));
    assert!(copied_text.contains("word2 word3 word4"), "wider follower copy must start at its displayed line start, got {copied_text:?}");
}
