//! U+000B, a manual line break in the plain text of many programs, reaching a text parameter is a
//! line feed: the .docx writer drops the vertical tab, running the lines together (#3383).

use serde_json::{Value, json};
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{Block, Document, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: Value) -> Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

fn reopened(s: &Session) -> Document {
    let bytes = crate::io::save_bytes("f.docx", &s.doc).unwrap();
    crate::io::open_bytes("f.docx", &bytes).unwrap()
}

/// The non-empty lines of the body after `command`.
fn body_lines(command: &str, params: Value) -> Vec<String> {
    let mut s = Session::new(Document::new());
    run(&mut s, command, params);
    s.doc.plain_text(StoryRef::Body).split('\n').filter(|l| !l.is_empty()).map(str::to_string).collect()
}

#[test]
fn a_comment_keeps_the_lines_through_a_docx_save() {
    let mut s = Session::new(Document::new());
    run(&mut s, "text.insert", json!({"text": "word"}));
    let lines = |s: &Session, id: &Value| {
        let doc = reopened(s);
        let part = doc.comments[&(id.as_u64().unwrap() as u32)].part;
        doc.plain_text(StoryRef::Part(part))
    };
    let id = run(&mut s, "review.newComment", json!({"text": "a\u{B}b"}))["id"].clone();
    let reply = run(&mut s, "review.reply", json!({"id": id, "text": "c\u{B}d"}))["id"].clone();
    assert_eq!((lines(&s, &id), lines(&s, &reply)), ("a\nb".into(), "c\nd".into()));
    run(&mut s, "review.editComment", json!({"id": id, "text": "x\u{B}y"}));
    assert_eq!(lines(&s, &id), "x\ny");
    // Lines past the limit would be dropped, so the edit is refused.
    let long = "x\u{B}".repeat(10_000) + "tail";
    assert!(s.run("review.editComment", &json!({"id": id, "text": long})).is_err());
    assert_eq!(lines(&s, &id), "x\ny");
}

#[test]
fn an_address_is_lines_on_an_envelope_and_a_label() {
    let envelope = body_lines("mailings.envelopes", json!({"delivery": "one\u{B}two", "return": "three\u{B}four"}));
    for line in ["one", "two", "three", "four"] {
        assert!(envelope.iter().any(|l| l == line), "{line}: {envelope:?}");
    }
    let label = body_lines("mailings.labels", json!({"text": "one\u{B}two"}));
    assert!(label.iter().all(|l| !l.contains('\u{B}')) && !label.iter().any(|l| l.contains("onetwo")), "{label:?}");
}

#[test]
fn properties_and_equations_save_as_with_a_line_feed() {
    let properties = |text: &str| {
        let mut s = Session::new(Document::new());
        run(&mut s, "file.properties", json!({"title": text, "keywords": text, "custom": {"Note": text}}));
        let doc = reopened(&s);
        vec![doc.core.title, doc.core.keywords, doc.custom_props.iter().map(|p| p.value.clone()).collect()]
    };
    let equation = |text: &str| {
        let mut s = Session::new(Document::new());
        run(&mut s, "insert.equation", json!({"linear": ""}));
        run(&mut s, "equation.type", json!({"text": text}));
        let doc = reopened(&s);
        let p = doc.para(StoryRef::Body, &doc.para_paths(StoryRef::Body)[0]).unwrap();
        p.object_offsets()
            .into_iter()
            .filter_map(|o| match p.object_at(o) {
                Some(InlineObject::Equation { linear, .. }) => Some(linear.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    for saved in [&properties as &dyn Fn(&str) -> Vec<String>, &equation] {
        let got = saved("one\u{B}two");
        assert_eq!(got, saved("one\ntwo"));
        assert!(!got.is_empty() && got.iter().all(|t| !t.contains("onetwo")), "{got:?}");
    }
}

#[test]
fn alt_text_has_line_feeds() {
    let mut s = Session::new(Document::new());
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
    run(&mut s, "table.altText", json!({"title": "a\u{B}b", "text": "c\u{B}d"}));
    let t = s.doc.body.iter().find_map(|b| if let Block::Table(t) = &**b { Some(t.clone()) } else { None }).unwrap();
    assert_eq!((t.props.caption.as_deref(), t.props.description.as_deref()), (Some("a\nb"), Some("c\nd")));
    run(&mut s, "insert.shape", json!({"kind": "ellipse"}));
    run(&mut s, "object.altText", json!({"text": "x\u{B}y", "title": "p\u{B}q"}));
    let (_, o) = crate::cmd::objects::selected(&s).unwrap();
    assert_eq!((o.alt_text(), o.frame().map(|f| f.2.alt.title.as_str())), ("x\ny", Some("p\nq")));
}
