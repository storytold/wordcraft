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
