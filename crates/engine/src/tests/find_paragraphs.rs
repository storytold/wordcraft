use super::{run, s, text};
use serde_json::json;
use std::sync::Arc;
use wordcraft_doc::{Block, Document, PartKind, Path, Pos, SectionProps, StoryRef, Table};

#[test]
fn regex_find_and_selected_replace_cross_paragraphs() {
    let mut s = s();
    let original = "Harbor report ends cobalt\nmarigold starts next report\nControl pairing: cobalt marigold";
    run(&mut s, "document.setText", json!({"text": original}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.style", json!({"style": "Heading1"}));

    let exact = json!([{"start": Pos::body(0, 19), "end": Pos::body(1, 8)}]);
    let result = run(&mut s, "edit.find", json!({"text": "cobalt^pmarigold", "regex": false}));
    assert_eq!(result["matches"], exact);
    for pattern in [r"cobalt\s+marigold", r"(?s)cobalt.marigold"] {
        let result = run(&mut s, "edit.find", json!({"text": pattern, "regex": true}));
        assert_eq!(result["count"], 2);
        assert_eq!(result["matches"][0], exact[0]);
        assert_eq!(result["matches"][1], json!({"start": Pos::body(2, 17), "end": Pos::body(2, 32)}));
    }
    let pattern = r"cobalt\nmarigold";
    assert_eq!(run(&mut s, "edit.find", json!({"text": pattern, "regex": true}))["matches"], exact);
    assert_eq!(run(&mut s, "edit.replace", json!({"text": pattern, "with": "shore", "regex": true}))["replaced"], 1);
    assert_eq!(text(&s), "Harbor report ends shore starts next report\nControl pairing: cobalt marigold");
    assert_eq!(s.doc.body[0].as_para().unwrap().props.style.as_deref(), Some("Heading1"));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), original);
    assert_eq!(s.doc.body[0].as_para().unwrap().props.style.as_deref(), Some("Heading1"));
}

#[test]
fn regex_replace_all_keeps_paragraph_and_soft_breaks_in_captures() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "áasoft\nmiddle\ntail z"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));
    run(&mut s, "text.lineBreak", json!({}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.bullets", json!({}));
    let original = s.doc.body.clone();
    let list = original[0].as_para().unwrap().props.numbering;
    assert!(list.is_some());

    for pattern in [r"(?m)^middle$", r"^middle$"] {
        let result = run(&mut s, "edit.find", json!({"text": pattern, "regex": true}));
        assert_eq!(result["matches"], json!([{"start": Pos::body(1, 0), "end": Pos::body(1, 6)}]));
    }
    let soft = run(&mut s, "edit.find", json!({"text": r"^soft$", "regex": true}));
    assert_eq!(soft["matches"], json!([{"start": Pos::body(0, 4), "end": Pos::body(0, 8)}]));
    assert_eq!(run(&mut s, "edit.find", json!({"text": r"(?-m)^soft$", "regex": true}))["count"], 0);
    assert_eq!(run(&mut s, "edit.find", json!({"text": r"(?-m)^middle$", "regex": true}))["count"], 0);

    let pattern = r"(?<first>a\nsoft\nmiddle)\n(tail)";
    let result = run(&mut s, "edit.find", json!({"text": pattern, "regex": true}));
    assert_eq!(result["matches"], json!([{"start": Pos::body(0, 2), "end": Pos::body(2, 4)}]));
    let depth = s.undo_depth();
    let result = run(&mut s, "edit.replaceAll", json!({"text": pattern, "with": r"<${first}>\n$2", "regex": true}));
    assert_eq!(result["replaced"], 1);
    assert_eq!(s.undo_depth(), depth + 1);
    let paragraphs: Vec<_> = s.doc.body.iter().map(|b| b.as_para().unwrap().text.as_str()).collect();
    assert_eq!(paragraphs, ["á<a\nsoft", "middle>", "tail z"]);
    assert_eq!(s.doc.body[0].as_para().unwrap().props.numbering, list);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.body, original);
}

#[test]
fn regex_paragraph_matches_stop_at_cell_story_and_section_edges() {
    let mut doc = Document::from_text("sectionEnd\nsectionStart\nbodyEnd");
    doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::new(SectionProps::default()));
    let header = doc.add_part(PartKind::Header, Document::from_text("headerStart\nheaderEnd").body);
    doc.last_section.headers.default = Some(header);
    let mut table = Table::new(1, 2, 144.0);
    let cells = &mut table.rows[0].cells;
    cells[0].blocks = Document::from_text("one\ntwo").body;
    cells[1].blocks = Document::from_text("three\nfour").body;
    doc.body.insert(0, Arc::new(Block::Table(table)));
    let mut s = crate::Session::new(doc);

    let found = run(&mut s, "edit.find", json!({"text": r"one\ntwo", "regex": true}));
    assert_eq!(
        found["matches"],
        json!([{"start": {"story": "body", "path": [0, 0, 0, 0], "off": 0},
                "end": {"story": "body", "path": [0, 0, 0, 1], "off": 3}}])
    );
    for pattern in [r"two\nthree", r"four\nsectionEnd", r"(?s)sectionEnd.sectionStart", r"bodyEnd\nheaderStart"] {
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": pattern, "with": "X", "regex": true}))["replaced"], 0, "{pattern}");
    }
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": r"headerStart\nheaderEnd", "with": "header", "regex": true}))["replaced"], 1);
    assert_eq!(s.doc.para_paths(StoryRef::Part(header)).len(), 1);
}

#[test]
fn regex_paragraph_matches_do_not_cross_tracked_deleted_text() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "First end\nXnext"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(1, 0), "focus": Pos::body(1, 1)}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(s.doc.body[1].as_para().unwrap().text, "Xnext");
    let result = run(&mut s, "edit.find", json!({"text": "next", "regex": true}));
    assert_eq!(result["matches"], json!([{"start": Pos::body(1, 1), "end": Pos::body(1, 5)}]));
    for pattern in [r"end\nXnext", r"end\nnext"] {
        assert_eq!(run(&mut s, "edit.find", json!({"text": pattern, "regex": true}))["count"], 0, "{pattern}");
    }
}

#[test]
fn regex_paragraph_matches_do_not_cross_a_tracked_deleted_mark() {
    let mut s = s();
    let original = "end\nnext end\nnext";
    run(&mut s, "document.setText", json!({"text": original}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(s.doc.body.len(), 3);
    let first = s.doc.body[0].as_para().unwrap();
    assert!(first.mark.del.is_some());
    assert_eq!(first.text, "end");
    assert_eq!(s.doc.body[1].as_para().unwrap().text, "next end");
    assert!(s.doc.body[1].as_para().unwrap().mark.del.is_none());

    let first_match = json!({"start": Pos::body(0, 0), "end": Pos::body(1, 4)});
    let live_match = json!({"start": Pos::body(1, 5), "end": Pos::body(2, 4)});
    let pattern = r"end\nnext";
    let result = run(&mut s, "edit.find", json!({"text": pattern, "regex": true}));
    assert_eq!(result["matches"], json!([live_match.clone()]));
    let plain = run(&mut s, "edit.find", json!({"text": "end^pnext", "regex": false}));
    assert_eq!(plain["matches"], json!([first_match.clone(), live_match.clone()]));

    let tracked = s.doc.body.clone();
    let depth = s.undo_depth();
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 4)}));
    let blocked = json!({"text": r"^end\nnext", "with": "replacement", "regex": true});
    assert_eq!(run(&mut s, "edit.replace", blocked.clone())["replaced"], 0);
    assert_eq!(run(&mut s, "edit.replaceAll", blocked)["replaced"], 0);
    assert_eq!(s.doc.body, tracked);
    assert_eq!(s.undo_depth(), depth);

    run(&mut s, "edit.undo", json!({}));
    assert_eq!(text(&s), original);
    assert!(s.doc.body[0].as_para().unwrap().mark.del.is_none());
    let result = run(&mut s, "edit.find", json!({"text": pattern, "regex": true}));
    assert_eq!(result["matches"], json!([first_match, live_match]));
}

#[test]
fn regex_cross_paragraph_replace_preserves_following_paragraph_props() {
    // 1. Replace All with Heading1 + bulleted first paragraph and Normal following paragraphs.
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Alpha end\nbeta start\ntail"}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.style", json!({"style": "Heading1"}));
    run(&mut s, "para.bullets", json!({}));
    let p0_before = s.doc.body[0].as_para().unwrap().props.clone();
    let p1_before = s.doc.body[1].as_para().unwrap().props.clone();
    let p2_before = s.doc.body[2].as_para().unwrap().props.clone();
    assert_eq!(p0_before.style.as_deref(), Some("Heading1"));
    assert!(p0_before.numbering.is_some());
    assert_eq!(p1_before.style.as_deref(), None);
    assert_eq!(p1_before.numbering, None);

    let res = run(&mut s, "edit.replaceAll", json!({"text": r"(Alpha end)\n(beta start)", "with": r"$1\n$2", "regex": true}));
    assert_eq!(res["replaced"], 1);
    assert_eq!(text(&s), "Alpha end\nbeta start\ntail");
    assert_eq!(s.doc.body[0].as_para().unwrap().props, p0_before);
    assert_eq!(s.doc.body[1].as_para().unwrap().props, p1_before);
    assert_eq!(s.doc.body[2].as_para().unwrap().props, p2_before);

    // 2. Single Replace (`edit.replace`) on the selected cross-paragraph match.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 10)}));
    let single = run(&mut s, "edit.replace", json!({"text": r"(Alpha end)\n(beta start)", "with": r"$1\n$2", "regex": true}));
    assert_eq!(single["replaced"], 1);
    assert_eq!(text(&s), "Alpha end\nbeta start\ntail");
    assert_eq!(s.doc.body[0].as_para().unwrap().props, p0_before);
    assert_eq!(s.doc.body[1].as_para().unwrap().props, p1_before);
    assert_eq!(s.doc.body[2].as_para().unwrap().props, p2_before);
}

#[test]
fn tracked_replace_preserves_paragraph_formatting_on_accept_and_reject() {
    for command in ["edit.replace", "edit.replaceAll"] {
        for object in [false, true] {
            let mut s = s();
            run(&mut s, "document.setText", json!({"text": "Alpha end\nbeta start\ntail"}));
            run(&mut s, "caret.docStart", json!({}));
            run(&mut s, "para.style", json!({"style": "Heading1"}));
            run(&mut s, "para.bullets", json!({}));
            if object {
                let eq = wordcraft_doc::InlineObject::Equation { linear: "x".into(), display: false, math: Default::default() };
                s.doc.insert_object(&Pos::body(0, 6), eq, &Default::default()).unwrap();
            }
            s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().mark.bold = Some(true);
            let state = |doc: &Document| {
                doc.body
                    .iter()
                    .map(|b| {
                        let p = b.as_para().unwrap();
                        (p.props.clone(), p.mark.clone())
                    })
                    .collect::<Vec<_>>()
            };
            let before = state(&s.doc);
            let original = text(&s);
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 10)}));
            let result = run(&mut s, command, json!({"text": r"Alpha .*end\n(beta start)", "with": r"New end\n$1!", "regex": true}));
            assert_eq!(result["replaced"], 1, "{command}, object={object}");
            let mut reject = crate::Session::new(s.doc.clone());
            run(&mut s, "review.acceptAll", json!({}));
            assert_eq!(text(&s), "New end\nbeta start!\ntail");
            assert_eq!(state(&s.doc), before, "{command}, accept, object={object}");
            run(&mut reject, "review.rejectAll", json!({}));
            assert_eq!(text(&reject), original);
            assert_eq!(state(&reject.doc), before, "{command}, reject, object={object}");
        }
    }
}

#[test]
fn tracked_replace_at_a_paragraph_edge_respects_locked_controls() {
    use wordcraft_doc::InlineObject;
    use wordcraft_doc::control::{ContentControl, ControlKind, ControlLock};
    for (whole, block) in [(false, true), (true, true), (true, false)] {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": "Start\n\none\ntwo\nEnd"}));
        let mut control = ContentControl::new(ControlKind::RichText);
        control.block = block;
        control.lock = ControlLock::ContentLocked;
        s.doc.insert_object(&Pos::body(2, 0), InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
        s.doc.insert_object(&Pos::body(3, 3), InlineObject::ControlEnd, &Default::default()).unwrap();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        let pattern = if whole { r"(?s)Start.*\nEnd" } else { r"\n\n" };
        let with = if whole { r"new\ntext" } else { r"\n" };
        let result = run(&mut s, "edit.replaceAll", json!({"text":pattern,"with":with,"regex":true}));
        assert_eq!(result["replaced"], 1);
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(text(&s), if whole { "new\ntext" } else { "Start\none\ntwo\nEnd" });
        assert_eq!(s.doc.control_ranges(StoryRef::Body).len(), usize::from(!whole));
    }
}

#[test]
fn tracked_replace_rejects_an_automatic_paragraph_direction_change() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Alpha\n123"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "edit.replaceAll", json!({"text":r"Alpha\n123", "with":r"New\nשלום", "regex":true}));
    let bidi = |doc: &Document| doc.para(StoryRef::Body, &Path::top(1)).unwrap().props.bidi;
    assert_eq!(bidi(&s.doc), Some(true));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(bidi(&s.doc), None);
    assert_eq!(text(&s), "Alpha\n123");
}

#[test]
fn tracked_replace_does_not_keep_a_replaced_section_break() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "first\nsecond"}));
    s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap().section = Some(Box::default());
    run(&mut s, "review.trackChanges", json!({"value": true}));
    let result = run(&mut s, "edit.replaceAll", json!({"text":"^b", "with":"^p"}));
    assert_eq!(result["replaced"], 1);
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(text(&s), "first\nsecond");
    assert_eq!(s.doc.sections().len(), 1);
}

#[test]
fn tracked_replace_changes_only_the_extra_breaks() {
    for (original, insert_middle, with, expected) in [
        ("one\nmiddle\ntwo", false, r"first\nlast", "first\nlast"),
        ("one\ntwo", true, r"first\nlast", "first\nlast"),
        ("one\ntwo", false, r"first\nextra\nlast", "first\nextra\nlast"),
    ] {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": original}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "para.alignCenter", json!({}));
        let last = |doc: &Document| doc.body.last().unwrap().as_para().unwrap().props.clone();
        let props = last(&s.doc);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        if insert_middle {
            run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));
            run(&mut s, "edit.pasteText", json!({"text": "\nmiddle"}));
            assert_eq!(text(&s), "one\nmiddle\ntwo");
        }
        let result = run(&mut s, "edit.replaceAll", json!({"text": r"(?s)one.*\ntwo", "with": with, "regex": true}));
        assert_eq!(result["replaced"], 1);
        let mut reject = crate::Session::new(s.doc.clone());
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(text(&s), expected);
        assert_eq!(last(&s.doc), props);
        run(&mut reject, "review.rejectAll", json!({}));
        assert_eq!(text(&reject), original);
        assert_eq!(last(&reject.doc), props);
    }
}

#[test]
fn single_replace_with_soft_break_preserves_following_paragraph_props() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "asoft\nbeta start\ntail"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
    run(&mut s, "text.lineBreak", json!({}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.style", json!({"style": "Heading1"}));
    run(&mut s, "para.bullets", json!({}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(2, 0)}));
    run(&mut s, "para.style", json!({"style": "Heading2"}));

    let p0_before = s.doc.body[0].as_para().unwrap().props.clone();
    let p1_before = s.doc.body[1].as_para().unwrap().props.clone();
    let p2_before = s.doc.body[2].as_para().unwrap().props.clone();
    assert_eq!(p2_before.style.as_deref(), Some("Heading2"));

    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 10)}));
    let single = run(&mut s, "edit.replace", json!({"text": r"(a\nsoft)\n(beta start)", "with": r"$1\n$2", "regex": true}));
    assert_eq!(single["replaced"], 1);
    let paragraphs: Vec<_> = s.doc.body.iter().map(|b| b.as_para().unwrap().text.as_str()).collect();
    assert_eq!(paragraphs, ["a\nsoft", "beta start", "tail"]);
    assert_eq!(s.doc.body[0].as_para().unwrap().props, p0_before);
    assert_eq!(s.doc.body[1].as_para().unwrap().props, p1_before);
    assert_eq!(s.doc.body[2].as_para().unwrap().props, p2_before);
}

#[test]
fn single_replace_across_paragraphs_lets_new_rtl_text_set_the_direction() {
    let (heading, center) = (Some("Heading1"), Some(wordcraft_doc::props::Align::Center));
    let rtl = Some(true);
    for (second, direction, query, with, expected) in [
        // A paragraph whose text is all new takes the direction of that text.
        ("beta", None, r"(.+)\n(.+)", "$1\\nשלום", [None, rtl]),
        ("beta", None, r"(.+)\n(.+)", "שלום\\nעולם", [rtl, rtl]),
        ("beta", None, r"(.+)\n(.+)", "שלום\\n$2", [rtl, None]),
        // One that keeps letters of its own, or has a direction, stays as it is.
        ("beta rest", None, r"(Alpha)\nbeta", "$1\\nשלום", [None, None]),
        ("beta", Some("para.ltr"), r"(.+)\n(.+)", "$1\\nשלום", [None, Some(false)]),
    ] {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": format!("Alpha\n{second}")}));
        run(&mut s, "para.style", json!({"style": "Heading1"}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(1, 0)}));
        run(&mut s, "para.alignCenter", json!({}));
        if let Some(command) = direction {
            run(&mut s, command, json!({}));
        }
        run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 4)}));
        let result = run(&mut s, "edit.replace", json!({"text": query, "with": with, "regex": true}));
        assert_eq!(result["replaced"], 1);
        let [first, last] = [0, 1].map(|i| s.doc.body[i].as_para().unwrap().props.clone());
        assert_eq!([first.bidi, last.bidi], expected, "{second:?} with {with:?}");
        assert_eq!((first.style.as_deref(), last.align), (heading, center), "the other properties stay with their paragraphs");
    }
}
