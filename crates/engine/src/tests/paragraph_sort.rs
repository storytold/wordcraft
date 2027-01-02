use super::{run, text};
use crate::Session;
use serde_json::json;
use wordcraft_doc::section::{SectionProps, SectionStart};
use wordcraft_doc::{Document, Path, StoryRef};

/// Original section-boundary reproduction: sorting must not move the page setup onto other text.
#[test]
fn paragraph_sort_refuses_section_breaks_without_changing_history() {
    for start in [SectionStart::NextPage, SectionStart::Continuous, SectionStart::OddPage] {
        for descending in [false, true] {
            let mut doc = Document::from_text("Zulu\nAlpha\nTail");
            doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section =
                Some(Box::new(SectionProps { start, page_w: 432.0, page_h: 648.0, ..Default::default() }));
            let original = serde_json::to_value(&doc).unwrap();
            let mut s = Session::new(doc);
            run(&mut s, "caret.docEnd", json!({}));
            run(&mut s, "text.insert", json!({"text": " edited"}));
            run(&mut s, "para.align", json!({"value": "center"}));
            assert!(s.undo());
            run(&mut s, "select.all", json!({}));
            let before = serde_json::to_value(&s.doc).unwrap();
            let selection = s.sel.clone();
            let dirty = s.dirty;
            let depth = s.undo_depth();
            assert!(s.can_redo());
            let error = s.run("para.sort", &json!({"descending": descending})).unwrap_err();
            assert!(error.to_string().contains("section break"), "{error}");
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
            assert_eq!(s.sel, selection);
            assert_eq!(s.dirty, dirty);
            assert_eq!(s.undo_depth(), depth);
            assert!(s.can_redo());
            assert!(s.redo());
            assert_ne!(serde_json::to_value(&s.doc).unwrap(), before);
            assert!(s.undo());
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
            assert!(s.undo());
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
        }
    }
}

/// A list that ends its section sorts as a whole; the page setup stays on the last paragraph.
#[test]
fn paragraph_sort_keeps_a_closing_section_break_on_the_last_paragraph() {
    for descending in [false, true] {
        let mut doc = Document::from_text("Zulu\nAlpha\nMike\nTail");
        let setup = SectionProps { start: SectionStart::Continuous, page_w: 432.0, page_h: 648.0, ..Default::default() };
        doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().section = Some(Box::new(setup.clone()));
        let original = serde_json::to_value(&doc).unwrap();
        let mut s = Session::new(doc);
        let a = json!({"story": "body", "path": [0], "off": 0});
        let b = json!({"story": "body", "path": [2], "off": 4});
        run(&mut s, "select.range", json!({"anchor": a, "focus": b}));
        run(&mut s, "para.sort", json!({"descending": descending}));
        let sorted = if descending { "Zulu\nMike\nAlpha\nTail" } else { "Alpha\nMike\nZulu\nTail" };
        assert_eq!(text(&s), sorted);
        let sections: Vec<_> = (0..4).map(|i| s.doc.para(StoryRef::Body, &Path::top(i)).unwrap().section.clone()).collect();
        assert_eq!(sections, [None, None, Some(Box::new(setup)), None]);
        assert!(s.undo());
        assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
        assert!(s.redo());
        assert_eq!(text(&s), sorted);
    }
}

/// A selection ends before the paragraph at offset zero, including any section break on it.
#[test]
fn paragraph_sort_excludes_an_unselected_endpoint_in_both_directions() {
    for outside_break in [false, true] {
        for reverse in [false, true] {
            let mut doc = Document::from_text("Zulu\nBravo\nAlpha\nTail");
            if outside_break {
                doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap().section = Some(Box::default());
            }
            let original = serde_json::to_value(&doc).unwrap();
            let outside = doc.body[2..].to_vec();
            let mut s = Session::new(doc);
            let a = json!({"story": "body", "path": [0], "off": 0});
            let b = json!({"story": "body", "path": [2], "off": 0});
            let (anchor, focus) = if reverse { (b, a) } else { (a, b) };
            run(&mut s, "select.range", json!({"anchor": anchor, "focus": focus}));
            run(&mut s, "para.sort", json!({}));
            assert_eq!(text(&s), "Bravo\nZulu\nAlpha\nTail");
            assert_eq!(s.doc.body[2..], outside);
            assert!(s.undo());
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
            assert!(s.redo());
            assert_eq!(text(&s), "Bravo\nZulu\nAlpha\nTail");
        }
    }
}

/// Ordinary sorting still moves complete formatted paragraphs and supports one-step Undo/Redo.
#[test]
fn paragraph_sort_keeps_formatted_single_section_sorting() {
    let mut doc = Document::from_text("Zulu\nAlpha\nBravo");
    doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().format(0, 4, &|p| p.bold = Some(true)).unwrap();
    let original = serde_json::to_value(&doc).unwrap();
    let mut s = Session::new(doc);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "para.sort", json!({"descending": true}));
    assert_eq!(text(&s), "Zulu\nBravo\nAlpha");
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props_of_char(0).bold, Some(true));
    assert!(s.undo());
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
    assert!(s.redo());
    assert_eq!(text(&s), "Zulu\nBravo\nAlpha");
}

/// Sorting a control's start or end apart must not lose the form or change its history.
#[test]
fn paragraph_sort_refuses_cross_paragraph_controls_without_changing_history() {
    for command in ["developer.richText", "developer.repeatingSection"] {
        for descending in [false, true] {
            for range in [None, Some((0, 1)), Some((1, 2))] {
                let mut s = Session::new(Document::from_text("Zulu\nAlpha\nTail"));
                run(
                    &mut s,
                    "select.range",
                    json!({"anchor": {"story": "body", "path": [0], "off": 0}, "focus": {"story": "body", "path": [1], "off": 5}}),
                );
                run(&mut s, command, json!({"title": "Original sorted form", "tag": "sort-control"}));
                run(&mut s, "caret.docEnd", json!({}));
                run(&mut s, "text.insert", json!({"text": " edited"}));
                run(&mut s, "para.align", json!({"value": "center"}));
                assert!(s.undo());
                if let Some((start, end)) = range {
                    run(
                        &mut s,
                        "select.range",
                        json!({"anchor": {"story": "body", "path": [start], "off": 0}, "focus": {"story": "body", "path": [end], "off": 0}}),
                    );
                } else {
                    run(&mut s, "select.all", json!({}));
                }
                let before = serde_json::to_value(&s.doc).unwrap();
                let selection = s.sel.clone();
                let (dirty, depth) = (s.dirty, s.undo_depth());
                assert!(s.can_redo());
                let error = s.run("para.sort", &json!({"descending": descending})).unwrap_err();
                assert!(error.to_string().contains("content control"), "{error}");
                assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
                assert_eq!(s.sel, selection);
                assert_eq!((s.dirty, s.undo_depth()), (dirty, depth));
                assert!(s.can_redo());
                assert!(s.redo());
                assert_ne!(serde_json::to_value(&s.doc).unwrap(), before);
                assert!(s.undo());
                assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
            }
        }
    }
}

/// Complete one-paragraph controls move with their text; interior sorts keep the outer form.
#[test]
fn paragraph_sort_keeps_local_controls_and_enclosing_controls() {
    let mut local = Session::new(Document::from_text("Zulu\nAlpha\nBravo"));
    run(&mut local, "select.range", json!({"anchor": {"story": "body", "path": [0], "off": 0}, "focus": {"story": "body", "path": [0], "off": 4}}));
    run(&mut local, "developer.richText", json!({"tag": "local-control"}));
    let original = serde_json::to_value(&local.doc).unwrap();
    run(&mut local, "select.all", json!({}));
    run(&mut local, "para.sort", json!({}));
    assert_eq!(text(&local), "Alpha\nBravo\nZulu");
    let ranges = local.doc.control_ranges(StoryRef::Body);
    assert_eq!(ranges.len(), 1);
    assert_eq!(ranges[0].control.tag, "local-control");
    assert_eq!(ranges[0].start.path, Path::top(2));
    assert_eq!(ranges[0].end.path, Path::top(2));
    assert!(local.undo());
    assert_eq!(serde_json::to_value(&local.doc).unwrap(), original);
    assert!(local.redo());
    assert_eq!(text(&local), "Alpha\nBravo\nZulu");

    for reverse in [false, true] {
        let mut enclosing = Session::new(Document::from_text("Outside\nZulu\nAlpha\nTail"));
        run(&mut enclosing, "select.all", json!({}));
        run(&mut enclosing, "developer.richText", json!({"tag": "enclosing-control"}));
        let original = serde_json::to_value(&enclosing.doc).unwrap();
        let boundary = enclosing.doc.control_ranges(StoryRef::Body);
        let (a, b) = (json!({"story": "body", "path": [1], "off": 0}), json!({"story": "body", "path": [3], "off": 0}));
        let (anchor, focus) = if reverse { (b, a) } else { (a, b) };
        run(&mut enclosing, "select.range", json!({"anchor": anchor, "focus": focus}));
        run(&mut enclosing, "para.sort", json!({}));
        assert_eq!(text(&enclosing), "Outside\nAlpha\nZulu\nTail");
        assert_eq!(enclosing.doc.control_ranges(StoryRef::Body), boundary);
        assert!(enclosing.undo());
        assert_eq!(serde_json::to_value(&enclosing.doc).unwrap(), original);
        assert!(enclosing.redo());
        assert_eq!(text(&enclosing), "Outside\nAlpha\nZulu\nTail");
    }
}

#[test]
fn paragraph_sort_ignores_tracked_deleted_text_and_keeps_revisions() {
    use wordcraft_doc::Pos;

    let live_paras = |s: &Session| -> Vec<String> {
        s.doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .map(|p| p.run_ranges().filter(|(_, c)| c.del.is_none()).filter_map(|(r, _)| p.text.get(r)).collect())
            .collect()
    };

    // 1. Tracked deletion at the start of a word flips sort order: deleting "Z" from "Zebra"
    // leaves live text "ebra", which sorts before "Mid" (ascending) and before "Alpha" (descending).
    for (initial, descending, expected, rejected_expected) in
        [("Mid\nZebra", false, vec!["ebra", "Mid"], "Zebra\nMid"), ("Alpha\nZebra", true, vec!["ebra", "Alpha"], "Zebra\nAlpha")]
    {
        let mut s = Session::new(Document::from_text(initial));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        s.sel = crate::Selection { anchor: Pos::body(1, 0), focus: Pos::body(1, 1) };
        run(&mut s, "text.delete", json!({}));
        let before = s.doc.clone();
        let depth = s.undo_depth();

        run(&mut s, "select.all", json!({}));
        run(&mut s, "para.sort", json!({"descending": descending}));
        assert_eq!(live_paras(&s), expected, "descending={descending}");
        assert_eq!(s.undo_depth(), depth + 1, "one Undo step");

        let mut accepted = Session::new(s.doc.clone());
        run(&mut accepted, "review.acceptAll", json!({}));
        assert_eq!(text(&accepted), expected.join("\n"));

        let mut rejected = Session::new(s.doc.clone());
        run(&mut rejected, "review.rejectAll", json!({}));
        assert_eq!(text(&rejected), rejected_expected);

        assert!(s.undo());
        assert_eq!(s.doc, before);
    }

    // 2. Natural-number tracked edit: "Item 900" -> "Item 100" sorts before "Item 200".
    let mut s = Session::new(Document::from_text("Item 200\nItem 900"));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = crate::Selection { anchor: Pos::body(1, 5), focus: Pos::body(1, 8) };
    run(&mut s, "text.insert", json!({"text": "100"}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "para.sort", json!({}));
    assert_eq!(live_paras(&s), vec!["Item 100", "Item 200"]);
}

#[test]
fn paragraph_sort_reads_language_from_live_run_ignoring_tracked_deletion() {
    use wordcraft_doc::Pos;

    // In Swedish (sv-SE), "ödla" sorts after "zebra"; in English (en-US), "ödla" sorts before "zebra".
    // A tracked-deleted en-US prefix on paragraph 0 must not hide the live sv-SE run.
    let mut s = Session::new(Document::from_text("xödla\nzebra"));
    let p0 = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p0.format(0, 1, &|c| c.lang = Some("en-US".into())).unwrap();
    let p0_len = p0.len();
    p0.format(1, p0_len, &|c| c.lang = Some("sv-SE".into())).unwrap();
    let p1 = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    let p1_len = p1.len();
    p1.format(0, p1_len, &|c| c.lang = Some("sv-SE".into())).unwrap();

    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 1) };
    run(&mut s, "text.delete", json!({}));

    run(&mut s, "select.all", json!({}));
    run(&mut s, "para.sort", json!({}));
    let live: Vec<String> = s.doc.body.iter().filter_map(|b| b.as_para().map(crate::cmd::live_text)).collect();
    assert_eq!(live, vec!["zebra", "ödla"], "Swedish collation puts ödla after zebra despite deleted en-US prefix");
}
