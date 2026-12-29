//! The equation shortcut in LaTeX mode (#4827, #5381).

use serde_json::json;
use wordcraft_doc::math::{MNode, Math};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Document, InlineObject, Pos};
use wordcraft_engine::Session;

fn shortcut(s: &mut Session) {
    let id = s.registry.by_shortcut("Alt+=").expect("equation shortcut").id;
    s.run(id, &json!({"toggle": true})).unwrap();
}

fn math_at(s: &Session, off: usize) -> &Math {
    let p = s.doc.para_at(&Pos::body(0, off)).unwrap();
    let Some(InlineObject::Equation { math, .. }) = p.object_at(off) else { panic!("expected equation at {off}") };
    math
}

#[test]
fn latex_shortcut_parses_the_selection_and_toggles_the_active_equation() {
    let prefix = "Before ";
    let source = r"\frac{a}{b+c}";
    let suffix = " after";
    let mut s = Session::new(Document::from_text(&format!("{prefix}{source}{suffix}")));
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    s.run("select.range", &json!({"anchor": Pos::body(0, prefix.len()), "focus": Pos::body(0, prefix.len() + source.len())})).unwrap();
    let before = s.doc.clone();
    let selection = s.sel.clone();
    let depth = s.undo_depth();
    shortcut(&mut s);
    let off = prefix.len();
    assert!(matches!(math_at(&s, off).nodes.as_slice(), [MNode::Frac { .. }]));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, format!("{prefix}{OBJ}{suffix}"));
    let professional = s.doc.clone();
    let math_session = s.math.as_ref().unwrap().session;
    assert_eq!(s.undo_depth(), depth + 1);
    shortcut(&mut s);
    assert!(math_at(&s, off).linear);
    assert!(matches!(math_at(&s, off).nodes.as_slice(), [MNode::Run(r)] if r.text == source));
    assert_eq!(s.math.as_ref().unwrap().session, math_session);
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, format!("{prefix}{OBJ}{suffix}"));
    let raw = s.doc.clone();
    shortcut(&mut s);
    assert_eq!(s.doc, professional);
    assert_eq!(s.undo_depth(), depth + 3);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, raw);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, professional);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
    assert_eq!(s.sel, selection);
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.doc, professional);
}

#[test]
fn latex_shortcut_toggles_only_the_selected_equation() {
    let mut s = Session::new(Document::new());
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    s.run("insert.equation", &json!({"latex": r"\frac{a}{b}", "edit": false})).unwrap();
    s.run("insert.equation", &json!({"latex": "x^2", "edit": false})).unwrap();
    let len = OBJ.len_utf8();
    let second = math_at(&s, len).clone();
    let before = s.doc.clone();
    let a = Pos::body(0, 0);
    let b = Pos::body(0, len);
    for (anchor, focus, linear) in [(&a, &b, true), (&b, &a, false)] {
        s.run("select.range", &json!({"anchor": anchor, "focus": focus})).unwrap();
        let selection = s.sel.clone();
        shortcut(&mut s);
        assert_eq!(math_at(&s, 0).linear, linear);
        assert_eq!(*math_at(&s, len), second);
        assert_eq!(s.sel, selection);
        assert!(s.math.is_none());
    }
    assert_eq!(s.doc, before);
    // Merely placing the body caret next to an equation still inserts a new equation.
    s.run("caret.set", &json!({"pos": b})).unwrap();
    shortcut(&mut s);
    assert!(math_at(&s, len).nodes.is_empty());
    assert_eq!(*math_at(&s, 2 * len), second);
}

#[test]
fn equation_shortcut_keeps_unicode_input_and_explicit_insertion() {
    let mut s = Session::new(Document::from_text("x^2"));
    s.run("select.all", &json!({})).unwrap();
    shortcut(&mut s);
    assert!(matches!(math_at(&s, 0).nodes.as_slice(), [MNode::Script { .. }]));
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    s.run("insert.equation", &json!({"latex": "y^3"})).unwrap();
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().object_offsets().len(), 2);
    assert!(matches!(math_at(&s, 0).nodes.as_slice(), [MNode::Script { .. }]));
}

#[test]
fn latex_shortcut_never_replaces_source_with_a_parsed_prefix() {
    let limit = wordcraft_doc::math_latex::MAX_LATEX_CHARS;
    let source = format!("{}z", "é".repeat(limit));
    let mut s = Session::new(Document::from_text(&source));
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    let refuses = |s: &mut Session| {
        let before = s.doc.clone();
        let selection = s.sel.clone();
        let depth = s.undo_depth();
        assert!(s.run("insert.equation", &json!({"toggle": true})).is_err());
        assert_eq!(s.doc, before);
        assert_eq!(s.sel, selection);
        assert_eq!(s.undo_depth(), depth);
    };
    refuses(&mut s);

    // Exactly the limit is valid, including multibyte characters. A subsequent
    // edit can push an open linear equation beyond the tokenizer's limit.
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, source.len() - 1)})).unwrap();
    shortcut(&mut s);
    shortcut(&mut s);
    assert!(math_at(&s, 0).linear);
    s.run("equation.type", &json!({"text": "z"})).unwrap();
    refuses(&mut s);
}

#[test]
fn latex_shortcut_keeps_unbuilt_commands_and_refuses_excessive_depth() {
    let mut s = Session::new(Document::new());
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    shortcut(&mut s);
    let source = r"\frac{a}{b}";
    s.run("equation.type", &json!({"text": source})).unwrap();
    shortcut(&mut s);
    assert!(matches!(math_at(&s, 0).nodes.as_slice(), [MNode::Run(r)] if r.text == source));
    shortcut(&mut s);
    assert!(matches!(math_at(&s, 0).nodes.as_slice(), [MNode::Frac { .. }]));

    let deep = format!("{}z{}", "{".repeat(32), "}".repeat(32));
    let mut selected = Session::new(Document::from_text(&deep));
    selected.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    selected.run("select.all", &json!({})).unwrap();
    let mut linear = Session::new(Document::new());
    linear.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    shortcut(&mut linear);
    shortcut(&mut linear);
    linear.run("equation.type", &json!({"text": deep})).unwrap();
    for session in [&mut selected, &mut linear] {
        let before = session.doc.clone();
        assert!(session.run("insert.equation", &json!({"toggle": true})).is_err());
        assert_eq!(session.doc, before);
    }
}
