use super::{run, s};
use serde_json::json;
use wordcraft_doc::{InlineObject, PartKind, Pos};

fn with_note(text: &str, off: usize) -> crate::Session {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":text,"raw":true}));
    run(&mut s, "caret.set", json!({"pos":Pos::body(0,off)}));
    run(&mut s, "references.footnote", json!({"text":"the note"}));
    run(&mut s, "caret.set", json!({"pos":Pos::body(0,0)}));
    s
}

#[test]
fn closing_spaces_keeps_the_note_and_its_story() {
    let mut s = with_note("End.  Next", 4);
    let original = s.doc.body[0].as_para().unwrap().objects.clone();
    run(&mut s, "edit.replaceAll", json!({"text":"(?) {2,}","with":r"\1 ","wildcards":true}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "End.\u{fffc} Next");
    assert_eq!(p.objects, original);
    let saved = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert!(saved.parts.values().any(|p| p.kind == PartKind::Footnote && p.blocks[0].as_para().unwrap().text.contains("the note")));
}

fn mixed() -> crate::Session {
    let mut s = with_note("one two", 1);
    let picture = InlineObject::Image {
        media: "pic".into(),
        w: 48.,
        h: 24.,
        alt: "demo".into(),
        float: Default::default(),
        crop: [0.; 4],
        fx: Default::default(),
        ole: None,
    };
    let field = InlineObject::Field { instr: "PAGE".into(), result: "1".into(), locked: false, dirty: false, code: false, form: String::new() };
    for object in [picture, field] {
        s.doc.insert_object(&Pos::body(0, 1), object, &Default::default()).unwrap();
    }
    s
}

#[test]
fn identity_keeps_objects_and_runs() {
    for params in [
        json!({"text":"(o*)( two)","with":r"\1\2","wildcards":true}),
        json!({"text":"o* two","with":"^&","wildcards":true}),
        json!({"text":"(o.*)( two)","with":"$1$2","regex":true}),
        json!({"text":"^g","with":"^&"}),
    ] {
        let mut s = mixed();
        let before = s.doc.body.clone();
        let result = run(&mut s, "edit.replaceAll", params.clone());
        assert!(result["replaced"].as_u64().unwrap() > 0, "{params}");
        assert_eq!(s.doc.body, before, "{params}");
    }
}

#[test]
fn repeated_capture_repeats_field_and_picture_but_not_note() {
    let mut s = mixed();
    let objects = s.doc.body[0].as_para().unwrap().objects.clone();
    let params = json!({"text":"(o*)( two)","with":r"\2 \1 \1","wildcards":true});
    run(&mut s, "edit.find", params.clone());
    run(&mut s, "edit.replace", params);
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, " two o\u{fffc}\u{fffc}\u{fffc}ne o\u{fffc}\u{fffc}ne");
    assert_eq!(p.objects, [&objects[..], &objects[..2]].concat());
}

#[test]
fn tracked_swap_of_identical_markers_survives_acceptance() {
    let mut s = mixed();
    let mut expected = s.doc.body[0].as_para().unwrap().objects.clone();
    expected.swap(0, 1);
    s.doc.settings.track_changes = true;
    run(&mut s, "edit.replaceAll", json!({"text":"(^g)(^g)","with":r"\2\1","wildcards":true}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(s.doc.body[0].as_para().unwrap().objects, expected);
}

#[test]
fn repeated_match_keeps_ranges_only_around_the_first_equation() {
    use wordcraft_doc::InlineObject::*;
    let mut s = s();
    let equation = Equation { linear: "x".into(), display: false, math: Default::default() };
    let mut objects = vec![
        BookmarkStart { name: "here".into() },
        CommentStart { id: 7 },
        ControlStart { control: Default::default() },
        equation.clone(),
        ControlEnd,
        CommentEnd { id: 7 },
        BookmarkEnd { name: "here".into() },
    ];
    let mut at = Pos::body(0, 0);
    for object in &objects {
        at = s.doc.insert_object(&at, object.clone(), &Default::default()).unwrap();
    }
    run(&mut s, "edit.replaceAll", json!({"text":"(.+)","with":"^& $1","regex":true}));
    objects.push(equation);
    assert_eq!(s.doc.body[0].as_para().unwrap().objects, objects);
}

#[test]
fn retained_read_only_control_skips_only_its_match() {
    use wordcraft_doc::control::{ContentControl, ControlLock};
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"old old"}));
    let control = ContentControl { lock: ControlLock::ContentLocked, ..Default::default() };
    s.doc.insert_object(&Pos::body(0, 3), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 0), InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    let params = json!({"text":"(\u{fffc}?)old(\u{fffc}?)","with":"${1}new${2}","regex":true});
    run(&mut s, "caret.set", json!({"pos":Pos::body(0,0)}));
    run(&mut s, "edit.find", params.clone());
    assert_eq!(run(&mut s, "edit.replace", params.clone())["replaced"], 0);
    assert_eq!(run(&mut s, "edit.replaceAll", params)["replaced"], 1);
    assert_eq!(s.doc.body[0].as_para().unwrap().text, "\u{fffc}old\u{fffc} new");
}

fn replace_around_note(props: wordcraft_doc::CharProps) -> wordcraft_doc::CharProps {
    let mut s = with_note("a", 1);
    s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap().runs[0].props = props;
    let params = json!({"text":"a^g","with":"b^&"});
    run(&mut s, "edit.find", params.clone());
    run(&mut s, "edit.replace", params);
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "ba\u{fffc}");
    p.props_of_char(0).clone()
}

#[test]
fn replacement_text_drops_inherited_revision() {
    let props = replace_around_note(wordcraft_doc::CharProps { ins: Some(7), ..Default::default() });
    assert_eq!((props.ins, props.del), (None, None));
}

#[test]
fn replacement_text_drops_symbol_font() {
    let props = replace_around_note(wordcraft_doc::CharProps { sym_font: Some("Symbol".into()), ..Default::default() });
    assert!(props.sym_font.is_none());
}

#[test]
fn replacement_text_drops_inherited_fmt_change() {
    let change = wordcraft_doc::props::PropChange::boxed(7, Default::default());
    let props = replace_around_note(wordcraft_doc::CharProps { fmt_change: change, ..Default::default() });
    assert!(props.fmt_change.is_none());
}

fn replace_all_around_note(props: wordcraft_doc::CharProps) -> wordcraft_doc::CharProps {
    let mut s = with_note("a", 1);
    s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap().runs[0].props = props;
    run(&mut s, "edit.replaceAll", json!({"text":"a^g","with":"b^&"}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "ba\u{fffc}");
    p.props_of_char(0).clone()
}

#[test]
fn replace_all_replacement_text_drops_inherited_marks() {
    let change = wordcraft_doc::props::PropChange::boxed(7, Default::default());
    let marked = wordcraft_doc::CharProps { ins: Some(7), fmt_change: change, sym_font: Some("Symbol".into()), ..Default::default() };
    let props = replace_all_around_note(marked);
    assert_eq!((props.ins, props.del), (None, None));
    assert!(props.fmt_change.is_none());
    assert!(props.sym_font.is_none());
}

#[test]
fn replace_all_plain_replacement_drops_inherited_marks() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"a","raw":true}));
    let change = wordcraft_doc::props::PropChange::boxed(7, Default::default());
    let marked = wordcraft_doc::CharProps { ins: Some(7), fmt_change: change, sym_font: Some("Symbol".into()), ..Default::default() };
    s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap().runs[0].props = marked;
    run(&mut s, "edit.replaceAll", json!({"text":"a","with":"b"}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "b");
    let props = p.props_of_char(0);
    assert_eq!((props.ins, props.del), (None, None));
    assert!(props.fmt_change.is_none());
    assert!(props.sym_font.is_none());
}

#[test]
fn tracked_identity_keeps_waiting_format() {
    let mut s = mixed();
    s.doc.settings.track_changes = true;
    s.pending = Some(wordcraft_doc::CharProps { bold: Some(true), ..Default::default() });
    s.pending_at = Some(s.sel.focus.clone());
    run(&mut s, "edit.replaceAll", json!({"text":"^g","with":"^&"}));
    assert_eq!(s.pending.and_then(|p| p.bold), Some(true));
    assert_eq!(s.pending_at, Some(s.sel.focus));
}

#[test]
fn split_replacement_keeps_paragraph_format() {
    let mut s = mixed();
    let p = s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap();
    p.props.align = Some(wordcraft_doc::props::Align::Right);
    p.mark.italic = Some(true);
    let expected = (p.props.clone(), p.mark.clone());
    run(&mut s, "edit.replaceAll", json!({"text":"o^g","with":"^&^pmiddle^pnext"}));
    assert_eq!(s.doc.body.len(), 3);
    for block in &s.doc.body {
        let p = block.as_para().unwrap();
        assert_eq!((&p.props, &p.mark), (&expected.0, &expected.1));
    }
}

#[test]
fn split_replacement_keeps_the_drop_cap_on_the_first_paragraph_only() {
    // The reviewer's scenario: a drop-capped paragraph whose picture is its last content,
    // replaced by the picture plus two paragraph breaks.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"A"}));
    let picture = InlineObject::Image {
        media: "pic".into(),
        w: 48.,
        h: 24.,
        alt: "demo".into(),
        float: Default::default(),
        crop: [0.; 4],
        fx: Default::default(),
        ole: None,
    };
    s.doc.insert_object(&Pos::body(0, 1), picture, &Default::default()).unwrap();
    let p = s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap();
    p.props.align = Some(wordcraft_doc::props::Align::Right);
    p.props.drop_cap = Some(2);
    p.props.drop_cap_margin = Some(true);
    p.props.drop_cap_distance = Some(6.0);
    p.props.drop_cap_font = Some("Calibri".into());
    run(&mut s, "edit.replaceAll", json!({"text":"^g","with":"^&^pmiddle^pnext"}));
    assert_eq!(s.doc.body.len(), 3);
    let caps: Vec<_> = s
        .doc
        .body
        .iter()
        .map(|b| {
            let p = b.as_para().unwrap();
            assert_eq!(p.props.align, Some(wordcraft_doc::props::Align::Right), "alignment is inherited");
            (p.props.drop_cap, p.props.drop_cap_margin, p.props.drop_cap_distance, p.props.drop_cap_font.clone())
        })
        .collect();
    assert_eq!(caps[0], (Some(2), Some(true), Some(6.0), Some("Calibri".into())), "the original paragraph keeps its drop cap");
    assert!(caps[1..].iter().all(|c| *c == (None, None, None, None)), "the added paragraphs have none: {caps:?}");
}

#[test]
fn split_replacement_at_offset_zero_keeps_the_drop_cap_on_the_content_paragraph() {
    // The reviewer's scenario: the replacement opens with a paragraph break, so the
    // original content lands whole in the second paragraph — a split at offset zero,
    // which split_paragraph answers by keeping the tail's drop cap.
    let mut s = with_note("A", 0);
    let p = s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap();
    p.props.drop_cap = Some(2);
    p.props.drop_cap_margin = Some(true);
    p.props.drop_cap_distance = Some(6.0);
    p.props.drop_cap_font = Some("Calibri".into());
    run(&mut s, "edit.replaceAll", json!({"text":"^gA","with":"^p^&"}));
    assert_eq!(s.doc.body.len(), 2);
    let second = s.doc.body[1].as_para().unwrap();
    assert_eq!(second.text, "\u{fffc}A");
    assert_eq!(
        (second.props.drop_cap, second.props.drop_cap_margin, second.props.drop_cap_distance, second.props.drop_cap_font.clone()),
        (Some(2), Some(true), Some(6.0), Some("Calibri".into())),
        "the paragraph holding the original content keeps its drop cap"
    );
}

#[test]
fn split_replacement_after_a_prefix_keeps_the_drop_cap_off_the_picture_paragraph() {
    // The reviewer's scenario: a drop-capped paragraph `A` + picture, replacing the
    // picture with a paragraph break plus the picture. The match starts at offset 1,
    // so the destination prefix `A` is prior content: only `A`'s paragraph keeps the
    // cap, even though the first fragment paragraph is empty.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"A"}));
    let picture = InlineObject::Image {
        media: "pic".into(),
        w: 48.,
        h: 24.,
        alt: "demo".into(),
        float: Default::default(),
        crop: [0.; 4],
        fx: Default::default(),
        ole: None,
    };
    s.doc.insert_object(&Pos::body(0, 1), picture, &Default::default()).unwrap();
    let p = s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap();
    p.props.drop_cap = Some(2);
    p.props.drop_cap_margin = Some(true);
    p.props.drop_cap_distance = Some(6.0);
    p.props.drop_cap_font = Some("Calibri".into());
    run(&mut s, "edit.replaceAll", json!({"text":"^g","with":"^p^&"}));
    assert_eq!(s.doc.body.len(), 2);
    let caps: Vec<_> = s
        .doc
        .body
        .iter()
        .map(|b| {
            let p = b.as_para().unwrap();
            (p.props.drop_cap, p.props.drop_cap_margin, p.props.drop_cap_distance, p.props.drop_cap_font.clone())
        })
        .collect();
    assert_eq!(caps[0], (Some(2), Some(true), Some(6.0), Some("Calibri".into())), "the paragraph holding `A` keeps its drop cap");
    assert_eq!(caps[1], (None, None, None, None), "the picture paragraph has none: {caps:?}");
}

#[test]
fn identity_match_over_a_deletion_locked_control_does_not_fail_replace_all() {
    use wordcraft_doc::control::{ContentControl, ControlLock};
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"old"}));
    let control = ContentControl { lock: ControlLock::SdtLocked, ..Default::default() };
    s.doc.insert_object(&Pos::body(0, 3), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 0), InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    let before = s.doc.body.clone();
    let result = run(&mut s, "edit.replaceAll", json!({"text":r"(\u{fffc}old\u{fffc})","with":"$1","regex":true}));
    assert_eq!(result["replaced"], 1);
    assert_eq!(s.doc.body, before, "an identity match changes nothing");
}

#[test]
fn single_split_replacement_after_a_prefix_keeps_the_drop_cap_on_the_first_paragraph() {
    // Watch prep (CodeRabbit review 6514686249, finding 1): Single Replace goes
    // through the paste path, which copies the first fragment paragraph's
    // properties onto the paragraph holding the prefix `A`.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"A"}));
    let picture = InlineObject::Image {
        media: "pic".into(),
        w: 48.,
        h: 24.,
        alt: "demo".into(),
        float: Default::default(),
        crop: [0.; 4],
        fx: Default::default(),
        ole: None,
    };
    s.doc.insert_object(&Pos::body(0, 1), picture, &Default::default()).unwrap();
    let p = s.doc.para_mut(s.sel.focus.story, &s.sel.focus.path).unwrap();
    p.props.drop_cap = Some(2);
    p.props.drop_cap_margin = Some(true);
    p.props.drop_cap_distance = Some(6.0);
    p.props.drop_cap_font = Some("Calibri".into());
    let params = json!({"text":"^g","with":"^p^&"});
    run(&mut s, "edit.find", params.clone());
    run(&mut s, "edit.replace", params);
    assert_eq!(s.doc.body.len(), 2);
    let caps: Vec<_> = s
        .doc
        .body
        .iter()
        .map(|b| {
            let p = b.as_para().unwrap();
            (p.props.drop_cap, p.props.drop_cap_margin, p.props.drop_cap_distance, p.props.drop_cap_font.clone())
        })
        .collect();
    assert_eq!(caps[0], (Some(2), Some(true), Some(6.0), Some("Calibri".into())), "the paragraph holding `A` keeps its drop cap: {caps:?}");
    assert_eq!(caps[1], (None, None, None, None), "the picture paragraph has none: {caps:?}");
}

#[test]
fn reordered_markers_from_two_controls_are_refused() {
    // CodeRabbit (Architecture Minor): a match crossing the closing marker of one
    // editable control and the opening marker of the next, covering neither in full,
    // with its captured markers reordered so the fragment pairs the second control's
    // opening with the first's closing — Document keeps both originals and inserts
    // the new pair, an extra deletion-locked control. The emitted sequence pairs one
    // control's start with another's end, so the match is refused.
    use wordcraft_doc::control::{ContentControl, ControlLock};
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"aabbcc"}));
    let locked = ContentControl { lock: ControlLock::SdtLocked, ..Default::default() };
    s.doc.insert_object(&Pos::body(0, 6), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 4), InlineObject::ControlStart { control: Box::new(locked) }, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 2), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 0), InlineObject::ControlStart { control: Default::default() }, &Default::default()).unwrap();
    let before = s.doc.body.clone();
    let result = run(&mut s, "edit.replaceAll", json!({"text":"(aa\u{fffc}bb)(\u{fffc}cc)","with":r"\2\1","regex":true}));
    assert_eq!(result["replaced"], 0);
    assert_eq!(s.doc.body, before, "no extra control is created");
}

#[test]
fn whole_content_locked_control_removal_is_not_refused() {
    // CodeRabbit (Architecture Trivial): a match covering a whole content-locked but
    // deletable control whose replacement reuses only its opening marker is skipped
    // by the early check, though fragment balancing discards that bare opening, so
    // the removal is the permitted whole-control deletion.
    use wordcraft_doc::control::{ContentControl, ControlLock};
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"old"}));
    let control = ContentControl { lock: ControlLock::ContentLocked, ..Default::default() };
    s.doc.insert_object(&Pos::body(0, 3), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 0), InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    let result = run(&mut s, "edit.replaceAll", json!({"text":"(\u{fffc})old(\u{fffc})","with":"${1}new","regex":true}));
    assert_eq!(result["replaced"], 1);
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "new");
    assert!(p.objects.is_empty());
    assert!(s.doc.control_ranges(wordcraft_doc::StoryRef::Body).is_empty());
}

#[test]
fn reused_exception_start_is_not_copied_or_left_unmatched() {
    // CodeRabbit (Architecture Major): exception (range-permission) markers are not
    // on the once-only list and are never balanced, so a capture holding an exception
    // start but not its end, reused twice, leaves two starts and one end; the
    // unmatched start runs to the end of the story, widening the exception.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"abcd"}));
    s.doc.insert_object(&Pos::body(0, 3), InlineObject::PermEnd { id: 1 }, &Default::default()).unwrap();
    s.doc
        .insert_object(&Pos::body(0, 0), InlineObject::PermStart { id: 1, group: String::new(), editor: "a@x".into() }, &Default::default())
        .unwrap();
    run(&mut s, "edit.replaceAll", json!({"text":"(\u{fffc}ab)","with":"$1 $1","regex":true}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "ab abc\u{fffc}d");
    assert!(!p.objects.iter().any(|o| matches!(o, InlineObject::PermStart { .. })), "the unmatched start is dropped, not copied: {:?}", p.objects);
    assert!(s.doc.perm_ranges().is_empty(), "no exception survives widened: {:?}", s.doc.perm_ranges());
}

#[test]
fn inverted_permission_pair_is_dropped_whole() {
    // CodeRabbit (Architecture Major): captured markers can be reordered so another
    // editor's permission end emits before its start; Document ignores the unmatched
    // end and extends the later start to the end of the story, widening that grant.
    // A pair is emitted whole and in order, or not at all.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"aabbcc"}));
    s.doc.insert_object(&Pos::body(0, 5), InlineObject::PermEnd { id: 1 }, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 4), InlineObject::PermEnd { id: 2 }, &Default::default()).unwrap();
    s.doc
        .insert_object(&Pos::body(0, 2), InlineObject::PermStart { id: 2, group: String::new(), editor: "other@x".into() }, &Default::default())
        .unwrap();
    s.doc
        .insert_object(&Pos::body(0, 0), InlineObject::PermStart { id: 1, group: String::new(), editor: "me@x".into() }, &Default::default())
        .unwrap();
    run(&mut s, "edit.replaceAll", json!({"text":"(\u{fffc}bb)(\u{fffc})","with":r"\2\1","regex":true}));
    let p = s.doc.body[0].as_para().unwrap();
    assert_eq!(p.text, "\u{fffc}aabbc\u{fffc}c");
    assert_eq!(
        p.objects,
        vec![InlineObject::PermStart { id: 1, group: String::new(), editor: "me@x".into() }, InlineObject::PermEnd { id: 1 },],
        "the inverted pair is dropped whole; the outer pair is untouched"
    );
    let ranges = s.doc.perm_ranges();
    assert_eq!(ranges.len(), 1, "only the outer exception remains: {ranges:?}");
    assert_eq!(ranges[0].id, 1);
}

#[test]
fn replace_all_refuses_the_batch_when_a_match_partly_touches_a_content_locked_control() {
    // CodeRabbit (Architecture Minor): for a match that captures the opening of a
    // content-locked control and touches its content without covering it whole, the
    // deletion preflight used to reject the batch before any writes; discarding the
    // match during capture expansion loses that refusal and the rest of the batch
    // runs. The batch refuses whole, and nothing changes.
    use wordcraft_doc::control::{ContentControl, ControlLock};
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"old more and old"}));
    let control = ContentControl { lock: ControlLock::ContentLocked, ..Default::default() };
    s.doc.insert_object(&Pos::body(0, 8), InlineObject::ControlEnd, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(0, 0), InlineObject::ControlStart { control: Box::new(control) }, &Default::default()).unwrap();
    let before = s.doc.body.clone();
    let params = json!({"text":"(\u{fffc})?old","with":"${1}new","regex":true});
    assert!(s.run("edit.replaceAll", &params).is_err(), "the batch is refused");
    assert_eq!(s.doc.body, before, "no match in the batch was applied");
}

#[test]
fn replace_all_object_match_spanning_paragraphs_preserves_following_paragraph_props() {
    // Toaster's flag: a Replace All match that carries an object goes through the
    // fragment path, which builds every fragment paragraph from the match-start
    // paragraph's props and never runs the spanned-paragraph capture/restore the
    // plain-text loop (and single Replace) got from #11473 — so the following
    // paragraph's own props would be lost to the first paragraph's.
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Alpha end\nbeta start\ntail"}));
    let picture = InlineObject::Image {
        media: "pic".into(),
        w: 48.,
        h: 24.,
        alt: "demo".into(),
        float: Default::default(),
        crop: [0.; 4],
        fx: Default::default(),
        ole: None,
    };
    s.doc.insert_object(&Pos::body(0, 6), picture, &Default::default()).unwrap();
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

    let res = run(&mut s, "edit.replaceAll", json!({"text": "(Alpha \u{fffc}end)\\n(beta start)", "with": "$1\\n$2!", "regex": true}));
    assert_eq!(res["replaced"], 1);
    assert_eq!(s.doc.body[0].as_para().unwrap().text, "Alpha \u{fffc}end");
    assert_eq!(s.doc.body[1].as_para().unwrap().text, "beta start!");
    assert_eq!(s.doc.body[2].as_para().unwrap().text, "tail");
    assert_eq!(s.doc.body[0].as_para().unwrap().props, p0_before);
    assert_eq!(s.doc.body[1].as_para().unwrap().props, p1_before);
    assert_eq!(s.doc.body[2].as_para().unwrap().props, p2_before);
}

#[test]
fn captured_permission_end_keeps_its_start_closed() {
    // Toaster: a capture holding a permission END but not its start — fragment
    // balancing drops the unmatched end, which would leave the start standing before
    // the match open, and an open start runs to the end of the story, widening the
    // exception. The match is blocked instead, like a stranded control boundary.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text":"abcd tail"}));
    s.doc.insert_object(&Pos::body(0, 3), InlineObject::PermEnd { id: 1 }, &Default::default()).unwrap();
    s.doc
        .insert_object(&Pos::body(0, 0), InlineObject::PermStart { id: 1, group: String::new(), editor: "a@x".into() }, &Default::default())
        .unwrap();
    let before = s.doc.perm_ranges();
    assert_eq!(before.len(), 1);
    let result = run(&mut s, "edit.replaceAll", json!({"text":"(c\\u{fffc})","with":"[$1]","regex":true}));
    assert_eq!(result["replaced"], 0, "the match is blocked: {result}");
    let ranges = s.doc.perm_ranges();
    assert_eq!(ranges, before, "the exception still ends where it did");
}
