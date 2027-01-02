use super::*;
use crate::Session;
use wordcraft_doc::Document;

fn session() -> Session {
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": ""})).unwrap();
    s
}

fn linear(s: &Session) -> String {
    s.math.as_ref().and_then(|m| s.doc.para_at(&m.at).and_then(|p| p.object_at(m.at.off))).map(|o| o.plain_text().to_string()).unwrap_or_default()
}

#[test]
fn nested_equation_edits_refuse_before_save_would_lose_content() {
    // #3618: forty fractions saved successfully, but DOCX reopen kept only 33 and lost
    // the innermost text. Empty arguments must count too, before the user fills them.
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.insertSymbol", &json!({"char": "Deep original marker"})).unwrap();
    let before = s.doc.clone();
    let caret = s.math.clone();
    let sel = s.sel.clone();
    let rev = s.rev();
    assert!(s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.math, caret);
    assert_eq!(s.sel, sel);
    assert_eq!(s.rev(), rev);
    let native = serde_json::to_vec(&s.doc).unwrap();
    assert_eq!(serde_json::from_slice::<Document>(&native).unwrap(), before);
    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    let at = &s.math.as_ref().unwrap().at;
    let Some(InlineObject::Equation { math: expected, .. }) = before.para_at(at).unwrap().object_at(at.off) else { panic!() };
    let Some(InlineObject::Equation { math: actual, .. }) = reopened.para_at(at).unwrap().object_at(at.off) else { panic!() };
    assert_eq!(actual.nodes, expected.nodes);
    assert!(document_xml(&s).contains("Deep original marker"));
    // A refused insertion must not add an undo step or consume the last successful one.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!document_xml(&s).contains("Deep original marker"));
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
}

#[test]
fn nested_equation_build_up_refusal_preserves_caret_and_history() {
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.type", &json!({"text": "a/b"})).unwrap();
    let before = s.doc.clone();
    let caret = s.math.clone();
    let history = s.undo_labels();
    let rev = s.rev();
    for (id, params) in [("equation.type", json!({"text": " "})), ("equation.move", json!({"dir": "next"}))] {
        assert!(s.run(id, &params).is_err(), "{id}");
        assert_eq!(s.doc, before, "{id}");
        assert_eq!(s.math, caret, "{id}");
        assert_eq!(s.undo_labels(), history, "{id}");
        assert_eq!(s.rev(), rev, "{id}");
    }
    // A refused edit does not consume a redo step either.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.can_redo());
    assert!(s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).is_err());
    assert!(s.can_redo());
    s.run("edit.redo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
}

#[test]
fn nested_equation_templates_keep_their_native_and_docx_content() {
    for (id, count) in [("script.sup", 31), ("rad.sqrt", 31), ("fn.sin", 31), ("brk.paren", 15), ("brk.stack2", 15), ("mat.2x2", 15)] {
        let mut s = session();
        for _ in 0..count {
            s.run("equation.insertStructure", &json!({"id": id})).unwrap();
        }
        s.run("equation.insertSymbol", &json!({"char": "Deep marker"})).unwrap();
        let before = s.doc.clone();
        assert!(s.run("equation.insertStructure", &json!({"id": id})).is_err(), "{id}");
        assert_eq!(s.doc, before, "{id}");
        let native = serde_json::to_vec(&s.doc).unwrap();
        assert_eq!(serde_json::from_slice::<Document>(&native).unwrap(), before, "{id}");
        let at = &s.math.as_ref().unwrap().at;
        let mut expected = nodes_of(&s, at).unwrap();
        // The writer spells out implicit centred matrix columns, even at depth one.
        // Normalize only that established default; compare all arguments and text exactly.
        fn explicit_matrix_defaults(nodes: &mut Arg) {
            for node in nodes {
                if let MNode::Matrix { rows, col_jc } = node
                    && col_jc.is_empty()
                {
                    col_jc.resize(rows.iter().map(Vec::len).max().unwrap_or(0), wordcraft_doc::math::ColJc::Center);
                }
                for i in 0..me::child_count(node) {
                    if let Some(arg) = me::child_mut(node, i) {
                        explicit_matrix_defaults(arg);
                    }
                }
            }
        }
        explicit_matrix_defaults(&mut expected);
        let back = Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap());
        assert_eq!(nodes_of(&back, at).unwrap(), expected, "{id}");
    }
}

#[test]
fn nested_equation_limits_include_tables_and_allow_reducing_old_trees() {
    // A shallow table leaves the math readers' bound; deep ones take native JSON containers.
    let mut s = session();
    s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.type", &json!({"text": "Cell marker"})).unwrap();
    assert!(s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).is_err());
    assert_eq!(serde_json::from_slice::<Document>(&serde_json::to_vec(&s.doc).unwrap()).unwrap(), s.doc);
    for (tables, count) in [(11, 25), (14, 16)] {
        let mut s = session();
        for _ in 0..tables {
            s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
        }
        for linear in ["x", "a/b"] {
            s.run("insert.equation", &json!({"linear": linear})).unwrap();
            s.run("equation.exit", &json!({})).unwrap();
        }
        for _ in 0..count {
            s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
        }
        s.run("equation.type", &json!({"text": "Deep cell marker"})).unwrap();
        assert!(s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).is_err(), "{tables}");
        let at = s.math.as_ref().unwrap().at.clone();
        assert_eq!(at.path.depth(), tables);
        assert_eq!(serde_json::from_slice::<Document>(&serde_json::to_vec(&s.doc).unwrap()).unwrap(), s.doc, "{tables}");
        let back = Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap());
        assert_eq!(nodes_of(&back, &at), nodes_of(&s, &at), "{tables}");
    }
    // Import limits are unchanged. A pre-existing native tree beyond the editing limit can
    // be made shallower, and unrelated display properties can still be changed.
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    let m = s.math.clone().unwrap();
    let Some(InlineObject::Equation { math, .. }) = s.doc.para_mut(m.at.story, &m.at.path).unwrap().object_at_mut(m.at.off) else { panic!() };
    me::insert_nodes(&mut math.nodes, &m.pos, parse_linear("⬚/⬚"));
    assert_eq!(nesting_cost(&math.nodes), 33);
    s.run("equation.display", &json!({"value": false})).unwrap();
    s.run("equation.structure", &json!({"action": "remove", "level": 0})).unwrap();
    assert_eq!(nesting_cost(&nodes_of(&s, &m.at).unwrap()), 32);
}

#[test]
fn nested_equation_boundary_conversion_and_failed_new_insert_are_atomic() {
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.type", &json!({"text": "1"})).unwrap();
    let at = s.math.as_ref().unwrap().at.clone();
    let expected = nodes_of(&s, &at).unwrap();
    let before = s.doc.clone();
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    let shown_linear = s.doc.clone();
    let caret = s.math.clone();
    let history = s.undo_labels();
    // The existing parser may use additional argument wrappers when reading linear text.
    // If that exceeds the budget, keep the complete linear text and the conversion's undo.
    assert!(s.run("equation.convert", &json!({"to": "professional"})).is_err());
    assert_eq!(s.doc, shown_linear);
    assert_eq!(s.math, caret);
    assert_eq!(s.undo_labels(), history);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before);
    assert_eq!(nodes_of(&s, &at).unwrap(), expected);
    // New-equation insertion validates after deleting a selection; refusal restores that
    // selection and its content as well as the existing history.
    // Eleven enclosing tables leave room for 26 levels in native JSON.
    let mut s = session();
    for _ in 0..11 {
        s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
    }
    s.run("text.insert", &json!({"text": "Keep this selected text"})).unwrap();
    s.run("select.text", &json!({"text": "Keep this selected text"})).unwrap();
    let before = s.doc.clone();
    let sel = s.sel.clone();
    let history = s.undo_labels();
    let latex = format!("{}x{}", "\\sqrt{".repeat(30), "}".repeat(30));
    assert!(s.run("insert.equation", &json!({"latex": latex})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.sel, sel);
    assert_eq!(s.undo_labels(), history);
    assert!(s.math.is_none());
}

fn lazy_nested_equation() -> (Session, Pos, Arg) {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let at = s.math.as_ref().unwrap().at.clone();
    let cached = format!("{}x{}", "■(".repeat(20), ")".repeat(20));
    let materialized = parse_linear(&cached);
    assert!(check_nesting(&[], &materialized, &at).is_err());
    let Some(InlineObject::Equation { math, linear, .. }) = s.doc.para_mut(at.story, &at.path).unwrap().object_at_mut(at.off) else { panic!() };
    // Older/imported equations can keep only their linear source until their first edit.
    math.nodes.clear();
    *linear = cached;
    (s, at, materialized)
}

#[test]
fn nested_equation_lazy_materialization_allows_display_changes_and_navigation() {
    let (mut s, at, materialized) = lazy_nested_equation();
    let before = s.doc.clone();
    let caret = s.math.clone();
    let history = s.undo_labels();
    assert!(s.run("equation.type", &json!({"text": " "})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.math, caret);
    assert_eq!(s.undo_labels(), history);
    // Materializing the cached text deepens nothing: property changes keep the same tree.
    s.run("equation.display", &json!({"value": false})).unwrap();
    let Some(InlineObject::Equation { display, math, .. }) = s.doc.para_at(&at).unwrap().object_at(at.off) else { panic!() };
    assert!(!display);
    assert_eq!(math.nodes, materialized);

    let start = MathPos::default();
    let end = MathPos::new(Vec::new(), me::units(&materialized));
    assert_ne!(start, end);
    s.run("equation.edit", &json!({"pos": start})).unwrap();
    assert_eq!(s.math.as_ref().unwrap().pos, start);
    let doc = s.doc.clone();
    let rev = s.rev();
    let history = s.undo_labels();
    s.run("equation.move", &json!({"dir": "end"})).unwrap();
    assert_eq!(s.math.as_ref().unwrap().pos, end);
    s.run("equation.move", &json!({"dir": "home"})).unwrap();
    assert_eq!(s.math.as_ref().unwrap().pos, start);
    assert_eq!(s.doc, doc);
    assert_eq!(s.rev(), rev);
    assert_eq!(s.undo_labels(), history);
}

#[test]
fn nested_equation_lazy_edits_allow_strictly_reducing_depth() {
    let (mut s, at, materialized) = lazy_nested_equation();
    let mut path = Vec::new();
    let mut arg = &materialized;
    while let Some(child) = arg.first().and_then(|node| me::child(node, 0)) {
        path.push((0, 0));
        arg = child;
    }

    let original = s.doc.clone();
    let rev = s.rev();
    let history = s.undo_labels();

    let deep_caret = MathPos::new(path, 0);
    let structure = json!({"id": "frac.stacked"});
    let mut grown = materialized.clone();
    me::insert_nodes(&mut grown, &deep_caret, nodes_from(&structure).unwrap());
    assert!(nesting_cost(&grown) > nesting_cost(&materialized));
    s.math.as_mut().unwrap().pos = deep_caret;
    let caret = s.math.clone();
    let selection = s.sel.clone();
    let redo = s.can_redo();
    assert!(s.run("equation.insertStructure", &structure).is_err());
    assert_eq!(s.doc, original);
    assert_eq!(s.math, caret);
    assert_eq!(s.sel, selection);
    assert_eq!(s.rev(), rev);
    assert_eq!(s.undo_labels(), history);
    assert_eq!(s.can_redo(), redo);

    s.math.as_mut().unwrap().pos = MathPos::new(vec![(0, 0)], 0);
    s.run("equation.structure", &json!({"action": "remove", "level": 0})).unwrap();
    let reduced = nodes_of(&s, &at).unwrap();
    assert!(nesting_cost(&reduced) < nesting_cost(&materialized));
    assert!(check_nesting(&[], &reduced, &at).is_err(), "reduction must still leave the tree over budget");
    assert!(to_linear(&reduced).contains('x'));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, original);
}

#[test]
fn convert_all_keeps_a_deep_lazy_equation_and_converts_the_others() {
    let mut s = session();
    s.run("document.setText", &json!({"text": "\r"})).unwrap();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let deep = s.math.as_ref().unwrap().at.clone();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    let shallow = s.math.as_ref().unwrap().at.clone();
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    let cached = format!("{}x{}", "■(".repeat(20), ")".repeat(20));
    let Some(InlineObject::Equation { math, linear, .. }) = s.doc.para_mut(deep.story, &deep.path).unwrap().object_at_mut(deep.off) else { panic!() };
    // As the ODT, HTML and Markdown importers store it: linear text only.
    math.nodes.clear();
    *linear = cached.clone();
    assert_eq!(s.run("equation.convert", &json!({"to": "professional", "all": true})).unwrap()["converted"], 2);
    assert_eq!(nodes_of(&s, &deep).unwrap(), parse_linear(&cached));
    assert_eq!(nodes_of(&s, &shallow).unwrap(), parse_linear("a/b"));
}

#[test]
fn type_an_equation_like_word() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    assert!(s.math.is_some(), "editing the new equation");
    // An empty line gives a display equation.
    assert!(matches!(s.doc.para_at(&s.math.as_ref().unwrap().at).unwrap().object_at(0), Some(InlineObject::Equation { display: true, .. })));
    for t in ["x", "=", "(-b\\pm", " ", "\\sqrt", " ", "(b^2-4ac))/2a", " "] {
        s.run("equation.type", &json!({"text": t})).unwrap();
    }
    assert_eq!(linear(&s), "x=(-b±√(b^2-4ac))/2a");
    let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
    assert!(matches!(nodes.get(1), Some(MNode::Frac { .. })), "{nodes:#?}");
    // One undo step for the typing.
    s.run("equation.exit", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert!(linear(&s).is_empty());
}

#[test]
fn structures_symbols_and_navigation() {
    let mut s = session();
    s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    s.run("equation.type", &json!({"text": "1"})).unwrap();
    s.run("equation.move", &json!({"dir": "down"})).unwrap();
    s.run("equation.insertSymbol", &json!({"char": "π"})).unwrap();
    assert_eq!(linear(&s), "1/π");
    s.run("equation.move", &json!({"dir": "right"})).unwrap();
    s.run("equation.insertStructure", &json!({"id": "nary.sumLimits"})).unwrap();
    s.run("equation.type", &json!({"text": "k=1"})).unwrap();
    s.run("equation.move", &json!({"dir": "next"})).unwrap();
    s.run("equation.type", &json!({"text": "n"})).unwrap();
    s.run("equation.move", &json!({"dir": "next"})).unwrap();
    s.run("equation.type", &json!({"text": "k"})).unwrap();
    assert_eq!(linear(&s), "1/π∑_(k=1)^n▒k");
    let r = s.run("equation.get", &json!({})).unwrap();
    assert!(r["latex"].as_str().unwrap().contains("\\sum"));
    // Moving right past the end leaves the equation.
    for _ in 0..20 {
        if s.math.is_none() {
            break;
        }
        let _ = s.run("equation.move", &json!({"dir": "right"}));
    }
    assert!(s.math.is_none());
}

#[test]
fn left_and_right_step_into_an_equation_next_to_the_caret() {
    let mut s = session();
    s.run("document.setText", &json!({"text": "ab\ncd"})).unwrap();
    let p0 = s.doc.start_of(s.sel.focus.story);
    let p1 = Pos { path: s.doc.next_para(p0.story, &p0.path).unwrap(), ..p0.clone() };
    // An equation between "a" and "b", and another one between "c" and "d".
    for p in [&p0, &p1] {
        s.run("caret.set", &json!({"pos": Pos { off: 1, ..p.clone() }})).unwrap();
        s.run("insert.equation", &json!({"linear": "x+y", "edit": false})).unwrap();
    }
    let after = 1 + OBJ.len_utf8();
    let editing = |s: &Session| s.math.as_ref().map(|m| (m.at.path.clone(), m.at.off, m.pos.clone()));

    // Right from "a|" enters the equation at its start.
    s.run("caret.set", &json!({"pos": Pos { off: 1, ..p0.clone() }})).unwrap();
    s.run("caret.right", &json!({})).unwrap();
    assert_eq!(editing(&s), Some((p0.path.clone(), 1, MathPos::default())));
    // Leaving it to the right, the next Right goes on to the text, not back in.
    for _ in 0..10 {
        if s.math.is_none() {
            break;
        }
        s.run("equation.move", &json!({"dir": "right"})).unwrap();
    }
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, after));
    s.run("caret.right", &json!({})).unwrap();
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, after + 1));

    // Left from just after the equation in the second paragraph enters it at its end.
    s.run("caret.set", &json!({"pos": Pos { off: after, ..p1.clone() }})).unwrap();
    s.run("caret.left", &json!({})).unwrap();
    let end = MathPos::new(Vec::new(), me::units(&nodes_of(&s, &Pos { off: 1, ..p1.clone() }).unwrap()));
    assert_eq!(editing(&s), Some((p1.path.clone(), 1, end)));
    for _ in 0..10 {
        if s.math.is_none() {
            break;
        }
        s.run("equation.move", &json!({"dir": "left"})).unwrap();
    }
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, 1));
    s.run("caret.left", &json!({})).unwrap();
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, 0));

    // Shift+Right selects over the equation, as before.
    s.run("caret.set", &json!({"pos": Pos { off: 1, ..p0.clone() }})).unwrap();
    s.run("caret.right", &json!({"extend": true})).unwrap();
    assert_eq!((s.math.is_none(), s.sel.anchor.off, s.sel.focus.off), (true, 1, after));

    // caret.left/right sent while editing (the arrow keys go to equation.move instead) leave
    // the equation and move on, as before, rather than opening the equation they land next to.
    s.run("caret.set", &json!({"pos": Pos { off: after, ..p0.clone() }})).unwrap();
    s.run("equation.edit", &json!({})).unwrap();
    s.run("caret.left", &json!({})).unwrap();
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, 1));
    // With two equations side by side, Right from the first goes on past the second.
    s.run("caret.set", &json!({"pos": Pos { off: after, ..p1.clone() }})).unwrap();
    s.run("insert.equation", &json!({"linear": "z", "edit": false})).unwrap();
    s.run("caret.set", &json!({"pos": Pos { off: 1, ..p1.clone() }})).unwrap();
    s.run("equation.edit", &json!({})).unwrap();
    s.run("caret.right", &json!({})).unwrap();
    assert_eq!((s.math.is_none(), s.sel.focus.off), (true, after + OBJ.len_utf8()));
    // That holds only for the command that left the equation: the next Right opens one again.
    s.run("caret.set", &json!({"pos": Pos { off: 1, ..p0.clone() }})).unwrap();
    s.run("caret.right", &json!({})).unwrap();
    assert_eq!(editing(&s), Some((p0.path.clone(), 1, MathPos::default())));
}

#[test]
fn numbering_conversion_and_display() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "E=mc^2"})).unwrap();
    s.run("equation.type", &json!({"text": "#(1)"})).unwrap();
    s.run("equation.enter", &json!({})).unwrap();
    assert_eq!(linear(&s), "E=mc^2#(1)");
    s.run("equation.number", &json!({"value": false})).unwrap();
    assert_eq!(linear(&s), "E=mc^2");
    s.run("equation.number", &json!({})).unwrap();
    assert_eq!(linear(&s), "E=mc^2#");
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    s.run("equation.convert", &json!({"to": "professional"})).unwrap();
    assert_eq!(linear(&s), "E=mc^2#");
    s.run("equation.display", &json!({"value": false})).unwrap();
    let r = s.run("equation.get", &json!({})).unwrap();
    assert_eq!(r["display"], false);
    // LaTeX input.
    s.run("equation.set", &json!({"latex": "\\frac{a}{b}"})).unwrap();
    assert_eq!(linear(&s), "a/b");
    // Backspacing an equation empty, then once more, removes it.
    let mut n = 0;
    while s.math.is_some() && n < 50 {
        s.run("equation.backspace", &json!({})).unwrap();
        n += 1;
    }
    assert!(s.math.is_none());
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().objects.len(), 0);
}

#[test]
fn gallery_lists_everything() {
    let mut s = session();
    let g = s.run("equation.gallery", &json!({})).unwrap();
    assert_eq!(g["structures"].as_array().unwrap().len(), 11);
    assert!(g["symbols"].as_array().unwrap().len() >= 8);
    for b in crate::math_gallery::BUILT_INS {
        let mut s = session();
        s.run("insert.equation", &json!({"builtin": b.0, "edit": false})).unwrap();
    }
}

/// A session on a DOCX whose only paragraph is `<m:oMath>{math}</m:oMath>`.
fn imported(math: &str) -> Session {
    let w = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let m = "http://schemas.openxmlformats.org/officeDocument/2006/math";
    let parts = [
        (
            "[Content_Types].xml",
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string(),
        ),
        ("word/document.xml", format!(r#"<w:document xmlns:w="{w}" xmlns:m="{m}"><w:body><w:p><m:oMath>{math}</m:oMath></w:p><w:sectPr/></w:body></w:document>"#)),
    ];
    let mut zw = craft_zip::Writer::new();
    for (name, xml) in parts {
        zw.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    let bytes = zw.finish().unwrap();
    let mut s = Session::new(wordcraft_docx::read(&bytes).unwrap());
    s.run("equation.edit", &json!({})).unwrap();
    s
}

fn document_xml(s: &Session) -> String {
    let bytes = wordcraft_docx::write(&s.doc).unwrap();
    let mut z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();

    String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap()
}

#[test]
fn removing_numbers_keeps_every_row() {
    // #444: a numbered two-row array lost its second row when its numbers were removed.
    for numbered in ["█(a#(1)@b#(2))", "█(a@b#(2))"] {
        let mut s = session();
        s.run("insert.equation", &json!({"linear": numbered})).unwrap();
        s.run("equation.number", &json!({"value": false})).unwrap();
        assert_eq!(linear(&s), "█(a@b)", "{numbered}");
        let mut back = Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap());
        assert_eq!(back.run("equation.get", &json!({})).unwrap()["linear"], "█(a@b)", "{numbered} after save and reopen");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(linear(&s), numbered, "Undo restores the numbers");
    }
    // A single numbered row stands alone again.
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "a#(1)"})).unwrap();
    s.run("equation.number", &json!({"value": false})).unwrap();
    assert_eq!(linear(&s), "a");
}

#[test]
fn colour_survives_save_and_reopen() {
    // #1467: a coloured equation came back black after saving and reopening.
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "(a+b)/c"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    s.run("format.color", &json!({"color": "C00000"})).unwrap();
    assert!(document_xml(&s).contains(r#"<w:color w:val="C00000"/></w:rPr><m:t"#), "the math runs carry the colour");
    let mut back = Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap());
    back.run("equation.edit", &json!({})).unwrap();
    let at = back.math.as_ref().unwrap().at.clone();
    let p = back.doc.para_at(&at).unwrap();
    let (_, props) = p.run_ranges().find(|(r, _)| r.contains(&at.off)).unwrap();
    assert_eq!(props.color, Some(wordcraft_doc::props::TextColor::Rgb(wordcraft_doc::props::Rgb(0xC0, 0, 0))), "the equation's colour is back");
    let Some(InlineObject::Equation { math, .. }) = p.object_at(at.off) else { panic!() };
    let mut nodes = math.nodes.clone();
    let mut runs = 0;
    wordcraft_doc::math_edit::each_run_mut(&mut nodes, &mut |r| {
        runs += 1;
        assert_eq!(r.color, None, "the colour is the equation's, not stuck on each run");
    });
    assert!(runs > 0);
    // Automatic again: no colour written.
    back.run("select.all", &json!({})).unwrap();
    back.run("format.color", &json!({"color": "auto"})).unwrap();
    assert!(!document_xml(&back).contains("C00000"));
}

#[test]
fn imported_colour_keeps_source_omml_until_recoloured() {
    // #1467: lifting a Word equation's colour must not drop the OMML the model can't hold.
    let r = r#"<w:rPr><w:color w:val="FF0000"/></w:rPr>"#;
    let ctrl = r#"<m:ctrlPr><w:rPr><w:color w:val="00FF00"/></w:rPr></m:ctrlPr>"#;
    let mut s =
        imported(&format!("<m:f><m:fPr>{ctrl}</m:fPr><m:num><m:r>{r}<m:t>a</m:t></m:r></m:num><m:den><m:r>{r}<m:t>b</m:t></m:r></m:den></m:f>"));
    assert!(document_xml(&s).contains("00FF00"), "untouched: source OMML written back");
    s.run("select.all", &json!({})).unwrap();
    s.run("format.color", &json!({"color": "0000FF"})).unwrap();
    let xml = document_xml(&s);
    assert!(xml.contains("0000FF") && !xml.contains("FF0000"), "recoloured: runs rewritten");
}

#[test]
fn navigation_keeps_imported_omml() {
    // #446: a Left move without any change dropped the fraction's imported control colour.
    let red = r#"<m:f><m:fPr><m:ctrlPr><w:rPr><w:color w:val="FF0000"/></w:rPr></m:ctrlPr></m:fPr><m:num><m:r><m:t>a</m:t></m:r></m:num><m:den><m:r><m:t>b</m:t></m:r></m:den></m:f>"#;
    let mut s = imported(red);
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    assert!(document_xml(&s).contains(r#"w:val="FF0000""#), "the control colour survives navigation");
    // A genuine edit still writes the new content.
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    assert_eq!(linear(&s), "a/bx");
    assert!(document_xml(&s).contains(">bx<"));
}

/// A Left move that builds up `a/b` makes the document dirty, advances layout and IME revisions,
/// reports a classified transformed change, and Undo restores the literal run; plain navigation
/// leaves no undo step.
#[test]
fn navigation_build_up_is_an_undoable_edit() {
    // #447: building `a/b` up on a Left move left the document clean and Undo did nothing.
    let mut s = imported("<m:r><m:t>a/b</m:t></m:r>");
    assert!(!s.dirty);
    let layout_rev = s.rev();
    let ime_rev = revision(&mut s);
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    // Every command replaces the last outcome; sample the edit before the read-only query.
    let outcome = s.ime_edit_outcome();
    assert_eq!(s.run("equation.get", &json!({})).unwrap()["latex"], "\\frac{a}{b}");
    assert!(s.dirty, "build-up marks the document dirty");
    assert!(s.rev() > layout_rev, "build-up refreshes the layout revision");
    assert!(outcome.classified && outcome.content_changed && outcome.state_changed && outcome.transformed, "{outcome:?}");
    assert!(revision(&mut s) > ime_rev, "build-up advances the unavailable IME revision");
    s.run("edit.undo", &json!({})).unwrap();
    s.run("equation.edit", &json!({})).unwrap();
    assert_eq!(s.run("equation.get", &json!({})).unwrap()["latex"], "a/b", "Undo restores the plain run");
    // Plain navigation is no edit.
    let mut s = imported("<m:r><m:t>abc</m:t></m:r>");
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    assert!(!s.dirty);
    assert_eq!(s.undo_depth(), 0);
}

#[test]
fn latex_text_keeps_its_spaces() {
    // #448: `\text{for all x}` came out as `forallx`.
    for (tex, want) in
        [("\\text{for all x}", "\\text{for all x}"), ("\\text{a b}", "\\text{a b}"), ("\\text{ab}", "\\text{ab}"), ("x + y", "x+y"), ("x+y", "x+y")]
    {
        let mut s = session();
        s.run("insert.equation", &json!({"latex": tex})).unwrap();
        assert_eq!(s.run("equation.get", &json!({})).unwrap()["latex"], want, "{tex}");
    }
}

#[test]
fn typed_multi_letter_scripts_stay_whole() {
    // #1609, Word for Mac 16.113.4: `V_dd` + Space leaves "dd" entirely in the subscript.
    for typed in ["V_dd", "V_(dd)"] {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        s.run("equation.type", &json!({"text": typed})).unwrap();
        s.run("equation.type", &json!({"text": " "})).unwrap();
        let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
        assert_eq!(nodes.len(), 1, "{typed}: {nodes:#?}");
        assert!(matches!(&nodes[0], MNode::Script { sub, .. } if matches!(sub.as_slice(), [MNode::Run(r)] if r.text == "dd")), "{typed}: {nodes:#?}");
    }
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "x^ab "})).unwrap();
    let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
    assert!(matches!(&nodes[0], MNode::Script { sup, .. } if matches!(sup.as_slice(), [MNode::Run(r)] if r.text == "ab")), "{nodes:#?}");
}

#[test]
fn typed_stacked_scripts_nest_to_the_right() {
    // #6074, Word for Windows (build 16.0.20527): `a^b^c` + Space builds a^(b^c).
    use wordcraft_doc::math::ScriptKind;
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "a^b^c "})).unwrap();
    let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
    let [MNode::Script { kind: ScriptKind::Sup, base, sup, .. }] = &nodes[..] else { panic!("{nodes:#?}") };
    assert!(matches!(base.as_slice(), [MNode::Run(r)] if r.text == "a"), "{nodes:#?}");
    assert!(
        matches!(sup.as_slice(), [MNode::Script { kind: ScriptKind::Sup, base, sup, .. }]
            if matches!(base.as_slice(), [MNode::Run(r)] if r.text == "b") && matches!(sup.as_slice(), [MNode::Run(r)] if r.text == "c")),
        "{nodes:#?}"
    );
}

#[test]
fn a_built_script_keeps_the_letter_typed_after_it() {
    // #1609 review: `x_i y ` built x_{iy}: the letter after a script is its own item.
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "x_i y "})).unwrap();
    let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
    assert_eq!(nodes.len(), 2, "{nodes:#?}");
    assert!(matches!(&nodes[0], MNode::Script { sub, .. } if matches!(sub.as_slice(), [MNode::Run(r)] if r.text == "i")), "{nodes:#?}");
    assert!(matches!(&nodes[1], MNode::Run(r) if r.text.trim() == "y"), "{nodes:#?}");
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "a_i b_j "})).unwrap();
    let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
    let subs: Vec<&str> = nodes
        .iter()
        .filter_map(|n| match n {
            MNode::Script { sub, .. } => match sub.as_slice() {
                [MNode::Run(r)] => Some(r.text.as_str()),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(subs, ["i", "j"], "{nodes:#?}");
    assert!(nodes.iter().all(|n| matches!(n, MNode::Script { .. }) || matches!(n, MNode::Run(r) if r.text.trim().is_empty())), "{nodes:#?}");
}

/// Returns the session's current IME state revision, allocating a new one when the caret state changed.
fn revision(s: &mut Session) -> u64 {
    s.ime_state_revision().expect("an IME state revision")
}

/// Clears the stored node tree of the equation currently being edited, leaving its linear text
/// and lazy state in place.
fn clear_nodes(s: &mut Session) {
    let at = s.math.as_ref().expect("editing").at.clone();
    if let Some(InlineObject::Equation { math, .. }) = s.doc.para_mut(at.story, &at.path).expect("paragraph").object_at_mut(at.off) {
        math.nodes.clear();
    }
}

/// Backspace at the start of an equation is classified with no content or state change,
/// allocates no revision and leaves the linear text intact.
#[test]
fn equation_backspace_at_start_is_a_classified_noop() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x+y"})).unwrap();
    s.run("equation.move", &json!({"dir": "home"})).unwrap();
    let before = revision(&mut s);
    s.run("equation.backspace", &json!({})).unwrap();
    let outcome = s.ime_edit_outcome();
    assert!(outcome.classified);
    assert!(!outcome.content_changed && !outcome.state_changed, "{outcome:?}");
    assert_eq!(revision(&mut s), before, "a no-op allocates no revision");
    assert_eq!(linear(&s), "x+y");
}

/// Materializing an imported equation's lazy nodes is a state change only: the outcome is
/// classified, content is unchanged, and the revision advances.
#[test]
fn lazy_normalization_is_state_not_content() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x+1"})).unwrap();
    clear_nodes(&mut s);
    // Editing parses the local tree but leaves the stored equation lazy.
    s.run("equation.edit", &json!({})).unwrap();
    s.run("equation.move", &json!({"dir": "home"})).unwrap();
    let before = revision(&mut s);
    s.run("equation.backspace", &json!({})).unwrap();
    let outcome = s.ime_edit_outcome();
    assert!(outcome.classified);
    assert!(!outcome.content_changed, "the normalized tree was already logical content");
    assert!(outcome.state_changed, "materializing the cached nodes is a state change");
    assert!(revision(&mut s) > before, "state changes advance the revision");
}

/// Empty typing is a classified no-op in built-up and linear form, without a new revision.
#[test]
fn empty_equation_type_is_a_classified_noop_in_both_modes() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let before = revision(&mut s);
    s.run("equation.type", &json!({"text": ""})).unwrap();
    assert!(s.ime_edit_outcome().classified);
    assert!(!s.ime_edit_outcome().content_changed && !s.ime_edit_outcome().state_changed);
    assert_eq!(revision(&mut s), before, "built-up empty type is a no-op");
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    let before = revision(&mut s);
    s.run("equation.type", &json!({"text": ""})).unwrap();
    assert!(!s.ime_edit_outcome().content_changed && !s.ime_edit_outcome().state_changed);
    assert_eq!(revision(&mut s), before, "linear empty type is a no-op");
}

/// Typing `a/b ` or `\alpha ` reports both a content change and a transformed automatic rewrite.
#[test]
fn automatic_equation_rewrites_are_transformed() {
    for text in ["a/b ", "\\alpha "] {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        s.run("equation.type", &json!({"text": text})).unwrap();
        let outcome = s.ime_edit_outcome();
        assert!(outcome.content_changed, "{text}: {outcome:?}");
        assert!(outcome.transformed, "{text}: {outcome:?}");
    }
}

/// Justification and display changes advance the revision and report a state, not content,
/// change.
#[test]
fn equation_style_changes_are_state_changes_without_content() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let before = revision(&mut s);
    s.run("equation.justify", &json!({"jc": "left"})).unwrap();
    let outcome = s.ime_edit_outcome();
    assert!(outcome.classified && outcome.state_changed && !outcome.content_changed, "{outcome:?}");
    assert!(revision(&mut s) > before);
    let before = revision(&mut s);
    s.run("equation.display", &json!({"value": false})).unwrap();
    assert!(s.ime_edit_outcome().state_changed && !s.ime_edit_outcome().content_changed);
    assert!(revision(&mut s) > before);
}

/// Converting every equation reports one classified effect that merges their content and state
/// changes.
#[test]
fn convert_all_merges_every_equations_effect() {
    let mut s = session();
    s.run("document.setText", &json!({"text": "\r"})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.equation", &json!({"linear": "c/d"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("equation.convert", &json!({"to": "professional", "all": true})).unwrap();
    let outcome = s.ime_edit_outcome();
    assert!(outcome.classified && outcome.content_changed && outcome.state_changed, "{outcome:?}");
}

/// A bounded deletion around the caret removes the requested units in one undo step and reports
/// a content change.
#[test]
fn equation_delete_surrounding_is_one_transaction_and_one_undo_step() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "abcd"})).unwrap();
    let depth = s.undo_depth();
    s.run("equation.deleteSurrounding", &json!({"before": 2, "after": 0})).unwrap();
    assert_eq!(linear(&s), "ab");
    assert_eq!(s.undo_depth(), depth + 1, "one undo step, not one per unit");
    assert!(s.ime_edit_outcome().classified && s.ime_edit_outcome().content_changed);
}

/// An impossible bounded deletion applies no prefix, adds no undo step, keeps the session and
/// caret, and leaves no classified outcome.
#[test]
fn equation_delete_surrounding_refuses_partial_progress() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "ab"})).unwrap();
    let session_token = s.math.as_ref().unwrap().session;
    let at = s.math.as_ref().unwrap().at.clone();
    let depth = s.undo_depth();
    let repeat = s.last_command.clone();
    let err = s.run("equation.deleteSurrounding", &json!({"before": 3, "after": 0})).unwrap_err();
    assert!(err.to_string().contains("cannot delete"), "{err}");
    assert_eq!(linear(&s), "ab", "the whole request is refused, no prefix applied");
    assert_eq!(s.undo_depth(), depth, "no undo step for a refused transaction");
    let m = s.math.as_ref().expect("still editing");
    assert_eq!(m.session, session_token);
    assert_eq!(m.at, at);
    assert!(!s.ime_edit_outcome().classified, "a refusal has no outcome");
    assert_eq!(s.last_command, repeat, "Repeat still names the last successful command");
}

/// Zero or oversized counts and deletions from an empty equation are refused without mutation;
/// exactly deleting all text leaves the empty equation object.
#[test]
fn equation_delete_surrounding_bounds_and_empty_equations() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    assert!(s.run("equation.deleteSurrounding", &json!({"before": 0, "after": 0})).is_err(), "zero counts are refused");
    assert!(s.run("equation.deleteSurrounding", &json!({"before": 1, "after": 0})).is_err(), "an empty equation refuses");
    assert!(s.math.is_some(), "the empty equation object stays");
    s.run("equation.type", &json!({"text": "a"})).unwrap();
    let depth = s.undo_depth();
    assert!(s.run("equation.deleteSurrounding", &json!({"before": 65, "after": 0})).is_err());
    assert!(s.run("equation.deleteSurrounding", &json!({"before": 0, "after": 65})).is_err());
    assert_eq!(linear(&s), "a");
    assert_eq!(s.undo_depth(), depth);
    s.run("equation.deleteSurrounding", &json!({"before": 1, "after": 0})).unwrap();
    assert_eq!(linear(&s), "", "exactly deleting the last unit leaves the equation object");
    assert!(s.math.is_some());
}

/// A forward deletion that would only step into another argument is refused whole, leaving the
/// text and undo depth unchanged (the caret is not asserted here).
#[test]
fn equation_delete_surrounding_refuses_a_caret_only_step() {
    let mut s = session();
    s.run("insert.equation", &json!({"latex": "\\frac{a}{b}"})).unwrap();
    // At the end of the numerator a forward delete only steps into the denominator: the
    // tree does not change, so a request that would report progress is refused whole.
    s.math.as_mut().expect("editing").pos = MathPos { path: vec![(0, 0)], off: 1 };
    let before = linear(&s);
    let depth = s.undo_depth();
    let err = s.run("equation.deleteSurrounding", &json!({"before": 0, "after": 1})).unwrap_err();
    assert!(err.to_string().contains("no progress"), "{err}");
    assert_eq!(linear(&s), before);
    assert_eq!(s.undo_depth(), depth);
}

/// A deletion that really erases on one side cannot buy a caret-only step on the other:
/// the mixed request is refused whole, so a following IME commit cannot land in the
/// argument the platform never asked about.
#[test]
fn equation_delete_surrounding_refuses_a_mixed_caret_only_step() {
    let mut s = session();
    s.run("insert.equation", &json!({"latex": "\\frac{a}{b}"})).unwrap();
    // At the end of the numerator. `before: 1` erases `a`, but `after: 1` would only step
    // into the denominator (the report's mixed-direction reproducer).
    s.math.as_mut().expect("editing").pos = MathPos { path: vec![(0, 0)], off: 1 };
    let before = linear(&s);
    let pos = s.math.as_ref().expect("editing").pos.clone();
    let depth = s.undo_depth();
    let err = s.run("equation.deleteSurrounding", &json!({"before": 1, "after": 1})).unwrap_err();
    assert!(err.to_string().contains("no progress"), "{err}");
    assert_eq!(linear(&s), before, "the successful-looking prefix is not applied");
    assert_eq!(s.undo_depth(), depth, "no undo step for a refused mixed request");
    assert_eq!(s.math.as_ref().expect("editing").pos, pos, "the caret stays where the request found it");
}

/// Typing more than the cap inserts exactly `MAX_EQUATION_TYPE_CHARS` characters in both linear
/// and built-up form.
#[test]
fn equation_type_caps_linear_and_built_up_input() {
    for linear_mode in [false, true] {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        if linear_mode {
            s.run("equation.convert", &json!({"to": "linear"})).unwrap();
        }
        let text = "a".repeat(crate::MAX_EQUATION_TYPE_CHARS + 5);
        s.run("equation.type", &json!({"text": text})).unwrap();
        assert_eq!(linear(&s).chars().count(), crate::MAX_EQUATION_TYPE_CHARS, "linear={linear_mode}");
    }
}

/// Deleting one character forward removes it and moves the math caret to the start of the
/// remaining text.
#[test]
fn equation_delete_surrounding_moves_the_caret_for_a_one_step_delete() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "abc"})).unwrap();
    s.run("equation.move", &json!({"dir": "home"})).unwrap();
    s.run("equation.deleteSurrounding", &json!({"after": 1, "before": 0})).unwrap();
    assert_eq!(linear(&s), "bc");
    assert_eq!(s.math.as_ref().unwrap().pos, MathPos::new(Vec::new(), 0));
}

/// The n-ary operator in the equation, with its limits (shown or not) and operand as text.
fn nary_of(s: &Session) -> Option<(char, Option<String>, Option<String>, String)> {
    nodes_of(s, &s.math.as_ref()?.at)?.iter().find_map(|n| match n {
        MNode::Nary { chr, sub_hide, sup_hide, sub, sup, e, .. } => {
            Some((*chr, (!sub_hide).then(|| to_linear(sub)), (!sup_hide).then(|| to_linear(sup)), to_linear(e)))
        }
        _ => None,
    })
}

#[test]
fn an_autocorrected_operator_waits_for_its_limits() {
    // #4917: as in Word, `\int` + Space gives a ∫ that `_x^y` then Space decorates; the
    // operand typed next goes inside the operator.
    let typed = |keys: &[&str]| {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        for t in keys {
            s.run("equation.type", &json!({"text": t})).unwrap();
        }
        s
    };
    let s = typed(&[r"\int", " "]);
    assert_eq!(linear(&s), "∫", "the operator waits, not yet built");
    assert!(nary_of(&s).is_none());
    let s = typed(&[r"\int", " ", "_x^y", " ", "f"]);
    assert_eq!(nary_of(&s), Some(('∫', Some("x".into()), Some("y".into()), "f".into())));
    let s = typed(&[r"\sum", " ", "_(k=1)^n", " ", "k"]);
    assert_eq!(nary_of(&s), Some(('∑', Some("k=1".into()), Some("n".into()), "k".into())));
    // Only a lower limit.
    let s = typed(&[r"\prod", " ", "_i", " ", "a"]);
    assert_eq!(nary_of(&s), Some(('∏', Some("i".into()), None, "a".into())));
    // Space alone builds it without limits, the caret in its operand.
    let s = typed(&[r"\int", " ", " ", "x"]);
    assert_eq!(nary_of(&s), Some(('∫', None, None, "x".into())));
    // Typing the operand straight after it, as before.
    let s = typed(&[r"\int", " ", "x", " "]);
    assert_eq!(nary_of(&s), Some(('∫', None, None, "x".into())));
    // Enter builds the operator and leaves the caret after it; Right builds it and, at the
    // equation's end, leaves the equation, both as before.
    let mut s = typed(&[r"\int", " ", "_0^1"]);
    s.run("equation.enter", &json!({})).unwrap();
    assert_eq!(nary_of(&s), Some(('∫', Some("0".into()), Some("1".into()), String::new())));
    assert_eq!(s.math.as_ref().unwrap().pos, MathPos::new(Vec::new(), 1));
    let mut s = typed(&[r"\int", " ", "_0^1"]);
    let at = s.math.as_ref().unwrap().at.clone();
    s.run("equation.move", &json!({"dir": "right"})).unwrap();
    assert!(s.math.is_none(), "Right at the end leaves the equation");
    assert!(matches!(nodes_of(&s, &at).as_deref(), Some([MNode::Nary { e, .. }]) if e.is_empty()));
    // One undo step takes the whole typing away, leaving the empty equation.
    let mut s = typed(&[r"\int", " ", "_0^1", " ", "t"]);
    let at = s.math.as_ref().unwrap().at.clone();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    let left = s.doc.para_at(&at).and_then(|p| p.object_at(at.off)).map(|o| o.plain_text().to_string());
    assert_eq!(left.as_deref(), Some(""), "the equation is there, empty");
    // An operator ending another one's operand (`∫∫`) takes what is typed next.
    let s = typed(&[r"\int", " ", r"\int", " ", " ", "f"]);
    let inner = nary_of(&s).and_then(|_| {
        nodes_of(&s, &s.math.as_ref()?.at)?.iter().find_map(|n| match n {
            MNode::Nary { e, .. } => match e.as_slice() {
                [MNode::Nary { e, .. }] => Some(to_linear(e)),
                _ => None,
            },
            _ => None,
        })
    });
    assert_eq!(inner.as_deref(), Some("f"), "f is the inner operator's operand");
    // Space after an operator that was already there (from the gallery, its operand left empty)
    // doesn't send the caret back into it: what is typed next follows the operator.
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.insertStructure", &json!({"id": "nary.sumLimits"})).unwrap();
    s.run("equation.type", &json!({"text": "k"})).unwrap();
    if let Some(m) = s.math.as_mut() {
        m.pos = MathPos::new(Vec::new(), 1);
    }
    s.run("equation.type", &json!({"text": " x"})).unwrap();
    assert_eq!(nary_of(&s).map(|n| n.3), Some(String::new()), "the operand stays empty");
    assert_eq!(s.math.as_ref().unwrap().pos.path, Vec::new(), "the caret stays after the operator");
}

#[test]
fn a_math_name_is_corrected_by_any_character_that_cannot_continue_it() {
    // Observed in Word for Windows (#4938): `\int_0^1` typed in one go gives ∫ as soon as `_` is
    // typed, so Space then builds the integral with its limits; `\alpha` + `+` gives α+, and a
    // letter or digit leaves the name as typed.
    let typed = |keys: &[&str]| {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        for t in keys {
            s.run("equation.type", &json!({"text": t})).unwrap();
        }
        s
    };
    let s = typed(&[r"\int_0^1", " ", "x"]);
    assert_eq!(nary_of(&s), Some(('∫', Some("0".into()), Some("1".into()), "x".into())));
    let s = typed(&[r"\alpha+\beta\gamma1"]);
    assert_eq!(linear(&s), r"α+β\gamma1");
    let s = typed(&[r"\alpha(x)"]);
    assert_eq!(linear(&s), "α(x)");
    // LaTeX input keeps its commands until they are built up.
    let mut s = session();
    s.run("equation.inputFormat", &json!({"format": "latex"})).unwrap();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": r"\alpha+"})).unwrap();
    assert_eq!(linear(&s), r"\alpha+");
}

#[test]
fn a_typed_number_is_a_whole_script_base() {
    // #6229, Word for Windows (build 16.0.20527): `10^3` + Space builds 10³, not 1·0³; a decimal too.
    use wordcraft_doc::math::ScriptKind;
    for (typed, base) in [("10^3 ", "10"), ("2.5^2 ", "2.5"), ("1,000_i ", "1,000")] {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        s.run("equation.type", &json!({"text": typed})).unwrap();
        let nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
        let [MNode::Script { kind: ScriptKind::Sup | ScriptKind::Sub, base: b, .. }] = &nodes[..] else { panic!("{typed}: {nodes:#?}") };
        assert!(matches!(b.as_slice(), [MNode::Run(r)] if r.text == base), "{typed}: {nodes:#?}");
    }
}

#[test]
fn typing_on_after_a_number_keeps_what_space_built() {
    // #6229: build-up writes the equation back to linear text and reads it again, so a script or a
    // fraction Space built isn't continued by a `,3` typed after it, and a grouped number base keeps
    // no brackets. Typed one character at a time, as a user does.
    use wordcraft_doc::math::parse_linear;
    for (typed, built) in
        [("x^2 ,3 ", "x^2 ,3"), ("a/2 ,3 ", "a/2 ,3"), ("a/2 3 ", "a/2 3"), ("f(x_1a,2) ", "f(x_1a,2)"), ("1,000^2 +y ", "1,000^2+y")]
    {
        let mut s = session();
        s.run("insert.equation", &json!({})).unwrap();
        for ch in typed.chars() {
            s.run("equation.type", &json!({"text": ch.to_string()})).unwrap();
        }
        let mut nodes = nodes_of(&s, &s.math.as_ref().unwrap().at).unwrap();
        // The last typed space stays in the trailing text; the structure is what counts.
        if let Some(MNode::Run(r)) = nodes.last_mut() {
            r.text = r.text.trim_end().to_string();
        }
        assert_eq!(nodes, parse_linear(built), "{typed}");
    }
}

/// Paste Formatting keeps an open equation open (matching other formatting commands and
/// `cmd::column`), whereas content-pasting commands leave the equation first.
#[test]
fn paste_formatting_keeps_an_open_equation_open() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "source "})).unwrap();
    s.run("select.text", &json!({"text": "source"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("edit.copyFormat", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let before = s.math.clone();
    assert!(before.is_some());

    s.run("edit.pasteFormat", &json!({})).unwrap();
    assert_eq!(s.math, before, "edit.pasteFormat keeps the open equation open");

    s.run("edit.pasteText", &json!({"text": "y"})).unwrap();
    assert!(s.math.is_none(), "edit.pasteText closes the open equation");
}

/// Dragging the frame's grip moves the equation where it's dropped, in one undo step, and it is
/// edited there; tracked, the move is a deletion and an insertion.
#[test]
fn the_grip_moves_the_equation_where_it_is_dropped() {
    let text_of = |s: &Session| s.doc.para_at(&Pos::body(0, 0)).map(|p| p.text.replace(OBJ, "[eq]")).unwrap_or_default();
    let mut s = session();
    s.run("text.insert", &json!({"text": "Before after."})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 7));
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    assert_eq!(text_of(&s), "Before [eq]after.");
    // Forward, past the end of "after".
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 15)})).unwrap();
    assert_eq!(text_of(&s), "Before after[eq].");
    let m = s.math.clone().unwrap();
    assert_eq!(m.at, Pos::body(0, 12));
    assert_eq!(linear(&s), "a/b");
    // Back to the start; then one undo puts it back.
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 0)})).unwrap();
    assert_eq!(text_of(&s), "[eq]Before after.");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(text_of(&s), "Before after[eq].");
    // Dropped on itself it stays; a position outside the document is refused.
    s.run("equation.edit", &json!({})).unwrap();
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 12)})).unwrap();
    assert_eq!(text_of(&s), "Before after[eq].");
    assert!(s.run("equation.moveTo", &json!({"to": Pos::body(5, 0)})).is_err());
    assert!(s.run("equation.moveTo", &json!({"to": Pos::body(0, 99)})).is_err());
    // Ctrl+drag copies.
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 0), "copy": true})).unwrap();
    assert_eq!(text_of(&s), "[eq]Before after[eq].");
    // Tracked: the original stays as a deletion, the new one is an insertion.
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " tail"})).unwrap();
    s.doc.settings.track_changes = true;
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("equation.edit", &json!({})).unwrap();
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 8)})).unwrap();
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text.matches(OBJ).count(), 2, "{:?}", p.text);
    assert_eq!(s.math.as_ref().map(|m| m.at.off), Some(8));
    // The original stays as a tracked deletion and the new one is a tracked insertion.
    assert!(p.runs.iter().any(|r| r.props.del.is_some()), "no deletion mark: {:?}", p.runs);
    assert!(p.runs.iter().any(|r| r.props.ins.is_some()), "no insertion mark: {:?}", p.runs);
}

/// Tracked, an equation the author inserted is removed outright when it moves, so a drop further
/// on in the same paragraph lands where the pointer let go.
#[test]
fn a_tracked_insertion_moved_forward_lands_at_the_drop() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " tail"})).unwrap();
    // A tracked paste of the equation at the start: the author's own insertion.
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, OBJ.len_utf8()) };
    s.run("edit.copy", &json!({})).unwrap();
    s.doc.settings.track_changes = true;
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("edit.paste", &json!({})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("equation.edit", &json!({})).unwrap();
    let end = s.doc.para_at(&Pos::body(0, 0)).unwrap().len();
    s.run("equation.moveTo", &json!({"to": Pos::body(0, end)})).unwrap();
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text.matches(OBJ).count(), 2, "{:?}", p.text);
    let at = s.math.as_ref().unwrap().at.clone();
    assert_eq!(at.off, p.len() - OBJ.len_utf8(), "{:?}", p.text);
    assert!(matches!(p.object_at(at.off), Some(InlineObject::Equation { .. })));
}

/// A move the document refuses (here a control locked against editing around the equation) leaves
/// the document as it was and the equation still being edited.
#[test]
fn a_refused_move_keeps_the_equation_in_editing() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "Before after."})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 7));
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.sel = Selection { anchor: Pos::body(0, 7), focus: Pos::body(0, 7 + OBJ.len_utf8()) };
    s.run("developer.richText", &json!({"tag": "eq"})).unwrap();
    s.run("developer.properties", &json!({"control": "eq", "lockEdit": true})).unwrap();
    let at = s
        .doc
        .para_at(&Pos::body(0, 0))
        .unwrap()
        .object_offsets()
        .into_iter()
        .find(|o| matches!(s.doc.para_at(&Pos::body(0, 0)).unwrap().object_at(*o), Some(InlineObject::Equation { .. })));
    s.sel = Selection::caret(Pos::body(0, at.unwrap()));
    s.run("equation.edit", &json!({})).unwrap();
    let (before, editing) = (s.doc.clone(), s.math.clone());
    assert!(s.run("equation.moveTo", &json!({"to": Pos::body(0, 0)})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.math, editing);
}

/// A paragraph "[placeholder control] [equation] tail": the control's content start, the
/// equation's position and the text.
fn placeholder_then_equation() -> Session {
    let mut s = session();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.showing_placeholder);
    let end = s.doc.para_at(&Pos::body(0, 0)).unwrap().len();
    s.sel = Selection::caret(Pos::body(0, end));
    s.run("text.insert", &json!({"text": "x"})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "tail"})).unwrap();
    s
}

fn equation_offsets(s: &Session) -> Vec<usize> {
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    p.object_offsets().into_iter().filter(|o| matches!(p.object_at(*o), Some(InlineObject::Equation { .. }))).collect()
}

/// Dropping into a control's placeholder removes the placeholder before the equation lands: the
/// landing is where the equation really is, and the text after the original stays whole.
#[test]
fn a_move_into_a_placeholder_lands_where_the_placeholder_was() {
    for inside in [false, true] {
        let mut s = placeholder_then_equation();
        let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
        let eq = equation_offsets(&s);
        assert_eq!(eq.len(), 1);
        s.sel = Selection::caret(Pos::body(0, eq[0]));
        s.run("equation.edit", &json!({})).unwrap();
        let cs = r.content_start();
        let to = if inside { Pos { off: cs.off + 1, ..cs.clone() } } else { cs };
        s.run("equation.moveTo", &json!({"to": to})).unwrap();
        let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
        assert!(p.text.ends_with("xtail"), "{:?}", p.text);
        assert!(p.text.contains("tail"), "{:?}", p.text);
        let eq = equation_offsets(&s);
        assert_eq!(eq.len(), 1, "{:?}", p.text);
        let m = s.math.as_ref().unwrap();
        assert_eq!(m.at.off, eq[0]);
        // The equation is inside the control now, before the "x" typed after it.
        let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
        assert!(r.content_start().off <= eq[0] && eq[0] < r.end.off, "{:?}", p.text);
    }
}

/// Moving the only equation out of a control leaves the control showing its placeholder.
#[test]
fn moving_the_only_equation_out_of_a_control_restores_its_placeholder() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "Tail"})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    // Typing replaces the placeholder; the equation then replaces what was typed.
    s.sel = Selection::caret(r.content_start());
    s.run("text.insert", &json!({"text": "ab"})).unwrap();
    s.run("select.text", &json!({"text": "ab"})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    let eq = equation_offsets(&s);
    assert_eq!(eq.len(), 1);
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(!r.control.showing_placeholder, "{:?}", s.doc.para_at(&Pos::body(0, 0)).unwrap().text);
    s.sel = Selection::caret(Pos::body(0, eq[0]));
    s.run("equation.edit", &json!({})).unwrap();
    let end = s.doc.para_at(&Pos::body(0, 0)).unwrap().len();
    s.run("equation.moveTo", &json!({"to": Pos::body(0, end)})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.showing_placeholder, "the emptied control shows its placeholder");
    let m = s.math.as_ref().unwrap();
    assert!(m.at.off >= r.end.off, "the equation landed after the control: {:?}", m.at);
    assert!(matches!(s.doc.para_at(&m.at).and_then(|p| p.object_at(m.at.off)), Some(InlineObject::Equation { .. })));
    assert_eq!(equation_offsets(&s).len(), 1);
}

/// An equation that fits the body but not a deeply nested table cell is refused there, and the
/// document stays as it was.
#[test]
fn a_move_deeper_than_the_destination_allows_is_refused() {
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "x\r"})).unwrap();
    for _ in 0..14 {
        s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
    }
    let to = s.sel.focus.clone();
    assert_eq!(to.path.depth(), 14);
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("equation.edit", &json!({})).unwrap();
    let (before, editing) = (s.doc.clone(), s.math.clone());
    assert!(editing.is_some());
    for copy in [false, true] {
        assert!(s.run("equation.moveTo", &json!({"to": to, "copy": copy})).is_err());
        assert_eq!(s.doc, before);
        assert_eq!(s.math, editing);
    }
    // Within the body the same equation copies fine, after the "x" beside it.
    let dest = Pos::body(0, OBJ.len_utf8() + 1);
    s.run("equation.moveTo", &json!({"to": dest, "copy": true})).unwrap();
    assert_eq!(s.math.as_ref().map(|m| m.at.clone()), Some(dest.clone()));
    let p = s.doc.para_at(&dest).unwrap();
    assert!(matches!(p.object_at(0), Some(InlineObject::Equation { .. })), "the original stays");
    assert!(matches!(p.object_at(dest.off), Some(InlineObject::Equation { .. })), "the copy landed: {:?}", p.text);
}

/// A placeholder spanning two paragraphs, replaced by the drop, joins them: the original after it
/// moves to the joined paragraph, and comes out from there.
#[test]
fn a_move_into_a_multi_paragraph_placeholder_takes_the_original_from_where_it_went() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "Name: "})).unwrap();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    s.run("developer.properties", &json!({"control": "name", "multiLine": true})).unwrap();
    s.run("caret.right", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Ada\rLovelace", "raw": true})).unwrap();
    assert_eq!(s.doc.body.len(), 2);
    let r = s.doc.control_at(&s.sel.focus).unwrap();
    s.doc.control_mut(&r.start).unwrap().showing_placeholder = true;
    let end = s.doc.para_at(&Pos::body(1, 0)).unwrap().len();
    s.sel = Selection::caret(Pos::body(1, end));
    s.run("text.insert", &json!({"text": " "})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "tail"})).unwrap();
    let at = s.sel.focus.clone();
    s.sel = Selection::caret(Pos { off: at.off - "tail".len() - OBJ.len_utf8(), ..at });
    s.run("equation.edit", &json!({})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    s.run("equation.moveTo", &json!({"to": r.content_start()})).unwrap();
    assert_eq!(s.doc.body.len(), 1, "the placeholder's paragraphs joined");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert!(p.text.starts_with("Name: "), "{:?}", p.text);
    assert!(p.text.ends_with(" tail"), "{:?}", p.text);
    let eq = equation_offsets(&s);
    assert_eq!(eq.len(), 1, "{:?}", p.text);
    let m = s.math.as_ref().unwrap();
    assert_eq!(m.at, Pos::body(0, eq[0]));
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.content_start().off <= eq[0] && eq[0] < r.end.off, "{:?}", p.text);
}

/// An equation in a table deeper than the paragraph walk can't be found again after an earlier
/// drop: the move is refused and the document stays as it was. A copy leaves it alone, so it
/// still goes through.
#[test]
fn a_move_from_below_the_paragraph_walk_is_refused() {
    let mut s = session();
    // Text long enough that a misplaced deletion of the original would land in it.
    s.run("text.insert", &json!({"text": "hello world\r"})).unwrap();
    for _ in 0..wordcraft_doc::PARA_WALK_DEPTH + 1 {
        s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
    }
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    let at = s.math.as_ref().unwrap().at.clone();
    assert!(at.path.depth() > wordcraft_doc::PARA_WALK_DEPTH);
    assert!(!s.doc.para_paths(at.story).contains(&at.path), "the source is below the walk");
    let (before, editing) = (s.doc.clone(), s.math.clone());
    assert!(s.run("equation.moveTo", &json!({"to": Pos::body(0, 0)})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.math, editing);
    s.run("equation.moveTo", &json!({"to": Pos::body(0, 0), "copy": true})).unwrap();
    assert!(matches!(s.doc.para_at(&Pos::body(0, 0)).unwrap().object_at(0), Some(InlineObject::Equation { .. })));
    assert!(matches!(s.doc.para_at(&at).unwrap().object_at(at.off), Some(InlineObject::Equation { .. })), "the original stays");
}

/// "Name: [control showing its placeholder with an equation typed into it] tail words": the
/// equation sits inside the placeholder, as `insert.equation` doesn't replace it.
fn equation_inside_a_showing_placeholder() -> Session {
    let mut s = session();
    s.run("text.insert", &json!({"text": "Name: "})).unwrap();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.showing_placeholder);
    s.sel = Selection::caret(Pos { off: r.end.off + OBJ.len_utf8(), ..r.end.clone() });
    s.run("text.insert", &json!({"text": " tail words"})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.showing_placeholder);
    // A click inside the placeholder, then the equation shortcut.
    s.sel = Selection::caret(Pos { off: r.content_start().off + 4, ..r.content_start() });
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.showing_placeholder, "the control still shows its placeholder");
    assert_eq!(equation_offsets(&s).len(), 1);
    s
}

/// An equation inside a placeholder that the drop replaces is gone with it: the move must not
/// then delete "the original" at its old offset, which holds other text. The landed equation
/// (moved or copied) is the only one, and the text around the control stays whole.
#[test]
fn a_move_inside_its_own_placeholder_deletes_nothing_else() {
    for copy in [false, true] {
        for forward in [false, true] {
            let mut s = equation_inside_a_showing_placeholder();
            let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
            let eq = equation_offsets(&s)[0];
            s.sel = Selection::caret(Pos::body(0, eq));
            s.run("equation.edit", &json!({})).unwrap();
            let to = if forward { Pos { off: r.end.off, ..r.end.clone() } } else { r.content_start() };
            s.run("equation.moveTo", &json!({"to": to, "copy": copy})).unwrap();
            let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
            let ctx = format!("copy={copy} forward={forward}: {:?}", p.text);
            assert!(p.text.starts_with("Name: "), "{ctx}");
            assert!(p.text.ends_with(" tail words"), "{ctx}");
            let eqs = equation_offsets(&s);
            assert_eq!(eqs.len(), 1, "{ctx}");
            assert_eq!(s.math.as_ref().map(|m| m.at.off), Some(eqs[0]), "{ctx}");
            let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
            assert!(!r.control.showing_placeholder, "{ctx}");
            assert!(r.content_start().off <= eqs[0] && eqs[0] < r.end.off, "{ctx}");
            // The paragraph is the text, the control's two markers, the equation and the tail.
            assert_eq!(p.text.chars().count(), "Name: ".chars().count() + 2 + 1 + " tail words".chars().count(), "{ctx}");
        }
    }
}

/// A drop position that isn't a listed paragraph is refused, even one that would pass the
/// self-drop check.
#[test]
fn a_drop_on_an_unlisted_path_is_refused() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "ab"})).unwrap();
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    let before = s.doc.clone();
    let to: Pos = serde_json::from_value(json!({"story": s.sel.focus.story, "path": [], "off": 0})).unwrap();
    assert!(s.run("equation.moveTo", &json!({"to": to})).is_err());
    assert_eq!(s.doc, before);
    assert!(s.math.is_some());
}

/// A forward tracked move from a table deeper than the paragraph walk is refused before
/// inserting, so it cannot leave two active equations behind.
#[test]
fn a_forward_tracked_move_from_a_deep_table_is_refused() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "\rtail"})).unwrap();
    s.sel = Selection::caret(Pos::body(0, 0));
    for _ in 0..wordcraft_doc::PARA_WALK_DEPTH + 1 {
        s.run("table.quick", &json!({"rows": 1, "cols": 1})).unwrap();
    }
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    let at = s.math.as_ref().unwrap().at.clone();
    assert!(!s.doc.para_paths(at.story).contains(&at.path), "the source is below the walk");
    s.doc.settings.track_changes = true;
    let (before, editing) = (s.doc.clone(), s.math.clone());
    let tail = s.doc.body.len() - 1;
    let to = Pos::body(tail, 0);
    assert!(to > at, "drop is after the deep table");
    assert!(s.run("equation.moveTo", &json!({"to": to})).is_err());
    assert_eq!(s.doc, before);
    assert_eq!(s.math, editing);
    // A copy from the same deep source is still allowed.
    s.run("equation.moveTo", &json!({"to": to, "copy": true})).unwrap();
    assert_eq!(s.doc.body[tail].as_para().unwrap().objects.len(), 1);
}

/// A tracked drop at a block control's paragraph end (after its end marker) lands inside the
/// control, where the equation already is: the move never loses the equation, whether it goes
/// through or is refused.
#[test]
fn a_tracked_move_to_a_block_controls_paragraph_end_never_loses_the_equation() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "ab"})).unwrap();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 2) };
    s.run("developer.richText", &json!({})).unwrap();
    let r = s.doc.control_ranges(Pos::body(0, 0).story).into_iter().next().unwrap();
    assert!(r.control.block);
    s.doc.control_mut(&r.start).unwrap().showing_placeholder = true;
    s.sel = Selection::caret(r.content_start());
    s.run("insert.equation", &json!({"linear": "a/b"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    assert_eq!(equation_offsets(&s).len(), 1);
    let eq = equation_offsets(&s)[0];
    s.sel = Selection::caret(Pos::body(0, eq));
    s.run("equation.edit", &json!({})).unwrap();
    s.doc.settings.track_changes = true;
    let before = s.doc.clone();
    let end = Pos::body(0, s.doc.para_at(&Pos::body(0, 0)).unwrap().len());
    let r = s.run("equation.moveTo", &json!({"to": end}));
    if r.is_err() {
        assert_eq!(s.doc, before, "a refused move leaves the document as it was");
    }
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(equation_offsets(&s).len(), 1, "exactly one equation survives accepting every change");
}

/// A failed paste while editing an equation leaves the equation open with the caret and
/// `math_left` unchanged.
#[test]
fn failed_paste_keeps_open_equation_and_caret() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "x"})).unwrap();
    let math_before = s.math.clone();
    let sel_before = s.sel.clone();
    assert!(math_before.is_some());

    for id in ["edit.paste", "edit.pasteMerge"] {
        assert!(s.run(id, &json!({})).is_err(), "{id} should fail with an empty clipboard");
        assert_eq!(s.math, math_before, "{id} failure keeps the equation open");
        assert_eq!(s.sel, sel_before, "{id} failure keeps the caret inside the equation");
        assert!(!s.math_left, "{id} failure resets math_left");
    }

    s.run("edit.pasteText", &json!({"text": "y"})).unwrap();
    assert!(s.math.is_none(), "a succeeding paste still closes the open equation");
}

/// Each run of the equation at `at` with whether it is bold.
fn runs_bold(doc: &Document, at: &Pos) -> Vec<(String, bool)> {
    let Some(InlineObject::Equation { math, .. }) = doc.para_at(at).and_then(|p| p.object_at(at.off)) else { return Vec::new() };
    let mut nodes = math.nodes.clone();
    let mut out = Vec::new();
    me::each_run_mut(&mut nodes, &mut |r| out.push((r.text.clone(), me::is_bold(r))));
    out
}

/// #10462: Bold in an equation being edited sets what is typed next at the math caret, as in
/// Word, and leaves what is already there as it was.
#[test]
fn bold_in_an_equation_sets_the_math_typed_next() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "a"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    assert!(s.math.is_some(), "Bold keeps the equation open");
    s.run("equation.type", &json!({"text": "bc"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "d"})).unwrap();
    let at = s.math.clone().unwrap().at;
    let runs = runs_bold(&s.doc, &at);
    let bold: String = runs.iter().filter(|r| r.1).map(|r| r.0.as_str()).collect();
    let plain: String = runs.iter().filter(|r| !r.1).map(|r| r.0.as_str()).collect();
    assert_eq!((bold.as_str(), plain.as_str()), ("bc", "ad"), "{runs:?}");
    // The bold math text is saved as such.
    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(runs_bold(&back, &at), runs);
}

/// #10462: Bold on a selection holding an equation makes all of its math bold, and again
/// takes it off; one undo step each.
#[test]
fn bold_on_a_selection_makes_its_equations_bold() {
    let mut s = session();
    s.run("text.insert", &json!({"text": "so "})).unwrap();
    s.run("insert.equation", &json!({"linear": "(a+b)/c=x^2"})).unwrap();
    let at = s.math.clone().unwrap().at;
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " here"})).unwrap();
    let runs = runs_bold(&s.doc, &at);
    assert!(runs.len() > 1 && runs.iter().all(|r| !r.1), "{runs:?}");
    s.run("select.all", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    let bold = runs_bold(&s.doc, &at);
    assert!(bold.len() >= runs.len() && bold.iter().all(|r| r.1), "{bold:?}");
    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert!(runs_bold(&back, &at).iter().all(|r| r.1), "bold math survives .docx");
    s.run("format.bold", &json!({})).unwrap();
    assert!(runs_bold(&s.doc, &at).iter().all(|r| !r.1));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(runs_bold(&s.doc, &at).iter().all(|r| r.1));
    s.run("edit.undo", &json!({})).unwrap();
    assert!(runs_bold(&s.doc, &at).iter().all(|r| !r.1));
}

/// #10462: Bold waiting at the caret holds for typing in linear form too.
#[test]
fn bold_at_the_math_caret_holds_in_linear_form() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.convert", &json!({"to": "linear"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    let runs = runs_bold(&s.doc, &s.math.clone().unwrap().at);
    assert!(runs.iter().any(|r| r.0 == "x") && runs.iter().all(|r| r.1 || r.0.is_empty()), "{runs:?}");
}

/// #10462: Bold waiting at the caret lasts until the caret moves: a move with nowhere to go
/// keeps it, one that moves drops it.
#[test]
fn bold_at_the_math_caret_lasts_until_the_caret_moves() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.move", &json!({"dir": "up"})).unwrap();
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    let at = s.math.clone().unwrap().at;
    assert!(runs_bold(&s.doc, &at).iter().all(|r| r.1), "{:?}", runs_bold(&s.doc, &at));
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    s.run("equation.type", &json!({"text": "y"})).unwrap();
    let runs = runs_bold(&s.doc, &at);
    assert!(runs.iter().any(|r| r.0.contains('y') && r.1), "moving drops the waiting bold: {runs:?}");
}

/// #10462: Bold's button shows the bold of the math typed next.
#[test]
fn bold_state_follows_the_math_caret() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    let bold = |s: &mut Session| s.run("format.state", &json!({})).unwrap()["bold"] == true;
    assert!(!bold(&mut s));
    s.run("format.bold", &json!({})).unwrap();
    assert!(bold(&mut s), "Bold waiting at the caret shows");
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    s.run("equation.move", &json!({"dir": "right"})).unwrap();
    assert!(bold(&mut s), "after bold math");
    s.run("format.bold", &json!({})).unwrap();
    assert!(!bold(&mut s));
}

/// #10462: Bold at the math caret is an undo step of its own, as in body text.
#[test]
fn bold_at_the_math_caret_is_undone() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "a"})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    let at = s.math.clone().unwrap().at;
    assert_eq!(runs_bold(&s.doc, &at), vec![("a".to_string(), false)], "Undo takes back only the bold");
    s.run("equation.type", &json!({"text": "b"})).unwrap();
    assert!(runs_bold(&s.doc, &at).iter().all(|r| !r.1), "{:?}", runs_bold(&s.doc, &at));
}

/// #10462: Bold math stays bold when typing builds it up.
#[test]
fn bold_math_stays_bold_through_build_up() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "a/b "})).unwrap();
    let at = s.math.clone().unwrap().at;
    let Some(InlineObject::Equation { math, .. }) = s.doc.para_at(&at).and_then(|p| p.object_at(at.off)) else { panic!("no equation") };
    assert!(math.nodes.iter().any(|n| matches!(n, MNode::Frac { .. })), "{:?}", math.nodes);
    let runs = runs_bold(&s.doc, &at);
    assert!(runs.len() >= 2 && runs.iter().all(|r| r.1), "{runs:?}");
}

/// #10462: Bold's button shows the bold the next character takes, also where typing joins the
/// bold run after the caret.
#[test]
fn bold_state_shows_the_run_typing_joins() {
    let mut s = session();
    s.run("insert.equation", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    s.run("equation.move", &json!({"dir": "left"})).unwrap();
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], true, "typing here joins the bold x");
}

/// #10462: Bold on a selection takes in an equation already nested deeper than editing allows:
/// it changes no structure.
#[test]
fn bold_on_a_selection_takes_in_a_deep_equation() {
    let mut s = session();
    for _ in 0..31 {
        s.run("equation.insertStructure", &json!({"id": "frac.stacked"})).unwrap();
    }
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    let m = s.math.clone().unwrap();
    let Some(InlineObject::Equation { math, .. }) = s.doc.para_mut(m.at.story, &m.at.path).unwrap().object_at_mut(m.at.off) else { panic!() };
    me::insert_nodes(&mut math.nodes, &m.pos, parse_linear("⬚/⬚"));
    assert!(check_nesting(&[], &math.nodes, &m.at).is_err());
    s.run("equation.exit", &json!({})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    s.run("format.bold", &json!({"value": true})).unwrap();
    let runs = runs_bold(&s.doc, &m.at);
    assert!(runs.iter().any(|r| r.0 == "x") && runs.iter().all(|r| r.1), "{runs:?}");
}

/// #10462: Undo puts bold waiting at the math caret back only in the equation it was set in.
#[test]
fn undo_keeps_waiting_bold_in_its_own_equation() {
    let mut s = session();
    s.run("insert.equation", &json!({"linear": "a"})).unwrap();
    let a = s.math.clone().unwrap().at;
    s.run("equation.exit", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " and "})).unwrap();
    s.run("insert.equation", &json!({"linear": "b"})).unwrap();
    let b = s.math.clone().unwrap().at;
    s.run("equation.exit", &json!({})).unwrap();
    s.sel = Selection::caret(a);
    s.run("equation.edit", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("equation.type", &json!({"text": "x"})).unwrap();
    s.run("equation.exit", &json!({})).unwrap();
    s.sel = Selection::caret(b.clone());
    s.run("equation.edit", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.math.as_ref().map(|m| &m.at), Some(&b), "still editing the second equation");
    s.run("equation.type", &json!({"text": "y"})).unwrap();
    let runs = runs_bold(&s.doc, &b);
    assert!(runs.iter().any(|r| r.0.contains('y')) && runs.iter().all(|r| !r.1), "{runs:?}");
}
