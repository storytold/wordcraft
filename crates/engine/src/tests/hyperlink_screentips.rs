use super::*;
use crate::Selection;
use wordcraft_doc::CharProps;

fn linked() -> Session {
    let mut s = s();
    s.doc
        .insert_text(
            &Pos::body(0, 0),
            "Linked text",
            &CharProps {
                link: Some("https://example.invalid/original".into()),
                link_tooltip: Some("Original hint Ω".into()),
                bold: Some(true),
                ..Default::default()
            },
        )
        .unwrap();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 11) };
    s
}

#[test]
fn hyperlink_screentips_follow_links_through_formatting_history_and_replacement() {
    let mut s = linked();
    run(&mut s, "format.clear", json!({}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip.as_deref(), Some("Original hint Ω"));
    run(&mut s, "insert.removeLink", json!({}));
    let props = s.doc.body[0].as_para().unwrap().props_of_char(0);
    assert_eq!((props.link.as_deref(), props.link_tooltip.as_deref()), (None, None));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip.as_deref(), Some("Original hint Ω"));
    run(&mut s, "insert.link", json!({"url":"https://example.invalid/replacement"}));
    let props = s.doc.body[0].as_para().unwrap().props_of_char(0);
    assert_eq!(props.link.as_deref(), Some("https://example.invalid/replacement"));
    assert_eq!(props.link_tooltip, None);
}

#[test]
fn hyperlink_screentips_do_not_escape_the_link_or_become_painted_formatting() {
    let mut s = linked();
    s.sel = Selection::caret(Pos::body(0, 3));
    assert_eq!(s.typing_props().link_tooltip.as_deref(), Some("Original hint Ω"));
    s.sel = Selection::caret(Pos::body(0, 11));
    assert_eq!(s.typing_props().link_tooltip, None);
    s.sel = Selection::caret(Pos::body(0, 0));
    run(&mut s, "edit.copyFormat", json!({}));
    s.doc
        .insert_text(
            &Pos::body(0, 11),
            "Other",
            &CharProps {
                link: Some("https://example.invalid/destination".into()),
                link_tooltip: Some("Destination hint".into()),
                ..Default::default()
            },
        )
        .unwrap();
    s.sel = Selection { anchor: Pos::body(0, 11), focus: Pos::body(0, 16) };
    run(&mut s, "edit.pasteFormat", json!({}));
    let props = s.doc.body[0].as_para().unwrap().props_of_char(11);
    assert_eq!(props.link.as_deref(), Some("https://example.invalid/destination"));
    assert_eq!(props.link_tooltip.as_deref(), Some("Destination hint"));
    assert_eq!(props.bold, Some(true));
}

#[test]
fn hyperlink_screentip_patch_normalizes_unlinked_format_set_and_preserves_history() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"Plain text"}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.set", json!({"props":{"linkTooltip":"Orphan hint","bold":true}}));
    let props = s.doc.body[0].as_para().unwrap().props_of_char(0);
    assert_eq!((props.link.as_deref(), props.link_tooltip.as_deref()), (None, None));
    assert_eq!(props.bold, Some(true));
    run(&mut s, "insert.link", json!({"url":"https://example.invalid/existing"}));
    run(&mut s, "format.set", json!({"props":{"linkTooltip":"Updated hint"}}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip.as_deref(), Some("Updated hint"));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip, None);
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip.as_deref(), Some("Updated hint"));
    run(&mut s, "insert.removeLink", json!({}));
    run(&mut s, "format.set", json!({"props":{"link":"","linkTooltip":"Empty target"}}));
    assert_eq!(s.doc.body[0].as_para().unwrap().props_of_char(0).link_tooltip, None);
}

#[test]
fn hyperlink_screentips_survive_same_target_insert_link_per_selected_run() {
    let mut s = linked();
    for (text, url, tip) in [
        ("Other", Some("https://example.invalid/original"), Some("Neighbor hint")),
        ("Changed", Some("https://example.invalid/different"), Some("Different target hint")),
        ("Plain", None, None),
    ] {
        let at = s.doc.end_of(wordcraft_doc::StoryRef::Body);
        s.doc
            .insert_text(
                &at,
                text,
                &CharProps { link: url.map(String::from), link_tooltip: tip.map(Into::into), italic: Some(true), ..Default::default() },
            )
            .unwrap();
    }
    let assert_hints = |s: &Session, hints: [Option<&str>; 4]| {
        let p = s.doc.body[0].as_para().unwrap();
        assert_eq!(p.text, "Linked textOtherChangedPlain");
        for ((start, end), hint) in [(0, 11), (11, 16), (16, 23), (23, 28)].into_iter().zip(hints) {
            for off in start..end {
                assert_eq!(p.props_of_char(off).link_tooltip.as_deref(), hint, "offset {off}");
            }
        }
    };
    let original = [Some("Original hint Ω"), Some("Neighbor hint"), Some("Different target hint"), None];
    let retained = [Some("Original hint Ω"), Some("Neighbor hint"), None, None];
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.link", json!({"url":"https://example.invalid/original"}));
    assert_hints(&s, retained);
    let p = s.doc.body[0].as_para().unwrap();
    for off in 0..p.text.len() {
        assert_eq!(p.props_of_char(off).link.as_deref(), Some("https://example.invalid/original"));
    }
    assert_eq!(p.props_of_char(0).bold, Some(true));
    assert_eq!(p.props_of_char(11).italic, Some(true));
    run(&mut s, "edit.undo", json!({}));
    assert_hints(&s, original);
    run(&mut s, "edit.redo", json!({}));
    assert_hints(&s, retained);
    run(&mut s, "insert.link", json!({"url":"https://example.invalid/replaced"}));
    assert_hints(&s, [None; 4]);
    run(&mut s, "edit.undo", json!({}));
    assert_hints(&s, retained);
    run(&mut s, "edit.redo", json!({}));
    assert_hints(&s, [None; 4]);
}

#[test]
fn retyping_link_text_keeps_only_a_shared_screentip_for_the_same_target() {
    let original = "https://example.invalid/original";
    let other = "https://example.invalid/other";
    let hint = "Original hint Ω";
    for (tail_target, tail_hint, requested, expected) in [
        (Some(original), Some(hint), original, Some(hint)),
        (Some(original), Some(hint), other, None),
        (Some(original), Some("Other hint"), original, None),
        (Some(other), Some(hint), original, None),
        (None, None, original, None),
    ] {
        let mut s = linked();
        s.doc
            .format_range(&Pos::body(0, 7), &Pos::body(0, 11), &|props| {
                props.italic = Some(true);
                props.link = tail_target.map(str::to_owned);
                props.link_tooltip = tail_hint.map(Into::into);
            })
            .unwrap();
        run(&mut s, "insert.link", json!({"url": requested, "text": "Renamed λ"}));
        let p = s.doc.body[0].as_para().unwrap();
        assert_eq!(p.text, "Renamed λ");
        for (_, props) in p.run_ranges() {
            assert_eq!(props.link.as_deref(), Some(requested));
            assert_eq!(props.link_tooltip.as_deref(), expected);
        }
    }
}

#[test]
fn hyperlink_screentips_do_not_follow_collapsed_same_target_link_insertion() {
    let mut s = linked();
    s.sel = Selection::caret(Pos::body(0, 3));
    run(&mut s, "insert.link", json!({"url":"https://example.invalid/original", "text":"New"}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "LinNewked text");
    for off in 0..p.text.len() {
        let props = p.props_of_char(off);
        assert_eq!(props.link.as_deref(), Some("https://example.invalid/original"));
        assert_eq!(props.link_tooltip.as_deref(), if (3..6).contains(&off) { None } else { Some("Original hint Ω") });
    }
}

#[test]
fn accepting_or_rejecting_tracked_formatting_keeps_hyperlink_screentips() {
    for (command, italic) in [("review.acceptAll", true), ("review.rejectAll", false)] {
        let mut s = linked();
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "format.italic", json!({}));
        assert!(s.doc.body[0].as_para().unwrap().props_of_char(0).fmt_change.is_some());

        // Reopen the tracked change from DOCX before resolving it, as for an imported revision.
        let bytes = crate::io::save_bytes("test.docx", &s.doc).unwrap();
        let doc = crate::io::open_bytes("test.docx", &bytes).unwrap();
        let mut s = Session::new(doc);
        assert!(s.doc.body[0].as_para().unwrap().props_of_char(0).fmt_change.is_some());
        run(&mut s, command, json!({}));

        for path in ["test.docx", "test.json"] {
            let bytes = crate::io::save_bytes(path, &s.doc).unwrap();
            let doc = crate::io::open_bytes(path, &bytes).unwrap();
            let p = doc.body[0].as_para().unwrap();
            let props = p.props_of_char(0);
            assert_eq!(p.text, "Linked text");
            assert_eq!(props.link.as_deref(), Some("https://example.invalid/original"));
            assert_eq!(props.link_tooltip.as_deref(), Some("Original hint Ω"));
            assert_eq!(props.italic.unwrap_or_default(), italic);
            assert!(props.fmt_change.is_none());
        }
    }
}

#[test]
fn applying_a_link_to_a_whole_paragraph_does_not_link_its_mark() {
    let mut s = linked();
    run(&mut s, "format.set", json!({"props":{"link":"#other","linkTooltip":"Updated hint"}}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.props_of_char(0).link_tooltip.as_deref(), Some("Updated hint"));
    assert_eq!((p.mark.link.as_deref(), p.mark.link_tooltip.as_deref()), (None, None));
}
