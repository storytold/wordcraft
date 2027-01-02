use super::*;
use wordcraft_doc::{
    para::{OBJ, Run},
    props::CharProps,
};

fn raw_paragraph(text: &str, props: CharProps) -> Paragraph {
    let mut p = Paragraph::new();
    p.text = text.into();
    p.runs = vec![Run { len: p.len(), props }];
    p
}

fn field(instr: &str) -> InlineObject {
    InlineObject::Field { instr: instr.into(), result: "cached".into(), locked: false, dirty: false, code: false, form: String::new() }
}

fn recipients() -> Session {
    let mut s = Session::new(Document::new());
    s.run("mailings.recipients", &json!({"rows": [{"Name": "Ada"}, {"Name": "Bo"}]})).unwrap();
    s
}

#[test]
fn merge_discovery_scales_with_unrelated_markers() {
    let s = recipients();
    let measure = |n| {
        let markers = OBJ.to_string().repeat(n);
        let mut p = raw_paragraph(&format!("{OBJ}é{markers}漢{OBJ}"), CharProps::default());
        p.objects = vec![field("MERGEFIELD Name")];
        p.objects.extend(vec![InlineObject::BookmarkStart { name: "Keep".into() }; n]);
        p.objects.push(field("MERGEFIELD Name"));
        let mut blocks = vec![para_block(p)];
        let mut row = 0;
        let steps = wordcraft_doc::work::count(|| assert!(merge_blocks(&s, &mut blocks, &mut row, 2, 0)));
        let Block::Para(p) = &*blocks[0] else { panic!() };
        assert_eq!(p.text, format!("Adaé{markers}漢Ada"));
        assert_eq!(p.objects.len(), n);
        assert!(p.objects.iter().all(|o| matches!(o, InlineObject::BookmarkStart { name } if name == "Keep")));
        assert_eq!(row, 0);
        steps
    };
    // Two fields stay fixed as the number of unrelated bookmarks grows eightfold.
    let (small, large) = (measure(2_000), measure(16_000));
    assert!(small > 0 && large <= 12 * small, "object lookup steps for 8x bookmarks grew from {small} to {large}");
}

#[test]
fn merge_discovery_keeps_unicode_rules_and_mismatched_objects() {
    let s = recipients();
    let mut p = raw_paragraph(&format!("é{OBJ}|{OBJ}|{OBJ}|{OBJ}|{OBJ}|{OBJ}漢"), CharProps { bold: Some(true), ..Default::default() });
    p.objects = vec![
        InlineObject::BookmarkStart { name: "Keep".into() },
        field("MERGEFIELD Name"),
        field("NEXT"),
        field("MERGEFIELD Name"),
        InlineObject::FieldStart { instr: "MERGEFIELD Name".into(), locked: false, dirty: false },
        InlineObject::FieldEnd,
        field("SKIPIF { MERGEFIELD Name } = \"Bo\""),
    ];
    // The surplus SKIPIF has no text marker and must not run.
    let mut blocks = vec![para_block(p)];
    let mut row = 0;
    assert!(merge_blocks(&s, &mut blocks, &mut row, 2, 0));
    let Block::Para(p) = &*blocks[0] else { panic!() };
    assert_eq!(p.text, format!("é{OBJ}|Ada||Bo|{OBJ}|{OBJ}漢"));
    assert_eq!(row, 1);
    assert_eq!(p.objects.len(), 4);
    assert!(p.runs.iter().all(|r| r.props.bold == Some(true)));
    assert!(matches!(p.objects.last(), Some(InlineObject::Field { instr, .. }) if instr.starts_with("SKIPIF")));

    let mut p = raw_paragraph(&format!("é{OBJ}漢{OBJ}"), CharProps::default());
    p.objects = vec![field("MERGEFIELD Name")];
    let mut blocks = vec![para_block(p)];
    assert!(merge_blocks(&s, &mut blocks, &mut 0, 2, 0));
    let Block::Para(p) = &*blocks[0] else { panic!() };
    assert_eq!(p.text, format!("éAda漢{OBJ}"));
    assert!(p.objects.is_empty());
}
