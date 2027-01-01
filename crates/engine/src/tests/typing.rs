//! Typing behaviour checked side by side against Word: keystrokes go through the same commands
//! as the keyboard (one `text.insert` per character, Enter, Tab, Backspace), and the expected
//! results are what Word produces for the same keys.

use serde_json::json;
use std::sync::Arc;
use wordcraft_doc::props::{BorderStyle, VertAlign};
use wordcraft_doc::{Pos, StoryRef};

use crate::Session;

/// Leaf #152: deleting the empty heading above body text must not promote that text to a heading.
/// Deleting the empty heading mark keeps the next paragraph as body text.
#[test]
fn deleting_a_preceding_empty_heading_keeps_the_body_paragraph_style() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("\nBody paragraph."));
    run(&mut s, "para.style", json!({"style": "Heading1"}));
    run(&mut s, "text.delete", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text, "Body paragraph.");
    assert_eq!(p.props.style, None);
    assert_eq!(wordcraft_layout::outline::levels(&s.doc), [wordcraft_layout::outline::BODY]);
}

/// Create an empty session for command-driven typing fixtures.
fn s() -> Session {
    Session::new(wordcraft_doc::Document::new())
}

/// Execute a registry command and report its id on a test failure.
fn run(s: &mut Session, id: &str, v: serde_json::Value) {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"));
}

/// Type like a person: `\n` is Enter, `\t` is Tab, `\u{8}` is Backspace, everything else one
/// character at a time.
fn typ(s: &mut Session, keys: &str) {
    for c in keys.chars() {
        match c {
            '\n' => run(s, "text.newParagraph", json!({})),
            '\t' => run(s, "text.tab", json!({})),
            '\u{8}' => run(s, "text.backspace", json!({})),
            c => run(s, "text.insert", json!({"text": c.to_string()})),
        }
    }
}

/// Body paragraphs as (text, list level if in a list, in "List Paragraph").
fn paras(s: &Session) -> Vec<(String, Option<u8>, bool)> {
    s.doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .map(|p| (p.text.clone(), p.props.numbering.filter(|n| n.num != 0).map(|n| n.level), p.props.style.as_deref() == Some("ListParagraph")))
        .collect()
}

/// Expected paragraph text and list membership for typing assertions.
fn para(text: &str, level: Option<u8>) -> (String, Option<u8>, bool) {
    (text.to_string(), level, level.is_some())
}

/// Create a session and enter its fixture through the actual typing commands.
fn typed(keys: &str) -> Session {
    let mut s = s();
    typ(&mut s, keys);
    s
}

/// #11536: selecting a font and size before inserting a table applies to every new cell,
/// including cells visited after pending caret formatting has been discarded and after reopening.
#[test]
fn new_table_cells_inherit_direct_caret_font_and_size() {
    for existing_text in [false, true] {
        let mut s = if existing_text { typed("Text") } else { s() };
        if existing_text {
            run(&mut s, "select.all", json!({}));
        }
        run(&mut s, "format.font", json!({"name": "DejaVu Serif", "eastAsia": "Noto Sans CJK JP"}));
        run(&mut s, "format.size", json!({"size": 20}));
        if existing_text {
            run(&mut s, "caret.docEnd", json!({}));
        }
        run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
        let (table, _, _) = s.sel.focus.path.cell().unwrap();
        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        for doc in [s.doc.clone(), reopened] {
            let mut session = Session::new(doc);
            for row in 0..2 {
                for col in 0..2 {
                    let mut path = table.clone();
                    path.0.extend([row, col, 0]);
                    let pos = Pos::new(StoryRef::Body, path, 0);
                    run(&mut session, "caret.set", json!({"pos": pos}));
                    typ(&mut session, "Ab");
                    let p = session.doc.para_at(&pos).unwrap();
                    assert_eq!(p.plain_text(), "Ab");
                    let props = p.props_of_char(0);
                    assert_eq!(props.font.as_deref(), Some("DejaVu Serif"));
                    assert_eq!(props.font_cs.as_deref(), Some("DejaVu Serif"));
                    assert_eq!(props.font_ea.as_deref(), Some("Noto Sans CJK JP"));
                    assert_eq!(props.size, Some(20.0));
                    assert_eq!(props.size_cs, Some(20.0));
                }
            }
        }
    }
}

#[test]
fn new_table_cells_leave_inherited_font_and_size_unset() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    let (path, _, _) = s.sel.focus.path.cell().unwrap();
    let t = s.doc.table(StoryRef::Body, &path).unwrap();
    for p in t.rows.iter().flat_map(|r| &r.cells).flat_map(|c| &c.blocks).filter_map(|b| b.as_para()) {
        assert!(p.mark.font.is_none() && p.mark.font_cs.is_none() && p.mark.font_ea.is_none());
        assert!(p.mark.size.is_none() && p.mark.size_cs.is_none());
    }
}

#[test]
fn sample_text_formulas_expand_on_enter() {
    for name in ["rand", "lorem"] {
        for (args, paragraphs, sentences) in [
            ("", 5, 3),
            ("2", 2, 3),
            (" 2 ", 2, 3),
            ("2,4", 2, 4),
            ("2, 4", 2, 4),
            (" 2 , 4 ", 2, 4),
            ("1,1", 1, 1),
            ("200,1", 200, 1),
            ("1,200", 1, 200),
        ] {
            let mut s = typed(&format!("={name}({args})"));
            let depth = s.undo_depth();
            typ(&mut s, "\n");
            let generated: Vec<_> = paras(&s).into_iter().map(|p| p.0).collect();
            assert_eq!(generated.len(), paragraphs + 1, "{name}({args})");
            for text in generated.iter().take(paragraphs) {
                assert_eq!(text.matches('.').count(), sentences);
                assert!(text.starts_with(if name == "lorem" { "Lorem ipsum" } else { "A blank page" }), "{name}({args}): {text:?}");
            }
            assert_eq!(generated.last().unwrap(), "");
            assert_eq!(s.sel.focus, Pos::body(paragraphs, 0));
            assert_eq!(s.undo_depth(), depth + 1);
            let expanded = s.doc.clone();
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(texts(&s), [format!("={name}({args})")]);
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc, expanded);
        }
    }
}

#[test]
fn sample_text_invalid_parameters_use_defaults() {
    for name in ["rand", "lorem"] {
        for args in ["0", "-1", "201", "abc", "1.5", "99999999999999999999999999999", "2,0", "0,4", "2,201", "2,no", "2,", ",4", "1,2,3"] {
            let s = typed(&format!("={name}({args})\n"));
            let texts = texts(&s);
            assert_eq!(texts.len(), 6, "{name}({args})");
            assert!(texts.iter().take(5).all(|text| text.matches('.').count() == 3));
        }
    }
}

#[test]
fn sample_text_requires_an_exact_paragraph_and_caret_at_end() {
    for formula in [" =rand()", "=rand() ", "prefix =rand()", "=lorem() suffix", "=other()", "=rand(", "=rand(())"] {
        assert_eq!(texts(&typed(&format!("{formula}\n"))), [formula, ""]);
    }
    let mut s = typed("=rand()");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\n");
    assert_eq!(texts(&s), ["", "=rand()"]);
    let mut s = typed("=rand()suffix");
    s.sel = crate::Selection { anchor: Pos::body(0, 7), focus: Pos::body(0, 13) };
    typ(&mut s, "\n");
    assert_eq!(texts(&s), ["=rand()", ""]);
}

#[test]
fn sample_text_preserves_typing_and_paragraph_formatting() {
    let mut s = s();
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "para.alignCenter", json!({}));
    typ(&mut s, "=rand(2,1)\n");
    for p in s.doc.body.iter().filter_map(|b| b.as_para()).take(2) {
        assert_eq!(p.props.align, Some(wordcraft_doc::props::Align::Center));
        assert_eq!(p.props_at(0).bold, Some(true));
    }
}

#[test]
fn sample_text_replacement_tracks_changes() {
    let mut s = typed("=lorem(2,1)");
    run(&mut s, "review.trackChanges", json!({}));
    typ(&mut s, "\n");
    assert!(s.doc.body.iter().filter_map(|b| b.as_para()).flat_map(|p| &p.runs).any(|r| r.props.ins.is_some()));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(texts(&s), ["=lorem(2,1)"]);
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(texts(&s).len(), 3);
    assert!(!s.doc.plain_text(StoryRef::Body).contains("=lorem"));
}

#[test]
fn enter_twice_after_a_list_item_ends_the_list() {
    let s = typed("* item\n\ntext");
    assert_eq!(paras(&s), vec![para("Item", Some(0)), para("text", None)]);
}

#[test]
fn more_enters_after_a_list_make_blank_paragraphs() {
    // The "stuck Enter" bug: after the list ended, further Enters did nothing.
    let s = typed("* item\n\n\ntext");
    assert_eq!(paras(&s), vec![para("Item", Some(0)), para("", None), para("text", None)]);
    let s = typed("1. item\n\n\n\nafter");
    assert_eq!(paras(&s), vec![para("Item", Some(0)), para("", None), para("", None), para("after", None)]);
}

#[test]
fn the_paragraph_after_a_list_is_normal_text() {
    let mut s = typed("* Apple\nBanana\n\nAfter list");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(p.props.style, None, "back to Normal, not an indented List Paragraph");
    assert_eq!(p.props.numbering, None);
    // And the next paragraph too.
    typ(&mut s, "\nMore");
    assert_eq!(paras(&s).last(), Some(&para("More", None)));
}

#[test]
fn enter_on_an_empty_nested_item_moves_it_up_a_level_first() {
    let s = typed("* a\n\tb\n\ntext");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", Some(1)), para("text", Some(0))]);
    let s = typed("* a\n\tb\n\n\ntext");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", Some(1)), para("text", None)]);
    let s = typed("* a\n\tb\n\n\n\ntext");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", Some(1)), para("", None), para("text", None)]);
    let s = typed("* a\n\tb\n\tc\n\n\n\ntext");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", Some(1)), para("C", Some(2)), para("text", None)]);
    let s = typed("1. a\n\tb\n\n\ntext");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", Some(1)), para("text", None)]);
}

#[test]
fn enter_outdents_an_empty_list_item_and_drops_direct_indents() {
    use wordcraft_doc::props::{NumRef, ParaProps};
    use wordcraft_doc::styles::Style;

    let fixture = typed("* One\n\tTwo\n");
    let at = fixture.sel.focus.clone();
    let item = fixture.doc.para_at(&at).unwrap();
    assert!(item.is_empty());
    let nested = item.props.numbering.unwrap();
    assert_eq!(nested.level, 1);
    let promoted = NumRef { level: 0, ..nested };

    let mut doc = fixture.doc.clone();
    Arc::make_mut(&mut doc.styles).upsert(Style {
        id: "NestedFixture".into(),
        name: "Nested Fixture".into(),
        para: ParaProps { numbering: Some(nested), ..Default::default() },
        ..Default::default()
    });
    let caret_x = |s: &mut Session| s.layout().caret(&at).expect("the empty list item's caret").x;
    for inherited in [false, true] {
        let mut doc = doc.clone();
        let props = &mut doc.para_mut(at.story, &at.path).unwrap().props;
        props.style = Some("NestedFixture".into());
        props.numbering = (!inherited).then_some(nested);
        props.indent_right = Some(12.0);
        props.space_after = Some(9.0);
        let mut expected = props.clone();
        expected.numbering = Some(promoted);

        let mut control = Session::new(doc.clone());
        control.sel = crate::Selection::caret(at.clone());
        typ(&mut control, "\n");
        assert_eq!(control.doc.para_at(&at).unwrap().props, expected);
        let promoted_x = caret_x(&mut control);

        for chars in [false, true] {
            let mut s = Session::new(doc.clone());
            s.sel = crate::Selection::caret(at.clone());
            let props = &mut s.doc.para_mut(at.story, &at.path).unwrap().props;
            if chars {
                props.indent_left_chars = Some(8.0);
                props.indent_first_chars = Some(-2.0);
            } else {
                props.indent_left = Some(144.0);
                props.indent_first = Some(-18.0);
            }
            let before = props.clone();
            let depth = s.undo_depth();
            typ(&mut s, "\n");

            assert_eq!(s.doc.para_at(&at).unwrap().props, expected, "inherited={inherited}, chars={chars}");
            assert_eq!(caret_x(&mut s), promoted_x, "indent matches the new level without an override");
            assert_eq!(s.sel.focus, at);
            assert_eq!(s.undo_depth(), depth + 1);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc.para_at(&at).unwrap().props, before, "Undo restores both numbering and indentation");
        }
    }
}

/// #2143: in a Word file whose list comes from the paragraph styles (List Number, List Number 2
/// with `w:numPr` in styles.xml, none on the paragraphs), Enter on an empty nested item moves it
/// up a level and then ends the list, as with direct numbering.
#[test]
fn enter_on_an_empty_item_numbered_by_its_style_moves_it_up_a_level() {
    let w = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main""#;
    let style = |id: &str, name: &str, ilvl: u8| {
        format!(
            r#"<w:style w:type="paragraph" w:styleId="{id}"><w:name w:val="{name}"/><w:pPr><w:numPr><w:ilvl w:val="{ilvl}"/><w:numId w:val="1"/></w:numPr></w:pPr></w:style>"#
        )
    };
    let styles = format!(
        r#"<w:styles {w}><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>{}{}</w:styles>"#,
        style("ListNumber", "List Number", 0),
        style("ListNumber2", "List Number 2", 1)
    );
    let numbering = format!(
        r#"<w:numbering {w}><w:abstractNum w:abstractNumId="0"><w:lvl w:ilvl="0"><w:start w:val="1"/><w:numFmt w:val="decimal"/><w:lvlText w:val="%1."/><w:pPr><w:ind w:left="720" w:hanging="360"/></w:pPr></w:lvl><w:lvl w:ilvl="1"><w:start w:val="1"/><w:numFmt w:val="lowerLetter"/><w:lvlText w:val="%2."/><w:pPr><w:ind w:left="1440" w:hanging="360"/></w:pPr></w:lvl></w:abstractNum><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
    );
    let p = |st: &str, text: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{st}"/></w:pPr><w:r><w:t>{text}</w:t></w:r></w:p>"#);
    let body: String =
        [p("ListNumber", "Lorem"), p("ListNumber", "Ipsum"), p("ListNumber2", "Latin"), p("ListNumber2", "Nonsense"), p("ListNumber2", "")].concat();
    let document = format!(r#"<w:document {w}><w:body>{body}</w:body></w:document>"#);
    let rel = |id: &str, kind: &str, target: &str| {
        format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)
    };
    let rels_ns = r#"xmlns="http://schemas.openxmlformats.org/package/2006/relationships""#;
    let main = format!("<Relationships {rels_ns}>{}</Relationships>", rel("rId1", "officeDocument", "word/document.xml"));
    let doc_rels =
        format!("<Relationships {rels_ns}>{}{}</Relationships>", rel("rId1", "styles", "styles.xml"), rel("rId2", "numbering", "numbering.xml"));
    let ct = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/><Override PartName="/word/numbering.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml"/></Types>"#;
    let mut z = craft_zip::Writer::new();
    for (name, data) in [
        ("[Content_Types].xml", ct),
        ("_rels/.rels", main.as_str()),
        ("word/_rels/document.xml.rels", doc_rels.as_str()),
        ("word/document.xml", document.as_str()),
        ("word/styles.xml", styles.as_str()),
        ("word/numbering.xml", numbering.as_str()),
    ] {
        z.add(name, data.as_bytes(), craft_zip::Compression::Stored).unwrap();
    }
    let doc = crate::io::open_bytes("t.docx", &z.finish().unwrap()).unwrap();
    let mut s = Session::new(doc);
    // The list level each paragraph shows, wherever its numbering comes from.
    let levels = |s: &Session| -> Vec<Option<u8>> {
        s.doc
            .body
            .iter()
            .filter_map(|b| b.as_para())
            .map(|p| s.doc.styles.resolve_para(&p.props).numbering.filter(|n| n.num != 0).map(|n| n.level))
            .collect()
    };
    assert_eq!(levels(&s), [Some(0), Some(0), Some(1), Some(1), Some(1)]);
    s.sel = crate::Selection::caret(Pos::body(4, 0));
    typ(&mut s, "\n");
    assert_eq!(levels(&s), [Some(0), Some(0), Some(1), Some(1), Some(0)]);
    assert_eq!(s.sel.focus, Pos::body(4, 0));
    typ(&mut s, "\n");
    assert_eq!(levels(&s), [Some(0), Some(0), Some(1), Some(1), None]);
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(levels(&s), [Some(0), Some(0), Some(1), Some(1), Some(1)]);
}

#[test]
fn shift_tab_and_tab_change_list_levels() {
    let mut s = typed("1. One\nTwo\n\tSub a\nSub b\n");
    run(&mut s, "text.backTab", json!({}));
    typ(&mut s, "Three\n\nDone");
    assert_eq!(
        paras(&s),
        vec![para("One", Some(0)), para("Two", Some(0)), para("Sub a", Some(1)), para("Sub b", Some(1)), para("Three", Some(0)), para("Done", None)]
    );
}

#[test]
fn backspace_at_the_start_of_an_item_removes_the_number_then_the_indent() {
    let mut s = typed("* One\nTwo");
    run(&mut s, "caret.home", json!({}));
    let text_x = |s: &mut Session| s.layout().caret(&Pos::body(1, 0)).map(|c| c.x);
    let before = text_x(&mut s);
    typ(&mut s, "\u{8}");
    // Number gone, still indented with the list: the text stays where it was.
    assert_eq!(paras(&s)[1], ("Two".to_string(), None, true));
    assert_eq!(text_x(&mut s), before);
    typ(&mut s, "\u{8}|");
    // Second Backspace: Normal paragraph, not joined to the one above.
    assert_eq!(paras(&s), vec![para("One", Some(0)), para("|Two", None)]);
}

#[test]
fn backspace_on_an_empty_item_keeps_the_paragraph() {
    let s = typed("* One\n\u{8}Z");
    assert_eq!(paras(&s), vec![para("One", Some(0)), ("Z".to_string(), None, true)]);
}

#[test]
fn enter_in_the_middle_or_at_the_start_of_an_item() {
    let mut s = typed("* Hello world");
    for _ in 0..5 {
        run(&mut s, "caret.left", json!({}));
    }
    typ(&mut s, "\nX");
    assert_eq!(paras(&s), vec![para("Hello ", Some(0)), para("Xworld", Some(0))]);
    let mut s = typed("* first\nsecond");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\nY");
    assert_eq!(paras(&s), vec![para("First", Some(0)), para("", Some(0)), para("Ysecond", Some(0))]);
}

fn label_at(s: &Session, i: usize) -> String {
    let n = s.doc.para_at(&Pos::body(i, 0)).and_then(|p| p.props.numbering).unwrap();
    s.doc.numbering.level(n.num, n.level).map(|l| l.text.clone()).unwrap_or_default()
}

/// #3352 follow-up (CodeRabbit): a heading numbered only through its style's linked Multilevel
/// List (#1793) — `props.numbering` itself unset — isn't papered over by a fresh bullet when "- "
/// is typed at its start; the trigger stays as plain text and the heading's own number is kept.
#[test]
fn list_autoformat_does_not_override_a_style_linked_heading_number() {
    let mut s = s();
    typ(&mut s, "One");
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    typ(&mut s, "\nTwo");
    run(&mut s, "para.heading2", json!({}));
    assert_eq!(numbers(&mut s), [num(Some("1"), "Heading1"), num(Some("1.1"), "Heading2")]);
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.numbering, None, "numbered through the style, not directly");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "- ");
    assert_eq!(numbers(&mut s), [num(Some("1"), "Heading1"), num(Some("1.1"), "Heading2")], "the heading number survives");
    assert_eq!(paras(&s)[1].0, "- Two", "the trigger stays as typed text, not stripped into a bullet");
}

/// A heading numbered only through its style's linked Multilevel List keeps "---" and "+--+--+"
/// as text on Enter, as a paragraph numbered directly does: no border, no table, and at the top
/// of the document the heading keeps its number.
#[test]
fn border_and_table_lines_stay_text_in_a_style_numbered_heading() {
    for (above, keys) in [("", "---"), ("Above\n", "---"), ("", "+--+--+"), ("Above\n", "+--+--+")] {
        let mut s = s();
        typ(&mut s, &format!("{above}{keys}"));
        run(&mut s, "para.heading1", json!({}));
        run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
        let at = Pos::body(s.doc.body.len() - 1, 0);
        assert_eq!(s.doc.para_at(&at).unwrap().props.numbering, None, "numbered through the style, not directly");
        typ(&mut s, "\nText");
        assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{above}{keys}\nText"), "{above:?}{keys}");
        assert!(s.doc.body.iter().all(|b| b.as_para().is_some_and(|p| p.props.borders.is_none())), "{above:?}{keys}");
        let mut want = vec![num(Some("1"), "Heading1"), num(None, "Normal")];
        if !above.is_empty() {
            want.insert(0, num(None, "Normal"));
        }
        assert_eq!(numbers(&mut s), want, "{above:?}{keys}");
    }
}

#[test]
fn list_autoformat_triggers() {
    let s = typed("- Item\nNext");
    assert_eq!(label_at(&s, 0), "-");
    assert_eq!(paras(&s), vec![para("Item", Some(0)), para("Next", Some(0))]);
    let s = typed("1) a\nb");
    assert_eq!(label_at(&s, 0), "%1)");
    let s = typed("a. alpha\nbeta");
    assert_eq!(paras(&s), vec![para("Alpha", Some(0)), para("beta", Some(0))]);
    assert_eq!(label_at(&s, 0), "%1.");
    let n = s.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props.numbering).unwrap();
    assert_eq!(s.doc.numbering.level(n.num, 0).map(|l| l.format), Some(wordcraft_doc::section::NumFormat::LowerLetter));
}

/// #3352: typing the trigger at the start of an already-written paragraph (not only a fresh,
/// empty one) still turns it into a list item, keeping the rest of the paragraph's text — as in
/// Word, confirmed in Word for Windows 2026-10-21.
#[test]
fn list_autoformat_triggers_in_front_of_existing_text() {
    let mut s = s();
    typ(&mut s, "On peut faire mieux");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "- ");
    assert_eq!(paras(&s), vec![para("On peut faire mieux", Some(0))]);
    assert_eq!(label_at(&s, 0), "-");
    // Undo right after takes only the AutoFormat back, as for a fresh paragraph.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(paras(&s), vec![("- On peut faire mieux".to_string(), None, false)]);
}

#[test]
fn typing_1_dot_starts_numbering_again() {
    let s = typed("1. a\nb\n\nmid\n1. c\nd");
    let num = |i: usize| s.doc.para_at(&Pos::body(i, 0)).and_then(|p| p.props.numbering).map(|n| n.num);
    assert_eq!(num(0), num(1));
    assert_eq!(num(3), num(4));
    assert_ne!(num(0), num(3), "a new list restarts at 1");
}

#[test]
fn undo_right_after_autoformat_undoes_only_the_autoformat() {
    let mut s = typed("* ");
    assert!(paras(&s)[0].1.is_some());
    run(&mut s, "edit.undo", json!({}));
    typ(&mut s, "x");
    assert_eq!(paras(&s), vec![("* x".to_string(), None, false)]);
    // Same for AutoCorrect.
    let mut s = typed("teh ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "teh ");
}

#[test]
fn autocorrect_as_you_type() {
    let s = typed("teh cat said hello. world (c) \"quoted\" don't -- yes wait... i think so. e.g. this. ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The cat said hello. World © “quoted” don’t – yes wait… I think so. E.g. this. ");
    // Abbreviations and initials don't end sentences.
    let s = typed("see e.g. the map. Ask J. smith or Dr. jones ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "See e.g. the map. Ask J. smith or Dr. jones ");
    // Fractions; "iPhone" and file names stay as typed.
    let s = typed("1/2 cup. iPhone. see readme.txt ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "½ cup. iPhone. See readme.txt ");
}

/// #11595: an IME commits a Vietnamese word together with its finishing delimiter.
#[test]
fn ime_word_boundary_runs_sentence_autocorrect_and_has_its_own_undo() {
    for ending in [" ", ".", "!", ". ", "! ", "?! ", "  "] {
        let mut s = s();
        s.set_editing_language(Some("vi-VN"));
        let before = "Xin chào. ";
        run(&mut s, "text.insert", json!({"text": before}));
        s.run_ime("text.insert", &json!({"text": format!("đây{ending}")})).unwrap();
        let expected = format!("{before}Đây{ending}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), expected);
        assert_eq!(s.sel.focus.off, expected.len());
        assert!(s.ime_edit_outcome().transformed, "the capitalization is an application change");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{before}đây{ending}"));
    }
}

/// Multiple finishing delimiters in an IME commit have the same AutoCorrect effect as
/// typing the word and delimiters individually, including replacement and ellipsis handling.
#[test]
fn ime_finishing_delimiters_match_typed_word_boundaries() {
    for commit in ["teh! ", "wait... "] {
        let before = "I said. ";
        let mut keyboard = s();
        let mut ime = s();
        for session in [&mut keyboard, &mut ime] {
            session.set_editing_language(Some("en-US"));
            run(session, "text.insert", json!({"text": before}));
        }
        typ(&mut keyboard, commit);
        ime.run_ime("text.insert", &json!({"text": commit})).unwrap();
        assert_eq!(ime.doc.plain_text(StoryRef::Body), keyboard.doc.plain_text(StoryRef::Body));
        assert_eq!(ime.sel, keyboard.sel);
        assert!(ime.ime_edit_outcome().transformed);
        run(&mut ime, "edit.undo", json!({}));
        assert_eq!(ime.doc.plain_text(StoryRef::Body), format!("{before}{commit}"));
        assert_eq!(ime.sel.focus.off, before.len() + commit.len());
    }
}

#[test]
fn ime_word_boundary_respects_preferences_and_literal_insertions() {
    for (before, ime, raw, capitals, commit) in [
        ("Xin chào. ", false, false, true, "đây "), // ordinary bulk insertion
        ("Xin chào. ", true, true, true, "đây "),   // explicit raw insertion
        ("Xin chào. ", true, false, false, "đây "), // sentence capitals off
        ("Xin chào. ", true, false, false, "đây! "),
        ("Xin chào. ", true, true, true, "đây! "),
        ("Xin chào. ", false, false, true, "đây! "),
        ("Hỏi Dr. ", true, false, true, "đây! "),
        ("Hỏi Dr. ", true, false, true, "đây "),  // abbreviation
        ("Xin chào ", true, false, true, "đây "), // mid-sentence
        ("Xin chào. ", true, false, true, "đây"), // word still being typed
    ] {
        let mut s = s();
        s.set_editing_language(Some("vi-VN"));
        run(&mut s, "tools.autocorrect", json!({"capSentences": capitals}));
        run(&mut s, "text.insert", json!({"text": before}));
        let params = json!({"text": commit, "raw": raw});
        if ime {
            s.run_ime("text.insert", &params).unwrap();
        } else {
            s.run("text.insert", &params).unwrap();
        }
        assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{before}{commit}"));
        assert!(!s.ime_edit_outcome().transformed);
        if !commit.ends_with(' ') {
            typ(&mut s, " ");
            assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{before}Đây "));
        }
    }
}

#[test]
fn smart_quotes_nested_and_opening_delimiters() {
    let s = typed("\"'nested'\" '\"inner\"' (\"'parens'\")");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "“‘nested’” ‘“inner”’ (“‘parens’”)");
    // Empty quotes preserve open then close
    let s = typed("\"\" ''");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "“” ‘’");
    // After opening guillemets and low quotes
    let s = typed("«'french'» „'german'“");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "«‘french’» „‘german’“");
}

/// #2223: the double-hyphen arrow is a replacement, not the existing arrow bullet.
#[test]
fn double_hyphen_arrow_autocorrect_preserves_typing_scope_and_undo() {
    let mut s = typed("go --> ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Go → ");
    assert_eq!(paras(&s)[0].1, None);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Go --> ");
    let s = typed("go --> here");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Go → here");
    let s = typed("--> ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "→ ");
    assert_eq!(paras(&s)[0].1, None);
}

#[test]
fn double_hyphen_arrow_respects_autocorrect_preferences() {
    for prefs in [json!({"enabled": false}), json!({"replaceText": false}), json!({"delete": "-->"})] {
        let mut s = s();
        run(&mut s, "tools.autocorrect", prefs);
        typ(&mut s, "go --> here");
        assert!(s.doc.plain_text(StoryRef::Body).ends_with(" --> here"));
    }
    let mut s = s();
    run(&mut s, "review.language", json!({"lang": "pl-PL", "default": true}));
    typ(&mut s, "go --> here");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Go → here");
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"add": {"from": "-->", "to": "custom"}}));
    typ(&mut s, "go --> here");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Go custom here");
}

/// #10630: a user rule "==>" -> "➜" wins; the built-in "=>" -> "⇒" must not fire inside it.
#[test]
fn user_autocorrect_rule_for_triple_equals_arrow() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"add": {"from": "==>", "to": "\u{279C}"}}));
    typ(&mut s, "a ==> b");
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(text.contains('\u{279C}'), "got {text:?}");
    assert!(!text.contains('\u{21D2}'), "got {text:?}");
    assert_eq!(text.to_lowercase(), "a \u{279C} b");
}

/// #10630: a user rule replaces the built-in "-->" -> "→".
#[test]
fn user_autocorrect_rule_overrides_builtin_arrow() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"add": {"from": "-->", "to": "\u{279C}"}}));
    typ(&mut s, "a --> b");
    let text = s.doc.plain_text(StoryRef::Body);
    assert_eq!(text.to_lowercase(), "a \u{279C} b");
    assert!(!text.contains('\u{2192}'), "got {text:?}");
}

/// #10630: the inserted arrow keeps the surrounding character formatting.
#[test]
fn user_autocorrect_arrow_keeps_surrounding_char_props() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"add": {"from": "==>", "to": "\u{279C}"}}));
    // A font and size other than the defaults, so a replacement inserted with default
    // formatting would show.
    run(&mut s, "format.font", json!({"name": "Courier New"}));
    run(&mut s, "format.size", json!({"size": 18.0}));
    typ(&mut s, "a ==> b");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    // props_of_char takes byte offsets.
    let byte_of = |ch: char| p.text.char_indices().find(|&(_, c)| c == ch).map(|(i, _)| i);
    let arrow = byte_of('\u{279C}').expect("arrow inserted");
    let b = byte_of('b').expect("b typed");
    assert_eq!(p.props_of_char(arrow).font.as_deref(), Some("Courier New"));
    assert_eq!(p.props_of_char(arrow).size, Some(18.0));
    assert_eq!(p.props_of_char(arrow), p.props_of_char(0));
    assert_eq!(p.props_of_char(arrow), p.props_of_char(b));
}

/// #835: the English replacement list applies only to English text. Polish "i" ("and") stays
/// lowercase; symbols still change; English and untagged text still get "I".
#[test]
fn autocorrect_replacement_list_follows_the_texts_language() {
    // Polish as the document's default language.
    let mut s = s();
    run(&mut s, "review.language", json!({"lang": "pl-PL", "default": true}));
    typ(&mut s, "Ala i kot. kawa i herbata teh (c) ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ala i kot. Kawa i herbata teh © ");
    // Polish on the run only: the word's own language counts.
    let mut s = self::s();
    typ(&mut s, "Ala");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "review.language", json!({"lang": "pl-PL"}));
    run(&mut s, "caret.docEnd", json!({}));
    typ(&mut s, " i kot ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ala i kot ");
    // English (any region) and untagged text (the default proofing language is English).
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "en-GB", "default": true}));
    typ(&mut s, "so i think teh end ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I think the end ");
    let s = typed("so i think teh end ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I think the end ");
    // A Polish interface: a new document is Polish by its default language, and text with no
    // language at all (a .docx without `w:lang`) follows the editing language too.
    let mut s = self::s();
    s.set_editing_language(Some("pl-PL"));
    typ(&mut s, "Ala i kot ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ala i kot ", "document default from the editing language");
    let mut s = self::s();
    s.set_editing_language(Some("pl-PL"));
    Arc::make_mut(&mut s.doc.styles).default_chr.lang = None;
    typ(&mut s, "Ala i kot ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ala i kot ", "untagged text in the editing language");
    // `eng` is English too, as for proofing.
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "eng", "default": true}));
    typ(&mut s, "so i think ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I think ");
}

#[test]
fn autocorrect_options_change_what_typing_does() {
    let mut s = s();
    // A user entry, a deleted built-in entry, an added exception; names of days.
    run(&mut s, "tools.autocorrect", json!({"add": {"from": "wc", "to": "WordCraft"}}));
    run(&mut s, "tools.autocorrect", json!({"delete": "teh"}));
    run(&mut s, "tools.autocorrect", json!({"addException": "approx."}));
    typ(&mut s, "wc ships on monday. teh end is approx. three weeks ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "WordCraft ships on Monday. Teh end is approx. three weeks ");
    // AutoFormat options off: straight quotes, no dashes, no list; sentences not capitalised.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"smartQuotes": false, "dashes": false, "bullets": false, "capSentences": false, "capDays": false}));
    typ(&mut s, "* \"hi\" a -- b sunday ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "* \"hi\" a -- b sunday ");
    assert_eq!(paras(&s)[0].1, None);
}

#[test]
fn enter_finishes_a_word_for_autocorrect() {
    let s = typed("hello\nteh end\n");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello\nThe end\n");
}

/// A word after a no-break space or an ideographic space is corrected as after a plain space:
/// replacements, sentence capitals, ordinals and links.
#[test]
fn autocorrect_finds_the_word_after_a_wide_space() {
    let s = typed("a\u{a0}teh x\u{3000}teh ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "a\u{a0}the x\u{3000}the ");
    // A narrow no-break space and a figure space too.
    let s = typed("a\u{202f}teh x\u{2007}teh ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "a\u{202f}the x\u{2007}the ");
    let s = typed("end.\u{a0}hello end.\u{3000}world ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "End.\u{a0}Hello end.\u{3000}World ");
    let s = typed("the\u{a0}1st and\u{3000}22nd ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let sup = |t: &str| p.props_of_char(p.text.find(t).unwrap() + t.len() - 2).vert_align == Some(VertAlign::Superscript);
    assert!(sup("1st") && sup("22nd"));
    let s = typed("see\u{a0}https://example.org/log, and\u{3000}https://example.net/day, then ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let link = |t: &str| p.props_of_char(p.text.find(t).unwrap()).link.clone();
    assert_eq!(link("https://example.org").as_deref(), Some("https://example.org/log"));
    assert_eq!(link("https://example.net").as_deref(), Some("https://example.net/day"));
}

#[test]
fn ordinals_become_superscript() {
    let s = typed("the 1st and 22nd and 13th but not 1th ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let sup = |t: &str| {
        let i = p.text.find(t).unwrap() + t.len() - 2;
        p.props_of_char(i).vert_align == Some(VertAlign::Superscript)
    };
    assert!(sup("1st") && sup("22nd") && sup("13th"));
    assert!(!sup("1th"));
}

#[test]
fn bold_and_italic_marks_become_formatting() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true, "capSentences": false}));
    typ(&mut s, "say *very* nice, _quite_ good *two words*. ok\n*end*\nnext");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "say very nice, quite good two words. ok\nend\nnext");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let at = |t: &str| p.props_of_char(p.text.find(t).unwrap());
    assert_eq!((at("very").bold, at("very").italic), (Some(true), None));
    assert_eq!((at("quite").italic, at("quite").bold), (Some(true), None));
    // Complex-script text (Arabic, Hebrew) takes the formatting too.
    assert_eq!((at("very").bold_cs, at("quite").italic_cs), (Some(true), Some(true)));
    assert_eq!(at("two").bold, Some(true));
    assert_eq!(at("words").bold, Some(true));
    for plain in ["say", " nice", ", ", " good", ". ok"] {
        assert_eq!((at(plain).bold, at(plain).italic), (None, None), "{plain:?}");
    }
    // Enter finishes the marked word too, and the next paragraph is not bold.
    let p = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!((p.props_of_char(0).bold, p.mark.bold), (Some(true), None));
    let p = s.doc.para_at(&Pos::body(2, 0)).unwrap();
    assert_eq!((p.props_of_char(0).bold, p.mark.bold), (None, None));
    // With Track Changes on, the paragraph marks carry the same revisions as for unmarked text.
    let marks = |keys: &str| {
        let mut s = self::s();
        run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        typ(&mut s, keys);
        s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| (p.mark.ins.is_some(), p.mark.del.is_some())).collect::<Vec<_>>()
    };
    assert_eq!(marks("x *end*\n"), marks("x end\n"));
    // After a no-break space too.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "a\u{a0}*word* ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "a\u{a0}word ");
    // A red word between plain marks: the next paragraph takes the closing mark's formatting.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "*");
    run(&mut s, "format.color", json!({"color": "FF0000"}));
    typ(&mut s, "red");
    run(&mut s, "format.color", json!({"color": "auto"}));
    typ(&mut s, "*\nnext");
    let red = s.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char(0).color;
    let p = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert!(red.is_some());
    assert_ne!(p.mark.color, red);
    assert_ne!(p.props_of_char(0).color, red);
    // A heading's next style starts afresh after Enter, as without the marks.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "format.bold", json!({}));
    typ(&mut s, "*title*\n");
    let p = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!((p.props.style.as_deref(), p.mark.bold), (Some("Normal"), None));
    // Marks typed before Track Changes was turned on stay: removing them would not be tracked.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "x *end*");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, " ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X *end* ");
    // Marks the same author typed with Track Changes on are converted.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "x *end* ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X end ");
    // Marks another author inserted stay.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "file.setAuthor", json!({"name": "Ana"}));
    typ(&mut s, "x *end*");
    run(&mut s, "file.setAuthor", json!({"name": "Ben"}));
    typ(&mut s, " ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X *end* ");
    // Undo right after brings the marks back.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "a *b* ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A b ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A *b* ");
    // After Enter, Undo brings the marks back and the Enter stays.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "a *b*\n");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A b\n");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A *b*\n");
}

#[test]
fn autocorrect_goes_on_after_bold_and_italic_marks() {
    // After a space or punctuation, the word without its marks is replaced and capitalized.
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true, "add": {"from": "wc", "to": "WordCraft"}}));
    typ(&mut s, "*teh* end. _wc_.");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The end. WordCraft.");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let at = |t: &str| p.props_of_char(p.text.find(t).unwrap()).clone();
    assert_eq!((at("The").bold, at("WordCraft").italic, at(" end").bold), (Some(true), Some(true), None));
    // One Undo brings the marks back as typed.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The end. _wc_.");
    // A marked web address becomes a link, and the text typed after it is neither bold nor italic.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "see *www.example.org* and _www.example.com_ next ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let at = |t: &str| p.props_of_char(p.text.find(t).unwrap()).clone();
    assert_eq!((at("www.example.org").bold, at("www.example.org").link.is_some()), (Some(true), true));
    assert_eq!((at("www.example.com").italic, at("www.example.com").link.is_some()), (Some(true), true));
    for plain in [" and", " next"] {
        assert_eq!((at(plain).bold, at(plain).italic, at(plain).link.is_some()), (None, None, false), "{plain:?}");
    }
    // After Enter too; a longer replacement moves the Enter with it, and Undo keeps the Enter.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true, "add": {"from": "wc", "to": "WordCraft"}}));
    typ(&mut s, "*teh*\nok. *wc*\nnext");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The\nOk. WordCraft\nnext");
    let p = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!(p.props_of_char(p.text.find("WordCraft").unwrap()).bold, Some(true));
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "*teh*\n");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "*teh*\n");
    // In a span of several words, the first word is replaced and capitalized as it is typed.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "*teh end* and _teh rest_ ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The end and the rest ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let at = |t: &str| p.props_of_char(p.text.find(t).unwrap()).clone();
    assert_eq!((at("The end").bold, at("the rest").italic, at(" and").bold), (Some(true), Some(true), None));
}

#[test]
fn bold_and_italic_marks_stay_as_typed_unless_they_enclose_words() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true, "capSentences": false}));
    let keys = "2*3* file_name_ * x* *x * ** __ *?!* _-_ ";
    typ(&mut s, keys);
    assert_eq!(s.doc.plain_text(StoryRef::Body), keys);
    // Marks stay while formatting is limited to the document's styles.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    run(&mut s, "review.restrict", json!({"mode": "none", "formatting": true}));
    typ(&mut s, "*word* ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "*word* ");
    // Marks around an object (here a check box content control) stay.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"boldItalic": true}));
    typ(&mut s, "x *");
    run(&mut s, "developer.checkBox", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    typ(&mut s, "* ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text.matches('*').count(), 2, "{:?}", p.text);
    // Off by default.
    let s = typed("*bold* _italic_ ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "*bold* _italic_ ");
}

#[test]
fn web_addresses_become_links() {
    let mut s = typed("see https://example.org/log, then ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let at = p.text.find("https").unwrap();
    assert_eq!(p.props_of_char(at).link.as_deref(), Some("https://example.org/log"));
    assert_eq!(p.props_of_char(p.text.find(',').unwrap()).link, None, "trailing comma stays outside");
    typ(&mut s, "more");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.props_of_char(p.text.find("more").unwrap()).link, None);
}

#[test]
fn dashes() {
    let s = typed("a -- b and c - d and e--f and café--g ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A – b and c – d and e—f and café—g ");
}

/// #2036: a dash AutoFormat makes right after a symbol is text, not the symbol's font.
#[test]
fn a_dash_after_a_symbol_is_not_in_the_symbol_font() {
    let mut s = s();
    typ(&mut s, "e");
    run(&mut s, "insert.symbol", json!({"char": "\u{F0FC}", "font": "Wingdings"}));
    typ(&mut s, "--f ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let dash = p.text.find('\u{2014}').expect("em dash");
    assert_eq!(p.props_of_char(dash).sym_font, None);
}

/// #2036: the en dashes of "x -- y" and "x - y" after a symbol (and its symbol-font space) are
/// text, not the symbol's font.
#[test]
fn en_dashes_after_a_symbol_are_not_in_the_symbol_font() {
    for keys in ["-- f ", "- f "] {
        let mut s = s();
        typ(&mut s, "e");
        run(&mut s, "insert.symbol", json!({"char": "\u{F0FC} ", "font": "Wingdings"}));
        typ(&mut s, keys);
        let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
        let dash = p.text.find('\u{2013}').unwrap_or_else(|| panic!("en dash for {keys:?}: {:?}", p.text));
        assert_eq!(p.props_of_char(dash).sym_font, None, "{keys:?}");
    }
}

/// #2036: an AutoCorrect replacement of a word that starts with a symbol-font character is text.
#[test]
fn an_autocorrect_replacement_of_a_symbol_word_is_not_in_the_symbol_font() {
    let mut s = s();
    run(&mut s, "insert.symbol", json!({"char": "(", "font": "Symbol"}));
    typ(&mut s, "c) ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let c = p.text.find('\u{A9}').unwrap_or_else(|| panic!("(c) → ©: {:?}", p.text));
    assert_eq!(p.props_of_char(c).sym_font, None);
}

/// #2036: a letter AutoCorrect capitalises after a symbol-font character is text, not the symbol's font.
#[test]
fn a_capitalised_word_after_a_symbol_is_not_in_the_symbol_font() {
    let mut s = s();
    run(&mut s, "insert.symbol", json!({"char": "m", "font": "Wingdings"}));
    typ(&mut s, "onday ");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    let m = p.text.find('M').unwrap_or_else(|| panic!("monday → Monday: {:?}", p.text));
    assert_eq!(p.props_of_char(m).sym_font, None);
}

/// Whether every character of the body paragraph `i` is marked deleted.
fn all_deleted(s: &Session, i: usize, text: &str) -> bool {
    s.doc.para_at(&Pos::body(i, 0)).is_some_and(|p| p.text == text && p.run_ranges().all(|(_, c)| c.del.is_some()))
}

#[test]
fn a_tracked_border_line_is_a_deletion_and_a_formatting_change() {
    let bottom = |s: &Session, i| s.doc.para_at(&Pos::body(i, 0)).and_then(|p| p.props.borders).and_then(|b| b.bottom);
    let tracked = |s: &Session, i| s.doc.para_at(&Pos::body(i, 0)).is_some_and(|p| p.props.fmt_change.is_some());
    // Characters that were there before Track Changes was turned on are marked deleted.
    let mut s = typed("Above\n---");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\n");
    assert!(bottom(&s, 0).is_some() && tracked(&s, 0));
    assert!(all_deleted(&s, 1, "---"), "{:?}", paras(&s));
    // Enter again after the deleted characters is a plain Enter.
    typ(&mut s, "\n");
    assert_eq!(texts(&s), ["above", "---", ""]);
    assert_eq!(s.sel.focus, Pos::body(2, 0));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(texts(&s), ["above", "---"]);
    assert!(bottom(&s, 0).is_none());
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(texts(&s), ["above", ""]);
    assert!(bottom(&s, 0).is_some());
    // At the top of the document the border goes on the characters' paragraph, and typing
    // continues in a new one.
    let mut s = typed("---");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\nText");
    assert!(bottom(&s, 0).is_some() && tracked(&s, 0));
    assert!(all_deleted(&s, 0, "---"), "{:?}", paras(&s));
    assert_eq!(texts(&s)[1], "text");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(texts(&s), ["---"]);
    assert!(bottom(&s, 0).is_none());
    // Typed with Track Changes on, the characters go and the border is still a change.
    let mut s = typed("");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "---\n");
    assert_eq!(texts(&s), ["", ""]);
    assert!(bottom(&s, 0).is_some() && tracked(&s, 0));
    run(&mut s, "review.rejectAll", json!({}));
    assert!(bottom(&s, 0).is_none());
}

#[test]
fn a_tracked_border_line_at_the_top_supersedes_another_authors_formatting() {
    use wordcraft_doc::props::Align;
    // Ana centers the characters' paragraph; Ben's Enter gives it the border. The formatting
    // change is Ben's and holds Ana's centered paragraph without a border.
    let mut s = typed("---");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    run(&mut s, "para.align", json!({"value": "center"}));
    s.author = "Ben".into();
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert!(p.props.borders.and_then(|b| b.bottom).is_some());
    let ch = p.props.fmt_change.as_deref();
    let author = ch.and_then(|c| s.doc.revisions.get(c.rev as usize)).map(|r| r.author.as_str());
    assert_eq!(author, Some("Ben"), "{:?}", s.doc.revisions);
    assert_eq!(ch.map(|c| (c.old.align, c.old.borders.and_then(|b| b.bottom).is_some())), Some((Some(Align::Center), false)));
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.props.align, p.props.borders.and_then(|b| b.bottom).is_some()), (Some(Align::Center), false));
}

#[test]
fn a_tracked_table_line_keeps_its_characters_as_a_deletion() {
    let mut s = typed("+--+------+");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\nA");
    let Some(wordcraft_doc::Block::Table(t)) = s.doc.body.first().map(|b| &**b) else { panic!("no table: {:?}", paras(&s)) };
    assert_eq!(t.rows[0].cells[0].blocks[0].as_para().map(|p| p.text.as_str()), Some("A"), "the caret is in the first cell");
    assert!(all_deleted(&s, 1, "+--+------+"), "{:?}", paras(&s));
    // Enter after the deleted characters makes no second table.
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 11}}));
    typ(&mut s, "\n");
    assert_eq!(s.doc.body.iter().filter(|b| b.as_para().is_none()).count(), 1, "{:?}", paras(&s));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "review.rejectAll", json!({}));
    assert!(s.doc.body.get(1).and_then(|b| b.as_para()).is_some_and(|p| p.text == "+--+------+"));
    // The table was inserted untracked, so Reject All keeps it before the characters.
    assert_eq!(s.doc.body.len(), 2, "{:?}", paras(&s));
    assert!(matches!(s.doc.body.first().map(|b| &**b), Some(wordcraft_doc::Block::Table(_))));
}

#[test]
fn a_border_line_at_the_top_with_formatting_markup_off_is_not_a_formatting_change() {
    // Track Changes on with formatting left out of the markup: the characters are still marked
    // deleted, the border is not a formatting change, and Reject All keeps it.
    let mut s = typed("---");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.prefs.markup.track_formatting = false;
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert!(p.props.borders.and_then(|b| b.bottom).is_some());
    assert!(p.props.fmt_change.is_none(), "{:?}", p.props.fmt_change);
    assert!(all_deleted(&s, 0, "---"), "{:?}", paras(&s));
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!(p.text, "---");
    assert!(p.props.borders.and_then(|b| b.bottom).is_some());
}

#[test]
fn a_border_line_at_the_top_keeps_the_authors_own_earlier_formatting_change() {
    // Ana centers the characters' paragraph, then her Enter gives it the border: the paragraph
    // keeps Ana's one formatting change, which holds the paragraph from before both.
    let mut s = typed("---");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    run(&mut s, "para.align", json!({"value": "center"}));
    let rev = s.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props.fmt_change.as_deref()).map(|c| c.rev);
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert!(p.props.borders.and_then(|b| b.bottom).is_some());
    let ch = p.props.fmt_change.as_deref();
    assert_eq!(ch.map(|c| c.rev), rev);
    assert_eq!(ch.map(|c| (c.old.align, c.old.borders.and_then(|b| b.bottom).is_some())), Some((None, false)));
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.align, p.props.borders.and_then(|b| b.bottom).is_some()), ("---", None, false));
}

#[test]
fn a_border_line_the_content_control_locks_refuse_to_delete_stays_as_backspace_leaves_it() {
    // "---" inside an editable rich text control that sits in one locked against editing:
    // Backspace can't delete its characters, so Enter is refused too, untracked, and the line
    // stays as it is.
    let mut s = Session::new(wordcraft_doc::Document::from_text("A\nB\n---\nC\nD"));
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(4, 1) };
    run(&mut s, "developer.richText", json!({"tag": "outer"}));
    s.sel = crate::Selection { anchor: Pos::body(1, 0), focus: Pos::body(3, 1) };
    run(&mut s, "developer.richText", json!({"tag": "inner"}));
    run(&mut s, "developer.properties", json!({"control": "outer", "lockEdit": true}));
    let before = s.doc.clone();
    for key in ["text.backspace", "text.newParagraph"] {
        s.sel = crate::Selection::caret(Pos::body(2, 3));
        assert!(s.run(key, &json!({})).is_err(), "{key}");
        assert_eq!(s.doc, before, "{key}");
    }
    assert!(s.doc.para_at(&Pos::body(2, 0)).is_some_and(|p| p.text == "---" && p.props.borders.is_none()));
}

#[test]
fn border_line_autoformat() {
    let s = typed("Above\n---\nBelow");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Above\nBelow");
    let b = s.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props.borders).and_then(|b| b.bottom).unwrap();
    assert_eq!(b.style, BorderStyle::Single);
    assert!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.borders.is_none());
    for (keys, style) in [("===", BorderStyle::Double), ("***", BorderStyle::Dotted), ("___", BorderStyle::Thick)] {
        let s = typed(&format!("x\n{keys}\n"));
        let b = s.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props.borders).and_then(|b| b.bottom);
        assert_eq!(b.map(|b| b.style), Some(style), "{keys}");
    }
    // At the top of the document the line goes under that paragraph and typing continues below.
    let s = typed("---\nText");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\nText");
    assert!(s.doc.para_at(&Pos::body(0, 0)).and_then(|p| p.props.borders).is_some());
    assert!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.borders.is_none());
}

#[test]
fn undo_right_after_a_border_line_brings_the_characters_back() {
    let mut s = typed("Above\n---\n");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Above\n");
    run(&mut s, "edit.undo", json!({}));
    // The AutoFormat is undone on its own: the characters are back, the Enter stays.
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Above\n---\n");
    assert!(s.doc.body.iter().filter_map(|b| b.as_para()).all(|p| p.props.borders.is_none()));
    assert_eq!(s.sel.focus, Pos::body(2, 0));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Above\n---");
}

/// The first paragraph's (left, first-line) indents as set on the paragraph itself.
fn indents(s: &Session) -> (Option<f32>, Option<f32>) {
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    (p.props.indent_left, p.props.indent_first)
}

#[test]
fn tab_and_backspace_at_a_paragraph_start_set_its_indents() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, "Some text");
    run(&mut s, "caret.docStart", json!({}));
    // The first Tab indents the first line, the next one the whole paragraph.
    typ(&mut s, "\t");
    assert_eq!(indents(&s), (None, Some(36.0)));
    typ(&mut s, "\t");
    assert_eq!(indents(&s), (Some(36.0), Some(36.0)));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Some text");
    // Backspace takes the first-line indent back, then the left indent, and stops there.
    typ(&mut s, "\u{8}");
    assert_eq!(indents(&s), (Some(36.0), Some(0.0)));
    typ(&mut s, "\u{8}\u{8}");
    assert_eq!(indents(&s), (Some(0.0), Some(0.0)));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Some text");
    // Each Tab is one undo step.
    typ(&mut s, "\t");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(indents(&s), (Some(0.0), Some(0.0)));
    // A left indent in characters goes back one tab stop too, instead of the paragraphs joining:
    // six characters of 11 or 12 points are 66 or 72 points, two tab stops.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, "One\nTwo");
    let second = Pos::body(1, 0);
    s.doc.para_mut(StoryRef::Body, &second.path).unwrap().props.indent_left_chars = Some(6.0);
    s.sel = crate::Selection::caret(second.clone());
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One\nTwo");
    let p = s.doc.para_at(&second).unwrap();
    assert_eq!((p.props.indent_left, p.props.indent_left_chars), (Some(36.0), Some(0.0)));
    // With formatting limited to the document's styles the option is off: Tab types a tab
    // character at the start of the first line and of a later one, and Backspace at the start
    // keeps the paragraph's left indent.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, "One");
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "Two");
    run(&mut s, "review.restrict", json!({"mode": "none", "formatting": true}));
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\t");
    run(&mut s, "caret.docStart", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\tOne\n\tTwo");
    assert_eq!(indents(&s), (None, None));
    s.doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().props.indent_left = Some(36.0);
    typ(&mut s, "\u{8}\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One\n\tTwo");
    assert_eq!(indents(&s), (Some(36.0), None));
    // An empty paragraph takes a tab character.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, "\tText");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\tText");
    assert_eq!(indents(&s), (None, None));
    // At the start of a list item numbered by its style, Tab types a tab character, as with the
    // option off.
    let mut s = style_inherited_list(wordcraft_doc::numbering::ListKind::Numbered, false);
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    run(&mut s, "caret.docStart", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\tAlpha\nBeta");
    assert_eq!(indents(&s), (None, None));
    // With the option off (the default), Tab types a tab character.
    let mut s = self::s();
    typ(&mut s, "Some text");
    run(&mut s, "caret.docStart", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\tSome text");
    assert_eq!(indents(&s), (None, None));
}

#[test]
fn tab_before_a_later_line_of_a_paragraph_indents_the_whole_paragraph() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, &"Words that run on past the end of one line. ".repeat(6));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.down", json!({}));
    run(&mut s, "caret.home", json!({}));
    assert!(s.sel.focus.off > 0, "the caret is on the second line");
    typ(&mut s, "\t");
    assert_eq!(indents(&s), (Some(36.0), None));
    assert!(!s.doc.plain_text(StoryRef::Body).contains('\t'));
    // After a line break too; inside a line Tab still types a tab character.
    let mut s = self::s();
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    typ(&mut s, "One");
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "Two");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\t");
    assert_eq!(indents(&s), (Some(36.0), None));
    run(&mut s, "caret.right", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One\nT\two");
    // Before a later line of a list item numbered by its style, Tab takes it down a level, as
    // for a list item numbered directly.
    let mut s = style_inherited_list(wordcraft_doc::numbering::ListKind::Numbered, false);
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.end", json!({}));
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "More");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\t");
    assert!(!s.doc.plain_text(StoryRef::Body).contains('\t'));
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.props.numbering.map(|n| n.level), Some(1));
    assert_eq!(indents(&s), (None, None));
    // A list level past the last one, from a style or set directly, goes to the last level.
    let mut s = style_inherited_list(wordcraft_doc::numbering::ListKind::Numbered, false);
    let style = Arc::make_mut(&mut s.doc.styles).styles.iter_mut().find(|x| x.id == "ListBase").unwrap();
    style.para.numbering = style.para.numbering.map(|n| wordcraft_doc::props::NumRef { level: u8::MAX, ..n });
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.end", json!({}));
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "More");
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.map(|n| n.level), Some(8));
    let num = s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.unwrap().num;
    s.doc.para_mut(StoryRef::Body, &Pos::body(1, 0).path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: u8::MAX });
    s.sel = crate::Selection::caret(Pos::body(1, 0));
    typ(&mut s, "\t");
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props.numbering.map(|n| n.level), Some(8));
    s.doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: u8::MAX });
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.down", json!({}));
    run(&mut s, "caret.home", json!({}));
    assert_eq!((s.sel.focus.path.clone(), s.sel.focus.off), (Pos::body(0, 0).path, 6), "the caret is before \"More\"");
    typ(&mut s, "\t");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.map(|n| n.level), Some(8));
    s.doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: u8::MAX });
    run(&mut s, "outline.demote", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.map(|n| n.level), Some(8));
}

#[test]
fn with_tab_indents_on_tab_in_a_table_cell_moves_to_the_next_cell() {
    let mut s = typed("+--+--+\nA");
    run(&mut s, "tools.autocorrect", json!({"tabIndent": true}));
    run(&mut s, "caret.home", json!({}));
    typ(&mut s, "\t");
    assert_eq!(s.sel.focus.path.cell().map(|(_, r, c)| (r, c)), Some((0, 1)));
    let Some(wordcraft_doc::Block::Table(t)) = s.doc.body.first().map(|b| &**b) else { panic!("no table: {:?}", paras(&s)) };
    let a = t.rows[0].cells[0].blocks[0].as_para().unwrap();
    assert_eq!((a.text.as_str(), a.props.indent_left, a.props.indent_first), ("A", None, None));
}

#[test]
fn with_tab_indents_off_backspace_before_an_indented_paragraph_joins_it() {
    // The paragraph's own left indent, in points or in characters, doesn't stop the join.
    for chars in [false, true] {
        let mut s = typed("One\nTwo");
        let second = Pos::body(1, 0);
        let p = s.doc.para_mut(StoryRef::Body, &second.path).unwrap();
        if chars {
            p.props.indent_left_chars = Some(6.0);
        } else {
            p.props.indent_left = Some(36.0);
        }
        s.sel = crate::Selection::caret(second);
        typ(&mut s, "\u{8}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "OneTwo", "indent in characters: {chars}");
    }
}

#[test]
fn plus_and_hyphen_line_becomes_a_table() {
    let mut s = typed("+--+------+\nA");
    let Some(wordcraft_doc::Block::Table(t)) = s.doc.body.first().map(|b| &**b) else { panic!("no table: {:?}", paras(&s)) };
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.grid.len(), 2);
    assert!((t.grid[1] / t.grid[0] - 3.0).abs() < 0.01, "widths follow the hyphens: {:?}", t.grid);
    assert_eq!(t.rows[0].cells[0].blocks[0].as_para().map(|p| p.text.as_str()), Some("A"), "the caret is in the first cell");
    assert!(s.doc.body.get(1).and_then(|b| b.as_para()).is_some_and(|p| p.is_empty()), "a paragraph follows the table");
    // Undo right after brings the typed characters back, the Enter stays.
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "+--+------+\n");
    assert!(s.doc.body.iter().all(|b| b.as_para().is_some()));
    // Not a table: text around it, or more columns than a table can hold.
    let s = typed("x +--+--+\n");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X +--+--+\n");
    let s = typed(&format!("+{}\n", "-+".repeat(64)));
    assert!(s.doc.body.iter().all(|b| b.as_para().is_some()));
}

/// Body paragraphs as (text, paragraph style).
fn styled(s: &Session) -> Vec<(String, Option<String>)> {
    s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| (p.text.clone(), p.props.style.clone())).collect()
}

fn with_heading_styles(keys: &str) -> Session {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"headingStyles": true}));
    typ(&mut s, keys);
    s
}

#[test]
fn two_enters_after_a_short_line_make_it_a_heading() {
    let h = |t: &str, st: Option<&str>| (t.to_string(), st.map(str::to_string));
    // No tab: Heading 1; one or two tabs: Heading 2 or 3, without the tabs. Typing goes on in
    // the paragraph after the heading.
    for (keys, style) in [("Introduction\n\nText", "Heading1"), ("\tOur methods\n\nText", "Heading2"), ("\t\tStep 2\n\nText", "Heading3")] {
        let s = with_heading_styles(keys);
        let text = keys.trim_start_matches('\t').split('\n').next().unwrap_or_default();
        assert_eq!(styled(&s), [h(text, Some(style)), h("Text", None)], "{keys:?}");
    }
    // Five words is the most; one Enter only ends the line.
    let s = with_heading_styles("One two three four five\n\n");
    assert_eq!(s.doc.body.first().and_then(|b| b.as_para()).and_then(|p| p.props.style.as_deref()), Some("Heading1"));
    assert_eq!(styled(&with_heading_styles("Introduction\nText")), [h("Introduction", None), h("Text", None)]);
}

#[test]
fn a_line_that_is_not_a_short_line_of_body_text_stays_as_it_is() {
    // Not a heading: six words, a closing punctuation mark, three tabs, a list item, a style.
    for keys in ["One two three four five six\n\n", "Dear Sir,\n\n", "Is it?\n\n", "\t\t\tDeep\n\n", "* Item\n\n"] {
        let s = with_heading_styles(keys);
        assert!(
            s.doc.body.iter().filter_map(|b| b.as_para()).all(|p| p.props.style.as_deref().is_none_or(|st| !st.starts_with("Heading"))),
            "{keys:?}: {:?}",
            styled(&s)
        );
    }
    let mut q = self::s();
    run(&mut q, "tools.autocorrect", json!({"headingStyles": true}));
    run(&mut q, "para.style", json!({"style": "Quote"}));
    typ(&mut q, "Quoted\n\n");
    assert_eq!(q.doc.body.first().and_then(|b| b.as_para()).and_then(|p| p.props.style.as_deref()), Some("Quote"));
    // A list item numbered by the Normal style is not body text either.
    let mut q = self::s();
    run(&mut q, "tools.autocorrect", json!({"headingStyles": true}));
    let num = Arc::make_mut(&mut q.doc.numbering).try_add_list(wordcraft_doc::ListKind::Bullet).unwrap();
    if let Some(normal) = Arc::make_mut(&mut q.doc.styles).get_mut("Normal") {
        normal.para.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
    }
    typ(&mut q, "Item\n\n");
    assert!(styled(&q).iter().all(|(_, st)| st.as_deref().is_none_or(|st| !st.starts_with("Heading"))), "{:?}", styled(&q));
    // A line with an outline level stays; the body-text level (9 and above) is no outline level.
    for (level, style) in [(0, None), (8, None), (9, Some("Heading1")), (u8::MAX, Some("Heading1"))] {
        let mut q = with_heading_styles("Title\n");
        q.doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().props.outline_level = Some(level);
        typ(&mut q, "\n");
        assert_eq!(styled(&q).first().and_then(|(_, st)| st.as_deref()), style, "outline level {level}");
    }
}

#[test]
fn built_in_heading_styles_are_off_by_default() {
    let s = typed("Introduction\n\n");
    let h = |t: &str| (t.to_string(), None);
    assert_eq!(styled(&s), [h("Introduction"), h(""), h("")]);
}

#[test]
fn undo_right_after_a_heading_autoformat_keeps_the_enter() {
    let mut s = with_heading_styles("\tMethods\n\n");
    assert_eq!(styled(&s), [("Methods".to_string(), Some("Heading2".to_string())), (String::new(), None)]);
    assert_eq!(s.sel.focus, Pos::body(1, 0));
    run(&mut s, "edit.undo", json!({}));
    // The AutoFormat is undone on its own: the tab and Normal text are back, the Enter stays.
    assert_eq!(s.doc.plain_text(StoryRef::Body), "\tMethods\n\n");
    assert!(styled(&s).iter().all(|(_, st)| st.is_none()));
    assert_eq!(s.sel.focus, Pos::body(2, 0));
}

#[test]
fn a_tracked_heading_autoformat_can_be_rejected() {
    // Enter in the empty paragraph turns a zero-tab line into Heading 1.
    let mut s = with_heading_styles("Title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref()), ("Title", Some("Heading1")));
    let ch = p.props.fmt_change.as_deref();
    assert_eq!(ch.and_then(|c| s.doc.revisions.get(c.rev as usize)).map(|r| r.author.as_str()), Some("Ana"));
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(styled(&s).first(), Some(&("Title".to_string(), None)));

    // With Track Changes on, the tab is marked deleted and the style change is a formatting
    // revision, so Reject All brings the line back as it was.
    let mut s = with_heading_styles("\tMethods\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref()), ("\tMethods", Some("Heading2")));
    assert!(p.run_ranges().any(|(r, c)| r.start == 0 && c.del.is_some()), "the tab is marked deleted");
    assert!(p.props.fmt_change.is_some(), "the style change is tracked");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(styled(&s).first(), Some(&("\tMethods".to_string(), None)));
    // A tab this author inserted is removed outright, and the style change is still tracked.
    let mut s = with_heading_styles("Title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    typ(&mut s, "\t");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref()), ("Title", Some("Heading2")));
    assert!(p.props.fmt_change.is_some(), "the style change is tracked");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(styled(&s).first(), Some(&("Title".to_string(), None)));
    // A line holding a tracked deletion is left alone.
    let mut s = with_heading_styles("Old title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 3}}));
    typ(&mut s, "\u{8}\u{8}\u{8}");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    assert!(styled(&s).iter().all(|(_, st)| st.is_none()), "{:?}", styled(&s));
}

#[test]
fn a_tracked_heading_autoformat_supersedes_another_authors_formatting() {
    use wordcraft_doc::props::Align;
    // Ana centers a zero-tab line; Ben's Enter makes it Heading 1.
    let mut s = with_heading_styles("Title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    run(&mut s, "para.align", json!({"value": "center"}));
    s.author = "Ben".into();
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref()), ("Title", Some("Heading1")));
    let ch = p.props.fmt_change.as_deref();
    assert_eq!(ch.and_then(|c| s.doc.revisions.get(c.rev as usize)).map(|r| r.author.as_str()), Some("Ben"));
    assert_eq!(ch.map(|c| (c.old.style.as_deref(), c.old.align)), Some((None, Some(Align::Center))));
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref(), p.props.align), ("Title", None, Some(Align::Center)));

    // Ana centers the line; Ben types a tab before it and makes it Heading 2. Ben's tab is
    // removed, and the heading's formatting change is Ben's, holding Ana's centered Normal line.
    let mut s = with_heading_styles("Title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    run(&mut s, "para.align", json!({"value": "center"}));
    s.author = "Ben".into();
    typ(&mut s, "\t");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref()), ("Title", Some("Heading2")));
    let ch = p.props.fmt_change.as_deref();
    let author = ch.and_then(|c| s.doc.revisions.get(c.rev as usize)).map(|r| r.author.as_str());
    assert_eq!(author, Some("Ben"), "{:?}", s.doc.revisions);
    assert_eq!(ch.map(|c| (c.old.style.as_deref(), c.old.align)), Some((None, Some(Align::Center))));
    // Rejecting it brings back Ana's centered Normal line.
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    assert_eq!((p.text.as_str(), p.props.style.as_deref(), p.props.align), ("Title", None, Some(Align::Center)));
    // The author's own earlier change keeps the formatting before it.
    let mut s = with_heading_styles("Title\n");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    s.author = "Ana".into();
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    run(&mut s, "para.align", json!({"value": "center"}));
    typ(&mut s, "\t");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    let p = s.doc.para_at(&Pos::body(0, 0)).cloned().unwrap_or_default();
    let ch = p.props.fmt_change.as_deref();
    assert_eq!(ch.and_then(|c| s.doc.revisions.get(c.rev as usize)).map(|r| r.author.as_str()), Some("Ana"));
    assert_eq!(ch.map(|c| c.old.style.as_deref()), Some(None));
    assert!(ch.is_some_and(|c| c.old.align != Some(Align::Center)), "{ch:?}");
}

#[test]
fn a_locked_heading_style_is_not_applied_as_you_type() {
    let mut s = s();
    run(&mut s, "tools.autocorrect", json!({"headingStyles": true}));
    run(&mut s, "review.restrict", json!({"mode": "none", "formatting": true, "lockedStyles": ["Heading1"]}));
    typ(&mut s, "Locked\n\n\tOpen\n\n");
    let st = styled(&s);
    assert_eq!(st.first(), Some(&("Locked".to_string(), None)), "{st:?}");
    assert!(st.contains(&("Open".to_string(), Some("Heading2".to_string()))), "{st:?}");
}

#[test]
fn enter_in_an_editable_region_after_a_protected_short_line_breaks_the_paragraph() {
    // Read only, with an editable region from the end of "Title" to the start of "End.": Enter
    // twice in the region breaks the paragraph and leaves the protected line Normal text, and a
    // border line typed there goes under the paragraph above it, inside the region.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Title\nX\nEnd."));
    run(&mut s, "tools.autocorrect", json!({"headingStyles": true}));
    s.sel = crate::Selection { anchor: Pos::body(0, 5), focus: Pos::body(2, 0) };
    run(&mut s, "review.restrict", json!({"exception": "add"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    run(&mut s, "select.text", json!({"text": "X"}));
    typ(&mut s, "\n\n");
    assert_eq!(s.doc.body.len(), 5, "{:?}", styled(&s));
    assert!(styled(&s).iter().all(|(_, st)| st.is_none()), "{:?}", styled(&s));
    typ(&mut s, "---\n");
    assert!(s.doc.para_at(&Pos::body(2, 0)).and_then(|p| p.props.borders).and_then(|b| b.bottom).is_some());
    assert_eq!(s.doc.plain_text(StoryRef::Body).replace(wordcraft_doc::para::OBJ, ""), "Title\n\n\n\nEnd.");
}

#[test]
fn arrow_bullets() {
    for (keys, bullet) in [("> ", "\u{27A2}"), ("-> ", "\u{2794}"), ("=> ", "\u{21E8}")] {
        let s = typed(&format!("{keys}item\nnext"));
        assert_eq!(paras(&s), vec![para("Item", Some(0)), para("next", Some(0))], "{keys}");
        assert_eq!(label_at(&s, 0), bullet, "{keys}");
    }
    // An arrow list doesn't join a plain bullet list.
    let s = typed("* a\n\n> b");
    assert_eq!(label_at(&s, 0), "\u{2022}");
    assert_eq!(label_at(&s, 1), "\u{27A2}");
}

#[test]
fn smileys_are_replaced_inside_words_too() {
    let s = typed("so ok:) sad:( meh:| :) fine:-) ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So ok\u{263A} sad\u{2639} meh\u{1F610} \u{263A} fine\u{263A} ");
}

#[test]
fn a_large_mixed_document_types_like_word() {
    // The corpus typed into Word and WordCraft side by side; the paragraph structure must match.
    let mut s = s();
    let prose = "The keeper's log runs to four hundred pages, and almost every one begins with the weather. ";
    typ(&mut s, &format!("Notes\n{}\n", prose.repeat(20)));
    typ(&mut s, "The supplies were:\n* Lamp oil, 1/2 barrel\nWicks of the 1st quality\n\tSpare chimneys\nSpare springs\n");
    run(&mut s, "text.backTab", json!({}));
    typ(&mut s, "Salt beef\n\nThe schedule:\n1. Signal the boat\nLower the stores\n\tCheck the net\n");
    run(&mut s, "text.backTab", json!({}));
    typ(&mut s, "Sign the manifest\n\n---\nIn March the storm broke -- and he slept.\n");
    typ(&mut s, "a. Inspect the glass\nReplace the seals\n\n");
    typ(&mut s, &format!("Afterword. teh keeper retired. {}\n* one more\nsecond\n\n\nFinal.", prose.repeat(10)));
    let got: Vec<(String, Option<u8>)> = paras(&s).into_iter().map(|(t, l, _)| (t.chars().take(24).collect(), l)).collect();
    let want: Vec<(&str, Option<u8>)> = vec![
        ("Notes", None),
        ("The keeper’s log runs to", None),
        ("The supplies were:", None),
        ("Lamp oil, ½ barrel", Some(0)),
        ("Wicks of the 1st quality", Some(0)),
        ("Spare chimneys", Some(1)),
        ("Spare springs", Some(1)),
        ("Salt beef", Some(0)),
        ("The schedule:", None),
        ("Signal the boat", Some(0)),
        ("Lower the stores", Some(0)),
        ("Check the net", Some(1)),
        ("Sign the manifest", Some(0)),
        ("In March the storm broke", None),
        ("Inspect the glass", Some(0)),
        ("Replace the seals", Some(0)),
        ("Afterword. The keeper re", None),
        ("One more", Some(0)),
        ("Second", Some(0)),
        ("", None),
        ("Final.", None),
    ];
    let want: Vec<(String, Option<u8>)> = want.into_iter().map(|(t, l)| (t.to_string(), l)).collect();
    assert_eq!(got, want);
    // Every non-list paragraph is Normal (no list indent left behind).
    for (t, l, lp) in paras(&s) {
        assert!(l.is_some() || !lp, "{t:?} still a List Paragraph");
    }
}

#[test]
fn enter_right_after_starting_a_list_cancels_it() {
    let s = typed("* \nPlain");
    assert_eq!(paras(&s), vec![para("Plain", None)]);
}

#[test]
fn shift_enter_stays_inside_the_list_item() {
    let mut s = typed("* line one");
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "cont\ntwo");
    assert_eq!(paras(&s), vec![para("Line one\ncont", Some(0)), para("two", Some(0))]);
}

/// Body paragraph texts, lower-cased (AutoCorrect may capitalise a sentence start).
fn texts(s: &Session) -> Vec<String> {
    paras(s).into_iter().map(|p| p.0.to_lowercase()).collect()
}

#[test]
fn tracked_enter_and_backspace_track_the_paragraph_mark() {
    // Issue #229: with Track Changes on, Enter inserts a tracked paragraph mark that Reject All
    // takes out again; Backspace over your own Enter removes it outright.
    let mut s = typed("one");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\ntwo");
    assert_eq!(texts(&s), ["one", "two"]);
    typ(&mut s, "\u{8}\u{8}\u{8}\u{8}");
    assert_eq!(texts(&s), ["one"]);
    typ(&mut s, "\n");
    assert_eq!(texts(&s), ["one", ""]);
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(texts(&s), ["one"]);
    // A break that was already there isn't removed: Backspace marks it deleted and moves before it.
    let mut s = typed("one\ntwo");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\u{8}");
    assert_eq!(texts(&s), ["one", "two"]);
    assert_eq!(s.sel.focus, Pos::body(0, 3));
    assert!(s.doc.para_at(&Pos::body(0, 0)).is_some_and(|p| p.mark.del.is_some()));
}

/// Linked text in each body paragraph, and whether its paragraph mark carries a link.
fn links(s: &Session) -> Vec<(String, bool)> {
    s.doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .map(|p| {
            let linked = p.run_ranges().filter(|(_, c)| c.link.is_some()).filter_map(|(r, _)| p.text.get(r)).collect();
            (linked, p.mark.link.is_some())
        })
        .collect()
}

#[test]
fn a_link_covers_only_its_own_text() {
    // Issue #413: linking a whole paragraph also linked its mark, so Enter carried the link into
    // the next paragraph and everything typed there (or hovered below it) became the link.
    let mut s = typed("hi\nhello");
    run(&mut s, "select.text", json!({"text": "hello"}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/"}));
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 5}}));
    typ(&mut s, "\nnext");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "\n");
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    typ(&mut s, "above");
    assert_eq!(texts(&s), ["hi", "above", "hello", "next"]);
    let unlinked = (String::new(), false);
    assert_eq!(links(&s), [unlinked.clone(), unlinked.clone(), ("Hello".into(), false), unlinked]);
}

#[test]
fn typing_at_either_end_of_a_link_is_not_linked() {
    // As in Word: a link typed in with Ctrl+K, then text typed after it, at its end later on,
    // at its start, or after Enter, stays outside the link; typing inside it extends it.
    let mut s = typed("see ");
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "site"}));
    typ(&mut s, " now");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 8}}));
    typ(&mut s, "!");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 4}}));
    typ(&mut s, "a ");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 8}}));
    typ(&mut s, "x");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 11}}));
    typ(&mut s, "\nmore");
    assert_eq!(texts(&s), ["see a sixte", "more! now"]);
    assert_eq!(links(&s), [("sixte".into(), false), (String::new(), false)]);
}

/// Plain text pasted inside a hyperlink follows that link in the current paragraph, but a
/// pasted paragraph break, like Enter, ends the link for the newly inserted text (#4560).
#[test]
fn plain_text_paste_does_not_extend_hyperlink_across_paragraphs() {
    for (command, params) in [
        ("edit.pasteText", json!({"text": "X\nY\nZ"})),
        ("edit.pasteSpecial", json!({"as": "text", "text": "X\nY\nZ"})),
        ("edit.paste", json!({"text": "X\nY\nZ"})),
    ] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("site tail\nfollowing"));
        run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)}));
        run(&mut s, "format.bold", json!({"value": true}));
        run(&mut s, "insert.link", json!({"url": "https://example.org/"}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 2)}));
        let before = s.doc.clone();
        run(&mut s, command, params);
        assert_eq!(s.doc.plain_text(StoryRef::Body), "siX\nY\nZte tail\nfollowing", "{command}");
        assert_eq!(links(&s), [("siX".into(), false), (String::new(), false), ("te".into(), false), (String::new(), false)], "{command}");
        // Destination character formatting survives the break even though the hyperlink does not.
        for block in [1, 2] {
            let p = s.doc.para_at(&Pos::body(block, 0)).unwrap();
            assert_eq!(p.props_of_char(0).bold, Some(true));
            assert_ne!(p.props_of_char(0).style.as_deref(), Some("Hyperlink"));
        }
        assert_eq!(s.sel.focus, Pos::body(2, 1));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
        assert_eq!(s.sel.focus, Pos::body(0, 2));
    }
}

#[test]
fn plain_text_paste_ends_a_pending_hyperlink_at_a_paragraph_break() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("site"));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 2)}));
    // Highlight is a character format that waits at the caret, including the link it is in.
    run(&mut s, "format.highlight", json!({"color": "yellow"}));
    assert!(s.caret_props().link.is_some());
    run(&mut s, "edit.pasteText", json!({"text": "X\nY"}));
    run(&mut s, "text.insert", json!({"text": "Z", "raw": true}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "siX\nYZte");
    assert_eq!(links(&s), [("siX".into(), false), ("te".into(), false)]);
    let p = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    for off in [0, 1] {
        assert_eq!(p.props_of_char(off).highlight, Some(wordcraft_doc::props::Highlight::Yellow));
    }
}

#[test]
fn a_link_on_a_selection_shows_the_text_to_display() {
    // Ctrl+K on selected text with a new Text to display: the selection is retyped with it and
    // linked, keeping its formatting; typing after it stays outside the link (as in Word).
    let mut s = typed("go see kiln now");
    run(&mut s, "select.text", json!({"text": "kiln"}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Oven"}));
    typ(&mut s, "!");
    assert_eq!(texts(&s), ["go see oven! now"]);
    assert_eq!(links(&s), [("Oven".into(), false)]);
    let p = s.doc.body.iter().find_map(|b| b.as_para()).unwrap();
    assert!(p.run_ranges().any(|(r, c)| &p.text[r] == "Oven" && c.bold == Some(true)), "the new text keeps the selection's formatting");
    // The same text, or text that can't stand in one line, leaves the selection as it is.
    run(&mut s, "select.text", json!({"text": "see"}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "see"}));
    run(&mut s, "select.text", json!({"text": "now"}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "two\nlines"}));
    assert_eq!(texts(&s), ["go see oven! now"]);
}

#[test]
fn a_new_selection_drops_the_formatting_left_after_a_link() {
    // A link leaves plain formatting for what is typed after it. A selection made next doesn't
    // take it: retyping that selection keeps its own formatting.
    let bold_run = |s: &Session, text: &str| {
        let p = s.doc.body.iter().find_map(|b| b.as_para()).unwrap();
        p.run_ranges().any(|(r, c)| &p.text[r] == text && c.bold == Some(true))
    };
    let mut s = typed("kiln");
    run(&mut s, "select.text", json!({"text": "kiln"}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Oven"}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Stove"}));
    assert!(bold_run(&s, "Stove"), "select.all");
    run(&mut s, "select.word", json!({}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Range"}));
    assert!(bold_run(&s, "Range"), "select.word");
    let anchor = serde_json::to_value(s.doc.start_of(s.sel.focus.story)).unwrap();
    let focus = serde_json::to_value(s.sel.focus.clone()).unwrap();
    run(&mut s, "select.range", json!({"anchor": anchor, "focus": focus}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Hob"}));
    assert!(bold_run(&s, "Hob"), "select.range");
}

#[test]
fn a_link_over_two_paragraphs_keeps_their_text() {
    // Word shows <<Selection in Document>> for such a selection: the text to display is ignored.
    // The caller is told the text was not applied, not left to think it was (#8541).
    let mut s = typed("one\ntwo");
    run(&mut s, "select.all", json!({}));
    let r = s.run("insert.link", &json!({"url": "https://example.org/", "text": "both"})).unwrap();
    assert_eq!(texts(&s), ["one", "two"]);
    assert_eq!(links(&s), [("One".into(), false), ("two".into(), false)]);
    let warning = r.get("warning").and_then(|w| w.as_str()).unwrap_or_default();
    assert!(!warning.is_empty(), "the result says the text was kept: {r}");
    assert_eq!(s.status, warning, "the status line says the same");
    // Text to display left as the selection shows it is no change, so there is nothing to report.
    let mut s = typed("go see kiln now");
    run(&mut s, "select.text", json!({"text": "see"}));
    let r = s.run("insert.link", &json!({"url": "https://example.org/", "text": "see"})).unwrap();
    assert!(r.get("warning").is_none(), "{r}");
}

#[test]
fn a_retyped_link_text_is_tracked() {
    let mut s = typed("go see kiln now");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "kiln"}));
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Oven"}));
    let p = s.doc.body.iter().find_map(|b| b.as_para()).unwrap();
    assert!(p.run_ranges().any(|(r, c)| &p.text[r] == "kiln" && c.del.is_some()), "the old text stays as a deletion");
    assert!(p.run_ranges().any(|(r, c)| &p.text[r] == "Oven" && c.ins.is_some() && c.link.is_some()));
}

/// #11824: a new hyperlink and an equation replacing selected text both add
/// content. Rejecting that insertion must restore the original paragraph.
#[test]
fn new_links_and_equations_are_tracked_through_docx() {
    for protected in [false, true] {
        for (command, args) in
            [("insert.link", json!({"url": "https://example.org/", "text": "Source"})), ("insert.equation", json!({"linear": "x+y", "edit": false}))]
        {
            let mut s = typed("See this here.");
            let original = s.doc.plain_text(StoryRef::Body);
            if protected {
                run(&mut s, "review.restrict", json!({"mode": "trackedChanges"}));
            } else {
                run(&mut s, "review.trackChanges", json!({"value": true}));
            }
            if command == "insert.equation" {
                run(&mut s, "select.text", json!({"text": "this"}));
            }
            run(&mut s, command, args);
            let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
            for doc in [s.doc, reopened] {
                let mut review = Session::new(doc);
                let changes = review.run("review.changes", &json!({})).unwrap();
                assert!(changes.as_array().unwrap().iter().any(|c| c["kind"] == "insert"), "{command}: {changes}");
                let p = review.doc.para_at(&Pos::body(0, 0)).unwrap();
                if command == "insert.link" {
                    assert!(p.run_ranges().any(|(r, c)| &p.text[r] == "Source" && c.link.is_some() && c.ins.is_some()));
                } else {
                    assert!(p.objects.iter().any(|o| matches!(o, wordcraft_doc::InlineObject::Equation { .. })));
                }
                if protected {
                    assert!(review.run("review.rejectAll", &json!({})).is_err());
                    run(&mut review, "review.restrict", json!({"stop": true}));
                }
                run(&mut review, "review.rejectAll", json!({}));
                assert_eq!(review.doc.plain_text(StoryRef::Body), original);
                assert!(review.doc.para_at(&Pos::body(0, 0)).unwrap().objects.is_empty());
                assert!(links(&review)[0].0.is_empty());
            }
        }
    }
}

#[test]
fn new_inline_content_does_not_inherit_the_previous_authors_revision() {
    let mut s = s();
    s.author = "First".into();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "Draft"}));
    s.author = "Second".into();
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "Source"}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "insert.equation", json!({"linear": "x+y", "edit": false}));
    let changes = s.run("review.changes", &json!({})).unwrap();
    let changes = changes.as_array().unwrap();
    assert!(changes.iter().any(|c| c["text"] == "Draft" && c["author"] == "First"));
    assert!(changes.iter().any(|c| c["text"] == "Source" && c["author"] == "Second"));
    run(&mut s, "review.rejectAll", json!({}));
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert!(matches!(p.objects.as_slice(), [wordcraft_doc::InlineObject::Equation { .. }]));
    assert!(links(&s)[0].0.is_empty());
}

#[test]
fn a_link_keeps_a_selection_it_cannot_retype() {
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{InlineObject, Path};
    let url = "https://example.org/";
    // A second retyped link keeps its own selection's formatting: the first one's left no
    // formatting pending for it.
    let mut s = typed("go see kiln and vat now");
    run(&mut s, "select.text", json!({"text": "kiln"}));
    run(&mut s, "insert.link", json!({"url": url, "text": "Oven"}));
    run(&mut s, "select.text", json!({"text": "vat"}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "insert.link", json!({"url": url, "text": "Tub"}));
    let p = s.doc.body.iter().find_map(|b| b.as_para()).unwrap();
    assert!(p.run_ranges().any(|(r, c)| &p.text[r] == "Tub" && c.bold == Some(true) && c.link.is_some()), "{:?}", p.text);
    // A selection holding a manual line break keeps both lines.
    let mut s = typed("one");
    run(&mut s, "text.lineBreak", json!({}));
    typ(&mut s, "two");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "insert.link", json!({"url": url, "text": "both"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "one\ntwo");
    // A selection in a field's result is only linked; the field's next update owns that text.
    let mut doc = wordcraft_doc::Document::from_text("See ");
    let c = CharProps::default();
    let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let start = p.len();
    p.insert_object(start, InlineObject::FieldStart { instr: "ADDIN ZOTERO_ITEM CSL_CITATION {}".into(), locked: false, dirty: false }, &c).unwrap();
    let n = p.insert_text(p.len(), "(Smith 2020)", &c).unwrap();
    p.insert_object(start + 3 + n, InlineObject::FieldEnd, &c).unwrap();
    let mut s = Session::new(doc);
    run(&mut s, "select.text", json!({"text": "Smith"}));
    run(&mut s, "insert.link", json!({"url": url, "text": "Jones"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "See (Smith 2020)");
    assert_eq!(s.doc.field_ranges(StoryRef::Body).len(), 1);
}

#[test]
fn a_column_selection_in_one_paragraph_is_not_one_line() {
    // A column (block) selection over the wrapped lines of one paragraph: both its ends are in
    // that paragraph, but it holds a piece of each line, so Word shows <<Selection in Document>>
    // for it and the text to display can't retype it (#8581).
    let mut s = typed("alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma tau");
    let (first, second) = {
        let l = s.layout();
        let len = s.doc.para_at(&Pos::body(0, 0)).unwrap().text.len();
        let mut top = None;
        let mut first = None;
        let mut second = None;
        for off in 0..=len {
            let Some(c) = l.caret_on(&Pos::body(0, off), 0) else { continue };
            if top.is_some_and(|t| t != c.top) && second.is_none() {
                second = Some(off + 10);
                break;
            }
            if top.is_none() {
                top = Some(c.top);
                first = Some(off);
            }
        }
        (first.expect("the paragraph is laid out"), second.expect("the paragraph wraps"))
    };
    run(&mut s, "select.column", json!({"anchor": Pos::body(0, first), "focus": Pos::body(0, second)}));
    let segs = s.column_segments().expect("the block is one paragraph's lines").to_vec();
    assert_eq!(segs.len(), 2, "the block holds a piece of each of the paragraph's two lines");
    assert!(segs.iter().all(|(a, b)| a.path == segs[0].0.path && b.path == segs[0].0.path), "both pieces are in one paragraph");
    assert!(!crate::cmd::insert::selection_is_one_line(&s), "a column selection is not one line of text");
}

#[test]
fn typing_then_selecting_then_typing_are_two_undo_steps() {
    // #419: a selection that moves the insertion point ends the typing group, like a caret move.
    let mut s = typed("alpha");
    run(&mut s, "select.text", json!({"text": "ph"}));
    run(&mut s, "text.insert", json!({"text": "X"}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "alXa");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "alpha");
    assert_eq!(s.selected_text(), "ph");
    assert!(s.can_undo());
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "");
    // Uninterrupted typing (a read-only command in between included) is still one step.
    let mut s = typed("alpha");
    run(&mut s, "document.inspect", json!({}));
    typ(&mut s, "X");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "");
}

#[test]
fn backspace_at_the_start_of_the_document_is_not_an_edit() {
    // #23: a key that changes nothing adds no undo step, marks no unsaved changes and
    // leaves the redo stack alone.
    let mut s = typed("alpha");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    s.dirty = false;
    let depth = s.undo_depth();
    typ(&mut s, "\u{8}");
    assert_eq!(s.undo_depth(), depth, "no undo step");
    assert!(!s.dirty, "no unsaved changes");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "alpha");
}

#[test]
fn undoing_bold_at_the_caret_turns_bold_typing_off_again() {
    // #424: Bold at a caret in an empty paragraph, Undo, type: the text isn't bold.
    let mut s = s();
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "edit.undo", json!({}));
    assert_ne!(s.typing_props().bold, Some(true));
    typ(&mut s, "abc");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text, "abc");
    assert_ne!(p.props_of_char(0).bold, Some(true));
    // Redo brings bold typing back.
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.redo", json!({}));
    typ(&mut s, "abc");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char(0).bold, Some(true));
}

/// `text` with the characters from `from` to `to` bold, the caret at `caret`.
fn with_bold(text: &str, from: usize, to: usize, caret: usize) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text(text));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": from}, "focus": {"block": 0, "off": to}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": caret}}));
    s
}

/// Whether the character at `off` of the first paragraph is bold.
fn bold_at(s: &Session, off: usize) -> bool {
    s.doc.para_at(&Pos::body(0, 0)).unwrap().props_of_char(off).bold == Some(true)
}

/// #6518: after Backspace, Word types with the deleted character's formatting, not the one to
/// the left of the caret, and the Bold button shows it.
#[test]
fn typing_after_backspace_takes_the_deleted_characters_formatting() {
    // "Abc abc", "Abc" bold: Backspace after the plain space, then X is plain.
    let mut s = with_bold("Abc abc", 0, 3, 4);
    typ(&mut s, "\u{8}");
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(false));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "AbcXabc");
    assert!(!bold_at(&s, 3));
    // "abc Abc", "Abc" bold: Backspace after the bold A, then X is bold beside a plain space.
    let mut s = with_bold("abc Abc", 4, 7, 5);
    typ(&mut s, "\u{8}");
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
    typ(&mut s, "XY");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "abc XYbc");
    assert!(bold_at(&s, 4) && bold_at(&s, 5));
    // Several Backspaces: the last character deleted wins ("c", then the plain space).
    let mut s = with_bold("Abc abc", 0, 3, 4);
    typ(&mut s, "\u{8}\u{8}X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "AbXabc");
    assert!(bold_at(&s, 2));
    // Inside a word the Bold button shows the deleted character too, not the word: in "Ab c"
    // with all but the space bold, Backspace after the space leaves the caret in a bold "Abc".
    let mut s = with_bold("Ab c", 0, 2, 3);
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 4}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 3}}));
    typ(&mut s, "\u{8}");
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(false));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "AbXc");
    assert!(!bold_at(&s, 2));
}

/// #6518: the carried formatting goes once the caret moves, and Delete never carries it.
#[test]
fn backspace_formatting_is_dropped_by_a_caret_move_and_delete_does_not_carry() {
    let mut s = with_bold("Abc abc", 0, 3, 4);
    typ(&mut s, "\u{8}");
    run(&mut s, "caret.right", json!({}));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.typing_props().bold, Some(true));
    typ(&mut s, "X");
    assert!(bold_at(&s, 3));
    // Delete after the bold "Abc" removes the plain space: X takes the bold to its left.
    let mut s = with_bold("Abc abc", 0, 3, 3);
    run(&mut s, "text.delete", json!({}));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "AbcXabc");
    assert!(bold_at(&s, 3));
    // Deleting a plain selection with Delete or Backspace carries nothing either.
    for key in ["text.delete", "text.backspace"] {
        let mut s = with_bold("Abc abc", 0, 3, 3);
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 5}}));
        run(&mut s, key, json!({}));
        typ(&mut s, "X");
        assert!(bold_at(&s, 3), "{key}");
    }
    // Undo takes the Backspace back, and with it the carried formatting.
    let mut s = with_bold("Abc abc", 0, 3, 4);
    typ(&mut s, "\u{8}");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.sel.focus, Pos::body(0, 4));
    assert_eq!(s.pending, None);
}

/// #6518: a Backspace that changes nothing, at the start of the document, keeps formatting waiting
/// at the caret; one that joins paragraphs drops it. Observed in Word for Windows.
#[test]
fn backspace_at_the_document_start_keeps_waiting_formatting() {
    // "Abc def", "Abc" bold: Backspace deletes the bold A, the second one does nothing, X is bold.
    let mut s = with_bold("Abc def", 0, 3, 1);
    typ(&mut s, "\u{8}\u{8}");
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Xbc def");
    assert!(bold_at(&s, 0));
    // Bold at the caret before plain "abc", then a Backspace that does nothing: X is still bold.
    let mut s = Session::new(wordcraft_doc::Document::from_text("abc"));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    run(&mut s, "format.bold", json!({"value": true}));
    typ(&mut s, "\u{8}X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Xabc");
    assert!(bold_at(&s, 0) && !bold_at(&s, 1));
    // "xyz" then bold "Abc": Backspace deletes the bold A, the second joins the paragraphs, and X
    // takes the plain z to its left.
    let mut s = Session::new(wordcraft_doc::Document::from_text("xyz\nAbc"));
    run(&mut s, "select.range", json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 3}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 1}}));
    typ(&mut s, "\u{8}\u{8}X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "xyzXbc");
    assert!(!bold_at(&s, 3) && bold_at(&s, 4));
}

/// #6518: Ctrl+Backspace that deletes nothing, at the start of the document, keeps formatting
/// waiting at the caret, as a plain Backspace there does; one that deletes a word or joins
/// paragraphs drops it. Observed in Word for Windows.
#[test]
fn ctrl_backspace_at_the_document_start_keeps_waiting_formatting() {
    // "Ab def", "A" bold: Backspace deletes the bold A, Ctrl+Backspace does nothing, X is bold
    // beside a plain "b".
    let mut s = with_bold("Ab def", 0, 1, 1);
    typ(&mut s, "\u{8}");
    run(&mut s, "text.deleteWordBack", json!({}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Xb def");
    assert!(bold_at(&s, 0) && !bold_at(&s, 1));
    // Bold at the caret before plain "abc", then a Ctrl+Backspace that does nothing: X is bold.
    let mut s = Session::new(wordcraft_doc::Document::from_text("abc"));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 0}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "text.deleteWordBack", json!({}));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Xabc");
    assert!(bold_at(&s, 0) && !bold_at(&s, 1));
    // "pq xy Ab", "A" bold: Backspace deletes the bold A, Ctrl+Backspace deletes "xy ", X is plain.
    let mut s = with_bold("pq xy Ab", 6, 7, 7);
    typ(&mut s, "\u{8}");
    run(&mut s, "text.deleteWordBack", json!({}));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "pq Xb");
    assert!(!bold_at(&s, 3));
    // "pq" then "Ab", "A" bold: Backspace deletes the bold A, Ctrl+Backspace joins the
    // paragraphs, X is plain.
    let mut s = Session::new(wordcraft_doc::Document::from_text("pq\nAb"));
    run(&mut s, "select.range", json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 1}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 1}}));
    typ(&mut s, "\u{8}");
    run(&mut s, "text.deleteWordBack", json!({}));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "pqXb");
    assert!(!bold_at(&s, 2));
}

/// #6518 review: what Backspace carries over is for typing where the character was deleted. A
/// paste leaves the next typed text the formatting where it lands, and pasted text never takes it.
#[test]
fn backspace_formatting_is_not_kept_past_a_paste() {
    // "hello wrld World", "World" bold: copy it, Backspace the plain r, paste, then ! is bold
    // like the pasted text to its left.
    let mut s = with_bold("hello wrld World", 11, 16, 0);
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 11}, "focus": {"block": 0, "off": 16}}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 8}}));
    typ(&mut s, "\u{8}");
    run(&mut s, "edit.paste", json!({}));
    typ(&mut s, "!");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "hello wWorld!ld World");
    assert!(bold_at(&s, 7) && bold_at(&s, 12), "! takes the pasted bold, not the deleted plain r");
    // "ab Cd", "C" bold: Backspace the bold C, paste plain text: it takes the plain space before
    // it, and so does ! after it, even if Hidden was switched on and off before the paste.
    for toggle_hidden in [false, true] {
        let mut s = with_bold("ab Cd", 3, 4, 4);
        typ(&mut s, "\u{8}");
        if toggle_hidden {
            run(&mut s, "format.hidden", json!({}));
            run(&mut s, "format.hidden", json!({}));
        }
        run(&mut s, "edit.paste", json!({"text": "zz"}));
        typ(&mut s, "!");
        assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "ab zz!d");
        assert!((3..6).all(|i| !bold_at(&s, i)), "pasted text and ! are plain");
    }
}

/// #6518 review: Find, Go To and a click elsewhere move the caret without the caret commands;
/// the formatting Backspace carried over stays behind. Observed in Word for Windows: typing over
/// a found word takes that word's formatting, and a Find with no match keeps the carried one.
#[test]
fn backspace_formatting_is_not_kept_past_find_or_go_to() {
    // "Xy plain word", "X" bold: Backspace the bold X, Find "word" and type over it: Q is plain.
    let mut s = with_bold("Xy plain word", 0, 1, 1);
    typ(&mut s, "\u{8}");
    run(&mut s, "edit.find", json!({"text": "word"}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(false));
    typ(&mut s, "Q");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "y plain Q");
    assert!(!bold_at(&s, 8));
    // Go To a paragraph puts a caret before a plain word: Q is plain.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Xy plain\nword"));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 1}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 1}}));
    typ(&mut s, "\u{8}");
    run(&mut s, "edit.goto", json!({"paragraph": 2}));
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(1, 0)));
    typ(&mut s, "Q");
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().text, "Qword");
    assert_ne!(s.doc.para_at(&Pos::body(1, 0)).unwrap().props_of_char(0).bold, Some(true));
    // A caret the front end puts elsewhere itself (a right-click in the text): Q is plain.
    let mut s = with_bold("Xy plain word", 0, 1, 1);
    typ(&mut s, "\u{8}");
    s.sel = crate::Selection::caret(Pos::body(0, 8));
    assert_ne!(s.typing_props().bold, Some(true));
    typ(&mut s, "Q");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "y plain Qword");
    assert!(!bold_at(&s, 8));
    // A Find with no match leaves the caret where it was, and the formatting with it: Q is bold.
    let mut s = with_bold("Xy plain word", 0, 1, 1);
    typ(&mut s, "\u{8}");
    run(&mut s, "edit.find", json!({"text": "zzz"}));
    typ(&mut s, "Q");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Qy plain word");
    assert!(bold_at(&s, 0));
}

/// #6518 review: a Paste with nothing on the clipboard pastes nothing: the formatting Backspace
/// carried over stays for the typing that follows.
#[test]
fn backspace_formatting_survives_a_paste_of_an_empty_clipboard() {
    // "ab Cd", "C" bold: Backspace the bold C, Paste fails, X is bold.
    let mut s = with_bold("ab Cd", 3, 4, 4);
    typ(&mut s, "\u{8}");
    assert!(s.run("edit.paste", &json!({})).is_err(), "the clipboard is empty");
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "ab Xd");
    assert!(bold_at(&s, 3));
    // What Paste would insert, asked for on its own: nothing, and the formatting stays.
    let mut s = with_bold("ab Cd", 3, 4, 4);
    typ(&mut s, "\u{8}");
    assert!(crate::cmd::paste::paste_content(&mut s, &json!({})).is_err());
    assert_eq!(s.waiting().and_then(|p| p.bold), Some(true));
}

/// #6518 review: a front end that moves the caret itself (a right-click) goes through
/// `Session::set_selection`: once the caret has been elsewhere, putting it back where the
/// character was deleted does not bring the carried formatting back.
#[test]
fn backspace_formatting_is_not_kept_past_a_direct_caret_move_and_back() {
    // "Xy plain word", "X" bold: Backspace the bold X, the caret goes to "word" and back: Q is plain.
    let mut s = with_bold("Xy plain word", 0, 1, 1);
    typ(&mut s, "\u{8}");
    s.set_selection(crate::Selection::caret(Pos::body(0, 8)));
    s.set_selection(crate::Selection::caret(Pos::body(0, 0)));
    assert_ne!(s.typing_props().bold, Some(true));
    typ(&mut s, "Q");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "Qy plain word");
    assert!(!bold_at(&s, 0));
    // Put where it already is, the caret keeps it: Q is bold.
    let mut s = with_bold("Xy plain word", 0, 1, 1);
    typ(&mut s, "\u{8}");
    s.set_selection(crate::Selection::caret(Pos::body(0, 0)));
    typ(&mut s, "Q");
    assert!(bold_at(&s, 0));
}

/// #6518 review: a command that fails leaves the formatting waiting at the caret as it was: a
/// Backspace refused by a content control locked against editing keeps what an earlier Backspace
/// carried over, and Bold picked at the caret.
#[test]
fn a_refused_backspace_keeps_the_formatting_waiting_at_the_caret() {
    let w = wordcraft_doc::para::OBJ.len_utf8();
    // "abC" in a content control, "C" bold.
    let mut s = Session::new(wordcraft_doc::Document::from_text("abC"));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 2}, "focus": {"block": 0, "off": 3}}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 3}}));
    run(&mut s, "developer.richText", json!({"tag": "ctl"}));
    let lock = |s: &mut Session| run(s, "developer.properties", json!({"control": "ctl", "lockEdit": true}));
    // Backspace the bold C, lock the control: the next Backspace is refused, and X is still bold.
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": w + 3}}));
    typ(&mut s, "\u{8}");
    lock(&mut s);
    assert_eq!(s.waiting().and_then(|p| p.bold), Some(true));
    let before = s.doc.clone();
    assert!(s.run("text.backspace", &json!({})).is_err(), "the control is locked");
    assert_eq!(s.doc, before);
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, w + 2)));
    assert_eq!(s.waiting().and_then(|p| p.bold), Some(true), "the refused Backspace keeps the carried bold");
    // Bold picked at the caret, then a refused Backspace: still bold.
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": w + 1}}));
    s.pending = Some(wordcraft_doc::props::CharProps { bold: Some(true), ..Default::default() });
    assert!(s.run("text.backspace", &json!({})).is_err(), "the control is locked");
    assert_eq!(s.waiting().and_then(|p| p.bold), Some(true), "the refused Backspace keeps the Bold picked at the caret");
}

/// #6518: the carried formatting goes on with the typing that follows, and Undo of that typing
/// brings it back where it was, so typing again there takes it once more.
#[test]
fn backspace_formatting_follows_typing_and_comes_back_with_undo() {
    // "ab Cd", "C" bold: Backspace the bold C, then Y and X are both bold (Word).
    let mut s = with_bold("ab Cd", 3, 4, 4);
    typ(&mut s, "\u{8}YX");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "ab YXd");
    assert!(bold_at(&s, 3) && bold_at(&s, 4) && !bold_at(&s, 5));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "ab d");
    typ(&mut s, "Z");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "ab Zd");
    assert!(bold_at(&s, 3));
}

/// #6518: with Track Changes on, Backspace leaves the character in place marked deleted, and text
/// typed next still takes its formatting (a tracked insertion, never marked deleted); moving the
/// caret away and back drops it. Backspace over the author's own tracked insertion, which removes
/// it, carries it too. Observed in Word for Windows.
#[test]
fn tracked_backspace_carries_the_deleted_characters_formatting() {
    // "xy Abc", "Abc" bold: Backspace after the bold A, then X is bold beside a plain space.
    let mut s = with_bold("xy Abc", 3, 6, 4);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\u{8}");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 3)));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
    typ(&mut s, "X");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text, "xy XAbc", "the A stays, marked deleted");
    let x = p.props_of_char(3);
    assert!(x.bold == Some(true) && x.ins.is_some() && x.del.is_none(), "X is a bold tracked insertion: {x:?}");
    assert!(p.props_of_char(4).del.is_some() && p.props_of_char(5).del.is_none());
    // Moving the caret right and back after the Backspace drops it: X is plain.
    let mut s = with_bold("xy Abc", 3, 6, 4);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\u{8}");
    run(&mut s, "caret.right", json!({}));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 3)));
    typ(&mut s, "X");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "xy XAbc");
    assert!(!bold_at(&s, 3));
    // A bold A this author typed with Track Changes on: Backspace removes it, X is still bold.
    let mut s = Session::new(wordcraft_doc::Document::from_text("xy "));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 3}}));
    run(&mut s, "format.bold", json!({"value": true}));
    typ(&mut s, "A");
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 4}}));
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().text, "xy ");
    typ(&mut s, "X");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.text, "xy X");
    let x = p.props_of_char(3);
    assert!(x.bold == Some(true) && x.ins.is_some() && x.del.is_none(), "X is a bold tracked insertion: {x:?}");
}

/// Myanmar (#604): typed in memory order (consonant, medial, then the prevowel ေ that is drawn
/// before it), the caret steps over whole syllables and Backspace removes one sign at a time.
#[test]
fn myanmar_typing_steps_by_syllable_and_backspaces_by_sign() {
    // ကြေး ("money"): က + ြ + ေ + း, then မြန်မာ.
    let word = "\u{1000}\u{103C}\u{1031}\u{1038}";
    let mut s = typed(word);
    assert_eq!(paras(&s), vec![para(word, None)]);
    // Backspace takes the visarga, then the vowel sign: the consonant and medial stay.
    typ(&mut s, "\u{8}");
    assert_eq!(paras(&s)[0].0, "\u{1000}\u{103C}\u{1031}");
    typ(&mut s, "\u{8}\u{1031}\u{1038}");
    assert_eq!(paras(&s)[0].0, word, "retyped");
    // Left from the end skips the whole syllable (the visarga and aa signs aren't grapheme
    // extenders, so a grapheme step would stop inside it).
    let mut s = typed("\u{1019}\u{102C}\u{1005}\u{102C}"); // မာစာ
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus.off, 6);
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus.off, 0);
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 6);
    // Delete removes the whole syllable after the caret.
    run(&mut s, "text.delete", json!({}));
    assert_eq!(paras(&s)[0].0, "\u{1019}\u{102C}");
}

/// Devanagari and Khmer: Backspace removes the last character (a matra), not the conjunct.
#[test]
fn indic_and_khmer_backspace_removes_one_character() {
    let mut s = typed("\u{0915}\u{094D}\u{0937}\u{093F}\u{8}"); // क्षि ⌫
    assert_eq!(paras(&s)[0].0, "\u{0915}\u{094D}\u{0937}");
    typ(&mut s, "\u{8}");
    assert_eq!(paras(&s)[0].0, "\u{0915}\u{094D}");
    let s = typed("\u{1781}\u{17D2}\u{1798}\u{17C2}\u{8}"); // ខ្មែ ⌫
    assert_eq!(paras(&s)[0].0, "\u{1781}\u{17D2}\u{1798}");
    // Latin keeps grapheme Backspace: e + combining acute goes as one.
    let s = typed("ae\u{301}\u{8}");
    assert_eq!(paras(&s)[0].0, "a");
}

/// #6766: a haraka typed after a letter of right-to-left text that came from a file (its runs
/// marked right to left, as a reopened DOCX has them) goes into the letter's run, so the font
/// places it on the letter. Typed text takes its direction from its own letters (#1543), but a
/// combining mark has none: it took no direction, landed in a run of its own, and was shaped
/// apart from its letter, drawn beside it instead of on it.
#[test]
fn a_typed_haraka_joins_the_run_of_its_letter() {
    let mut s = typed("\u{0628}\u{064E}");
    let path = s.sel.focus.path.clone();
    for r in &mut s.doc.para_mut(StoryRef::Body, &path).unwrap().runs {
        r.props.rtl = Some(true);
    }
    typ(&mut s, "\u{8}");
    typ(&mut s, "\u{0650}");
    let p = s.doc.para(StoryRef::Body, &path).unwrap();
    assert_eq!(p.text, "\u{0628}\u{0650}");
    assert_eq!(p.runs.len(), 1, "the mark is in its letter's run: {:?}", p.runs);
    assert_eq!(p.props_of_char("\u{0628}".len()).rtl, Some(true));
    // Typed letters still take their direction from themselves (#1543): Latin isn't right to left.
    typ(&mut s, "a");
    let p = s.doc.para(StoryRef::Body, &path).unwrap();
    assert_eq!(p.props_of_char(p.text.len() - 1).rtl, None, "a typed Latin letter");
}

/// Arabic vowel and Quranic marks are individually editable without retyping their base (#4757).
#[test]
fn arabic_backspace_removes_one_mark_and_keeps_the_base() {
    for mark in [
        '\u{0610}',
        '\u{064B}',
        '\u{064C}',
        '\u{064D}',
        '\u{064E}',
        '\u{064F}',
        '\u{0650}',
        '\u{0651}',
        '\u{0652}',
        '\u{065F}',
        '\u{0670}',
        '\u{06D6}',
        '\u{06DF}',
        '\u{06E7}',
        '\u{06EA}',
        '\u{0897}',
        '\u{089F}',
        '\u{08CA}',
        '\u{08E1}',
        '\u{08E3}',
        '\u{08FF}',
        '\u{10EFA}',
        '\u{10EFF}',
    ] {
        let original = format!("Λ ب{mark}");
        let mut s = typed(&original);
        typ(&mut s, "\u{8}");
        assert_eq!(paras(&s)[0].0, "Λ ب", "mark U+{:04X}", u32::from(mark));
        assert_eq!(s.sel.focus.off, "Λ ب".len());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(paras(&s)[0].0, original);
        run(&mut s, "edit.redo", json!({}));
        typ(&mut s, "\u{0650}");
        assert_eq!(paras(&s)[0].0, "Λ ب\u{0650}");
    }
}

#[test]
fn arabic_backspace_uses_stored_mark_order_but_delete_keeps_the_cluster() {
    for marks in ["\u{0651}\u{064E}", "\u{064E}\u{0651}"] {
        let mut s = typed(&format!("ب{marks}"));
        typ(&mut s, "\u{8}");
        assert_eq!(paras(&s)[0].0, format!("ب{}", marks.chars().next().unwrap()));
        typ(&mut s, "\u{8}");
        assert_eq!(paras(&s)[0].0, "ب");
        typ(&mut s, "\u{8}");
        assert!(paras(&s)[0].0.is_empty());
        let original = format!("ب{marks}ت");
        let mut s = typed(&original);
        // Arabic arrows move visually. They still visit only whole-cluster boundaries.
        let boundaries = [0, original.len() - "ت".len(), original.len()];
        let mut visited = vec![s.sel.focus.off];
        for command in ["caret.right", "caret.right", "caret.left", "caret.left"] {
            run(&mut s, command, json!({}));
            assert!(boundaries.contains(&s.sel.focus.off));
            visited.push(s.sel.focus.off);
        }
        assert!(boundaries.iter().all(|off| visited.contains(off)));
        s.sel = crate::Selection::caret(Pos::body(0, 0));
        run(&mut s, "text.delete", json!({}));
        assert_eq!(paras(&s)[0].0, "ت");
    }
    for cluster in ["e\u{0301}", "👩‍💻", "👍🏽", "🇵🇱", "ב\u{05B7}"] {
        let s = typed(&format!("a{cluster}\u{8}"));
        assert_eq!(paras(&s)[0].0, "a", "unchanged grapheme {cluster}");
    }
}

/// Press a shortcut the way the keyboard does: run the command bound to it.
fn press(s: &mut Session, combo: &str) -> Result<serde_json::Value, crate::CmdError> {
    let id = s.registry.by_shortcut(combo).map(|c| c.id).unwrap_or_else(|| panic!("nothing bound to {combo}"));
    s.run(id, &json!({}))
}

/// Word's outline keys: Alt+Shift+arrows, ⌃⇧+arrows on macOS.
fn outline_key(arrow: &str) -> String {
    if cfg!(target_os = "macos") { format!("Ctrl+Shift+{arrow}") } else { format!("Alt+Shift+{arrow}") }
}

#[test]
fn alt_shift_down_then_up_moves_a_paragraph_and_back_and_undoes() {
    let mut s = typed("One\nTwo\nThree");
    run(&mut s, "caret.docStart", json!({}));
    press(&mut s, &outline_key("Down")).unwrap();
    assert_eq!(texts(&s), ["two", "one", "three"]);
    assert_eq!(s.sel.focus, Pos::body(1, 0), "the caret moves with the paragraph");
    press(&mut s, &outline_key("Up")).unwrap();
    assert_eq!(texts(&s), ["one", "two", "three"]);
    assert!(press(&mut s, &outline_key("Up")).is_err(), "nothing above the first paragraph");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(texts(&s), ["two", "one", "three"], "each move is one undo step");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(texts(&s), ["one", "two", "three"]);
    // A selected paragraph (with its mark) moves alone; list items keep their list.
    let mut s = typed("1. First\nSecond\n\nAfter");
    run(&mut s, "select.paragraph", json!({}));
    press(&mut s, &outline_key("Up")).unwrap();
    assert_eq!(paras(&s), vec![para("First", Some(0)), para("After", None), para("Second", Some(0))]);
    assert!(press(&mut s, &outline_key("Down")).is_ok());
    assert!(press(&mut s, &outline_key("Down")).is_err(), "nothing below the last paragraph");
}

fn style_of(s: &Session, i: usize) -> Option<String> {
    s.doc.body.get(i).and_then(|b| b.as_para()).and_then(|p| p.props.style.clone())
}

#[test]
fn alt_shift_left_and_right_promote_and_demote_headings_and_list_items() {
    let mut s = typed("Intro\nBody");
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.heading2", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    // Promoted body text takes the level of the heading before it; then one level at a time.
    press(&mut s, &outline_key("Left")).unwrap();
    assert_eq!(style_of(&s, 1).as_deref(), Some("Heading2"));
    press(&mut s, &outline_key("Right")).unwrap();
    assert_eq!(style_of(&s, 1).as_deref(), Some("Heading3"));
    press(&mut s, &outline_key("Left")).unwrap();
    press(&mut s, &outline_key("Left")).unwrap();
    assert_eq!(style_of(&s, 1).as_deref(), Some("Heading1"));
    assert!(press(&mut s, &outline_key("Left")).is_err(), "Heading 1 is the top level");
    for _ in 0..8 {
        press(&mut s, &outline_key("Right")).unwrap();
    }
    assert_eq!(style_of(&s, 1).as_deref(), Some("Heading9"));
    assert!(press(&mut s, &outline_key("Right")).is_err(), "Heading 9 is the lowest heading");
    // In a list they change the item's level, like Tab and Shift+Tab.
    let mut s = typed("* One\nTwo");
    press(&mut s, &outline_key("Right")).unwrap();
    assert_eq!(paras(&s), vec![para("One", Some(0)), para("Two", Some(1))]);
    press(&mut s, &outline_key("Left")).unwrap();
    assert_eq!(paras(&s), vec![para("One", Some(0)), para("Two", Some(0))]);
}

#[test]
fn down_and_up_from_a_line_start_beside_a_table_go_into_it() {
    let mut s = typed("Intro line\n");
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    let (table, _, _) = s.sel.focus.path.cell().unwrap();
    typ(&mut s, "a");
    let cell = |r: u32, c: u32| {
        let mut p = table.0.clone();
        p.extend([r, c, 0]);
        wordcraft_doc::Path(p)
    };
    // From the start of the line above, left of the cells' text: the first cell, then the one
    // below, not the paragraph after the table.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.down", json!({}));
    assert_eq!(s.sel.focus.path, cell(0, 0));
    run(&mut s, "caret.down", json!({}));
    assert_eq!(s.sel.focus.path, cell(1, 0), "then the cell below");
    // Up from the start of the paragraph after it: the last row's first cell.
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "caret.up", json!({}));
    assert_eq!(s.sel.focus.path, cell(1, 0));
    // Shift+Down from the line above takes the first row, not the whole table.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.down", json!({"extend": true}));
    assert_eq!(s.sel.focus.path, cell(0, 1));
}

#[test]
fn alt_x_toggles_between_a_character_and_its_code() {
    if !cfg!(target_os = "macos") {
        assert_eq!(s().registry.by_shortcut("Alt+X").map(|c| c.id), Some("text.toggleUnicode"));
    }
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "x 00e9"}));
    run(&mut s, "text.toggleUnicode", json!({}));
    assert_eq!(texts(&s), ["x é"]);
    run(&mut s, "text.toggleUnicode", json!({}));
    assert_eq!(texts(&s), ["x 00e9"]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(texts(&s), ["x é"], "one undo step");
    run(&mut s, "text.insert", json!({"text": " U+1F600"}));
    run(&mut s, "text.toggleUnicode", json!({}));
    assert_eq!(texts(&s), ["x é 😀"]);
    // A selected code converts too.
    run(&mut s, "text.insert", json!({"text": " 2014"}));
    run(&mut s, "select.text", json!({"text": "2014"}));
    run(&mut s, "text.toggleUnicode", json!({}));
    assert_eq!(texts(&s), ["x é 😀 —"]);
}

#[test]
fn alt_numpad_codes_map_like_word_on_windows() {
    use crate::cmd::text::oem_code_page;
    assert_eq!(oem_code_page(None), 437);
    assert_eq!(oem_code_page(Some("en-US")), 437);
    assert_eq!(oem_code_page(Some("en_GB.UTF-8")), 850);
    assert_eq!(oem_code_page(Some("fr-FR")), 850);
    assert_eq!(oem_code_page(Some("de")), 850);
    assert_eq!(oem_code_page(Some("ru-RU")), 437, "only 437/850 without the shell's code pages");
}

#[test]
fn alt_numpad_code_types_one_character() {
    // `texts` lowercases; the capitals matter here.
    let raw = |s: &Session| paras(s).into_iter().map(|p| p.0).collect::<Vec<_>>();
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "caf"}));
    run(&mut s, "text.typeCode", json!({"code": "0233"}));
    run(&mut s, "text.insert", json!({"text": " "}));
    run(&mut s, "text.typeCode", json!({"code": "233", "oem": 437}));
    run(&mut s, "text.insert", json!({"text": " "}));
    run(&mut s, "text.typeCode", json!({"code": "155", "oem": 850}));
    assert_eq!(raw(&s), ["Café Θ ø"]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(raw(&s), ["Café Θ "], "one undo step per code");
    assert!(s.run("text.typeCode", &json!({"code": "0"})).is_err());
    assert!(s.run("text.typeCode", &json!({"code": "65", "oem": 855})).is_err());
    assert!(s.run("text.typeCode", &json!({"code": "065", "ansi": 932})).is_err());
    assert!(s.run("text.typeCode", &json!({"code": "065", "ansi": 70000})).is_err());
    assert_eq!(raw(&s), ["Café Θ "]);
    // The system's code pages: Polish Alt+0185 and Alt+165 both type ą.
    run(&mut s, "text.typeCode", json!({"code": "0185", "ansi": 1250, "oem": 852}));
    run(&mut s, "text.typeCode", json!({"code": "165", "ansi": 1250, "oem": 852}));
    run(&mut s, "text.typeCode", json!({"code": "143", "oem": 866}));
    assert_eq!(raw(&s), ["Café Θ ąąП"]);
}

#[test]
fn shift_f5_goes_back_through_the_last_edits() {
    let mut s = typed("One\nTwo\nThree");
    run(&mut s, "caret.docStart", json!({}));
    let mut back = || {
        press(&mut s, "Shift+F5").unwrap();
        s.sel.focus.clone()
    };
    assert_eq!(back(), Pos::body(2, 5), "the last edit first");
    assert_eq!(back(), Pos::body(1, 3));
    assert_eq!(back(), Pos::body(0, 3));
    assert_eq!(back(), Pos::body(2, 5), "then round again");
    assert!(Session::new(wordcraft_doc::Document::new()).run("edit.goBack", &json!({})).is_err(), "nothing edited yet");
}

#[test]
fn shift_right_at_the_end_of_a_cell_selects_the_cell_first() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    let (table, _, _) = s.sel.focus.path.cell().unwrap();
    typ(&mut s, "ab");
    run(&mut s, "caret.left", json!({}));
    let shift_right = |s: &mut Session| {
        run(s, "caret.right", json!({"extend": true}));
        s.cell_range().map(|r| (r.rows, r.cols))
    };
    assert_eq!(shift_right(&mut s), None, "the letter first");
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (1, 2));
    assert_eq!(shift_right(&mut s), Some(((0, 0), (0, 0))), "then the cell alone");
    assert_eq!(shift_right(&mut s), Some(((0, 0), (0, 1))), "then the next cell with it");
    // In an empty cell the first press takes it.
    let mut empty = table.0.clone();
    empty.extend([1, 0, 0]);
    let pos = Pos { story: StoryRef::Body, path: wordcraft_doc::Path(empty), off: 0 };
    run(&mut s, "caret.set", json!({"pos": pos}));
    assert_eq!(shift_right(&mut s), Some(((1, 1), (0, 0))));
}

/// Left or Right as the canvas sends it: while an equation is edited the arrows move inside it
/// (`equation.move`, as ui-egui's `equation_key` does); otherwise they run the command bound to the
/// key, with Shift extending the selection.
fn arrow(s: &mut Session, key: &str) {
    if s.math.is_some() {
        run(s, "equation.move", json!({"dir": if key == "Left" { "left" } else { "right" }}));
        return;
    }
    let (key, extend) = key.strip_prefix("Shift+").map_or((key, false), |k| (k, true));
    let id = s.registry.by_shortcut(key).map(|c| c.id).unwrap_or_else(|| panic!("nothing bound to {key}"));
    run(s, id, if extend { json!({"extend": true}) } else { json!({}) });
}

fn hidden_sentence_separator(tracked: bool) -> Session {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "First. Rain. drop falls. End."}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 11), "focus": Pos::body(0, 13)}));
    if tracked {
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "text.delete", json!({}));
        run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    } else {
        run(&mut s, "format.hidden", json!({"value": true}));
        run(&mut s, "view.marks", json!({"value": false}));
    }
    s
}

#[test]
fn visible_units_join_a_word_and_sentence_across_hidden_punctuation() {
    for tracked in [true, false] {
        let mut s = hidden_sentence_separator(tracked);
        // With the full stop and space out of sight, both halves belong to “Raindrop”.
        for at in [9, 15] {
            for (cmd, end) in [("select.word", 18), ("select.sentence", 25)] {
                run(&mut s, "caret.set", json!({"pos": Pos::body(0, at)}));
                run(&mut s, cmd, json!({}));
                assert_eq!((s.sel.anchor.off, s.sel.focus.off), (7, end), "{cmd} at {at}, tracked={tracked}");
            }
        }
        // Drag from the first or last word into the nearer half of the joined word.
        for (from, to, anchor, focus) in [(2, 9, 0, 18), (26, 15, 28, 7)] {
            run(&mut s, "caret.set", json!({"pos": Pos::body(0, from)}));
            run(&mut s, "select.word", json!({}));
            let drag = json!({"unit": "word", "start": s.sel.anchor, "end": s.sel.focus, "pos": Pos::body(0, to)});
            run(&mut s, "select.dragUnit", drag);
            assert_eq!((s.sel.anchor.off, s.sel.focus.off), (anchor, focus));
        }
        if tracked {
            run(&mut s, "review.markup", json!({"value": "allMarkup"}));
            run(&mut s, "review.trackingOptions", json!({"balloons": "inline"}));
        } else {
            run(&mut s, "view.marks", json!({"value": true}));
        }
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 15)}));
        run(&mut s, "select.word", json!({}));
        assert_eq!((s.sel.anchor.off, s.sel.focus.off), (13, 18));
    }
}

#[test]
fn format_visible_word_crosses_the_same_separator_as_select_word() {
    for tracked in [false, true] {
        let mut s = hidden_sentence_separator(tracked);
        if tracked {
            run(&mut s, "review.trackChanges", json!({"value": false}));
            run(&mut s, "view.marks", json!({"value": true})); // Does not reveal a deletion in No Markup.
        }
        // Either half, either edge of the gap and a stored position inside it.
        for off in [9, 11, 12, 13, 15] {
            let at = Pos::body(0, off);
            run(&mut s, "caret.set", json!({"pos": at}));
            run(&mut s, "select.word", json!({}));
            assert_eq!(s.selected_text(), "Rain. drop ");
            run(&mut s, "caret.set", json!({"pos": at}));
            let before = s.doc.para_at(&at).unwrap().runs.clone();
            run(&mut s, "format.bold", json!({}));
            assert_eq!(s.sel, crate::Selection::caret(at.clone()));
            let p = s.doc.para_at(&at).unwrap();
            assert_eq!(p.text, "First. Rain. drop falls. End.");
            for (i, _) in p.text.char_indices() {
                assert_eq!(bold_at(&s, i), (7..17).contains(&i), "caret at {off}, character at {i}");
                let props = p.props_of_char(i);
                assert_eq!(props.del.is_some(), tracked && (11..13).contains(&i));
                assert_eq!(props.hidden == Some(true), !tracked && (11..13).contains(&i));
            }
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc.para_at(&at).unwrap().runs, before);
        }
    }
}

#[test]
fn format_visible_word_stops_before_hidden_letters_and_spaces() {
    let text = "雪Cafe\u{301}・sy  end";
    let mut s = Session::new(wordcraft_doc::Document::from_text(text));
    for hidden in ["雪", "・", "y"] {
        run(&mut s, "select.text", json!({"text": hidden}));
        run(&mut s, "format.hidden", json!({"value": true}));
    }
    let start = "雪".len();
    let end = "雪Cafe\u{301}・s".len();
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, "雪Ca".len())}));
    run(&mut s, "format.bold", json!({"value": true}));
    for (i, c) in text.char_indices() {
        assert_eq!(bold_at(&s, i), (start..end).contains(&i), "{c} at {i}");
    }
    // The space is part of the selection, not the formatting target. An explicit
    // selection still takes the command as it stands, including the space and y.
    run(&mut s, "select.word", json!({}));
    assert_eq!(s.selected_text(), "Cafe\u{301}・sy  ");
    run(&mut s, "format.italic", json!({"value": true}));
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    for (i, _) in text.char_indices() {
        assert_eq!(p.props_of_char(i).italic == Some(true), (start..end + 3).contains(&i));
    }
}

#[test]
fn format_visible_word_in_a_cell_depends_on_whether_the_separator_is_shown() {
    let mut s = hidden_table_separator();
    run(&mut s, "caret.right", json!({})); // a|. b, with only the separator hidden by the row style
    for shown in [true, false] {
        s.prefs.marks.hidden = shown;
        run(&mut s, "format.bold", json!({"value": true}));
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.props_of_char(0).bold == Some(true), !shown);
        assert_eq!(p.props_of_char(3).bold == Some(true), !shown);
        assert_eq!(s.typing_props().bold, Some(true));
        run(&mut s, "edit.undo", json!({}));
    }
}

#[test]
fn f8_grows_a_visible_sentence_to_the_paragraph() {
    let mut s = hidden_sentence_separator(false);
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 18)}));
    run(&mut s, "select.sentence", json!({}));
    assert_eq!(s.sel.ordered(), (Pos::body(0, 7), Pos::body(0, 25)));
    press(&mut s, "F8").unwrap();
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(0, 29)));
}

#[test]
fn f8_adds_the_paragraph_mark_after_a_full_visible_sentence() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Rain. drop falls.\nNext."));
    run(&mut s, "select.text", json!({"text": ". "}));
    run(&mut s, "format.hidden", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 2)}));
    run(&mut s, "select.sentence", json!({}));
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(0, "Rain. drop falls.".len())));
    press(&mut s, "F8").unwrap();
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(1, 0)));
    press(&mut s, "F8").unwrap();
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(1, "Next.".len())));
}

#[test]
fn f8_in_no_markup_grows_past_a_deleted_sentence_prefix() {
    let mut s = typed("One. Old Café! Fin.\nNext.");
    run(&mut s, "select.text", json!({"text": "Old "}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, "One. Old Ca".len())}));
    run(&mut s, "select.sentence", json!({}));
    assert_eq!(s.sel.ordered(), (Pos::body(0, "One. Old ".len()), Pos::body(0, "One. Old Café! ".len())));
    press(&mut s, "F8").unwrap();
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(1, 0)), "include the paragraph mark, not the next paragraph");
    press(&mut s, "F8").unwrap();
    assert_eq!(s.sel.ordered(), (Pos::body(0, 0), s.doc.end_of(StoryRef::Body)));
}

#[test]
fn visible_units_leave_hidden_text_at_their_edges_out() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "éblue雪"}));
    for text in ["é", "雪"] {
        run(&mut s, "select.text", json!({"text": text}));
        run(&mut s, "format.hidden", json!({"value": true}));
    }
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 4)}));
    run(&mut s, "select.word", json!({}));
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), ("é".len(), "éblue".len()));
}

fn hidden_table_separator() -> Session {
    use wordcraft_doc::styles::TableStyleParts;
    use wordcraft_doc::{Block, CharProps, Document, Paragraph, Style, StyleKind, Table, para_block};

    // Only the separator inherits Hidden from the first row. The letters override it.
    let mut p = Paragraph::with_text("ab", CharProps { hidden: Some(false), ..Default::default() });
    p.insert_text(1, ". ", &CharProps::default()).unwrap();
    let mut table = Table::new(1, 1, 100.0);
    table.props.style = Some("HiddenHeader".into());
    table.rows[0].cells[0].blocks = vec![para_block(p)];
    let mut doc = Document::new();
    doc.body = vec![Arc::new(Block::Table(table))];
    Arc::make_mut(&mut doc.styles).upsert(Style {
        id: "HiddenHeader".into(),
        kind: StyleKind::Table,
        table: Some(TableStyleParts { header_chr: CharProps { hidden: Some(true), ..Default::default() }, ..Default::default() }),
        ..Default::default()
    });
    Session::new(doc)
}

#[test]
fn visible_units_and_arrows_skip_text_hidden_by_a_table_style() {
    let mut s = hidden_table_separator();
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 1);
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, "a. b".len());
    run(&mut s, "select.word", json!({}));
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, "a. b".len()));
    s.prefs.marks.hidden = true;
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "select.word", json!({}));
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, 1));
    run(&mut s, "caret.right", json!({"extend": true}));
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, "a.".len()));
}

#[test]
fn arrow_keys_skip_wholly_deleted_paragraphs_in_no_markup() {
    for (text, last) in [("AB\nCD\nEF", 2), ("AB\nCD\nDE\nEF", 3)] {
        let mut s = typed(text);
        let after_a = Pos::body(0, 1);
        let before_f = Pos::body(last, 1);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "select.range", json!({"anchor": after_a, "focus": before_f}));
        run(&mut s, "text.delete", json!({}));
        for i in 1..last {
            let middle = s.doc.para_at(&Pos::body(i, 0)).unwrap();
            assert!(middle.mark.del.is_some() && middle.runs.iter().all(|r| r.props.del.is_some()));
        }

        run(&mut s, "review.markup", json!({"value": "noMarkup"}));
        for (from, key, shift, across, next) in [
            (after_a.clone(), "Right", "Shift+Right", Pos::body(last, 0), Pos::body(last, 2)),
            (before_f.clone(), "Left", "Shift+Left", Pos::body(0, 2), Pos::body(0, 0)),
        ] {
            run(&mut s, "caret.set", json!({"pos": from}));
            arrow(&mut s, shift);
            assert_eq!((&s.sel.anchor, &s.sel.focus), (&from, &across));
            run(&mut s, "caret.set", json!({"pos": from}));
            arrow(&mut s, key);
            assert!(s.sel.is_collapsed());
            assert_eq!(s.sel.focus, across);
            arrow(&mut s, key);
            assert_eq!(s.sel.focus, next);
        }

        run(&mut s, "review.markup", json!({"value": "allMarkup"}));
        run(&mut s, "review.trackingOptions", json!({"balloons": "inline"}));
        for (from, key, expected) in [(Pos::body(0, 2), "Right", Pos::body(1, 0)), (Pos::body(last, 0), "Left", Pos::body(last - 1, 2))] {
            run(&mut s, "caret.set", json!({"pos": from}));
            arrow(&mut s, key);
            assert_eq!(s.sel.focus, expected);
        }
    }
}

#[test]
fn arrow_keys_stop_in_a_visible_empty_paragraph_in_no_markup() {
    let mut s = typed("AB\n\nEF");
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    for (from, key) in [(Pos::body(0, 2), "Right"), (Pos::body(2, 0), "Left")] {
        run(&mut s, "caret.set", json!({"pos": from}));
        arrow(&mut s, key);
        assert_eq!(s.sel.focus, Pos::body(1, 0));
    }
}

/// The equation being edited and the caret in it.
fn editing(s: &Session) -> Option<(Pos, wordcraft_doc::math_edit::MathPos)> {
    s.math.as_ref().map(|m| (m.at.clone(), m.pos.clone()))
}

/// Presses `key` until the caret is out of the equation (at most 10 times).
fn arrow_out(s: &mut Session, key: &str) {
    for _ in 0..10 {
        if s.math.is_none() {
            return;
        }
        arrow(s, key);
    }
    panic!("{key} didn't leave the equation");
}

/// "a", an equation `x+y`, "b"; or with `n` equations side by side.
fn equations_between_a_and_b(n: usize) -> Session {
    let mut s = typed("ab");
    for _ in 0..n {
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
        run(&mut s, "insert.equation", json!({"linear": "x+y", "edit": false}));
    }
    s
}

#[test]
fn left_and_right_keys_step_into_and_out_of_an_equation() {
    use wordcraft_doc::math_edit::{MathPos, units};
    let e = wordcraft_doc::para::OBJ.len_utf8();
    let end = MathPos::new(Vec::new(), units(&wordcraft_doc::math::parse_linear("x+y")));
    let mut s = equations_between_a_and_b(1);
    // Right from "a|" opens the equation at its start; leaving it past its end puts the caret
    // after it, so the next Right goes on over "b".
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
    arrow(&mut s, "Right");
    assert_eq!(editing(&s), Some((Pos::body(0, 1), MathPos::default())));
    arrow_out(&mut s, "Right");
    assert_eq!(s.sel.focus, Pos::body(0, 1 + e));
    arrow(&mut s, "Right");
    assert_eq!((editing(&s), s.sel.focus.clone()), (None, Pos::body(0, 2 + e)));
    // Left over "b", then into the equation at its end; out past its start, then on over "a".
    arrow(&mut s, "Left");
    assert_eq!((editing(&s), s.sel.focus.clone()), (None, Pos::body(0, 1 + e)));
    arrow(&mut s, "Left");
    assert_eq!(editing(&s), Some((Pos::body(0, 1), end)));
    arrow_out(&mut s, "Left");
    assert_eq!(s.sel.focus, Pos::body(0, 1));
    arrow(&mut s, "Left");
    assert_eq!((editing(&s), s.sel.focus.clone()), (None, Pos::body(0, 0)));
    // Shift+Right selects over the equation as one character, as before.
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
    arrow(&mut s, "Shift+Right");
    assert_eq!((editing(&s), s.sel.anchor.clone(), s.sel.focus.clone()), (None, Pos::body(0, 1), Pos::body(0, 1 + e)));
    // With text selected, Left and Right only collapse the selection, even when its moving end is
    // next to the equation.
    arrow(&mut s, "Left");
    assert_eq!((editing(&s), s.sel.anchor.clone(), s.sel.focus.clone()), (None, Pos::body(0, 1), Pos::body(0, 1)));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    arrow(&mut s, "Shift+Right");
    arrow(&mut s, "Right");
    assert_eq!((editing(&s), s.sel.anchor.clone(), s.sel.focus.clone()), (None, Pos::body(0, 1), Pos::body(0, 1)));
}

#[test]
fn arrows_cross_hidden_text_in_a_single_step() {
    for in_cell in [false, true] {
        let mut s = s();
        if in_cell {
            run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
        }
        let start = s.sel.focus.clone();
        let at = |off| Pos { off, ..start.clone() };
        run(&mut s, "text.insert", json!({"text": "one très three"}));
        // Adjacent hidden runs with different formatting and a multibyte character.
        run(&mut s, "select.text", json!({"text": "trè"}));
        run(&mut s, "format.bold", json!({}));
        run(&mut s, "select.text", json!({"text": "très "}));
        run(&mut s, "format.hidden", json!({"value": true}));
        let (before, after) = ("one ".len(), "one très ".len());
        for (command, from, to) in
            [("caret.right", before, after + 1), ("caret.left", after, before - 1), ("caret.wordRight", 0, after), ("caret.wordLeft", after, 0)]
        {
            for extend in [false, true] {
                run(&mut s, "caret.set", json!({"pos": at(from)}));
                run(&mut s, command, json!({"extend": extend}));
                assert_eq!(s.sel.focus, at(to), "{command}, extend={extend}");
                assert_eq!(s.sel.anchor, at(if extend { from } else { to }));
            }
        }
        run(&mut s, "view.marks", json!({"value": true}));
        run(&mut s, "caret.set", json!({"pos": start}));
        run(&mut s, "caret.wordRight", json!({}));
        assert_eq!(s.sel.focus, at(before));
        run(&mut s, "caret.right", json!({}));
        assert_eq!(s.sel.focus, at(before + 1));
    }
}

fn check_arrow_stops(s: &mut Session, command: &str, start: usize, stops: &[usize]) {
    for extend in [false, true] {
        run(s, "caret.set", json!({"pos": Pos::body(0, start)}));
        for &off in stops {
            run(s, command, json!({"extend": extend}));
            assert_eq!(s.sel.focus, Pos::body(0, off), "{command}, extend={extend}");
            assert_eq!(s.sel.anchor, Pos::body(0, if extend { start } else { off }));
        }
    }
}

#[test]
fn grapheme_steps_preserve_hidden_span_edges_but_never_stop_inside() {
    // Keep the stop before the hidden “b” even when the visible letter takes two bytes.
    // With a hidden accent, the same step lands between two hidden characters instead.
    for (text, hidden, after_a) in [("Xabc", "b", 2), ("Xábc", "b", 3), ("Xa\u{0301}bc", "\u{0301}b", 5)] {
        let mut s = typed(text);
        for part in ["X", hidden] {
            run(&mut s, "select.text", json!({"text": part}));
            run(&mut s, "format.hidden", json!({"value": true}));
        }
        let before_c = text.len() - 1;
        check_arrow_stops(&mut s, "caret.right", 0, &[after_a, text.len()]);
        check_arrow_stops(&mut s, "caret.left", text.len(), &[before_c, 1]);

        run(&mut s, "view.marks", json!({"value": true}));
        check_arrow_stops(&mut s, "caret.right", 0, &[1, before_c - 1, before_c, text.len()]);
    }
}

#[test]
fn grapheme_steps_cross_adjoining_hidden_and_deleted_runs_without_splitting_a_cluster() {
    // The boundary between the two stored clusters falls between the hidden
    // accent and the deleted “b”. Neither outer edge is a cluster boundary.
    let mut s = typed("a\u{0301}b\u{0302}c");
    run(&mut s, "select.text", json!({"text": "\u{0301}"}));
    run(&mut s, "format.hidden", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "b"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));
    check_arrow_stops(&mut s, "caret.left", 7, &[6, 0]);
    check_arrow_stops(&mut s, "caret.right", 0, &[6, 7]);
}

#[test]
fn grapheme_steps_walk_hidden_runs_linearly_in_both_directions() {
    use wordcraft_doc::{CharProps, Document, Paragraph, para_block, work};

    let steps = |n| {
        // Each cluster ends inside a hidden run, whose far edge splits the next cluster.
        let mut p = Paragraph::with_text("a", CharProps::default());
        let runs = [("\u{0301}b".len(), CharProps { hidden: Some(true), ..Default::default() }), ("\u{0302}".len(), CharProps::default())];
        p.append_text_runs(&"\u{0301}b\u{0302}".repeat(n), std::iter::repeat_n(runs, n).flatten());
        let before_z = Pos::body(0, p.len());
        p.insert_text(p.len(), "z", &CharProps::default()).unwrap();
        let mut doc = Document::new();
        doc.body = vec![para_block(p)];
        let mut s = Session::new(doc);
        let _ = s.layout();

        let right = work::count(|| run(&mut s, "caret.right", json!({})));
        assert_eq!(s.sel.focus, before_z);
        let left = work::count(|| run(&mut s, "caret.left", json!({"extend": true})));
        assert_eq!(s.sel.anchor, before_z);
        assert_eq!(s.sel.focus, Pos::body(0, 0));
        [right, left]
    };
    let (small, large) = (steps(8), steps(64));
    eprintln!("Right and Shift+Left steps for 8x hidden runs: {small:?} -> {large:?}");
    for (a, b) in small.into_iter().zip(large) {
        assert!(a > 0 && b > a && b <= 12 * a, "repeated run searches: {a} -> {b} steps for 8x hidden runs");
    }
}

#[test]
fn arrow_keys_skip_a_deleted_equation_in_no_markup() {
    let mut s = equations_between_a_and_b(1);
    let before = Pos::body(0, 1);
    let after = Pos::body(0, 1 + wordcraft_doc::para::OBJ.len_utf8());
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": before, "focus": after}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));

    let end = Pos::body(0, after.off + 1);
    for (from, key, expected) in [(before, "Right", end), (after, "Left", Pos::body(0, 0))] {
        run(&mut s, "caret.set", json!({"pos": from}));
        arrow(&mut s, key);
        assert!(editing(&s).is_none(), "{key} must not open a hidden equation");
        assert_eq!(s.sel.focus, expected);
    }
}

#[test]
fn arrow_keys_enter_a_visible_equation_across_a_hidden_deletion() {
    use wordcraft_doc::math_edit::{MathPos, units};

    let equation_width = wordcraft_doc::para::OBJ.len_utf8();
    let before = "a".len();
    let after = "aé".len();
    let end = MathPos::new(Vec::new(), units(&wordcraft_doc::math::parse_linear("x+y")));
    for markup in ["noMarkup", "allMarkup"] {
        for (key, shift_key, equation, from, across, math_pos) in [
            ("Right", "Shift+Right", after, before, after + equation_width, MathPos::default()),
            ("Left", "Shift+Left", before, after + equation_width, before, end.clone()),
        ] {
            let mut s = typed("aéb");
            let from = Pos::body(0, from);
            let equation = Pos::body(0, equation);
            run(&mut s, "caret.set", json!({"pos": equation}));
            run(&mut s, "insert.equation", json!({"linear": "x+y", "edit": false}));
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "select.text", json!({"text": "é"}));
            run(&mut s, "text.delete", json!({}));
            run(&mut s, "review.markup", json!({"value": markup}));
            if markup == "allMarkup" {
                run(&mut s, "review.trackingOptions", json!({"balloons": "inline", "deleteMark": "hidden"}));
            }

            run(&mut s, "caret.set", json!({"pos": from}));
            arrow(&mut s, shift_key);
            assert!(editing(&s).is_none(), "{shift_key} extends the selection");
            assert_eq!((s.sel.anchor.clone(), s.sel.focus.clone()), (from.clone(), Pos::body(0, across)));

            run(&mut s, "caret.set", json!({"pos": from}));
            arrow(&mut s, key);
            assert_eq!(editing(&s), Some((equation, math_pos)), "{key} with {markup}");
        }
    }
}

#[test]
fn right_out_of_an_equation_steps_into_the_one_beside_it() {
    let e = wordcraft_doc::para::OBJ.len_utf8();
    let mut s = equations_between_a_and_b(2);
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
    arrow(&mut s, "Right");
    assert_eq!(editing(&s).map(|(at, _)| at), Some(Pos::body(0, 1)), "into the first one");
    arrow_out(&mut s, "Right");
    assert_eq!(s.sel.focus, Pos::body(0, 1 + e), "between the two equations");
    arrow(&mut s, "Right");
    assert_eq!(editing(&s), Some((Pos::body(0, 1 + e), wordcraft_doc::math_edit::MathPos::default())), "into the second one");
    arrow_out(&mut s, "Right");
    arrow(&mut s, "Left");
    assert_eq!(editing(&s).map(|(at, _)| at), Some(Pos::body(0, 1 + e)), "Left goes back into the second one");
    arrow_out(&mut s, "Left");
    arrow(&mut s, "Left");
    assert_eq!(editing(&s).map(|(at, _)| at), Some(Pos::body(0, 1)), "then into the first");
}

#[test]
fn two_initial_capitals_are_corrected() {
    let s = typed("the WOrd and THe end, not IDs or CDs. TV is fine ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The Word and The end, not IDs or CDs. TV is fine ");
    // "TEh" loses its second capital, then the replacement list fixes the typo.
    assert_eq!(typed("TEh ").doc.plain_text(StoryRef::Body), "The ");
    // A user exception.
    let mut s = typed("");
    run(&mut s, "tools.autocorrect", json!({"addInitialCapsException": "WCraft"}));
    typ(&mut s, "WCraft ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "WCraft ");
}

#[test]
fn accidental_caps_lock_is_corrected() {
    let s = typed("a wORD and hELLO there. iOS stays ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A Word and Hello there. iOS stays ");
}

#[test]
fn capitalisation_fixes_undo_and_turn_off() {
    let mut s = typed("WOrd");
    typ(&mut s, " ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Word ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "WOrd ");
    let mut s = typed("x wORD");
    typ(&mut s, " ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X wORD ");
    let mut s = typed("");
    run(&mut s, "tools.autocorrect", json!({"twoInitialCaps": false, "capsLock": false}));
    typ(&mut s, "x WOrd wORD ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "X WOrd wORD ");
}

#[test]
fn first_letter_of_a_table_cell_is_capitalised() {
    let cell_text = |s: &Session, c: usize| {
        s.doc.body.iter().find_map(|b| b.as_table()).and_then(|t| t.rows.first()?.cells.get(c)?.blocks.first()?.as_para().map(|p| p.text.clone()))
    };
    let mut s = typed("");
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    typ(&mut s, "apples and pears\tplums ");
    assert_eq!(cell_text(&s, 0).as_deref(), Some("Apples and pears"));
    assert_eq!(cell_text(&s, 1).as_deref(), Some("Plums "));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(cell_text(&s, 1).as_deref(), Some("plums "));
    let mut s = typed("");
    run(&mut s, "tools.autocorrect", json!({"capCells": false}));
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
    typ(&mut s, "plums ");
    assert_eq!(cell_text(&s, 0).as_deref(), Some("plums "));
}

/// File › Options › Advanced, "Typing replaces selected text" (#485): on (Word's default) the
/// typed text replaces the selection; off, it goes in front of the selection and keeps it.
#[test]
fn typing_over_a_selection_follows_the_replace_selection_option() {
    let mut s = typed("One two");
    run(&mut s, "select.text", json!({"text": "two"}));
    typ(&mut s, "X");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One X");
    let mut s = typed("One two");
    run(&mut s, "file.options", json!({"typingReplacesSelection": false}));
    run(&mut s, "select.text", json!({"text": "two"}));
    typ(&mut s, "XY");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One XYtwo");
}

/// Overtype (#485): typed characters replace the ones after the caret, never past the end of the
/// paragraph; the Insert key toggles it only with "Use the Insert key to control overtype" on
/// (the UI checks that option; `text.overtype` is the switch).
#[test]
fn overtype_replaces_the_characters_after_the_caret() {
    let mut s = typed("Abcdef\nXy");
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 1)}));
    run(&mut s, "text.overtype", json!({"value": true}));
    typ(&mut s, "XY");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "AXYdef\nXy");
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 5)}));
    typ(&mut s, "123");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "AXYde123\nXy", "the paragraph mark isn't typed over");
    run(&mut s, "text.overtype", json!({}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    typ(&mut s, "Z");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "ZAXYde123\nXy", "insert mode again");

    run(&mut s, "text.overtype", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "XY"}));
    typ(&mut s, "Q");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "ZAQde123\nXy", "overtype still replaces an explicit selection");
}

#[test]
fn overtype_keeps_combining_characters_whole_through_autocorrect_history() {
    let original = "tehe\u{301}";
    let mut s = Session::new(wordcraft_doc::Document::from_text(original));
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    run(&mut s, "tools.autocorrect", json!({"enabled": true, "replaceText": true, "capSentences": false}));
    run(&mut s, "text.overtype", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 3)}));

    for (command, params, expected, offset) in [
        ("text.insert", json!({"text": " "}), "the ", 4),
        ("edit.undo", json!({}), "teh ", 4),
        ("edit.redo", json!({}), "the ", 4),
        ("edit.undo", json!({}), "teh ", 4),
        ("edit.undo", json!({}), original, 3),
        ("edit.redo", json!({}), "teh ", 4),
        ("edit.redo", json!({}), "the ", 4),
    ] {
        run(&mut s, command, params);
        assert_eq!(s.doc.plain_text(StoryRef::Body), expected, "{command}");
        assert_eq!(s.sel.anchor, Pos::body(0, offset), "{command}: anchor");
        assert_eq!(s.sel.focus, Pos::body(0, offset), "{command}: focus");
    }
}

#[test]
fn overtype_keeps_caret_after_a_cluster_joined_to_the_untouched_suffix() {
    let original = "e\u{301}x\u{1f1e6}\u{1f1e7}";
    let joined = "X\u{1f1fa}\u{1f1e6}\u{1f1e7}";
    let after_flag = "X\u{1f1fa}\u{1f1e6}".len();
    for paragraphs in [false, true] {
        let mut s = Session::new(wordcraft_doc::Document::from_text(original));
        run(&mut s, "text.overtype", json!({"value": true}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
        for (command, params, expected, offset) in [
            ("text.insert", json!({"text": "X\u{1f1fa}", "paragraphs": paragraphs}), joined, after_flag),
            ("edit.undo", json!({}), original, 0),
            ("edit.redo", json!({}), joined, after_flag),
        ] {
            run(&mut s, command, params);
            assert_eq!(s.doc.plain_text(StoryRef::Body), expected, "{command}");
            assert_eq!(s.sel.anchor, Pos::body(0, offset), "{command}: anchor");
            assert_eq!(s.sel.focus, Pos::body(0, offset), "{command}: focus");
        }
    }
}

#[test]
fn overtype_typed_key_by_key_completes_conjuncts_and_marks_without_erasing_more() {
    let hindi_old = "\u{917}\u{918}\u{91a}\u{91b}\u{91c}\u{91d}";
    let cases = [
        ("\u{915}\u{94d}\u{937}", hindi_old, "\u{915}\u{94d}\u{937}\u{918}\u{91a}\u{91b}\u{91c}\u{91d}"),
        ("\u{1781}\u{17d2}\u{1798}", "\u{1782}\u{1783}\u{1784}", "\u{1781}\u{17d2}\u{1798}\u{1783}\u{1784}"),
        ("\u{1019}\u{1039}\u{1018}", "\u{101a}\u{101b}\u{101c}", "\u{1019}\u{1039}\u{1018}\u{101b}\u{101c}"),
        ("\u{915}\u{94d}\u{937}", "\u{915}\u{94d}\u{937} abc", "\u{915}\u{94d}\u{937} abc"),
        ("\u{915}\u{93f}\u{938}\u{940}", "\u{915}\u{93f}\u{938}\u{940} abc", "\u{915}\u{93f}\u{938}\u{940} abc"),
        ("e\u{301}", "e\u{301}bcd", "e\u{301}bcd"),
    ];
    for (typed, old, expected) in cases {
        let mut s = Session::new(wordcraft_doc::Document::from_text(old));
        run(&mut s, "text.overtype", json!({"value": true}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
        for c in typed.chars() {
            run(&mut s, "text.insert", json!({"text": c.to_string(), "raw": true}));
        }
        assert_eq!(s.doc.plain_text(StoryRef::Body), expected, "typing {typed:?} over {old:?}");
    }
}

#[test]
fn overtype_counts_typed_clusters_and_stops_before_an_invisible_marker() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("abc"));
    let at = Pos::body(0, 2);
    let bookmark = wordcraft_doc::InlineObject::BookmarkStart { name: "anchor".into() };
    s.doc.insert_object(&at, bookmark.clone(), &Default::default()).unwrap();
    run(&mut s, "text.overtype", json!({"value": true}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    run(&mut s, "text.insert", json!({"text": "e\u{301}", "raw": true}));
    assert_eq!(s.doc.para_at(&at).unwrap().text, "e\u{301}b\u{fffc}c");

    run(&mut s, "text.insert", json!({"text": "XY", "raw": true}));
    let para = s.doc.para_at(&at).unwrap();
    assert_eq!(para.text, "e\u{301}XY\u{fffc}c");
    assert_eq!(para.objects_with_offsets().next(), Some((5, &bookmark)));
}

#[test]
fn reject_all_takes_out_the_paragraph_breaks_a_tracked_paste_inserted() {
    // Issue #417: Paste's paragraph marks weren't tracked, so Reject All left the split.
    for text in ["X\nY", "\n"] {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": "AB", "raw": true}));
        run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 1}}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "edit.paste", json!({"text": text}));
        let (head, tail) = text.split_once('\n').unwrap_or_default();
        assert_eq!(texts(&s), [format!("a{}", head.to_lowercase()), format!("{}b", tail.to_lowercase())], "{text:?}");
        let pasted = texts(&s);
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(texts(&s), ["ab"], "{text:?}");
        assert!(s.doc.revisions.is_empty(), "{text:?}");
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "review.acceptAll", json!({}));
        assert_eq!(texts(&s), pasted, "{text:?}: accepting keeps the break");
    }
}

#[test]
fn tracked_replacement_keeps_inserted_paragraphs_on_accept() {
    for (original, replacement) in
        [("one", "A1\nB1"), ("one\ntwo", "A1\nB1"), ("one\ntwo", "A1\nB1\nC1"), ("第一行\nسطر ثان", "新しい行\nسطر جديد\nFinal")]
    {
        let mut s = Session::new(wordcraft_doc::Document::from_text(original));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "select.all", json!({}));
        let before = s.doc.body.clone();
        let depth = s.undo_depth();
        run(&mut s, "edit.pasteText", json!({"text": replacement}));
        assert_eq!(s.undo_depth(), depth + 1, "the replacement is one undo step");
        let pending = s.doc.clone();
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.body, before);
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.doc.body, pending.body);
        for reopen in [false, true] {
            let doc = if reopen { wordcraft_docx::read(&wordcraft_docx::write(&pending).unwrap()).unwrap() } else { pending.clone() };
            let mut accept = Session::new(doc.clone());
            run(&mut accept, "review.acceptAll", json!({}));
            assert_eq!(accept.doc.plain_text(StoryRef::Body), replacement, "{original:?}, reopen={reopen}");
            assert!(accept.doc.revisions.is_empty());
            let mut reject = Session::new(doc);
            run(&mut reject, "review.rejectAll", json!({}));
            assert_eq!(reject.doc.plain_text(StoryRef::Body), original, "reopen={reopen}");
            assert!(reject.doc.revisions.is_empty());
        }
    }
}

#[test]
fn tracked_replacement_split_preserves_original_marks_and_formatting() {
    let mut s = typed("old");
    s.author = "Original author".into();
    run(&mut s, "review.trackChanges", json!({"value": true}));
    typ(&mut s, "\nlast");
    let first = s.doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap();
    first.mark.bold = Some(true);
    first.mark.size = Some(14.0);
    first
        .format(0, first.len(), &|c| {
            c.bold = Some(true);
            c.size = Some(14.0);
        })
        .unwrap();
    first.props.space_after = Some(7.0);
    let original_mark = first.mark.clone();
    let original_props = first.props.clone();
    assert!(original_mark.ins.is_some());
    s.author = "Replacement author".into();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "edit.pasteText", json!({"text": "A1\nB1"}));
    let inserted = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert!(inserted.mark.ins.is_some());
    assert_ne!(inserted.mark.ins, original_mark.ins, "the new break belongs to the replacement author");
    assert_eq!(inserted.mark.del, None, "a new break is not the original deleted break");
    assert_eq!((inserted.mark.bold, inserted.mark.size), (Some(true), Some(14.0)));
    assert_eq!(inserted.props, original_props);
    let tail = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!(tail.mark.ins, original_mark.ins, "the original mark retains its insertion identity");
    assert!(tail.mark.del.is_some(), "the replacement still deletes the original mark");
    assert_eq!((tail.mark.bold, tail.mark.size), (Some(true), Some(14.0)));
    assert_eq!(tail.props, original_props);
}

#[test]
fn tracked_replacement_preserves_partial_selection_formatting() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("prefix old\nlast suffix"));
    run(&mut s, "para.bullets", json!({}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 6)}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(1, 4), "focus": Pos::body(1, 11)}));
    run(&mut s, "format.italic", json!({"value": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 7), "focus": Pos::body(1, 4)}));
    run(&mut s, "edit.pasteText", json!({"text": "A1\nB1"}));
    let pending = s.doc.clone();
    for reopen in [false, true] {
        let doc = if reopen { wordcraft_docx::read(&wordcraft_docx::write(&pending).unwrap()).unwrap() } else { pending.clone() };
        let mut accept = Session::new(doc);
        run(&mut accept, "review.acceptAll", json!({}));
        assert_eq!(accept.doc.plain_text(StoryRef::Body), "prefix A1\nB1 suffix");
        let first = accept.doc.para_at(&Pos::body(0, 0)).unwrap();
        assert!(first.props.numbering.is_some(), "the untouched prefix stays in its list");
        assert_eq!(first.props_of_char(0).bold, Some(true));
        let last = accept.doc.para_at(&Pos::body(1, 0)).unwrap();
        assert_eq!(last.props_of_char(last.len() - 1).italic, Some(true));
    }
}

#[test]
fn plain_text_paste_keeps_an_empty_paragraph_in_a_list() {
    // Issue #422: the pasted paragraph separators went through Enter, which ends the list on an
    // empty item, so `A\n\nB` lost its empty paragraph.
    // Paste of plain text from another program goes the same way.
    for (id, v) in [
        ("edit.pasteText", json!({"text": "A\n\nB"})),
        ("edit.pasteSpecial", json!({"as": "text", "text": "A\n\nB"})),
        ("edit.paste", json!({"text": "A\n\nB"})),
    ] {
        let mut s = s();
        run(&mut s, "para.bullets", json!({}));
        run(&mut s, id, v);
        assert_eq!(paras(&s), vec![para("A", Some(0)), para("", Some(0)), para("B", Some(0))], "{id}");
    }
    // Enter twice still ends the list.
    let mut s = s();
    run(&mut s, "para.bullets", json!({}));
    typ(&mut s, "A\n\nB");
    assert_eq!(paras(&s), vec![para("A", Some(0)), para("B", None)]);
}

/// Each body paragraph's text and paragraph formatting.
fn para_formats(s: &Session) -> Vec<(String, wordcraft_doc::props::ParaProps)> {
    s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| (p.text.clone(), p.props.clone())).collect()
}

/// Plain text from another program pastes as Keep Text Only does, as in Word: every pasted line
/// becomes a paragraph formatted like the paragraph it lands in. Paste gave the lines after the
/// first default formatting, and the text after the caret went with the last line, so a
/// right-to-left paragraph came out left-to-right from its second line on.
#[test]
fn plain_text_paste_gives_every_line_the_formatting_of_its_paragraph() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "بداية نهاية", "raw": true}));
    run(&mut s, "para.rtl", json!({}));
    run(&mut s, "para.indents", json!({"left": 18, "right": 36}));
    run(&mut s, "para.spacing", json!({"after": 12}));
    let before = para_formats(&s);
    let [(_, props)] = &before[..] else { panic!("{before:?}") };
    assert_eq!(props.bidi, Some(true));
    let off = "بداية ".len();
    for id in ["edit.paste", "edit.pasteText"] {
        run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": off}}));
        run(&mut s, id, json!({"text": "سطر أول\r\nسطر ثان\r\nسطر ثالث"}));
        let want: Vec<(String, _)> = ["بداية سطر أول", "سطر ثان", "سطر ثالثنهاية"].iter().map(|t| (t.to_string(), props.clone())).collect();
        assert_eq!(para_formats(&s), want, "{id}");
        // One undo step takes the whole paste out again.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(para_formats(&s), before, "{id}");
    }
}

/// Empty lines in pasted plain text come through as empty paragraphs, formatted like the rest,
/// and so does a line break at the end of the text. The text takes the formatting before the
/// caret.
#[test]
fn plain_text_paste_keeps_empty_lines_as_paragraphs() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Lead ", "raw": true}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "para.spacing", json!({"before": 6, "after": 18}));
    let props = para_formats(&s)[0].1.clone();
    run(&mut s, "edit.paste", json!({"text": "Alpha one.\n\nAlpha two.\n\n\nAlpha three.\n"}));
    let got = para_formats(&s);
    let texts: Vec<&str> = got.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(texts, ["Lead Alpha one.", "", "Alpha two.", "", "", "Alpha three.", ""]);
    assert!(got.iter().all(|(_, p)| *p == props), "{got:?}");
    assert_eq!(s.sel.focus, Pos::body(6, 0), "the caret ends after the pasted text");
    let bold = s.doc.body.iter().filter_map(|b| b.as_para()).all(|p| p.runs.iter().all(|r| r.props.bold == Some(true)));
    assert!(bold, "the pasted text takes the bold before the caret");
}

/// #713: Arabic or Hebrew typed into an empty paragraph makes it right-to-left; a paragraph that
/// already has letters, or whose style sets a direction, keeps its own.
#[test]
fn typing_rtl_letters_into_an_empty_paragraph_makes_it_rtl() {
    let bidi = |s: &Session, i: usize| s.doc.body.iter().filter_map(|b| b.as_para()).nth(i).and_then(|p| p.props.bidi);
    // Empty paragraph: the first Arabic letter flips it, the rest keep it.
    let s = typed("سلام");
    assert_eq!(bidi(&s, 0), Some(true));
    // Digits first, then Arabic: still no letters before, so it flips.
    let s = typed("1. سلام");
    assert_eq!(bidi(&s, 0), Some(true));
    // Latin first: Arabic typed later doesn't flip the paragraph.
    let s = typed("Hello سلام");
    assert_eq!(bidi(&s, 0), None);
    // A new paragraph after an RTL one starts its own detection.
    let s = typed("سلام\nHello");
    assert_eq!(bidi(&s, 1), Some(true), "Enter carries the paragraph's direction on, as in Word");
    // A style that sets left-to-right wins.
    let mut doc = Session::new(wordcraft_doc::Document::new());
    if let Some(st) = Arc::make_mut(&mut doc.doc.styles).get_mut("Normal") {
        st.para.bidi = Some(false);
    }
    typ(&mut doc, "سلام");
    assert_eq!(bidi(&doc, 0), None);
    // An opened paragraph without w:bidi lays out left-to-right whatever its text: the caret
    // after the Arabic word sits near the left margin, not the right one.
    let mut doc = typed("سلام");
    let path = doc.sel.focus.path.clone();
    if let Ok(p) = doc.doc.para_mut(StoryRef::Body, &path) {
        p.props.bidi = None;
        p.touch();
    }
    let x = doc.layout().caret(&doc.sel.focus).map(|c| c.x).unwrap_or(f32::MAX);
    assert!(x < 300.0, "left-to-right paragraph: caret at {x}");
}

/// Select All then Delete or Backspace empties the document, tables included (Word, #1198):
/// whether the text starts with a table or with a paragraph.
#[test]
fn select_all_then_delete_removes_tables() {
    let tables = |s: &Session| s.doc.body.iter().filter(|b| b.as_table().is_some()).count();
    for key in ["text.delete", "text.backspace"] {
        let mut s = typed("");
        run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
        typ(&mut s, "cell");
        assert_eq!(tables(&s), 1);
        run(&mut s, "select.all", json!({}));
        run(&mut s, key, json!({}));
        assert_eq!(tables(&s), 0, "{key}: a table at the start of the document goes");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "", "{key}");

        let mut s = typed("before\n");
        run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
        typ(&mut s, "cell");
        assert_eq!(tables(&s), 1);
        run(&mut s, "select.all", json!({}));
        run(&mut s, key, json!({}));
        assert_eq!(tables(&s), 0, "{key}: a table after text goes");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "", "{key}");
    }
}

/// #898: a click just after a citation at the end of a paragraph puts the caret before the
/// citation's hidden field end; what is typed there goes after the citation, as in Word, instead
/// of into its result (Zotero then reports the citation as edited by hand).
#[test]
fn typing_after_a_citation_goes_outside_its_field() {
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{InlineObject, Path};
    let mut doc = wordcraft_doc::Document::from_text("Cats purr ");
    let c = CharProps::default();
    let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    let start = p.len();
    p.insert_object(start, InlineObject::FieldStart { instr: "ADDIN ZOTERO_ITEM CSL_CITATION {}".into(), locked: false, dirty: false }, &c).unwrap();
    let n = p.insert_text(p.len(), "(Smith 2020)", &c).unwrap();
    p.insert_object(start + 3 + n, InlineObject::FieldEnd, &c).unwrap();
    let mut s = Session::new(doc);
    let end = Pos::body(0, s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len());
    let at = s.layout().caret(&end).unwrap();
    let hit = s.layout().hit(at.page, at.x + 20.0, at.top + at.height / 2.0, StoryRef::Body).unwrap();
    s.sel = crate::Selection::caret(hit);
    typ(&mut s, ". Dogs bark.");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Cats purr (Smith 2020). Dogs bark.");
    let f = s.doc.field_ranges(StoryRef::Body);
    assert_eq!(f.len(), 1);
    let inside = Pos { off: f[0].start.off + wordcraft_doc::para::OBJ.len_utf8(), ..f[0].start.clone() };
    assert_eq!(s.doc.copy_range(&inside, &f[0].end).plain_text(), "(Smith 2020)");
}

/// Tab in a table typed in right-to-left text (#2634): like Word, a table inserted in a
/// right-to-left paragraph is a right-to-left table, so its first cell stands at the right and
/// Tab moves to the cell on the left (the next one in reading order); Shift+Tab comes back. A
/// table inserted in a left-to-right paragraph is unchanged: Tab moves right.
#[test]
fn tab_in_a_table_inserted_in_right_to_left_text_moves_left() {
    // The caret's cell column and the x of that cell on the page.
    fn caret_cell_x(s: &mut Session) -> (usize, f32) {
        let (_, r, c) = s.sel.focus.path.cell().expect("caret in a cell");
        let x = s
            .layout()
            .pages
            .iter()
            .flat_map(|p| p.items.iter())
            .find_map(|it| match it {
                wordcraft_layout::Placed::Cell { rect, row, cell, covered: false, .. } if *row == r && *cell == c => Some(rect.x),
                _ => None,
            })
            .expect("cell laid out");
        (c, x)
    }
    for (keys, rtl) in [("مرحبا\n", true), ("Hello\n", false)] {
        let mut s = s();
        typ(&mut s, keys);
        run(&mut s, "insert.table", json!({"rows": 1, "cols": 3}));
        let t = s.doc.body.iter().find_map(|b| b.as_table()).expect("table");
        assert_eq!(t.props.bidi_visual, rtl, "{keys:?}: the table takes the paragraph's direction");
        let (c0, x0) = caret_cell_x(&mut s);
        typ(&mut s, "\t");
        let (c1, x1) = caret_cell_x(&mut s);
        assert_eq!((c0, c1), (0, 1), "{keys:?}: Tab goes to the next cell in reading order");
        assert_eq!(x1 < x0, rtl, "{keys:?}: Tab moves {} ({x0} -> {x1})", if rtl { "left" } else { "right" });
        run(&mut s, "text.backTab", json!({}));
        assert_eq!(caret_cell_x(&mut s), (0, x0), "{keys:?}: Shift+Tab comes back");
    }
}

#[test]
fn ctrl_tab_inserts_a_tab_inside_a_table_cell() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    typ(&mut s, "A");
    run(&mut s, "text.insertTab", json!({}));
    typ(&mut s, "B");
    let (_, r, c) = s.sel.focus.path.cell().expect("caret in a cell");
    assert_eq!((r, c), (0, 0), "Ctrl+Tab stays in the cell");
    assert_eq!(s.doc.para_at(&s.sel.focus).map(|p| p.text.as_str()), Some("A\tB"));
}

/// A .docx of two paragraphs in two sections, as Word writes it: the first section's properties
/// in the first paragraph's mark (portrait), the last section's in the body (landscape, starting
/// as `kind`).
fn two_section_docx(kind: &str) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let files = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string(),
        ),
        (
            "word/document.xml",
            format!(
                r#"<w:document xmlns:w="{W}"><w:body><w:p><w:pPr><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:pPr><w:r><w:t>One.</w:t></w:r></w:p><w:p><w:r><w:t>Two.</w:t></w:r></w:p><w:sectPr><w:type w:val="{kind}"/><w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/></w:sectPr></w:body></w:document>"#
            ),
        ),
    ];
    let mut zip = craft_zip::Writer::new();
    for (name, data) in files {
        zip.add(name, data.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

/// #2127: Backspace just after a section break, or Delete just before it, removes the break, as
/// in Word: the two paragraphs join, the text before the break takes the following section's
/// page setup, and Undo brings the break back. Imported breaks and ones made here alike.
#[test]
fn backspace_and_delete_remove_a_section_break() {
    let made_here = || {
        let mut s = typed("One.Two.");
        s.sel = crate::Selection::caret(Pos::body(0, 4));
        run(&mut s, "layout.break", json!({"kind": "nextPage"}));
        s
    };
    for source in ["nextPage", "continuous", "made here"] {
        for (key, caret) in [("text.backspace", Pos::body(1, 0)), ("text.delete", Pos::body(0, 4))] {
            let mut s = match source {
                "made here" => made_here(),
                kind => Session::new(crate::io::open_bytes("s.docx", &two_section_docx(kind)).unwrap()),
            };
            assert_eq!(s.doc.sections().len(), 2, "{source}");
            assert_eq!(s.doc.plain_text(StoryRef::Body), "One.\nTwo.", "{source}");
            let after = s.doc.sections().last().map(|(_, sp)| (**sp).clone()).unwrap();
            s.sel = crate::Selection::caret(caret);
            run(&mut s, key, json!({}));
            assert_eq!(s.doc.plain_text(StoryRef::Body), "One.Two.", "{source} {key}");
            let sections = s.doc.sections();
            assert_eq!(sections.len(), 1, "{source} {key}: the break is gone");
            assert_eq!(*sections[0].1, after, "{source} {key}: the following section's setup");
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc.plain_text(StoryRef::Body), "One.\nTwo.", "{source} {key}: undo");
            assert_eq!(s.doc.sections().len(), 2, "{source} {key}: undo brings the break back");
        }
    }
}

/// A .docx laid out like the one attached to #2127: a continuous section break, with the
/// document's only header, on the mark of an empty paragraph after "One.", and the last
/// section (nextPage, no header of its own, so linked to the previous one) in the body.
/// `then` adds a paragraph after the break; without it the break is on the last paragraph and
/// the last section has none.
fn break_on_the_last_paragraph_docx(then: Option<&str>) -> Vec<u8> {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let then = then.map(|t| format!("<w:p><w:r><w:t>{t}</w:t></w:r></w:p>")).unwrap_or_default();
    let files = [
        (
            "[Content_Types].xml",
            r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/><Override PartName="/word/header1.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml"/></Types>"#.to_string(),
        ),
        (
            "_rels/.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#.to_string(),
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#.to_string(),
        ),
        ("word/header1.xml", format!(r#"<w:hdr xmlns:w="{W}"><w:p><w:r><w:t>Lab report</w:t></w:r></w:p></w:hdr>"#)),
        (
            "word/document.xml",
            format!(
                r#"<w:document xmlns:w="{W}" xmlns:r="{R}"><w:body><w:p><w:r><w:t>One.</w:t></w:r></w:p><w:p><w:pPr><w:sectPr><w:headerReference w:type="default" r:id="rId2"/><w:type w:val="continuous"/><w:pgSz w:w="11920" w:h="16850"/><w:pgMar w:top="1320" w:right="1275" w:bottom="280" w:left="1417" w:header="480" w:footer="0" w:gutter="0"/></w:sectPr></w:pPr></w:p>{then}<w:sectPr><w:type w:val="nextPage"/><w:pgSz w:w="11920" w:h="16850"/><w:pgMar w:top="1320" w:right="1275" w:bottom="280" w:left="1417" w:header="480" w:footer="0" w:gutter="0"/></w:sectPr></w:body></w:document>"#
            ),
        ),
    ];
    let mut zip = craft_zip::Writer::new();
    for (name, data) in files {
        zip.add(name, data.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

/// #2127: Delete at the end of the last paragraph removes a section break on its mark too,
/// though there's no paragraph after it to join. The text takes the last section's setup, and
/// the header the last section showed by linking to the removed one stays. Removing the break
/// by joining two paragraphs keeps that header as well. Undo brings the break back.
#[test]
fn delete_removes_a_section_break_on_the_last_paragraph() {
    for then in [None, Some("Two.")] {
        let mut s = Session::new(crate::io::open_bytes("s.docx", &break_on_the_last_paragraph_docx(then)).unwrap());
        let sections = s.doc.sections();
        assert_eq!(sections.len(), 2, "{then:?}");
        let header = sections[0].1.headers.default;
        assert!(header.is_some() && sections[1].1.headers.default.is_none(), "{then:?}: the header is on the break's section");
        let mut after = sections[1].1.clone();
        after.headers.default = header;
        s.sel = crate::Selection::caret(Pos::body(1, 0));
        run(&mut s, "text.delete", json!({}));
        let text = if then.is_some() { "One.\nTwo." } else { "One.\n" };
        assert_eq!(s.doc.plain_text(StoryRef::Body), text, "{then:?}");
        let sections = s.doc.sections();
        assert_eq!(sections.len(), 1, "{then:?}: the break is gone");
        assert_eq!(*sections[0].1, after, "{then:?}: the last section's setup, with the header");
        run(&mut s, "edit.undo", json!({}));
        let sections = s.doc.sections();
        assert_eq!(sections.len(), 2, "{then:?}: undo brings the break back");
        assert_eq!((sections[0].1.headers.default, sections[1].1.headers.default), (header, None), "{then:?}: undo");
    }
}

fn first_letter_list(s: &Session) -> Vec<String> {
    s.prefs.autocorrect.exceptions.clone()
}

/// Undoing an automatic sentence capital adds the word before it to the First Letter exceptions
/// (Word: "Automatically add words to list", #1857); typing the line again isn't capitalised.
#[test]
fn undoing_a_sentence_capital_adds_a_first_letter_exception() {
    let mut s = typed("hello there. world ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. World ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. world ");
    assert_eq!(first_letter_list(&s), ["there."]);
    run(&mut s, "text.newParagraph", json!({}));
    typ(&mut s, "x there. world ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. world \nX there. world ");
}

#[test]
fn backspacing_a_sentence_capital_and_retyping_adds_a_first_letter_exception() {
    let mut s = typed("hello there. world ");
    typ(&mut s, "\u{8}\u{8}\u{8}\u{8}\u{8}\u{8}world ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. world ");
    assert_eq!(first_letter_list(&s), ["there."]);
}

#[test]
fn automatic_exceptions_can_be_turned_off() {
    let mut s = typed("");
    run(&mut s, "tools.autocorrect", json!({"autoAddFirstLetter": false}));
    typ(&mut s, "hello there. world ");
    run(&mut s, "edit.undo", json!({}));
    assert!(first_letter_list(&s).is_empty());
    let mut s = typed("");
    run(&mut s, "tools.autocorrect", json!({"autoAddFirstLetter": false}));
    typ(&mut s, "hello there. world \u{8}\u{8}\u{8}\u{8}\u{8}\u{8}world ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. World ");
    assert!(first_letter_list(&s).is_empty());
}

#[test]
fn undoing_a_replacement_adds_no_exception() {
    let mut s = typed("so teh ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So the ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So teh ");
    assert!(first_letter_list(&s).is_empty());
    assert!(s.prefs.autocorrect.entries.is_empty() && s.prefs.autocorrect.removed.is_empty());
    typ(&mut s, "and teh ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So teh and the ");
}

#[test]
fn backspacing_an_automatic_i_keeps_the_retyped_word_lowercase() {
    let mut s = typed("so i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I ");
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So i");
    typ(&mut s, " want this and i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So i want this and I ");

    let mut s = typed("so i ");
    typ(&mut s, "\u{8}\u{8}i want this and i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So i want this and I ");

    let s = typed("i \u{8}\u{8}i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "i ");

    let s = typed("so I \u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I");
}

#[test]
fn automatic_i_keeps_pending_first_letter_exception_from_earlier_sentence_capital() {
    let mut s = typed("hello there. so i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. So I ");
    // Backspacing back to "hello there. " and retyping "so " still learns "there.".
    typ(&mut s, "\u{8}\u{8}\u{8}\u{8}\u{8}so ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. so ");
    assert_eq!(first_letter_list(&s), ["there."]);

    // Restoring lowercase "i" first still leaves the earlier sentence-capital record intact.
    let mut s = typed("hello there. so i ");
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. So i");
    typ(&mut s, " \u{8}\u{8}\u{8}\u{8}\u{8}so ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello there. so ");
    assert_eq!(first_letter_list(&s), ["there."]);
}

#[test]
fn restoring_a_lowercase_i_preserves_the_deleted_separators_formatting_for_typing() {
    let mut s = typed("so ");
    run(&mut s, "format.bold", json!({"value": true}));
    typ(&mut s, "i");
    run(&mut s, "format.bold", json!({"value": false}));
    typ(&mut s, " ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I ");
    assert!(bold_at(&s, 3) && !bold_at(&s, 4));

    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So i");
    assert!(bold_at(&s, 3));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(false));
    typ(&mut s, "x");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So ix");
    assert!(!bold_at(&s, 4), "the deleted separator was plain");
}

#[test]
fn moving_the_caret_away_and_back_drops_the_pending_lowercase_i_restore() {
    let mut s = typed("so i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I ");
    run(&mut s, "caret.left", json!({}));
    run(&mut s, "caret.right", json!({}));
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I", "caret move via command clears pronoun restore");

    let mut s = typed("so i ");
    let after = s.sel.clone();
    let start = crate::Selection::caret(Pos { off: 0, ..after.focus.clone() });
    s.set_selection(start);
    s.set_selection(after);
    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So I", "caret move via set_selection clears pronoun restore");
}

#[test]
fn restoring_a_lowercase_i_keeps_its_hyperlink() {
    let mut s = typed("so ");
    run(&mut s, "insert.link", json!({"url": "https://example.org/", "text": "ab"}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 4}}));
    typ(&mut s, " i ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So a I b");
    assert_eq!(links(&s), [("a I b".into(), false)]);

    typ(&mut s, "\u{8}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So a ib");
    assert_eq!(links(&s), [("a ib".into(), false)]);
    typ(&mut s, "x");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So a ixb");
    assert_eq!(links(&s), [("a ib".into(), false)], "the next letter uses the unlinked separator formatting");
}

/// Checked in Word for Mac: the same rule as First Letter.
#[test]
fn undoing_an_initial_caps_fix_adds_an_initial_caps_exception() {
    let mut s = typed("so TWo ");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.prefs.autocorrect.initial_caps_exceptions, ["TWo"]);
    typ(&mut s, "and TWo ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "So TWo and TWo ");
}

#[test]
fn undoing_other_edits_after_a_capital_adds_no_exception() {
    // Typing more, then one Undo, and a second Undo that reverses the capital's step later.
    let mut s = typed("hello there. world more text");
    run(&mut s, "edit.undo", json!({}));
    assert!(first_letter_list(&s).is_empty());
    run(&mut s, "edit.undo", json!({}));
    assert!(first_letter_list(&s).is_empty(), "only the Undo that reverses the capital itself counts");
}

#[test]
fn a_full_undo_history_does_not_match_later_undos() {
    let mut s = typed("");
    for _ in 0..300 {
        typ(&mut s, "x\n");
    }
    typ(&mut s, "hello there. world more text\nand more");
    run(&mut s, "edit.undo", json!({}));
    assert!(first_letter_list(&s).is_empty());
}

#[test]
fn a_new_document_forgets_the_capital() {
    let mut s = typed("hello there. world ");
    run(&mut s, "file.new", json!({}));
    typ(&mut s, "abc\ndef\nghi\njkl");
    for _ in 0..8 {
        let _ = s.run("edit.undo", &json!({}));
    }
    assert!(first_letter_list(&s).is_empty());
}

#[test]
fn an_overlong_word_is_not_added_as_an_exception() {
    let mut s = typed(&format!("hi {}. world ", "a".repeat(5000)));
    run(&mut s, "edit.undo", json!({}));
    assert!(first_letter_list(&s).is_empty());
}

/// Each body paragraph's laid-out number (`None`: none) and its style.
fn numbers(s: &mut Session) -> Vec<(Option<String>, String)> {
    let l = s.layout();
    let labels: Vec<Option<String>> = l
        .pages
        .iter()
        .flat_map(|p| &p.items)
        .filter_map(|i| {
            if let wordcraft_layout::Placed::Lines { para, l0: 0, .. } = i { Some(para.label.as_ref().map(|lb| lb.text.clone())) } else { None }
        })
        .collect();
    let styles = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.props.style.clone().unwrap_or_else(|| "Normal".into()));
    labels.into_iter().zip(styles).collect()
}

fn num(label: Option<&str>, style: &str) -> (Option<String>, String) {
    (label.map(str::to_string), style.to_string())
}

/// #1793 (Word for Mac, 2026-10-15): after the "1 / 1.1 / 1.1.1" heading list, a new Heading 2
/// typed after "Three" is numbered 2.1 on its own; the body text after it stays unnumbered.
#[test]
fn a_new_heading_after_a_heading_linked_list_is_numbered() {
    let mut s = s();
    typ(&mut s, "One");
    run(&mut s, "para.heading1", json!({}));
    typ(&mut s, "\nTwo");
    run(&mut s, "para.heading2", json!({}));
    typ(&mut s, "\nThree");
    run(&mut s, "para.heading1", json!({}));
    // The caret in "Three" (a Heading 1, the list's first level).
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    run(&mut s, "caret.docEnd", json!({}));
    typ(&mut s, "\n");
    run(&mut s, "para.heading2", json!({}));
    typ(&mut s, "Four\nBody");
    assert_eq!(
        numbers(&mut s),
        [num(Some("1"), "Heading1"), num(Some("1.1"), "Heading2"), num(Some("2"), "Heading1"), num(Some("2.1"), "Heading2"), num(None, "Normal")]
    );
}

/// #1793: plain Numbering on a Heading 1 numbers it "1." and keeps Heading 1 (Word: "1. One").
#[test]
fn numbering_a_heading_keeps_the_heading_style() {
    let mut s = s();
    typ(&mut s, "One");
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "para.numbering", json!({}));
    assert_eq!(numbers(&mut s), [num(Some("1."), "Heading1")]);
}

/// #1793: applying a heading style that carries list numbering numbers the paragraph, even one
/// whose numbering was switched off before.
#[test]
fn applying_a_numbered_heading_style_numbers_the_paragraph() {
    let mut s = s();
    typ(&mut s, "One");
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "list.multilevelPreset", json!({"preset": "headings"}));
    typ(&mut s, "\nTwo");
    run(&mut s, "para.numbering", json!({}));
    run(&mut s, "para.numbering", json!({"off": true}));
    assert_eq!(numbers(&mut s)[1].0, None);
    run(&mut s, "para.heading2", json!({}));
    assert_eq!(numbers(&mut s), [num(Some("1"), "Heading1"), num(Some("1.1"), "Heading2")]);
}

/// #1793: "1. " typed at the start of a heading numbers it and keeps the heading style; only
/// body text becomes List Paragraph.
#[test]
fn typing_1_dot_in_a_heading_keeps_the_heading_style() {
    let mut s = s();
    run(&mut s, "para.heading1", json!({}));
    typ(&mut s, "1. One\n");
    run(&mut s, "para.normal", json!({}));
    typ(&mut s, "1. Body");
    assert_eq!(numbers(&mut s), [num(Some("1."), "Heading1"), num(Some("1."), "ListParagraph")]);
    for (style, keys) in [("Heading2", "a) Part"), ("Subtitle", "1. Item")] {
        let mut s = self::s();
        run(&mut s, "para.style", json!({"style": style}));
        typ(&mut s, keys);
        let got = numbers(&mut s);
        assert_eq!(got.len(), 1);
        assert!(got[0].0.is_some(), "{style}: a list");
        assert_eq!(got[0].1, style);
    }
}

// Backspace and Delete on selected tables, rows and columns (Word for Mac, #1844).

/// "before", a 3×3 table with cells `a1`…`c3` (column letter, row number), "after"; the caret
/// in the cell at row `r`, column `c`.
fn table_between(r: u32, c: u32) -> Session {
    let mut s = typed("before\n");
    run(&mut s, "insert.table", json!({"rows": 3, "cols": 3}));
    typ(&mut s, "a1\tb1\tc1\ta2\tb2\tc2\ta3\tb3\tc3");
    run(&mut s, "caret.docEnd", json!({}));
    typ(&mut s, "after");
    let shape: Vec<&str> = s.doc.body.iter().map(|b| if b.as_table().is_some() { "table" } else { "para" }).collect();
    assert_eq!(shape, ["para", "table", "para"], "setup");
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, r, c, 0], "off": 0}}));
    s
}

fn tables(s: &Session) -> usize {
    s.doc.body.iter().filter(|b| b.as_table().is_some()).count()
}

/// The first top-level table's cells, row by row (tracked deletions included).
fn table_cells(s: &Session) -> Vec<Vec<String>> {
    s.doc
        .body
        .iter()
        .find_map(|b| b.as_table())
        .map(|t| {
            t.rows
                .iter()
                .map(|r| r.cells.iter().map(|c| c.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect()).collect())
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn backspace_with_the_whole_table_selected_removes_the_table() {
    let mut s = table_between(1, 1);
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(tables(&s), 0, "the table stays: {:?}", table_cells(&s));
    assert_eq!(texts(&s), ["before", "after"]);
    // The caret is in the paragraph that followed the table.
    assert_eq!(s.sel.focus, Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(1), off: 0 });
    assert!(s.sel.is_collapsed());
    // One undo brings it back.
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(tables(&s), 1);
    assert_eq!(table_cells(&s), [["a1", "b1", "c1"], ["a2", "b2", "c2"], ["a3", "b3", "c3"]]);
}

#[test]
fn delete_with_the_whole_table_selected_clears_the_cells_and_keeps_the_table() {
    let mut s = table_between(0, 0);
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(tables(&s), 1);
    assert_eq!(table_cells(&s), [["", "", ""], ["", "", ""], ["", "", ""]]);
    assert_eq!(texts(&s), ["before", "after"]);
}

#[test]
fn delete_or_backspace_with_the_table_and_the_paragraph_after_selected_removes_the_table() {
    for key in ["text.delete", "text.backspace"] {
        // From the first cell to the end of the document: Word's rule widens it to whole rows.
        let mut s = table_between(0, 0);
        run(&mut s, "caret.docEnd", json!({"extend": true}));
        run(&mut s, key, json!({}));
        assert_eq!(tables(&s), 0, "{key}: {:?}", table_cells(&s));
        assert_eq!(texts(&s), ["before", ""], "{key}");
    }
}

#[test]
fn delete_or_backspace_with_the_paragraph_before_and_the_table_selected_removes_the_table() {
    for key in ["text.delete", "text.backspace"] {
        // From the start of "before" down into the last row: the rows are taken whole.
        let mut s = table_between(0, 0);
        run(&mut s, "caret.docStart", json!({}));
        for _ in 0..3 {
            run(&mut s, "caret.down", json!({"extend": true}));
        }
        assert_eq!(s.sel.focus.path.cell().map(|(_, r, _)| r), Some(2), "{key}: the selection reaches the last row");
        run(&mut s, key, json!({}));
        assert_eq!(tables(&s), 0, "{key}: {:?}", table_cells(&s));
        assert_eq!(texts(&s), ["after"], "{key}");
        assert_eq!(s.sel.focus, Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 0 }, "{key}");
    }
}

#[test]
fn backspace_deletes_selected_rows_and_delete_clears_them() {
    let mut s = table_between(1, 0);
    run(&mut s, "table.selectRow", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(table_cells(&s), [["a1", "b1", "c1"], ["a3", "b3", "c3"]]);

    let mut s = table_between(1, 0);
    run(&mut s, "table.selectRow", json!({}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(table_cells(&s), [["a1", "b1", "c1"], ["", "", ""], ["a3", "b3", "c3"]]);
}

#[test]
fn backspace_deletes_selected_columns_and_delete_clears_them() {
    let mut s = table_between(0, 1);
    run(&mut s, "table.selectColumn", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(table_cells(&s), [["a1", "c1"], ["a2", "c2"], ["a3", "c3"]]);

    let mut s = table_between(0, 1);
    run(&mut s, "table.selectColumn", json!({}));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(table_cells(&s), [["a1", "", "c1"], ["a2", "", "c2"], ["a3", "", "c3"]]);
}

#[test]
fn promote_and_demote_only_change_list_levels_in_selected_cells() {
    for (command, changed_level) in [("para.promote", 0), ("para.demote", 2)] {
        let mut s = table_between(0, 1);
        let num = Arc::make_mut(&mut s.doc.numbering).try_add_list(wordcraft_doc::ListKind::Numbered).unwrap();
        let story = StoryRef::Body;
        for path in s.doc.para_paths(story) {
            s.doc.para_mut(story, &path).unwrap().props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 1 });
        }

        run(&mut s, "table.selectColumn", json!({}));
        let range = s.cell_range().unwrap().clone();
        assert_eq!((range.rows, range.cols), ((0, 2), (1, 1)));
        let selected = s.sel.clone();
        run(&mut s, command, json!({}));
        assert_eq!(s.sel, selected);
        for path in s.doc.para_paths(story) {
            let expected = if path.cell().is_some_and(|(_, _, col)| col == 1) { changed_level } else { 1 };
            let actual = s.doc.para(story, &path).unwrap().props.numbering;
            assert_eq!(actual, Some(wordcraft_doc::props::NumRef { num, level: expected }), "{command}: {path:?}");
        }

        run(&mut s, "edit.undo", json!({}));
        for path in s.doc.para_paths(story) {
            assert_eq!(
                s.doc.para(story, &path).unwrap().props.numbering,
                Some(wordcraft_doc::props::NumRef { num, level: 1 }),
                "undo {command}: {path:?}",
            );
        }
    }
}

#[test]
fn promote_keeps_the_heading_at_the_end_of_a_text_selection_in_scope() {
    let mut s = typed("First\nSecond\nThird");
    for index in 0..3 {
        run(&mut s, "caret.set", json!({"pos": Pos::body(index, 0)}));
        run(&mut s, "para.style", json!({"style": "Heading2"}));
    }
    assert_eq!(wordcraft_layout::outline::levels(&s.doc), [2, 2, 2]);
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 1), "focus": Pos::body(1, 0)}));
    assert!(s.cell_range().is_none());
    run(&mut s, "para.promote", json!({}));
    assert_eq!(wordcraft_layout::outline::levels(&s.doc), [1, 1, 2]);
}

/// The first top-level table's cells, row by row, one entry per block: a paragraph's text, or
/// `<table>` for a nested table.
fn cell_blocks(s: &Session) -> Vec<Vec<Vec<String>>> {
    let block = |b: &std::sync::Arc<wordcraft_doc::Block>| b.as_para().map_or_else(|| "<table>".to_string(), |p| p.plain_text());
    s.doc
        .body
        .iter()
        .find_map(|b| b.as_table())
        .map(|t| t.rows.iter().map(|r| r.cells.iter().map(|c| c.blocks.iter().map(block).collect()).collect()).collect())
        .unwrap_or_default()
}

#[test]
fn delete_on_whole_cells_leaves_one_empty_paragraph_in_each() {
    // a1 starts with a nested table and holds three paragraphs (centred, centred, right-aligned),
    // b2 holds a nested table after its text (#2802).
    let setup = || {
        let mut s = table_between(0, 0);
        run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, 0, 0, 0], "off": 2}}));
        run(&mut s, "para.alignCenter", json!({}));
        typ(&mut s, "\nX\nY");
        run(&mut s, "para.alignRight", json!({}));
        run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, 1, 1, 0], "off": 2}}));
        run(&mut s, "text.newParagraph", json!({}));
        run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
        typ(&mut s, "n");
        let b2 = |s: &Session| s.doc.body.get(1).and_then(|b| b.as_table()).map(|t| t.rows[1].cells[1].blocks.clone()).unwrap_or_default();
        let nested = b2(&s).iter().find(|b| b.as_table().is_some()).map(|b| (**b).clone()).expect("setup: a table nested in b2");
        s.doc.insert_block(StoryRef::Body, &wordcraft_doc::Path(vec![1, 0, 0, 0]), nested).unwrap();
        s
    };
    let all: Vec<(usize, usize)> = (0..3).flat_map(|r| (0..3).map(move |c| (r, c))).collect();
    let cases: [(&str, (usize, usize), &str, Vec<(usize, usize)>); 5] = [
        ("table.selectRow", (0, 0), "text.delete", vec![(0, 0), (0, 1), (0, 2)]),
        ("table.selectColumn", (0, 0), "text.delete", vec![(0, 0), (1, 0), (2, 0)]),
        ("table.selectRow", (1, 1), "text.delete", vec![(1, 0), (1, 1), (1, 2)]),
        ("table.selectTable", (0, 0), "text.delete", all),
        // One cell of several: Backspace clears it too.
        ("table.selectCell", (0, 0), "text.backspace", vec![(0, 0)]),
    ];
    for (select, (r, c), key, cleared) in cases {
        let mut s = setup();
        let before = cell_blocks(&s);
        assert_eq!(before[0][0], ["<table>", "a1", "X", "Y"], "setup");
        assert!(before[1][1].len() > 2 && before[1][1].contains(&"<table>".to_string()), "setup: {:?}", before[1][1]);
        // a1's first paragraph is after the nested table.
        let first = usize::from((r, c) == (0, 0));
        run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, r, c, first], "off": 0}}));
        run(&mut s, select, json!({}));
        run(&mut s, key, json!({}));
        let mut want = before.clone();
        for &(r, c) in &cleared {
            want[r][c] = vec![String::new()];
        }
        assert_eq!(cell_blocks(&s), want, "{select} {key}");
        // The paragraph left keeps the cell's last paragraph's formatting (its mark ends the cell).
        if cleared.contains(&(0, 0)) {
            let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path(vec![1, 0, 0, 0])).map(|p| p.props.align);
            assert_eq!(p, Some(Some(wordcraft_doc::props::Align::Right)), "{select} {key}");
        }
        assert!(s.sel.is_collapsed(), "{select} {key}");
        assert_eq!(s.sel.focus.path.cell().map(|(_, r, c)| (r, c)), cleared.first().copied(), "{select} {key}");
        // One undo brings everything back.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(cell_blocks(&s), before, "{select} {key}: undo");
    }
}

#[test]
fn backspace_on_a_selected_nested_table_removes_only_it() {
    let mut s = table_between(1, 1);
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, 1, 1, 0], "off": 2}}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    typ(&mut s, "x");
    let cell_blocks = |s: &Session| {
        s.doc
            .body
            .iter()
            .find_map(|b| b.as_table())
            .and_then(|t| t.rows.get(1)?.cells.get(1))
            .map(|c| c.blocks.iter().filter(|b| b.as_table().is_some()).count())
    };
    assert_eq!(cell_blocks(&s), Some(1), "setup: a table nested in b2");
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(cell_blocks(&s), Some(0), "the nested table stays");
    assert_eq!(tables(&s), 1, "the outer table goes too");
    // The caret is in the cell's paragraph after where the nested table was.
    assert_eq!(s.sel.focus.path.cell().map(|(t, r, c)| (t.0, r, c)), Some((vec![1], 1, 1)));
    assert!(s.doc.para_at(&s.sel.focus).is_some());
}

#[test]
fn backspace_on_a_selected_table_that_is_the_only_block_leaves_an_empty_paragraph() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2}));
    typ(&mut s, "x");
    s.doc.body.retain(|b| b.as_table().is_some());
    assert_eq!(s.doc.body.len(), 1, "setup: the table is the only block");
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(tables(&s), 0);
    assert_eq!(texts(&s), [""]);
    assert!(s.doc.para_at(&s.sel.focus).is_some(), "the caret is in a paragraph: {:?}", s.sel.focus);
}

#[test]
fn tracked_backspace_on_a_selected_table_marks_its_text_deleted_like_delete_table() {
    let mut s = table_between(0, 0);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "table.selectTable", json!({}));
    run(&mut s, "text.backspace", json!({}));
    // Like Table Layout › Delete Table with tracking on: the structure stays, the text is marked deleted.
    assert_eq!(tables(&s), 1);
    assert_eq!(table_cells(&s), [["a1", "b1", "c1"], ["a2", "b2", "c2"], ["a3", "b3", "c3"]]);
    assert_eq!(s.doc.final_text(StoryRef::Body).replace(['\t', '\n'], ""), "Beforeafter");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.final_text(StoryRef::Body).replace(['\t', '\n'], ""), "Beforea1b1c1a2b2c2a3b3c3after");
    assert!(s.doc.revisions.is_empty());
}

/// One selected cell isn't a whole row or column, even in a one-row or one-column table:
/// Backspace clears it (Word's cell selection has no end-of-row mark).
#[test]
fn backspace_on_one_selected_cell_of_a_one_row_or_one_column_table_clears_it() {
    for (rows, cols, at) in [(1, 3, [0, 1]), (3, 1, [1, 0])] {
        let mut s = typed("before\n");
        run(&mut s, "insert.table", json!({"rows": rows, "cols": cols}));
        typ(&mut s, "x\ty\tz");
        run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1, at[0], at[1], 0], "off": 0}}));
        run(&mut s, "table.selectCell", json!({}));
        run(&mut s, "text.backspace", json!({}));
        let want: Vec<Vec<String>> =
            if rows == 1 { vec![vec!["x".into(), "".into(), "z".into()]] } else { vec![vec!["x".into()], vec!["".into()], vec!["z".into()]] };
        assert_eq!(table_cells(&s), want, "{rows}×{cols}");
    }
}

/// #1670: smart quotes in Hebrew follow the characters around the quote in logical order, as
/// Word does (Word for Mac 16.113.4): an opening “ after a space or at the start, a closing ”
/// after a letter, and ” inside an acronym (צה"ל), not gershayim; ' after a letter is ’.
#[test]
fn smart_quotes_in_hebrew_use_logical_order() {
    let bidi = |s: &Session| s.doc.body.iter().filter_map(|b| b.as_para()).next().and_then(|p| p.props.bidi);
    let s = typed("הוא אמר \"שלום\" לי");
    assert_eq!(bidi(&s), Some(true), "a right-to-left paragraph");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "הוא אמר “שלום” לי");
    let s = typed("\"שלום\"");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "“שלום”");
    let s = typed("צה\"ל ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "צה”ל ");
    let s = typed("ג'ירפה 'כן'");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "ג’ירפה ‘כן’");
}

/// #1923: Turkish and Azerbaijani case mapping (i↔İ, ı↔I) in AutoCorrect, checked against Word
/// with Turkish proofing; other languages keep the Unicode default.
#[test]
fn autocorrect_capitalisation_follows_turkic_case_mapping() {
    for tag in ["tr-TR", "az-AZ"] {
        let mut s = s();
        run(&mut s, "review.language", json!({"lang": tag, "default": true}));
        typ(&mut s, "istanbul güzel. ");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "İstanbul güzel. ", "{tag}: i capitalises to İ");
        let mut s = self::s();
        run(&mut s, "review.language", json!({"lang": tag, "default": true}));
        typ(&mut s, "İNgilizce ");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "İngilizce ", "{tag}: İ kept, N lowercased, no combining dot");
        let mut s = self::s();
        run(&mut s, "review.language", json!({"lang": tag, "default": true}));
        typ(&mut s, "ılık ırmak. ");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Ilık ırmak. ", "{tag}: ı capitalises to I");
        let mut s = self::s();
        run(&mut s, "review.language", json!({"lang": tag, "default": true}));
        typ(&mut s, "iSTANBUL ");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "İstanbul ", "{tag}: cAPS LOCK fix");
        let mut s = self::s();
        run(&mut s, "review.language", json!({"lang": tag, "default": true}));
        typ(&mut s, "kızım. TIklamak ");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Kızım. Tıklamak ", "{tag}: TWo INitial CApitals lowercases I to ı");
    }
    // Other languages are unchanged; a stray İ still lowercases to a single "i".
    let mut s = s();
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    typ(&mut s, "istanbul güzel. ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Istanbul güzel. ");
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    typ(&mut s, "İNgilizce ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "İngilizce ", "no combining dot in any language");
    // #3503: two initial capitals and caps-lock with a stray İ in English.
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    typ(&mut s, "Wİrd ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Wird ", "two initial capitals lowercases İ to i in English");
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    typ(&mut s, "wİRD ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Wird ", "caps-lock slip fixes wİRD to Wird in English");
}

/// #3479: Format > Change Case follows the same Turkic case mapping as AutoCorrect, using
/// each run's own language; other languages keep the Unicode default.
#[test]
fn change_case_follows_turkic_case_mapping() {
    for tag in ["tr-TR", "az-AZ", "crh"] {
        for (mode, input, want) in [
            ("upper", "istanbul ışık", "İSTANBUL IŞIK"),
            ("lower", "İSTANBUL IŞIK", "istanbul ışık"),
            ("title", "istanbul ışık", "İstanbul Işık"),
            ("sentence", "istanbul. izmir. ışık.", "İstanbul. İzmir. Işık."),
            ("toggle", "iIİı", "İıiI"),
        ] {
            let mut s = s();
            run(&mut s, "review.language", json!({"lang": tag, "default": true}));
            run(&mut s, "text.insert", json!({"text": input, "raw": true}));
            run(&mut s, "select.all", json!({}));
            run(&mut s, "format.changeCase", json!({"mode": mode}));
            assert_eq!(s.doc.plain_text(StoryRef::Body), want, "{tag} {mode}");
        }
    }
    // Other languages keep the Unicode default.
    let mut s = self::s();
    run(&mut s, "review.language", json!({"lang": "en-US", "default": true}));
    run(&mut s, "text.insert", json!({"text": "istanbul", "raw": true}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "title"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Istanbul", "en-US");
    // Mixed runs: each run's own language decides.
    for (mode, first, second, want) in [
        ("lower", "IŞIK ", "IŞIK", "ışık işik"),
        ("title", "istanbul ", "istanbul", "İstanbul Istanbul"),
        ("upper", "istanbul ", "istanbul", "İSTANBUL ISTANBUL"),
    ] {
        let mut s = self::s();
        run(&mut s, "review.language", json!({"lang": "tr-TR"}));
        run(&mut s, "text.insert", json!({"text": first, "raw": true}));
        run(&mut s, "review.language", json!({"lang": "en-US"}));
        run(&mut s, "text.insert", json!({"text": second, "raw": true}));
        run(&mut s, "select.all", json!({}));
        run(&mut s, "format.changeCase", json!({"mode": mode}));
        assert_eq!(s.doc.plain_text(StoryRef::Body), want, "mixed runs {mode}");
    }
    // Mixed runs tagged on selections within existing text: each run's own language decides.
    let mut s = self::s();
    run(&mut s, "text.insert", json!({"text": "IŞIK IŞIK", "raw": true}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 5), "extend": true}));
    run(&mut s, "review.language", json!({"lang": "tr-TR"}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 6)}));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 11), "extend": true}));
    run(&mut s, "review.language", json!({"lang": "en-US"}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.changeCase", json!({"mode": "lower"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "ışık işik", "mixed runs on selection");
}

// Spelling as you type (#1552): the word being typed gets no red squiggle until the caret leaves
// it; F7 and the Spelling pane still report it. See docs/typing-parity.md. Paragraphs start with
// a correct word so AutoCorrect's sentence capital doesn't change the misspelled one.

/// The words body paragraph `i` has a spelling squiggle under, in order.
fn squiggles(s: &mut Session, i: usize) -> Vec<String> {
    let path = wordcraft_doc::Path::top(i);
    let text = s.doc.para(StoryRef::Body, &path).map(|p| p.text.clone()).unwrap_or_default();
    let l = s.layout();
    l.pages
        .iter()
        .flat_map(|pg| pg.items.iter())
        .filter_map(|it| match it {
            wordcraft_layout::Placed::Lines { para, path: p, l0: 0, .. } if *p == path => {
                Some(para.issues.iter().filter(|i| !i.2).filter_map(|i| text.get(i.0..i.1).map(str::to_string)).collect::<Vec<_>>())
            }
            _ => None,
        })
        .flatten()
        .collect()
}

/// The misspelled words `review.issues` (the Spelling pane) reports, in order.
fn reported(s: &mut Session) -> Vec<String> {
    let issues = s.run("review.issues", &json!({})).unwrap();
    issues.as_array().unwrap().iter().filter(|i| i["kind"] == "spelling").map(|i| i["text"].as_str().unwrap().to_string()).collect()
}

#[test]
fn the_word_being_typed_is_not_marked_until_it_ends() {
    let mut s = typed("The helo");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new(), "no squiggle while the word is typed");
    // F7 and the Spelling pane still see it.
    assert_eq!(reported(&mut s), ["helo"]);
    let next = s.run("review.spelling", &json!({})).unwrap();
    assert_eq!(next["text"], "helo");
    // A space ends the word.
    let mut s = typed("The helo ");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
    typ(&mut s, "wrld");
    assert_eq!(squiggles(&mut s, 0), ["helo"], "the next word is being typed");
    assert_eq!(reported(&mut s), ["helo", "wrld"]);
    // So does punctuation.
    typ(&mut s, ".");
    assert_eq!(squiggles(&mut s, 0), ["helo", "wrld"]);
    // Enter and Tab too.
    let mut s = typed("The helo\n");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
    let mut s = typed("The helo\t");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
}

#[test]
fn moving_the_caret_out_of_the_typed_word_marks_it() {
    for key in ["caret.left", "caret.home", "caret.wordLeft", "caret.docStart"] {
        let mut s = typed("The helo");
        run(&mut s, key, json!({}));
        assert_eq!(squiggles(&mut s, 0), ["helo"], "{key}");
        // Coming back to the end of the word doesn't hide the squiggle again.
        run(&mut s, "caret.end", json!({}));
        assert_eq!(s.sel.focus, Pos::body(0, 8));
        assert_eq!(squiggles(&mut s, 0), ["helo"], "{key} then End");
    }
    // A selection ends it too.
    let mut s = typed("The helo");
    run(&mut s, "select.all", json!({}));
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
}

#[test]
fn a_click_elsewhere_marks_the_typed_word_and_a_click_back_keeps_the_mark() {
    let mut s = typed("Fine\nThe helo");
    assert_eq!(squiggles(&mut s, 1), Vec::<String>::new());
    // The canvas sets the caret directly on a click.
    s.sel = crate::Selection::caret(Pos::body(0, 2));
    assert_eq!(squiggles(&mut s, 1), ["helo"]);
    s.sel = crate::Selection::caret(Pos::body(1, 8));
    assert_eq!(squiggles(&mut s, 1), ["helo"], "an existing misspelled word keeps its squiggle");
    // Typing into it makes it the word being typed again.
    typ(&mut s, "o");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Fine\nThe heloo");
    assert_eq!(squiggles(&mut s, 1), Vec::<String>::new());
    typ(&mut s, " ");
    assert_eq!(squiggles(&mut s, 1), ["heloo"]);
}

#[test]
fn backspace_into_a_finished_word_edits_it_again() {
    let mut s = typed("The helo ");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
    typ(&mut s, "\u{8}");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    typ(&mut s, "\u{8}\u{8}llo ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The hello ");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
}

#[test]
fn autocorrect_and_inserted_text_are_marked_as_usual() {
    // AutoCorrect fixes the word as the space ends it: nothing to mark.
    let mut s = typed("I typed teh ");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "I typed the ");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    // Text inserted whole (a paste, an agent): only the word the caret ends in is being typed.
    let mut s = typed("");
    run(&mut s, "text.insert", json!({"text": "The helo wrld"}));
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
    // Undo moves the caret: whatever is left is marked, as the Spelling pane reports it.
    let mut s = typed("The helo");
    run(&mut s, "caret.left", json!({}));
    typ(&mut s, "x");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The helxo");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The helo");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
    assert_eq!(reported(&mut s), ["helo"]);
}

#[test]
fn apostrophes_and_hyphens_stay_part_of_the_word_being_typed() {
    // Smart quotes turn the apostrophe into ’, which the spelling check keeps in the word.
    let mut s = typed("It doesn'");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "It doesn’");
    assert_eq!(reported(&mut s), ["doesn"], "the stem alone is a misspelling");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    let mut s = typed("It doesn't ");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    // A hyphen joins the parts of a compound being typed.
    let mut s = typed("The nonn-");
    assert_eq!(reported(&mut s), ["nonn"]);
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    typ(&mut s, "exist");
    assert_eq!(squiggles(&mut s, 0), Vec::<String>::new());
    typ(&mut s, " ");
    assert!(!squiggles(&mut s, 0).is_empty());
    assert_eq!(squiggles(&mut s, 0), reported(&mut s));
    // A hyphen after a space starts no word.
    let mut s = typed("The helo -");
    assert_eq!(squiggles(&mut s, 0), ["helo"]);
}

#[test]
fn text_commands_that_edit_nothing_leave_an_existing_word_marked() {
    let mut s = typed("Fine\nThe helo");
    s.sel = crate::Selection::caret(Pos::body(0, 2));
    assert_eq!(squiggles(&mut s, 1), ["helo"]);
    s.sel = crate::Selection::caret(Pos::body(1, 8));
    // Insert switches overtype; Delete at the end of the document and Shift+Tab change no text.
    run(&mut s, "text.overtype", json!({}));
    assert_eq!(squiggles(&mut s, 1), ["helo"], "Insert");
    run(&mut s, "text.overtype", json!({}));
    let _ = s.run("text.delete", &json!({}));
    assert_eq!(squiggles(&mut s, 1), ["helo"], "Delete with nothing after the caret");
    let _ = s.run("text.backTab", &json!({}));
    assert_eq!(squiggles(&mut s, 1), ["helo"], "Shift+Tab");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Fine\nThe helo");
}

#[test]
fn typing_over_backward_selection_keeps_its_font() {
    // As in Word, text typed over a selection takes the first selected character's formatting,
    // whichever way the selection was made (#2879).
    for (anchor, focus) in [(6, 11), (11, 6)] {
        let mut s = s();
        typ(&mut s, "Hello world");
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}}));
        run(&mut s, "format.font", json!({"name": "Courier New"}));
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": anchor}, "focus": {"block": 0, "off": focus}}));
        typ(&mut s, "X");
        let p = s.doc.body.first().and_then(|b| b.as_para()).unwrap();
        assert_eq!(p.text, "Hello X", "anchor={anchor} focus={focus}");
        assert_eq!(p.props_of_char(6).font.as_deref(), Some("Courier New"), "anchor={anchor} focus={focus}");
        assert_eq!(p.props_of_char(0).font, None, "anchor={anchor} focus={focus}");
    }
}

/// `One`, a picture (floating with Square wrapping when `floating`), `Two`; the picture selected,
/// right to left when floating.
fn picture_between_paragraphs(floating: bool) -> Session {
    let mut s = s();
    typ(&mut s, "One\n");
    run(&mut s, "insert.picture", json!({"data": crate::cmd::insert::base64_encode(&crate::tests::tiny_png()), "width": 50}));
    typ(&mut s, "\nTwo");
    let pic = Pos::body(1, 0);
    let end = Pos { off: pic.off + wordcraft_doc::para::OBJ.len_utf8(), ..pic.clone() };
    run(&mut s, "select.range", json!({"anchor": pic, "focus": end}));
    if floating {
        run(&mut s, "arrange.wrap", json!({"wrap": "square"}));
        s.sel = crate::Selection { anchor: s.sel.focus.clone(), focus: s.sel.anchor.clone() };
    }
    assert!(crate::cmd::objects::object_selection(&s).is_some_and(|(_, o)| o.is_floating() == floating));
    s
}

#[test]
fn enter_on_a_selected_picture_does_nothing() {
    // Word for Mac: with a picture selected, inline or floating, Enter (any number of times)
    // leaves it alone (#4126).
    for floating in [false, true] {
        let mut s = picture_between_paragraphs(floating);
        let (doc, sel) = (s.doc.clone(), s.sel.clone());
        typ(&mut s, "\n\n\n");
        assert_eq!(s.doc, doc, "the picture and the paragraphs stay as they were (floating: {floating})");
        assert_eq!(s.sel, sel, "the picture stays selected (floating: {floating})");
    }
}

#[test]
fn a_break_on_a_selected_picture_goes_in_front_of_it() {
    // Word for Mac: Shift+Enter or a page break on a selected picture puts the break in front of
    // it (an inline picture moves down a line or to the next page; a floating one's anchor does)
    // and keeps it selected (#4126). A column break is treated the same way. A page break gets a
    // paragraph of its own (#3403), so the picture then starts the paragraph after it.
    use wordcraft_doc::para::{COLUMN_BREAK, OBJ, PAGE_BREAK};
    for (id, c) in [("text.lineBreak", '\n'), ("text.pageBreak", PAGE_BREAK), ("text.columnBreak", COLUMN_BREAK)] {
        for floating in [false, true] {
            let mut s = picture_between_paragraphs(floating);
            let (doc, sel) = (s.doc.clone(), s.sel.clone());
            let (at, before) = crate::cmd::objects::object_selection(&s).map(|(p, o)| (p, o.clone())).unwrap();
            run(&mut s, id, json!({}));
            run(&mut s, id, json!({}));
            let text: Vec<_> = paras(&s).into_iter().map(|p| p.0).collect();
            let (expected, picture_at) = if c == PAGE_BREAK {
                (vec!["One".to_string(), c.to_string(), c.to_string(), OBJ.to_string(), "Two".to_string()], Pos::body(3, 0))
            } else {
                (vec!["One".to_string(), format!("{c}{c}{OBJ}"), "Two".to_string()], Pos { off: at.off + 2 * c.len_utf8(), ..at.clone() })
            };
            assert_eq!(text, expected, "{id}, floating: {floating}");
            let (pos, o) = crate::cmd::objects::object_selection(&s).expect("the picture stays selected");
            assert_eq!((pos, o), (picture_at, &before), "{id}, floating: {floating}");
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!((&s.doc, &s.sel), (&doc, &sel), "{id}, floating: {floating}");
        }
    }
}

#[test]
fn insert_page_break_commands_keep_selected_pictures_and_shapes() {
    use wordcraft_doc::para::{OBJ, PAGE_BREAK};

    for (command, breaks) in [("insert.pageBreak", 1), ("insert.blankPage", 2)] {
        for kind in ["picture", "shape"] {
            let mut s = Session::new(wordcraft_doc::Document::from_text("One\nTwo"));
            s.sel = crate::Selection::caret(Pos::body(1, 0));
            if kind == "picture" {
                run(&mut s, "insert.picture", json!({"data": crate::cmd::insert::base64_encode(&crate::tests::tiny_png()), "width": 50}));
                s.sel = crate::Selection { anchor: Pos::body(1, 0), focus: Pos::body(1, OBJ.len_utf8()) };
            } else {
                run(&mut s, "insert.shape", json!({"kind": "rectangle"}));
            }
            let before_doc = s.doc.clone();
            let before_sel = s.sel.clone();
            let object = crate::cmd::objects::object_selection(&s).map(|(_, o)| o.clone()).expect("the inserted object is selected");
            let undo_depth = s.undo_depth();

            run(&mut s, command, json!({}));

            let expected = vec!["One".to_string()]
                .into_iter()
                .chain(std::iter::repeat_n(PAGE_BREAK.to_string(), breaks))
                .chain([format!("{OBJ}Two")])
                .collect::<Vec<_>>();
            assert_eq!(paras(&s).into_iter().map(|p| p.0).collect::<Vec<_>>(), expected, "{command}, {kind}");
            assert_eq!(crate::cmd::objects::object_selection(&s).map(|(_, o)| o), Some(&object), "{command} keeps the same {kind} selected");
            assert_eq!(s.undo_depth(), undo_depth + 1, "{command} is one undo step");
            run(&mut s, "edit.undo", json!({}));
            assert_eq!((&s.doc, &s.sel), (&before_doc, &before_sel), "Undo restores the {kind} and neighboring text");
        }
    }
}

#[test]
fn a_break_on_a_picture_in_a_picture_control_keeps_the_picture_selected() {
    // The break goes in front of the control, and the picture (not the control's start) stays
    // selected (#4126).
    let mut s = picture_between_paragraphs(false);
    run(&mut s, "developer.picture", json!({}));
    let obj = wordcraft_doc::para::OBJ.len_utf8();
    let pic = Pos::body(1, obj);
    run(&mut s, "select.range", json!({"anchor": pic, "focus": Pos { off: obj * 2, ..pic.clone() }}));
    let before = crate::cmd::objects::object_selection(&s).map(|(_, o)| o.clone()).expect("the picture is selected");
    run(&mut s, "text.lineBreak", json!({}));
    assert!(paras(&s)[1].0.starts_with('\n'), "{:?}", paras(&s)[1].0);
    let (_, o) = crate::cmd::objects::object_selection(&s).expect("the picture stays selected");
    assert_eq!(o, &before);
}

#[test]
fn right_arrow_moves_through_a_ligature_one_letter_at_a_time() {
    // A font that draws "ffi" as one glyph (bundled, so the test doesn't depend on the installed
    // fonts); each Right press moves the drawn caret (#1974).
    let mut s = s();
    run(&mut s, "format.font", json!({"name": "Source Serif 4"}));
    typ(&mut s, "ffi");
    let drawn_as_one_glyph = s
        .layout()
        .pages
        .iter()
        .flat_map(|p| p.items.iter())
        .any(|it| matches!(it, wordcraft_layout::Placed::Lines { para, .. } if para.glyphs.len() < para.clusters.len()));
    assert!(drawn_as_one_glyph, "Source Serif 4 should draw ffi as a ligature");
    run(&mut s, "caret.home", json!({}));
    let mut xs = Vec::new();
    for _ in 0..4 {
        let l = s.layout();
        xs.push((s.sel.focus.off, l.caret(&s.sel.focus).unwrap().x));
        run(&mut s, "caret.right", json!({}));
    }
    let offs: Vec<usize> = xs.iter().map(|p| p.0).collect();
    assert_eq!(offs, [0, 1, 2, 3]);
    assert!(xs.windows(2).all(|w| w[0].1 < w[1].1), "caret x after each Right press: {xs:?}");
}

/// Two original paragraphs whose list comes from a style, optionally through a basedOn chain.
fn style_inherited_list(kind: wordcraft_doc::numbering::ListKind, chain: bool) -> Session {
    use wordcraft_doc::props::NumRef;
    use wordcraft_doc::styles::Style;
    let mut doc = wordcraft_doc::Document::from_text("Alpha\nBeta");
    let num = Arc::make_mut(&mut doc.numbering).try_add_list(kind).unwrap();
    Arc::make_mut(&mut doc.styles).styles.push(Style {
        id: "ListBase".into(),
        name: "Original List".into(),
        para: wordcraft_doc::ParaProps { numbering: Some(NumRef { num, level: 0 }), ..Default::default() },
        ..Default::default()
    });
    if chain {
        Arc::make_mut(&mut doc.styles).styles.push(Style {
            id: "ListChild".into(),
            name: "Original Derived".into(),
            based_on: Some("ListBase".into()),
            ..Default::default()
        });
    }
    for i in 0..2 {
        doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(i)).unwrap().props.style = Some(if chain { "ListChild" } else { "ListBase" }.into());
    }
    Session::new(doc)
}

#[test]
fn toggle_style_inherited_list_off_preserves_other_paragraphs_and_round_trips() {
    use wordcraft_doc::numbering::ListKind;
    for (kind, command) in [(ListKind::Bullet, "para.bullets"), (ListKind::Numbered, "para.numbering")] {
        for chain in [false, true] {
            let mut s = style_inherited_list(kind, chain);
            let before = s.doc.clone();
            s.sel = crate::Selection::caret(Pos::body(0, 2));
            run(&mut s, command, json!({}));
            let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
            assert_eq!(p.props.numbering.unwrap().num, 0, "{command}, chain={chain}");
            assert_eq!(p.props.style, before.para_at(&Pos::body(0, 0)).unwrap().props.style);
            assert_eq!(s.doc.para_at(&Pos::body(1, 0)), before.para_at(&Pos::body(1, 0)));
            assert_eq!(s.doc.styles, before.styles);
            assert_eq!(s.doc.numbering, before.numbering);
            let after = s.doc.clone();
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc, before);
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc, after);
            let bytes = crate::io::save_bytes("list.docx", &s.doc).unwrap();
            let saved = crate::io::open_bytes("list.docx", &bytes).unwrap();
            let a = saved.para_at(&Pos::body(0, 0)).unwrap();
            let b = saved.para_at(&Pos::body(1, 0)).unwrap();
            assert_eq!(a.props.numbering.unwrap().num, 0);
            assert!(saved.styles.resolve_para(&a.props).numbering.is_none());
            assert!(saved.styles.resolve_para(&b.props).numbering.is_some_and(|n| n.num != 0));
            assert_eq!(a.text, "Alpha");
            assert_eq!(b.text, "Beta");
        }
    }
}

#[test]
fn explicit_list_off_override_is_not_toggled_off_again() {
    use wordcraft_doc::numbering::ListKind;
    use wordcraft_doc::props::NumRef;
    for (kind, command) in [(ListKind::Bullet, "para.bullets"), (ListKind::Numbered, "para.numbering")] {
        let mut s = style_inherited_list(kind, true);
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num: 0, level: 0 });
        s.sel = crate::Selection::caret(Pos::body(0, 2));
        run(&mut s, command, json!({}));
        assert!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.is_some_and(|n| n.num != 0));
        // A mixed selection must turn the list on, rather than remove the inherited item.
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num: 0, level: 0 });
        s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 4) };
        run(&mut s, command, json!({}));
        for i in 0..2 {
            let p = s.doc.para_at(&Pos::body(i, 0)).unwrap();
            assert!(s.doc.styles.resolve_para(&p.props).numbering.is_some_and(|n| n.num != 0));
        }
    }
}

#[test]
fn list_toggle_uses_effective_level_and_override() {
    use wordcraft_doc::numbering::{ListKind, levels_for};
    use wordcraft_doc::props::NumRef;
    for (kind, command, wrong) in [(ListKind::Bullet, "para.bullets", "para.numbering"), (ListKind::Numbered, "para.numbering", "para.bullets")] {
        for override_level in [false, true] {
            for explicit_kind in [false, true] {
                let mut s = style_inherited_list(kind, true);
                let opposite = if kind == ListKind::Bullet { ListKind::Numbered } else { ListKind::Bullet };
                let num = Arc::make_mut(&mut s.doc.styles).styles.iter_mut().find(|x| x.id == "ListBase").unwrap().para.numbering.as_mut().unwrap();
                num.level = 1;
                let num_id = num.num;
                Arc::make_mut(&mut s.doc.numbering).abstracts[0].levels[0] = levels_for(opposite)[0].clone();
                if override_level {
                    Arc::make_mut(&mut s.doc.numbering).abstracts[0].levels[1] = levels_for(opposite)[1].clone();
                    Arc::make_mut(&mut s.doc.numbering).nums[0].level_overrides.push((1, levels_for(kind)[1].clone()));
                }
                let before = s.doc.clone();
                let params = if explicit_kind { json!({"kind": if kind == ListKind::Bullet { "bullet" } else { "numbered" }}) } else { json!({}) };
                run(&mut s, command, params);
                assert_eq!(
                    s.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering,
                    Some(NumRef { num: 0, level: 0 }),
                    "{command}, override={override_level}, explicit={explicit_kind}"
                );
                assert_eq!(s.doc.styles, before.styles);
                assert_eq!(s.doc.numbering, before.numbering);
                assert_eq!(s.doc.para_at(&Pos::body(1, 0)), before.para_at(&Pos::body(1, 0)));
                let mut other = Session::new(before);
                run(&mut other, wrong, json!({}));
                assert!(other.doc.para_at(&Pos::body(0, 0)).unwrap().props.numbering.is_some_and(|n| n.num != 0));
                assert!(other.doc.numbering.level(num_id, 1).is_some());
            }
        }
    }
}

#[test]
fn list_paragraph_style_survives_inherited_toggle_off() {
    use wordcraft_doc::numbering::ListKind;
    use wordcraft_doc::props::{Align, ParaProps};
    use wordcraft_doc::styles::Style;
    for kind in [ListKind::Bullet, ListKind::Numbered] {
        let mut s = style_inherited_list(kind, false);
        *Arc::make_mut(&mut s.doc.styles).styles.iter_mut().find(|x| x.id == "ListParagraph").unwrap() = Style {
            id: "ListParagraph".into(),
            name: "Original formatted list".into(),
            based_on: Some("ListBase".into()),
            para: ParaProps { align: Some(Align::Right), space_after: Some(17.0), ..Default::default() },
            ..Default::default()
        };
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.style = Some("ListParagraph".into());
        let before = s.doc.clone();
        run(&mut s, if kind == ListKind::Bullet { "para.bullets" } else { "para.numbering" }, json!({}));
        let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
        assert_eq!(p.props.style.as_deref(), Some("ListParagraph"));
        let effective = s.doc.styles.resolve_para(&p.props);
        assert!(effective.numbering.is_none());
        assert_eq!(effective.align, Align::Right);
        assert_eq!(effective.space_after, 17.0);
        assert_eq!(s.doc.styles, before.styles);
        assert_eq!(s.doc.numbering, before.numbering);
        assert_eq!(s.doc.para_at(&Pos::body(1, 0)), before.para_at(&Pos::body(1, 0)));
        let after = s.doc.clone();
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before);
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.doc, after);
        let bytes = crate::io::save_bytes("list.docx", &s.doc).unwrap();
        let saved = crate::io::open_bytes("list.docx", &bytes).unwrap();
        let p = saved.para_at(&Pos::body(0, 0)).unwrap();
        assert_eq!(p.props.style.as_deref(), Some("ListParagraph"));
        let effective = saved.styles.resolve_para(&p.props);
        assert!(effective.numbering.is_none());
        assert_eq!(effective.align, Align::Right);
        assert_eq!(effective.space_after, 17.0);
    }
}

#[test]
fn direct_list_toggle_still_clears_the_automatic_list_paragraph_style() {
    for command in ["para.bullets", "para.numbering"] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Direct list"));
        run(&mut s, command, json!({}));
        assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().props.style.as_deref(), Some("ListParagraph"));
        run(&mut s, command, json!({}));
        let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
        assert!(p.props.style.is_none());
        assert!(s.doc.styles.resolve_para(&p.props).numbering.is_none());
    }
}

#[test]
fn a_new_list_uses_the_requested_kind_after_a_mixed_format_list() {
    use wordcraft_doc::numbering::{ListKind, levels_for};
    use wordcraft_doc::props::{NumRef, ParaProps};
    for (kind, command) in [(ListKind::Bullet, "para.bullets"), (ListKind::Numbered, "para.numbering")] {
        let mut s = style_inherited_list(kind, false);
        let opposite = if kind == ListKind::Bullet { ListKind::Numbered } else { ListKind::Bullet };
        Arc::make_mut(&mut s.doc.numbering).abstracts[0].levels[0] = levels_for(opposite)[0].clone();
        let num = s.doc.numbering.nums[0].id;
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.numbering = Some(NumRef { num, level: 1 });
        s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().props = ParaProps::default();
        let before = s.doc.para_at(&Pos::body(0, 0)).unwrap().clone();
        s.sel = crate::Selection::caret(Pos::body(1, 0));
        run(&mut s, command, json!({}));
        let n = s.doc.para_at(&Pos::body(1, 0)).unwrap().props.numbering.unwrap();
        assert_eq!(n.level, 0);
        let level = s.doc.numbering.level(n.num, n.level).unwrap();
        assert_eq!(level.format == wordcraft_doc::section::NumFormat::Bullet, kind == ListKind::Bullet);
        assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap(), &before);
    }
}

/// #4085: the registered shortcut toggles the last selected highlight, while explicit
/// colour commands remain idempotent setters for the palette, CLI and automation.
#[test]
#[cfg(not(target_os = "macos"))]
fn highlight_shortcut_toggles_the_last_colour() {
    let mut s = typed("Alpha Beta");
    run(&mut s, "select.all", json!({}));
    let colour = |s: &mut Session| s.run("format.state", &json!({})).unwrap()["highlight"].clone();
    press(&mut s, "Mod+Alt+H").unwrap();
    assert_eq!(colour(&mut s), json!("FFFF00"));
    press(&mut s, "Mod+Alt+H").unwrap();
    assert_eq!(colour(&mut s), serde_json::Value::Null);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(colour(&mut s), json!("FFFF00"));
    run(&mut s, "edit.redo", json!({}));
    assert_eq!(colour(&mut s), serde_json::Value::Null);
    run(&mut s, "format.highlight", json!({"color":"blue"}));
    run(&mut s, "format.highlight", json!({"color":"blue"}));
    assert_eq!(colour(&mut s), json!("0000FF"));
    press(&mut s, "Mod+Alt+H").unwrap();
    assert_eq!(colour(&mut s), serde_json::Value::Null);
    press(&mut s, "Mod+Alt+H").unwrap();
    assert_eq!(colour(&mut s), json!("0000FF"));
    run(&mut s, "format.highlight", json!({"color":"none"}));
    press(&mut s, "Mod+Alt+H").unwrap();
    assert_eq!(colour(&mut s), serde_json::Value::Null);
    assert_eq!(s.doc.body[0].as_para().unwrap().text, "Alpha Beta");
}

/// #4085: mixed selections take one colour; removing an inherited colour writes an
/// explicit No Color, and a collapsed caret toggles pending formatting for future typing.
#[test]
fn highlight_toggle_handles_mixed_inherited_and_pending_formatting() {
    let mut s = typed("Alpha Beta ");
    run(&mut s, "select.text", json!({"text":"Alpha"}));
    run(&mut s, "format.highlight", json!({"color":"blue"}));
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["highlight"], json!("0000FF"));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["highlight"], serde_json::Value::Null);
    Arc::make_mut(&mut s.doc.styles).default_chr.highlight = Some(wordcraft_doc::props::Highlight::Blue);
    run(&mut s, "format.highlight", json!({"color":"blue"}));
    run(&mut s, "format.highlight", json!({}));
    assert!(s.doc.body[0].as_para().unwrap().runs.iter().all(|r| r.props.highlight == Some(wordcraft_doc::props::Highlight::None)));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.pending.as_ref().unwrap().highlight, Some(wordcraft_doc::props::Highlight::Blue));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.pending.as_ref().unwrap().highlight, Some(wordcraft_doc::props::Highlight::None));
    run(&mut s, "text.insert", json!({"text":"X"}));
    run(&mut s, "select.text", json!({"text":"X"}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["highlight"], serde_json::Value::Null);
    let before = serde_json::to_value(&s.doc).unwrap();
    assert!(s.run("format.highlight", &json!({"color":123})).is_err());
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
}

/// #4086: a caret inside a word highlights what is typed next, not the word; Bold still
/// formats the word.
#[test]
fn highlight_at_a_caret_leaves_the_word_alone() {
    let mut s = typed("Alpha Beta");
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.right", json!({}));
    run(&mut s, "format.highlight", json!({"color":"yellow"}));
    assert!(s.doc.body[0].as_para().unwrap().runs.iter().all(|r| r.props.highlight.is_none()));
    assert_eq!(s.pending.as_ref().unwrap().highlight, Some(wordcraft_doc::props::Highlight::Yellow));
    run(&mut s, "text.insert", json!({"text":"X"}));
    run(&mut s, "select.text", json!({"text":"X"}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["highlight"], json!("FFFF00"));
    run(&mut s, "select.text", json!({"text":"Beta"}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["highlight"], serde_json::Value::Null);
    // The toggle reads the pending colour, not the word's: a second press turns it off.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.right", json!({}));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.pending.as_ref().unwrap().highlight, Some(wordcraft_doc::props::Highlight::Yellow));
    run(&mut s, "format.highlight", json!({}));
    assert_eq!(s.pending.as_ref().unwrap().highlight, Some(wordcraft_doc::props::Highlight::None));
    // Bold after Highlight formats the word and keeps both for what is typed next.
    run(&mut s, "format.highlight", json!({}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "text.insert", json!({"text":"Y"}));
    run(&mut s, "select.text", json!({"text":"Y"}));
    let state = s.run("format.state", &json!({})).unwrap();
    assert_eq!((state["highlight"].clone(), state["bold"].clone()), (json!("FFFF00"), json!(true)));
}

/// A differently coloured final paragraph must remain visible to the shortcut beyond
/// the formatting-state query limit, including a style-inherited tail and Undo/Redo.
#[cfg(not(target_os = "macos"))]
#[test]
fn highlight_toggle_checks_past_the_resolved_run_limit() {
    use wordcraft_doc::para::Run;
    use wordcraft_doc::props::{CharProps, Highlight};
    for count in [10_000, 10_001, 10_002] {
        for inherited in [false, true] {
            let mut doc = wordcraft_doc::Document::from_text(&format!("{}\nZ", "x".repeat(count)));
            doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().runs = (0..count)
                .map(|i| Run { len: 1, props: CharProps { highlight: Some(Highlight::Blue), bold: Some(i % 2 == 0), ..Default::default() } })
                .collect();
            if inherited {
                Arc::make_mut(&mut doc.styles).default_chr.highlight = Some(Highlight::Yellow);
            } else {
                doc.para_mut(StoryRef::Body, &Pos::body(1, 0).path).unwrap().runs[0].props.highlight = Some(Highlight::Yellow);
            }
            doc.para_mut(StoryRef::Body, &Pos::body(0, 0).path).unwrap().mark.highlight = Some(Highlight::Blue);
            let original = doc.clone();
            let mut s = Session::new(doc);
            s.last_highlight = Highlight::Blue;
            run(&mut s, "select.all", json!({}));
            press(&mut s, "Mod+Alt+H").unwrap();
            assert!(
                s.doc.body.iter().filter_map(|b| b.as_para()).flat_map(|p| &p.runs).all(|r| r.props.highlight == Some(Highlight::Blue)),
                "count={count}, inherited={inherited}"
            );
            press(&mut s, "Mod+Alt+H").unwrap();
            assert!(s.doc.body.iter().filter_map(|b| b.as_para()).flat_map(|p| &p.runs).all(|r| r.props.highlight == Some(Highlight::None)));
            run(&mut s, "edit.undo", json!({}));
            assert!(s.doc.body[1].as_para().unwrap().runs.iter().all(|r| r.props.highlight == Some(Highlight::Blue)));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), serde_json::to_value(&original).unwrap());
            run(&mut s, "edit.redo", json!({}));
            assert!(s.doc.body[1].as_para().unwrap().runs.iter().all(|r| r.props.highlight == Some(Highlight::Blue)));
        }
    }
}

/// A command preview uses the real session's remembered colour without changing its
/// document, colour choice or undo history when the preview toggles highlighting off.
#[test]
fn highlight_preview_preserves_the_session_colour_and_document() {
    use wordcraft_doc::props::Highlight;
    let mut s = typed("Alpha");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.highlight", json!({"color":"blue"}));
    let original = serde_json::to_value(&s.doc).unwrap();
    let depth = s.undo_depth();
    let (preview, _, _) = s.preview_layout("format.highlight", &json!({})).unwrap();
    assert!(preview.body[0].as_para().unwrap().runs.iter().all(|r| r.props.highlight == Some(Highlight::None)));
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
    assert_eq!(s.last_highlight, Highlight::Blue);
    assert_eq!(s.undo_depth(), depth);
}

/// Whole-cell column selections include paragraph marks, including empty cells and
/// inherited mark colours; adjacent unselected cells and undo/redo keep their formatting.
#[test]
fn highlight_toggle_checks_whole_cell_marks() {
    use wordcraft_doc::props::Highlight;
    use wordcraft_doc::{CharProps, Paragraph};
    for inherited in [false, true] {
        for empty in [false, true] {
            let mut s = s();
            run(&mut s, "insert.table", json!({"rows":2,"cols":2}));
            let (table, _, _) = s.sel.focus.path.cell().unwrap();
            let pos = |row, col| {
                let mut path = table.clone();
                path.0.extend([row, col, 0]);
                Pos::new(StoryRef::Body, path, 0)
            };
            if inherited {
                Arc::make_mut(&mut s.doc.styles).default_chr.highlight = Some(Highlight::Yellow);
            }
            for row in 0..2 {
                for col in 0..2 {
                    let p = s.doc.para_mut(StoryRef::Body, &pos(row, col).path).unwrap();
                    let colour = if col == 0 { Highlight::Blue } else { Highlight::Red };
                    *p = Paragraph::with_text(
                        if empty && row == 1 && col == 0 { "" } else { "AB" },
                        CharProps { highlight: Some(colour), ..Default::default() },
                    );
                    p.mark.highlight = Some(colour);
                    if row == 1 && col == 0 {
                        p.mark.highlight = if inherited { None } else { Some(Highlight::Yellow) };
                    }
                }
            }
            s.last_highlight = Highlight::Blue;
            run(&mut s, "caret.set", json!({"pos":pos(0,0)}));
            run(&mut s, "table.selectColumn", json!({}));
            assert!(!s.cell_range().unwrap().stream);
            let original = serde_json::to_value(&s.doc).unwrap();
            run(&mut s, "format.highlight", json!({}));
            for row in 0..2 {
                let p = s.doc.para_at(&pos(row, 0)).unwrap();
                assert_eq!(p.mark.highlight, Some(Highlight::Blue), "inherited={inherited}, empty={empty}");
                assert!(p.runs.iter().all(|r| r.props.highlight == Some(Highlight::Blue)));
            }
            run(&mut s, "format.highlight", json!({}));
            for row in 0..2 {
                let p = s.doc.para_at(&pos(row, 0)).unwrap();
                assert_eq!(p.mark.highlight, Some(Highlight::None));
                assert!(p.runs.iter().all(|r| r.props.highlight == Some(Highlight::None)));
                let other = s.doc.para_at(&pos(row, 1)).unwrap();
                assert_eq!(other.mark.highlight, Some(Highlight::Red));
                assert!(other.runs.iter().all(|r| r.props.highlight == Some(Highlight::Red)));
            }
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc.para_at(&pos(1, 0)).unwrap().mark.highlight, Some(Highlight::Blue));
        }
    }
}

/// Fully selected marks participate even when the selection has no text runs or an
/// empty paragraph between blue runs; repeated toggles and undo preserve these targets.
#[test]
fn highlight_toggle_checks_ordinary_paragraph_marks() {
    use wordcraft_doc::props::Highlight;
    for text in ["AB", "AB\n\nAB", "\n"] {
        let mut doc = wordcraft_doc::Document::from_text(text);
        Arc::make_mut(&mut doc.styles).default_chr.highlight = Some(Highlight::Blue);
        let paths = doc.para_paths(StoryRef::Body);
        for path in &paths {
            let p = doc.para_mut(StoryRef::Body, path).unwrap();
            p.mark.highlight = Some(Highlight::Blue);
            for r in &mut p.runs {
                r.props.highlight = Some(Highlight::Blue);
            }
        }
        let mismatch = if text == "AB\n\nAB" { 1 } else { 0 };
        doc.para_mut(StoryRef::Body, &paths[mismatch]).unwrap().mark.highlight = Some(Highlight::Yellow);
        let original = serde_json::to_value(&doc).unwrap();
        let mut s = Session::new(doc);
        s.last_highlight = Highlight::Blue;
        run(&mut s, "select.all", json!({}));
        run(&mut s, "format.highlight", json!({}));
        for path in &paths {
            let p = s.doc.para(StoryRef::Body, path).unwrap();
            assert_eq!(p.mark.highlight, Some(Highlight::Blue), "text={text:?}");
            assert!(p.runs.iter().all(|r| r.props.highlight == Some(Highlight::Blue)));
        }
        run(&mut s, "format.highlight", json!({}));
        assert!(paths.iter().all(|p| s.doc.para(StoryRef::Body, p).unwrap().mark.highlight == Some(Highlight::None)));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(serde_json::to_value(&s.doc).unwrap(), original);
    }
}

/// A partial text column excludes paragraph marks and text beyond its selected offsets,
/// so a different mark colour must not prevent clearing the selected blue characters.
#[test]
fn highlight_partial_column_ignores_unselected_marks() {
    use wordcraft_doc::props::Highlight;
    let mut doc = wordcraft_doc::Document::from_text("AB\nAB");
    for path in doc.para_paths(StoryRef::Body) {
        let p = doc.para_mut(StoryRef::Body, &path).unwrap();
        p.mark.highlight = Some(Highlight::Yellow);
        for r in &mut p.runs {
            r.props.highlight = Some(Highlight::Blue);
        }
    }
    let mut s = Session::new(doc);
    s.last_highlight = Highlight::Blue;
    run(&mut s, "select.column", json!({"anchor":Pos::body(0,0),"focus":Pos::body(1,1)}));
    run(&mut s, "format.highlight", json!({}));
    for row in 0..2 {
        let p = s.doc.para_at(&Pos::body(row, 0)).unwrap();
        assert_eq!(p.props_of_char(0).highlight, Some(Highlight::None));
        assert_eq!(p.props_of_char(1).highlight, Some(Highlight::Blue));
        assert_eq!(p.mark.highlight, Some(Highlight::Yellow));
    }
}

#[test]
fn tab_with_a_whole_paragraph_selected_indents_it() {
    let mut s = typed("Hello world");
    run(&mut s, "select.paragraph", json!({}));
    run(&mut s, "text.tab", json!({}));
    assert_eq!(paras(&s), vec![para("Hello world", None)]);
    assert_eq!(indents(&s).0, Some(36.0));
}

#[test]
fn tab_with_a_partial_selection_still_inserts_a_tab() {
    let mut s = typed("Hello world");
    run(&mut s, "select.text", json!({"text": "ello"}));
    run(&mut s, "text.tab", json!({}));
    assert_eq!(paras(&s), vec![para("H\t world", None)]);
}

/// Tab with a whole paragraph selected indents it as one Undo step: the selection stays while
/// the indent is applied, and Undo restores both the indentation and that same selection. A
/// partial selection still types a tab character (the test above), and Tab in a table cell still
/// navigates (the table tests above).
#[test]
fn tab_with_a_whole_paragraph_selected_undoes_indent_and_selection_together() {
    let mut s = typed("Hello world");
    run(&mut s, "select.paragraph", json!({}));
    let selected = s.sel.clone();
    let depth = s.undo_depth();
    run(&mut s, "text.tab", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello world", "Tab indents, it types no tab");
    assert_eq!(s.sel, selected, "the whole paragraph stays selected");
    assert_eq!(indents(&s), (Some(36.0), None));
    assert_eq!(s.undo_depth(), depth + 1, "one paragraph, one Undo step");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(indents(&s), (None, None), "Undo takes the indent back");
    assert_eq!(s.sel, selected, "and restores the selection the indent was applied to");
    assert_eq!(paras(&s), vec![para("Hello world", None)]);
}

/// #2848: "Add a period with double-space" (an AutoFormat As You Type switch, off by default):
/// a second Space after a word, a number or a closing bracket or quote turns the first into a
/// period. Undo puts the two spaces back; other punctuation, a lone space and a run of three
/// spaces are left as typed.
#[test]
fn double_space_adds_a_period_when_asked() {
    let with_option = |keys: &str| {
        let mut s = s();
        run(&mut s, "tools.autocorrect", json!({"doubleSpacePeriod": true}));
        typ(&mut s, keys);
        s
    };
    let text = |s: &Session| s.doc.plain_text(StoryRef::Body);
    // Off unless asked for.
    assert_eq!(text(&typed("Hello  world")), "Hello  world");
    assert!(!s().prefs.autocorrect.double_space_period);
    // On: the second space makes the period, and the next sentence starts with a capital.
    assert_eq!(text(&with_option("Hello  world")), "Hello. world");
    assert_eq!(text(&with_option("Hello  world ")), "Hello. World ");
    assert_eq!(text(&with_option("See page 5  Then")), "See page 5. Then");
    assert_eq!(text(&with_option("(it is done)  Next")), "(it is done). Next");
    assert_eq!(text(&with_option("He said \"stop\"  Next")), "He said “stop”. Next");
    // Undo brings the two spaces back, in one step.
    let mut t = with_option("Hello  ");
    assert_eq!(text(&t), "Hello. ");
    run(&mut t, "edit.undo", json!({}));
    assert_eq!(text(&t), "Hello  ");
    // Left alone: other punctuation before the spaces, a lone space, spaces at the start of a
    // paragraph or after a tab, and a third space.
    for keys in ["Hello.  x", "Hello,  x", "Hello?  x", "Hello;  x", "Hello:  x", "Hello x", "  x", "\n  x", "a\t  x"] {
        let want = typed(keys);
        assert_eq!(text(&with_option(keys)), text(&want), "{keys:?}");
    }
    assert_eq!(text(&with_option("Hello   x")), "Hello.  x");
    // A selection typed over, and the master switch.
    let mut t = with_option("Hello world");
    run(&mut t, "select.all", json!({}));
    run(&mut t, "text.insert", json!({"text": " "}));
    assert_eq!(text(&t), " ");
    let mut t = s();
    run(&mut t, "tools.autocorrect", json!({"doubleSpacePeriod": true, "enabled": false}));
    typ(&mut t, "Hello  world");
    assert_eq!(text(&t), "Hello  world");
}

#[test]
fn backspace_after_a_floating_shape_anchor_joins_paragraphs_and_keeps_the_shape() {
    let mut s = typed("Line one\nLine two");
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1], "off": 0}}));
    run(&mut s, "insert.textBox", json!({"text": "Box"}));
    let (a, f) = (Pos::body(1, 0), Pos::body(1, 3));
    run(&mut s, "select.range", json!({"anchor": a, "focus": f}));
    run(&mut s, "arrange.wrap", json!({"wrap": "inFrontOfText"}));
    let objects = |s: &Session| s.doc.para_at(&Pos::body(1, 0)).map(|p| p.object_offsets().len());
    assert_eq!(objects(&s), Some(1));
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1], "off": 3}}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(s.doc.body.iter().filter(|b| b.as_para().is_some()).count(), 1);
    assert_eq!(objects(&s), None);
    assert_eq!(
        s.doc.para_at(&Pos::body(0, 0)).map(|p| (p.text.replace('\u{FFFC}', ""), p.object_offsets().len())),
        Some(("Line oneLine two".to_string(), 1))
    );
}

#[test]
fn backspace_after_marker_and_floating_anchors_still_joins_paragraphs() {
    let mut s = typed("Line one\nLine two");
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1], "off": 0}}));
    run(&mut s, "insert.textBox", json!({"text": "Box"}));
    let (a, f) = (Pos::body(1, 0), Pos::body(1, 3));
    run(&mut s, "select.range", json!({"anchor": a, "focus": f}));
    run(&mut s, "arrange.wrap", json!({"wrap": "inFrontOfText"}));
    s.doc.insert_object(&Pos::body(1, 0), wordcraft_doc::InlineObject::BookmarkStart { name: "anchor".into() }, &Default::default()).unwrap();
    s.doc.insert_object(&Pos::body(1, 0), wordcraft_doc::InlineObject::CommentStart { id: 1 }, &Default::default()).unwrap();
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1], "off": 9}}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(s.doc.body.iter().filter(|b| b.as_para().is_some()).count(), 1);
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).map(|p| p.text.replace('\u{FFFC}', "")), Some("Line oneLine two".to_string()));
}

#[test]
fn backspace_cannot_join_into_locked_content_control() {
    let mut s = typed("Above\nInside");
    run(&mut s, "select.range", json!({"anchor": {"story": "body", "path": [1], "off": 0}, "focus": {"story": "body", "path": [1], "off": 6}}));
    run(&mut s, "developer.richText", json!({"tag": "locked"}));
    run(&mut s, "developer.properties", json!({"control": "locked", "lockEdit": true}));
    run(&mut s, "caret.set", json!({"pos": {"story": "body", "path": [1], "off": 0}}));
    let before = s.doc.clone();
    assert!(s.run("text.backspace", &json!({})).is_err());
    assert_eq!(s.doc, before);
}

/// Type into a new equation one key at a time, as the keyboard does inside an equation; returns
/// its linear and LaTeX forms.
fn typed_equation(keys: &str, latex_input: bool) -> (String, String) {
    let mut s = s();
    run(&mut s, "insert.equation", json!({}));
    if latex_input {
        run(&mut s, "equation.inputFormat", json!({"format": "latex"}));
    }
    for c in keys.chars() {
        run(&mut s, "equation.type", json!({"text": c.to_string()}));
    }
    let got = s.run("equation.get", &json!({})).unwrap();
    (got["linear"].as_str().unwrap_or_default().to_string(), got["latex"].as_str().unwrap_or_default().to_string())
}

/// #4255: a `\name` becomes its symbol as soon as a character that can't continue it follows, as
/// in Word; a letter or digit keeps it open. Left as `\sqrt` it stayed literal text inside the
/// fraction, and the backslash stopped the next build-up altogether. A space that finishes a name
/// only replaces it, so the radicand is typed after `√` instead of next to an empty radical.
#[test]
fn equation_names_finish_where_a_name_cannot_continue() {
    // The report's equations: the fraction holds a radical, not the text `\sqrt(13)`.
    for (keys, linear, latex) in
        [("a=64\\sqrt(13)/13 ", "a=(64√13)/13", "a=\\frac{64\\sqrt{13}}{13}"), ("b=16\\sqrt(13)/13 ", "b=(16√13)/13", "b=\\frac{16\\sqrt{13}}{13}")]
    {
        assert_eq!(typed_equation(keys, false), (linear.to_string(), latex.to_string()), "{keys}");
    }
    // `\sqrt` then Space: √ to type after, not an empty radical with the radicand beside it.
    for keys in ["\\sqrt x ", "\\sqrt (x) "] {
        assert_eq!(typed_equation(keys, false), ("√x".to_string(), "\\sqrt{x}".to_string()), "{keys}");
    }
    assert_eq!(typed_equation("\\alpha+\\beta ", false).0, "α+β");
    assert_eq!(typed_equation("\\alpha+", false).0, "α+");
    assert_eq!(typed_equation("\\alpha ", false).0, "α");
    // A name that is the start of a longer one waits for the next character: `\in` then `t` is
    // `\int`, and `\in` then `fty` is `\infty`.
    for (keys, linear) in [("\\in ", "∈"), ("\\in+", "∈+"), ("\\int ", "∫"), ("\\int+", "∫+"), ("\\infty ", "∞"), ("\\le+\\leq ", "≤+≤")]
    {
        assert_eq!(typed_equation(keys, false).0, linear, "{keys}");
    }
    // A name that isn't in the list stays as typed.
    assert_eq!(typed_equation("\\alp+", false).0, "\\alp+");
    // The backslash of the next name finishes the one before.
    assert_eq!(typed_equation("\\alpha\\beta ", false).0, "αβ");
    // A name followed by a letter or digit is still being typed.
    assert_eq!(typed_equation("\\alphax", false).0, "\\alphax");
    assert_eq!(typed_equation("\\alpha1", false).0, "\\alpha1");
    // LaTeX input keeps its control words for its own parser.
    assert_eq!(typed_equation("\\sqrt{2} ", true).0, "√2");
}

// #3693 is an additional editing shortcut, not a claim of Word's default key behaviour.
#[test]
fn delete_previous_sentence_respects_caret_boundaries_and_unicode() {
    for (text, before, expected) in [
        ("First sentence. Second sentence.", "First sentence. Second sentence.", "First sentence. "),
        ("First sentence. Second sentence.", "First sentence. Sec", "First sentence. ond sentence."),
        ("First sentence. Second sentence.", "First sentence. ", "Second sentence."),
        ("Grüße! Überall café.", "Grüße! Überall café.", "Grüße! "),
        ("No punctuation here", "No punctuation", " here"),
        ("One. Two.", "", "One. Two."),
        ("", "", ""),
    ] {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": text, "raw": true}));
        let mut pos = s.sel.focus.clone();
        pos.off = before.len();
        s.sel = crate::Selection::caret(pos);
        run(&mut s, "text.deleteSentenceBack", json!({}));
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, expected, "{text:?} at {before:?}");
        if expected != text {
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, text);
            run(&mut s, "edit.redo", json!({}));
            assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, expected);
        }
    }
}

#[test]
fn delete_previous_sentence_follows_the_visible_full_stop() {
    for tracked in [false, true] {
        let mut s = hidden_sentence_separator(tracked);
        let at = Pos::body(0, 25);
        run(&mut s, "caret.set", json!({"pos": at}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        let p = s.doc.para_at(&at).unwrap();
        assert_eq!(p.final_text(), "First. End.");
        assert_eq!(s.sel.focus, Pos::body(0, 7));
        if tracked {
            assert_eq!(p.text, "First. Rain. drop falls. End.");
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.sel.focus, at);
        let p = s.doc.para_at(&at).unwrap();
        if tracked {
            assert_eq!(p.final_text(), "First. Raindrop falls. End.", "the earlier tracked deletion remains");
        } else {
            assert_eq!(p.text, "First. Rain. drop falls. End.");
            assert_eq!(p.props_of_char(11).hidden, Some(true));
            run(&mut s, "view.marks", json!({"value": true}));
            run(&mut s, "text.deleteSentenceBack", json!({}));
            assert_eq!(s.doc.para_at(&at).unwrap().text, "First. Rain. End.");
        }
    }
}

#[test]
fn delete_previous_sentence_removes_only_the_selected_column() {
    let mut s = hidden_sentence_separator(false);
    let start = Pos::body(0, 25);
    let block = s.run("select.column", &json!({"anchor": start, "focus": Pos::body(0, 29)})).unwrap();
    assert_eq!(block["rows"], json!(["End."]));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    let p = s.doc.para_at(&start).unwrap();
    assert_eq!(p.text, "First. Rain. drop falls. ");
    assert_eq!(p.props_of_char(11).hidden, Some(true));
    assert_eq!(s.sel, crate::Selection::caret(start.clone()));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&start).unwrap().text, "First. Rain. drop falls. End.");
    assert_eq!(s.selected_text(), "End.");

    // Starting column mode without selecting text still leaves a bare caret.
    run(&mut s, "caret.set", json!({"pos": start}));
    run(&mut s, "select.column", json!({"on": true}));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.doc.para_at(&start).unwrap().text, "First. End.");

    // At the start of a line, typing would take the formatting of the first remaining run.
    let mut s = typed("AZ");
    run(&mut s, "select.text", json!({"text": "Z"}));
    run(&mut s, "format.hidden", json!({"value": true}));
    let block = s.run("select.column", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 1)})).unwrap();
    assert_eq!(block["rows"], json!(["A"]));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    typ(&mut s, "X");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(p.text, "XZ");
    assert_ne!(p.props_of_char(0).hidden, Some(true));
    assert_eq!(p.props_of_char(1).hidden, Some(true));
}

#[test]
fn delete_previous_sentence_leaves_hidden_edges_and_stops_at_the_caret() {
    let mut s = typed("Before.\n雪Café! αβFin.");
    for text in ["雪", "αβ"] {
        run(&mut s, "select.text", json!({"text": text}));
        run(&mut s, "format.hidden", json!({"value": true}));
    }
    // Mid-sentence, inside the gap, at the far edge, and with the visible sentence selected.
    for (before, select, expected) in
        [("雪Café", false, "雪! αβFin."), ("雪Café! α", false, "雪αβFin."), ("雪Café! αβ", false, "雪αβFin."), ("雪C", true, "雪αβFin.")]
    {
        let at = Pos::body(1, before.len());
        run(&mut s, "caret.set", json!({"pos": at}));
        if select {
            run(&mut s, "select.sentence", json!({}));
            assert_eq!(s.sel.ordered(), (Pos::body(1, "雪".len()), Pos::body(1, "雪Café! ".len())));
        }
        let selection = s.sel.clone();
        run(&mut s, "text.deleteSentenceBack", json!({}));
        assert_eq!(s.doc.para_at(&at).unwrap().text, expected, "after {before}");
        assert_eq!(s.sel.focus, Pos::body(1, "雪".len()));
        typ(&mut s, "X");
        let p = s.doc.para_at(&at).unwrap();
        assert_eq!(p.text, expected.replacen('雪', "雪X", 1));
        assert_ne!(p.props_of_char("雪".len()).hidden, Some(true), "typing after {before}");
        assert_eq!(p.props_of_char(0).hidden, Some(true));
        assert_eq!(p.props_of_char(p.text.find('α').unwrap()).hidden, Some(true));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.sel, selection);
    }
    let start = Pos::body(1, "雪".len());
    run(&mut s, "caret.set", json!({"pos": start}));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.sel.focus, start);
    assert_eq!(s.doc.para_at(&start).unwrap().text, "雪Café! αβFin.");
    assert!(s.waiting().is_none(), "nothing deleted, so no typing override");
}

#[test]
fn visible_word_formatting_agrees_with_select_word_across_a_hidden_letter() {
    for stem in ["Cafe", "Café", "Cafe\u{301}"] {
        let mut s = s();
        let text = format!("{stem}xs");
        run(&mut s, "document.setText", json!({"text": text}));
        run(&mut s, "view.marks", json!({"value": false}));
        run(&mut s, "select.text", json!({"text": "x"}));
        run(&mut s, "format.hidden", json!({"value": true}));
        let at = Pos::body(0, stem.len() + 1);
        run(&mut s, "caret.set", json!({"pos": at}));
        run(&mut s, "format.bold", json!({"value": true}));
        assert_eq!(s.sel, crate::Selection::caret(at.clone()));
        let p = s.doc.para_at(&at).unwrap();
        assert_eq!(p.text, text);
        for (i, c) in text.char_indices() {
            assert!(bold_at(&s, i), "{stem}: {c:?} at {i}");
            assert_eq!(p.props_of_char(i).hidden == Some(true), c == 'x');
        }
        run(&mut s, "select.word", json!({}));
        assert_eq!(s.sel.ordered(), (Pos::body(0, 0), Pos::body(0, text.len())));
    }
}

#[test]
fn delete_previous_sentence_leaves_a_typing_choice_at_a_visible_word_boundary() {
    for hide in [true, false] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("A. xB. End."));
        run(&mut s, "view.marks", json!({"value": false}));
        run(&mut s, "select.text", json!({"text": "x"}));
        run(&mut s, "format.hidden", json!({"value": true}));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 7)}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        // A. x|End. in storage, but A. |End. on screen. Neither side is a formatting target.
        assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 4)));
        let runs = s.doc.para_at(&s.sel.focus).unwrap().runs.clone();
        if hide {
            press(&mut s, "Mod+Shift+H").unwrap();
        } else {
            run(&mut s, "format.set", json!({"props": {"hidden": false}}));
        }
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().runs, runs);
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "A. xXEnd.");
        assert_eq!(p.props_of_char(3).hidden, Some(true));
        assert_eq!(p.props_of_char(4).hidden == Some(true), hide);
        assert_ne!(p.props_of_char(5).hidden, Some(true));
    }
}

fn after_deleting_sentence_b(hidden: &str) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text("A. xB."));
    run(&mut s, "view.marks", json!({"value": false}));
    run(&mut s, "select.text", json!({"text": hidden}));
    run(&mut s, "format.hidden", json!({"value": true}));
    run(&mut s, "caret.docEnd", json!({}));
    press(&mut s, "Mod+Shift+Backspace").unwrap();
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "A. x");
    s
}

#[test]
fn delete_previous_sentence_keeps_hidden_chosen_between_deletions() {
    for choose_hidden in [false, true] {
        let mut s = after_deleting_sentence_b("x");
        if choose_hidden {
            press(&mut s, "Mod+Shift+H").unwrap();
        }
        press(&mut s, "Mod+Shift+Backspace").unwrap();
        assert_eq!(s.sel.focus, Pos::body(0, 0));
        let waiting = s.waiting().cloned();
        press(&mut s, "Mod+Shift+Backspace").unwrap(); // nothing more to delete
        assert_eq!(s.waiting(), waiting.as_ref());
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "Xx");
        assert_eq!(p.props_of_char(0).hidden == Some(true), choose_hidden);
        assert_eq!(p.props_of_char(1).hidden, Some(true));
    }

    // Bold is a choice whether or not Hidden was chosen with it.
    for hide in [false, true] {
        let mut s = after_deleting_sentence_b("x");
        if hide {
            run(&mut s, "format.set", json!({"props": {"bold": true, "hidden": true}}));
        } else {
            run(&mut s, "format.bold", json!({"value": true}));
        }
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "Xx");
        assert_eq!(p.props_of_char(0).hidden == Some(true), hide);
        assert!(bold_at(&s, 0) && !bold_at(&s, 1));
        assert_eq!(p.props_of_char(1).hidden, Some(true));
    }
}

#[test]
fn delete_previous_sentence_keeps_chosen_hidden_but_not_bold_carried_by_backspace() {
    for italic in [false, true] {
        let mut s = with_bold("A. xC", 4, 5, 5);
        run(&mut s, "select.text", json!({"text": "x"}));
        run(&mut s, "format.hidden", json!({"value": true}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.backspace", json!({})); // C was bold
        run(&mut s, "format.hidden", json!({"value": true}));
        if italic {
            run(&mut s, "format.italic", json!({"value": true}));
        }
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "Xx");
        assert_eq!(p.props_of_char(0).hidden, Some(true));
        assert_eq!(p.props_of_char(0).italic == Some(true), italic);
        assert!(!bold_at(&s, 0));
    }
}

#[test]
fn delete_previous_sentence_keeps_new_choices_after_backspace() {
    for backspace in [false, true] {
        for bold in [true, false] {
            let mut s = s();
            let text = if backspace { "A. xB.C" } else { "A. xB." };
            run(&mut s, "document.setText", json!({"text": text}));
            run(&mut s, "view.marks", json!({"value": false}));
            run(&mut s, "select.text", json!({"text": "x"}));
            run(&mut s, "format.hidden", json!({"value": true}));
            run(&mut s, "caret.docEnd", json!({}));
            if backspace {
                run(&mut s, "text.backspace", json!({}));
            }
            run(&mut s, "format.set", json!({"props": {"hidden": false}}));
            run(&mut s, "text.deleteSentenceBack", json!({}));
            assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 4)));
            if bold {
                run(&mut s, "format.bold", json!({"value": true}));
            } else {
                run(&mut s, "format.set", json!({"props": {"italic": true}}));
            }
            let state = s.run("format.state", &json!({})).unwrap();
            assert_eq!(state[if bold { "bold" } else { "italic" }], true);
            run(&mut s, "text.deleteSentenceBack", json!({}));
            assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 0)));
            typ(&mut s, "X");
            let p = s.doc.para_at(&s.sel.focus).unwrap();
            assert_eq!(p.text, "Xx");
            let x = p.props_of_char(0);
            assert_eq!((x.bold == Some(true), x.italic == Some(true)), (bold, !bold));
            assert_eq!(x.hidden, Some(false));
            let retained = p.props_of_char(1);
            assert_eq!((retained.hidden, retained.bold, retained.italic), (Some(true), None, None));
        }
    }
}

/// The space before B supplies the typing format once B's sentence is gone.
fn formatted_sentence_space(text: &str) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text(text));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 5), "focus": Pos::body(0, 6)}));
    run(&mut s, "format.shading", json!({"color": "AA2233"}));
    run(&mut s, "format.underline", json!({"value": true}));
    run(&mut s, "format.underlineColor", json!({"color": "AA2233"}));
    run(&mut s, "format.border", json!({"value": true}));
    run(&mut s, "caret.docEnd", json!({}));
    s
}

#[test]
fn delete_previous_sentence_inherits_only_the_properties_not_cleared() {
    for clear in [false, true] {
        let mut s = formatted_sentence_space("P. A. B.");
        if clear {
            run(&mut s, "format.shading", json!({"color": null}));
            run(&mut s, "format.border", json!({"value": false}));
        }
        run(&mut s, "format.bold", json!({"value": true}));
        if clear {
            run(&mut s, "format.underlineColor", json!({"color": "auto"}));
        }
        run(&mut s, "format.set", json!({"props": {"shading": null, "underlineColor": null, "border": null}}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "P. A. X");
        let space = p.props_of_char(5);
        let x = p.props_of_char(6);
        assert!(space.shading.is_some() && space.underline_color.is_some() && space.border.is_some());
        assert_eq!((space.bold, x.bold), (None, Some(true)));
        assert!(x.underline.is_some() && x.underline == space.underline);
        assert_eq!((x.shading.is_none(), x.underline_color.is_none(), x.border.is_none()), (clear, clear, clear));
    }
}

#[test]
fn delete_previous_sentence_distinguishes_clearing_an_absent_property_from_undoing_the_clear() {
    for redo in [false, true] {
        let mut s = formatted_sentence_space("P. A. B.");
        run(&mut s, "format.bold", json!({"value": true}));
        let depth = s.undo_depth();
        run(&mut s, "format.shading", json!({"color": null}));
        run(&mut s, "format.shading", json!({"color": null}));
        assert_eq!(s.undo_depth(), depth + 1, "only the first clear changes the choice");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "P. A. B.");
        assert_eq!(s.waiting().unwrap().bold, Some(true), "Undo must not take back Bold");
        if redo {
            run(&mut s, "edit.redo", json!({}));
        }
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "P. A. X");
        assert_eq!(p.props_of_char(6).shading.is_none(), redo);
    }
}

#[test]
fn delete_previous_sentence_keeps_a_clear_even_when_nothing_else_is_waiting() {
    for reset in ["format.resetChar", "format.clear"] {
        let mut s = formatted_sentence_space("P. A. B.Z");
        typ(&mut s, "\u{8}"); // Backspace carries a plain Z.
        run(&mut s, "format.border", json!({"value": false}));
        let depth = s.undo_depth();
        run(&mut s, reset, json!({}));
        assert_eq!(s.undo_depth(), depth + 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "P. A. B.");
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "P. A. X");
        let x = p.props_of_char(6);
        assert!(x.border.is_none() && x.shading.is_some());
    }
}

#[test]
fn delete_previous_sentence_respects_the_level_cleared_in_style_inspector() {
    for direct in [false, true] {
        let mut s = formatted_sentence_space("P. A. B.");
        run(&mut s, "select.range", json!({"anchor": Pos::body(0, 5), "focus": Pos::body(0, 6)}));
        run(&mut s, "format.charStyle", json!({"style": "Emphasis"}));
        run(&mut s, "format.textEffects", json!({"shadow": true, "glow": 4}));
        run(&mut s, "caret.docEnd", json!({}));
        let level = if direct { "characterFormatting" } else { "characterStyle" };
        run(&mut s, "styles.inspectorClear", json!({"level": level}));
        run(&mut s, "format.textEffects", json!({"shadow": null}));
        run(&mut s, "format.bold", json!({"value": true}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "P. A. X");
        let x = p.props_of_char(6);
        assert_eq!(x.bold, Some(true));
        assert_eq!(x.style.as_deref(), direct.then_some("Emphasis"));
        assert_eq!(x.shading.is_none(), direct);
        assert!(x.text_effects.as_ref().is_none_or(|fx| fx.shadow.is_none()));
        assert_eq!(x.text_effects.as_ref().is_some_and(|fx| fx.glow.is_some()), !direct);
    }
}

#[test]
fn delete_previous_sentence_keeps_only_the_chosen_format_after_a_refusal() {
    let mut s = with_bold("P. A.C", 5, 6, 6);
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 6)}));
    run(&mut s, "developer.richText", json!({"tag": "ctl"}));
    let marker = wordcraft_doc::para::OBJ.len_utf8();
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, marker + 6)}));
    run(&mut s, "text.backspace", json!({})); // C carries Bold
    run(&mut s, "format.italic", json!({"value": true}));
    run(&mut s, "developer.properties", json!({"control": "ctl", "lockEdit": true}));
    let depth = s.undo_depth();
    assert!(s.run("text.backspace", &json!({})).is_err());
    assert_eq!(s.undo_depth(), depth);
    let waiting = s.waiting().unwrap();
    assert_eq!((waiting.bold, waiting.italic), (Some(true), Some(true)));
    run(&mut s, "developer.properties", json!({"control": "ctl", "lockEdit": false}));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    typ(&mut s, "X");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(&p.text[marker..p.len() - marker], "P. X");
    let x = p.props_of_char(marker + 3);
    assert_eq!((x.bold, x.italic), (None, Some(true)));
}

#[test]
fn null_only_format_does_not_pick_up_the_retained_letters_bold() {
    for props in [None, Some(json!({"bold": null})), Some(json!({"hidden": false}))] {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": "P. A. xB."}));
        run(&mut s, "view.marks", json!({"value": false}));
        run(&mut s, "select.text", json!({"text": "x"}));
        run(&mut s, "format.set", json!({"props": {"bold": true, "hidden": true}}));
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        let depth = s.undo_depth();
        let off = props.as_ref().is_some_and(|p| p["hidden"] == false);
        if let Some(props) = props {
            run(&mut s, "format.set", json!({"props": props}));
        }
        let after = s.undo_depth();
        run(&mut s, "text.deleteSentenceBack", json!({}));
        assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 3)));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "P. Xx");
        assert_eq!((after, bold_at(&s, 3)), (depth + usize::from(off), false));
        assert_eq!(p.props_of_char(3).hidden, off.then_some(false));
        assert!(bold_at(&s, 4));
        assert_eq!(p.props_of_char(4).hidden, Some(true));
    }
}

#[test]
fn delete_previous_sentence_distinguishes_hidden_off_from_no_choice() {
    fn check_typing(mut s: Session, hidden: bool) {
        // With marks on, deleting x leaves a Hidden space that typing normally inherits.
        run(&mut s, "view.marks", json!({"value": true}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        let p = s.doc.para_at(&s.sel.focus).unwrap();
        assert_eq!(p.text, "A. X");
        assert_eq!(p.props_of_char(2).hidden, Some(true));
        assert_eq!(p.props_of_char(3).hidden == Some(true), hidden);
    }

    let choose_off = || {
        let mut s = after_deleting_sentence_b(" x");
        // The same value as the temporary override, but now chosen for typing.
        run(&mut s, "format.set", json!({"props": {"hidden": false}}));
        s
    };
    check_typing(after_deleting_sentence_b(" x"), true);
    check_typing(choose_off(), false);
    for redo in [false, true] {
        let mut s = choose_off();
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "A. x", "undo the choice, not the deletion");
        let history = s.run("edit.undoHistory", &json!({})).unwrap();
        run(&mut s, "format.set", json!({"props": {"hidden": null}}));
        assert_eq!(s.run("edit.undoHistory", &json!({})).unwrap(), history, "null must not lose Redo");
        if redo {
            run(&mut s, "edit.redo", json!({}));
        }
        check_typing(s, !redo);
    }
}

#[test]
fn delete_previous_sentence_keeps_bold_but_not_an_inherited_hidden_setting() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("A. x"));
    run(&mut s, "view.marks", json!({"value": false}));
    run(&mut s, "select.text", json!({"text": "x"}));
    run(&mut s, "format.hidden", json!({"value": true}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "text.deleteSentenceBack", json!({}));
    typ(&mut s, "X");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(p.text, "Xx");
    assert_eq!(p.props_of_char(0).bold, Some(true));
    assert_ne!(p.props_of_char(0).hidden, Some(true));
    assert_eq!(p.props_of_char(1).hidden, Some(true));
}

#[test]
fn delete_previous_sentence_keeps_the_visibility_override_local() {
    let mut s = after_deleting_sentence_b("x");
    run(&mut s, "format.set", json!({"props": {"bold": true}}));
    typ(&mut s, "X");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(p.props_of_char(4).bold, Some(true));
    assert_ne!(p.props_of_char(4).hidden, Some(true));
    // A click after the retained x takes its formatting, not the old override.
    s.set_selection(crate::Selection::caret(Pos::body(0, 4)));
    typ(&mut s, "Y");
    let p = s.doc.para_at(&s.sel.focus).unwrap();
    assert_eq!(p.text, "A. xYX");
    assert_eq!(p.props_of_char(4).hidden, Some(true));
}

#[test]
fn delete_previous_sentence_does_not_pass_on_hidden_table_formatting() {
    for (hide_typing, column) in [(false, false), (true, false), (true, true)] {
        let mut s = hidden_table_separator();
        run(&mut s, "caret.right", json!({})); // a|. b, with the separator hidden by the row style
        if column {
            run(&mut s, "select.column", json!({"on": true}));
        }
        if hide_typing {
            // Choose Hidden at a word boundary. With the separator out of sight the
            // caret is inside “ab” and the command would hide the whole word instead.
            s.prefs.marks.hidden = true;
            run(&mut s, "format.hidden", json!({"value": true}));
            s.prefs.marks.hidden = false;
            assert_eq!(s.waiting().and_then(|p| p.hidden), Some(true));
        }
        run(&mut s, "text.deleteSentenceBack", json!({}));
        typ(&mut s, "X");
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "X. b");
        run(&mut s, "select.word", json!({}));
        assert_eq!(s.selected_text(), if hide_typing { "b" } else { "X. b" });
    }
}

#[test]
fn delete_previous_sentence_keeps_paragraph_boundaries_and_deletes_selections() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "First.\nSecond sentence.", "raw": true, "paragraphs": true}));
    let end = s.sel.focus.clone();
    s.sel = crate::Selection::caret(Pos { off: 0, ..end.clone() });
    let count = s.doc.body.len();
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.doc.body.len(), count);
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "Second sentence.");
    s.sel = crate::Selection { anchor: Pos { off: 0, ..end.clone() }, focus: Pos { off: 6, ..end } };
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, " sentence.");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "Second sentence.");
}

#[test]
fn delete_previous_sentence_tracks_changes_and_respects_read_only() {
    for accept in [true, false] {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": "One. Two.", "raw": true}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "text.deleteSentenceBack", json!({}));
        let changes = s.run("review.changes", &json!({})).unwrap();
        assert!(changes.as_array().unwrap().iter().any(|c| c["kind"] == "delete"));
        run(&mut s, if accept { "review.acceptAll" } else { "review.rejectAll" }, json!({}));
        assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, if accept { "One. " } else { "One. Two." });
    }
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Keep this.", "raw": true}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    assert!(s.run("text.deleteSentenceBack", &json!({})).is_err());
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "Keep this.");
}

#[test]
fn delete_previous_sentence_does_not_cross_a_table_cell_boundary() {
    let mut s = s();
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 2}));
    run(&mut s, "text.insert", json!({"text": "First cell.", "raw": true}));
    run(&mut s, "text.tab", json!({}));
    run(&mut s, "text.insert", json!({"text": "Second cell.", "raw": true}));
    let end = s.sel.focus.clone();
    s.sel = crate::Selection::caret(Pos { off: 0, ..end.clone() });
    let before = s.doc.plain_text(StoryRef::Body);
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), before);
    s.sel = crate::Selection::caret(end);
    run(&mut s, "text.deleteSentenceBack", json!({}));
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().text, "");
    assert!(s.doc.plain_text(StoryRef::Body).contains("First cell."));
}

// English spelling from SCOWL 2026 (CP2): each English reads its own SCOWL dictionary, with
// `en-variants.txt` deciding the other dialect's spellings. Typed text, as a person types it.

/// The spelling words typed text gets in `lang` (the whole document's language), with the first
/// suggestion of each.
fn typed_spelling_in(lang: &str, keys: &str) -> Vec<(String, String)> {
    let mut s = s();
    run(&mut s, "review.language", json!({"lang": lang, "default": true}));
    typ(&mut s, keys);
    let issues = s.run("review.issues", &json!({})).unwrap();
    issues
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["kind"] == "spelling")
        .map(|i| (i["text"].as_str().unwrap().to_string(), i["suggestions"][0].as_str().unwrap_or("").to_string()))
        .collect()
}

/// #40: the British spellings the issue lists are right in en-GB, and the American ones are
/// flagged with the British form first.
#[test]
fn issue_40_british_spellings_are_right_in_en_gb() {
    if super::no_language_data("issue_40_british_spellings_are_right_in_en_gb") {
        return;
    }
    let none: Vec<(String, String)> = Vec::new();
    let text = "The judgement on the defence licence put the programme in the catalogue. ";
    assert_eq!(typed_spelling_in("en-GB", text), none);
    assert_eq!(typed_spelling_in("en-GB", "Its colour and centre, organised and organized, travelled. "), none);
    let flagged = typed_spelling_in("en-GB", "The color of the center. ");
    assert_eq!(flagged, [("color".to_string(), "colour".to_string()), ("center".to_string(), "centre".to_string())]);
}

/// #520: common modern words are right (SCOWL plus our supplement), and real misspellings of
/// them are still caught.
#[test]
fn issue_520_common_words_are_right() {
    if super::no_language_data("issue_520_common_words_are_right") {
        return;
    }
    let none: Vec<(String, String)> = Vec::new();
    assert_eq!(typed_spelling_in("en-US", "My desktop email has downloads, a smartphone and a website. "), none);
    // (`recieved` would be AutoCorrected as it is typed.)
    let flagged = typed_spelling_in("en-US", "My desktpo emial. ");
    assert_eq!(flagged.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["desktpo", "emial"]);
    assert_eq!(flagged[0].1, "desktop");
}

/// #1281 and #1045: Canadian and Australian English (and the other British-spelling Englishes)
/// proof by their own rules; ordinals are words in every English.
#[test]
fn issues_1281_1045_english_dialects_proof_typed_text() {
    if super::no_language_data("issues_1281_1045_english_dialects_proof_typed_text") {
        return;
    }
    let none: Vec<(String, String)> = Vec::new();
    // Canada: British -our and -re, American -ize.
    assert_eq!(typed_spelling_in("en-CA", "We organize the colour in the centre. "), none);
    assert_eq!(
        typed_spelling_in("en-CA", "We organise the color. "),
        [("organise".to_string(), "organize".to_string()), ("color".to_string(), "colour".to_string())]
    );
    // Australia, New Zealand, India: British spelling.
    for lang in ["en-AU", "en-NZ", "en-IN"] {
        assert_eq!(typed_spelling_in(lang, "We analyse the colour of the theatre. "), none, "{lang}");
        assert_eq!(typed_spelling_in(lang, "We analyze it. "), [("analyze".to_string(), "analyse".to_string())], "{lang}");
    }
    // US English flags British spellings with the American form first.
    assert_eq!(typed_spelling_in("en-US", "The colour. "), [("colour".to_string(), "color".to_string())]);
    // SCOWL's ordinals (COMPOUNDRULE) are words, even where numbers are checked.
    let mut s = s();
    run(&mut s, "file.options", json!({"ignoreNumbers": false}));
    typ(&mut s, "The 21st and 112th times, not the 21th. ");
    let issues = s.run("review.issues", &json!({})).unwrap();
    let words: Vec<&str> = issues.as_array().unwrap().iter().filter(|i| i["kind"] == "spelling").filter_map(|i| i["text"].as_str()).collect();
    assert_eq!(words, ["21th"]);
}

/// #4281: Home › Numbering offers every preset, "a. b. c." among them, and picking another preset
/// for a list that is already numbered changes its style (only picking the same one again turns it off).
#[test]
fn the_numbering_gallery_presets_each_apply_and_switch_between_each_other() {
    let labels = |s: &mut Session| numbers(s).into_iter().map(|(l, _)| l.unwrap_or_default()).collect::<Vec<_>>();
    for (kind, want) in [
        ("numbered", ["1.", "2.", "3."]),
        ("numberedParen", ["1)", "2)", "3)"]),
        ("outline", ["I.", "II.", "III."]),
        ("upperLetter", ["A.", "B.", "C."]),
        ("lowerLetter", ["a)", "b)", "c)"]),
        ("lowerLetterDot", ["a.", "b.", "c."]),
        ("lowerRoman", ["i.", "ii.", "iii."]),
    ] {
        let mut s = s();
        typ(&mut s, "One\nTwo\nThree");
        run(&mut s, "select.all", json!({}));
        run(&mut s, "para.numbering", json!({"kind": kind}));
        assert_eq!(labels(&mut s), want, "{kind}");
        // Picking the same preset again turns the list off.
        run(&mut s, "para.numbering", json!({"kind": kind}));
        assert_eq!(labels(&mut s), ["", "", ""], "{kind} again");
    }
    // From one preset to another: the list changes style, it doesn't go off.
    let mut s = s();
    typ(&mut s, "One\nTwo\nThree");
    run(&mut s, "select.all", json!({}));
    run(&mut s, "para.numbering", json!({"kind": "numbered"}));
    for (kind, want) in [("upperLetter", "A."), ("lowerLetterDot", "a."), ("lowerRoman", "i."), ("outline", "I."), ("numbered", "1.")] {
        run(&mut s, "para.numbering", json!({"kind": kind}));
        assert_eq!(labels(&mut s)[0], want, "to {kind}");
    }
}

/// #4281: whatever level a list item is on, picking a different Numbering preset changes the list
/// and never turns it off; deeper levels of two presets can look alike.
#[test]
fn another_numbering_preset_never_switches_a_list_off_at_any_level() {
    let kinds = ["numbered", "numberedParen", "outline", "upperLetter", "lowerLetter", "lowerLetterDot", "lowerRoman"];
    for a in kinds {
        for b in kinds.into_iter().filter(|b| *b != a) {
            for level in 0..9 {
                let mut s = s();
                typ(&mut s, "One");
                run(&mut s, "para.numbering", json!({"kind": a}));
                run(&mut s, "para.listLevel", json!({"level": level}));
                run(&mut s, "para.numbering", json!({"kind": b}));
                let label = numbers(&mut s).into_iter().next().and_then(|(l, _)| l);
                assert!(label.is_some(), "{a} -> {b} at level {level} turned the list off");
            }
        }
    }
}

/// Where the first paragraph's list label starts (points from the page's text edge), and where its text starts.
fn label_and_text_x(s: &mut Session) -> (f32, f32) {
    let l = s.layout();
    l.pages
        .iter()
        .flat_map(|p| &p.items)
        .find_map(|i| {
            if let wordcraft_layout::Placed::Lines { para, l0: 0, .. } = i {
                // The text starts where the first cluster is placed, after the label's suffix or tab stop.
                para.label.as_ref().and_then(|lb| para.lines.first().and_then(|line| line.xs.first().map(|&x| (lb.x, x))))
            } else {
                None
            }
        })
        .expect("a list label")
}

/// #4287: changing a list item's level (Change List Level, Tab, Shift+Tab, Promote, Demote) puts it
/// at the new level's indent, also when it carried a direct indent (a ruler drag, a pasted block, a
/// Word file's `w:ind`).
#[test]
fn changing_a_list_level_drops_a_direct_indent() {
    // The reference: a fresh list item moved to level 2 with no direct indent in the way.
    let fresh = |command: &str, params: serde_json::Value| {
        let mut s = s();
        typ(&mut s, "Item");
        run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
        run(&mut s, command, params);
        label_and_text_x(&mut s)
    };
    let dragged = |command: &str, params: serde_json::Value| {
        let mut s = s();
        typ(&mut s, "Item");
        run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
        // The ruler's left-indent marker dragged to a custom place.
        run(&mut s, "para.indents", json!({"left": 120.0, "firstLine": -6.0}));
        run(&mut s, command, params);
        label_and_text_x(&mut s)
    };
    for (command, params) in [("para.listLevel", json!({"level": 1})), ("para.indent", json!({})), ("para.demote", json!({}))] {
        assert_eq!(dragged(command, params.clone()), fresh(command, params), "{command}");
    }
    // Tab at the start of the item takes it down a level the same way.
    let tabbed = |drag: bool| {
        let mut s = s();
        typ(&mut s, "Item");
        run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
        if drag {
            run(&mut s, "para.indents", json!({"left": 120.0, "firstLine": -6.0}));
        }
        run(&mut s, "caret.home", json!({}));
        run(&mut s, "text.tab", json!({}));
        label_and_text_x(&mut s)
    };
    assert_eq!(tabbed(true), tabbed(false), "text.tab");
    // Shift+Tab takes it back up.
    let backtabbed = |drag: bool| {
        let mut s = s();
        typ(&mut s, "Item");
        run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
        run(&mut s, "para.listLevel", json!({"level": 1}));
        if drag {
            run(&mut s, "para.indents", json!({"left": 200.0, "firstLine": -30.0}));
        }
        run(&mut s, "text.backTab", json!({}));
        label_and_text_x(&mut s)
    };
    assert_eq!(backtabbed(true), backtabbed(false), "text.backTab");
    // Back out (Shift+Tab, Promote, #8905) from level 2 to 1 as well.
    let back = |command: &str, drag: bool| {
        let mut s = s();
        typ(&mut s, "Item");
        run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
        run(&mut s, "para.listLevel", json!({"level": 1}));
        if drag {
            run(&mut s, "para.indents", json!({"left": 200.0, "firstLine": -30.0}));
        }
        run(&mut s, command, json!({}));
        label_and_text_x(&mut s)
    };
    for command in ["para.outdent", "para.promote"] {
        assert_eq!(back(command, true), back(command, false), "{command}");
    }
    // A ruler drag with no level change sticks.
    let mut s = s();
    typ(&mut s, "Item");
    run(&mut s, "para.numbering", json!({"kind": "upperLetter"}));
    let before = label_and_text_x(&mut s);
    run(&mut s, "para.indents", json!({"left": 120.0, "firstLine": -6.0}));
    assert_ne!(label_and_text_x(&mut s), before, "the drag moves the item");
}

/// #6788: Enter in a paragraph with a drop cap makes a normal paragraph; only the first keeps
/// the cap (Word behaviour), for a dropped cap and one in the margin.
#[test]
fn enter_in_a_drop_cap_paragraph_makes_a_normal_paragraph() {
    for position in ["dropped", "margin"] {
        let mut s = typed("Sugar and knowledge");
        run(&mut s, "insert.dropCap", json!({"position": position, "lines": 3, "distance": 4.0, "font": "Liberation Mono"}));
        let first_has_cap = s.doc.body.first().and_then(|b| b.as_para()).is_some_and(|p| p.props.drop_cap == Some(3));
        assert!(first_has_cap, "{position}: the cap is set");
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 10}, "focus": {"block": 0, "off": 10}}));
        run(&mut s, "text.newParagraph", json!({}));
        let paras: Vec<_> = s.doc.body.iter().filter_map(|b| b.as_para()).collect();
        assert_eq!(paras.len(), 2, "{position}");
        let (first, second) = (&paras[0].props, &paras[1].props);
        assert_eq!(first.drop_cap, Some(3), "{position}: the first paragraph keeps its cap");
        assert_eq!(second.drop_cap, None, "{position}");
        assert_eq!(second.drop_cap_margin, None, "{position}");
        assert_eq!(second.drop_cap_distance, None, "{position}");
        assert_eq!(second.drop_cap_font, None, "{position}");
    }
}

/// #6074, Word for Windows (build 16.0.20527): `a^b^c` + Space typed key by key, as the canvas
/// sends each key to `equation.type` while an equation is edited, builds a^(b^c).
#[test]
fn stacked_scripts_typed_key_by_key_nest_to_the_right() {
    use wordcraft_doc::InlineObject;
    use wordcraft_doc::math::{MNode, ScriptKind, parse_linear};
    let mut s = s();
    run(&mut s, "insert.equation", json!({}));
    for c in "a^b^c ".chars() {
        run(&mut s, "equation.type", json!({"text": c.to_string()}));
    }
    let at = s.math.as_ref().expect("still editing the equation").at.clone();
    let nodes = match s.doc.para_at(&at).and_then(|p| p.object_at(at.off)) {
        Some(InlineObject::Equation { math, linear, .. }) => {
            if math.nodes.is_empty() && !math.linear {
                parse_linear(linear)
            } else {
                math.nodes.clone()
            }
        }
        other => panic!("no equation at the caret: {other:?}"),
    };
    let [MNode::Script { kind: ScriptKind::Sup, base, sup, .. }] = &nodes[..] else { panic!("{nodes:#?}") };
    assert!(matches!(base.as_slice(), [MNode::Run(r)] if r.text == "a"), "{nodes:#?}");
    assert!(
        matches!(sup.as_slice(), [MNode::Script { kind: ScriptKind::Sup, base, sup, .. }]
            if matches!(base.as_slice(), [MNode::Run(r)] if r.text == "b") && matches!(sup.as_slice(), [MNode::Run(r)] if r.text == "c")),
        "{nodes:#?}"
    );
}

#[test]
fn setting_caret_to_same_position_preserves_pending_formatting() {
    let mut s = typed("Hello ");
    run(&mut s, "format.font", json!({"name": "JetBrains Mono"}));
    run(&mut s, "format.size", json!({"size": 18.0}));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("JetBrains Mono"));
    assert_eq!(s.pending.as_ref().and_then(|p| p.size), Some(18.0));

    // Setting the caret to the exact same position (e.g. clicking the sheet at the caret)
    // must not drop pending formatting (#5580).
    let pos = s.sel.focus.clone();
    run(&mut s, "caret.set", json!({"pos": pos}));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("JetBrains Mono"));
    assert_eq!(s.pending.as_ref().and_then(|p| p.size), Some(18.0));

    // Extending to the same focus (no-op shift extend) preserves pending formatting.
    run(&mut s, "caret.set", json!({"pos": pos, "extend": true}));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("JetBrains Mono"));
    assert_eq!(s.pending.as_ref().and_then(|p| p.size), Some(18.0));

    // Subsequent typing takes the pending font and size across the whole inserted run.
    typ(&mut s, "world");
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    for off in 6..11 {
        assert_eq!(p.props_of_char(off).font.as_deref(), Some("JetBrains Mono"), "char at {off} font");
        assert_eq!(p.props_of_char(off).size, Some(18.0), "char at {off} size");
    }

    // Moving the caret away drops pending formatting.
    run(&mut s, "format.font", json!({"name": "Georgia"}));
    run(&mut s, "format.size", json!({"size": 24.0}));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("Georgia"));
    assert_eq!(s.pending.as_ref().and_then(|p| p.size), Some(24.0));
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    assert!(s.pending.is_none());

    // Collapsing a non-empty selection to its focus drops pending formatting.
    run(&mut s, "format.font", json!({"name": "Georgia"}));
    assert!(s.pending.is_some());
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 5) };
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 5)}));
    assert!(s.pending.is_none());

    // No-op navigation at a document boundary (e.g. left arrow at doc start) preserves pending formatting.
    run(&mut s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    run(&mut s, "format.font", json!({"name": "Courier New"}));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("Courier New"));
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus, Pos::body(0, 0));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("Courier New"));
    run(&mut s, "caret.left", json!({"extend": true}));
    assert_eq!(s.sel.focus, Pos::body(0, 0));
    assert_eq!(s.pending.as_ref().and_then(|p| p.font.as_deref()), Some("Courier New"));
}

/// #8986: Up/Down step along vertical lines and Left/Right cross stacked lines (preserving
/// goal distance, collapsing or extending selections, and falling back along the line when
/// there is no adjacent line in the flow) for both `tbRl` (`"down"`) and `btLr` (`"up"`).
#[test]
fn arrow_keys_navigate_vertical_text() {
    use wordcraft_doc::Path;

    let set = |s: &mut Session, anchor: Pos, focus: Pos| {
        s.sel = crate::Selection { anchor, focus };
        s.goal_x = None;
    };

    // 1. Top-to-bottom (`tbRl`): Down advances, Up retreats; Left goes to next line, Right to previous.
    let mut doc = typed("abcd\nx\nabcd");
    run(&mut doc, "layout.textDirection", json!({"value": "down"}));
    set(&mut doc, Pos::body(0, 1), Pos::body(0, 1));
    run(&mut doc, "caret.down", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(0, 2), "tbRl Down advances along the line");
    run(&mut doc, "caret.up", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(0, 1), "tbRl Up moves back along the line");

    set(&mut doc, Pos::body(0, 3), Pos::body(0, 3));
    run(&mut doc, "caret.left", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(1, 1), "tbRl Left steps to the shorter next line");
    run(&mut doc, "caret.left", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(2, 3), "tbRl Left keeps goal distance across the short middle line");
    run(&mut doc, "caret.right", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(1, 1), "tbRl Right steps to the previous line");
    run(&mut doc, "caret.right", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(0, 3), "tbRl Right returns to offset 3 with preserved goal distance");

    set(&mut doc, Pos::body(0, 1), Pos::body(2, 2));
    run(&mut doc, "caret.left", json!({}));
    assert!(doc.sel.is_collapsed() && doc.sel.focus == Pos::body(2, 2), "tbRl Left collapses selection to end");
    set(&mut doc, Pos::body(0, 1), Pos::body(2, 2));
    run(&mut doc, "caret.right", json!({}));
    assert!(doc.sel.is_collapsed() && doc.sel.focus == Pos::body(0, 1), "tbRl Right collapses selection to start");

    set(&mut doc, Pos::body(1, 1), Pos::body(1, 1));
    run(&mut doc, "caret.left", json!({"extend": true}));
    assert_eq!((&doc.sel.anchor, &doc.sel.focus), (&Pos::body(1, 1), &Pos::body(2, 1)), "extend=true keeps anchor across lines");

    // 2. Bottom-to-top (`btLr`): Up advances, Down retreats; Right goes to next line, Left to previous.
    run(&mut doc, "layout.textDirection", json!({"value": "up"}));
    set(&mut doc, Pos::body(0, 1), Pos::body(0, 1));
    run(&mut doc, "caret.up", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(0, 2), "btLr Up advances along the line");
    run(&mut doc, "caret.down", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(0, 1), "btLr Down moves back along the line");

    set(&mut doc, Pos::body(0, 3), Pos::body(0, 3));
    run(&mut doc, "caret.right", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(1, 1), "btLr Right steps to the shorter next line");
    run(&mut doc, "caret.right", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(2, 3), "btLr Right keeps goal distance across the short middle line");
    run(&mut doc, "caret.left", json!({}));
    assert_eq!(doc.sel.focus, Pos::body(1, 1), "btLr Left steps to the previous line");

    set(&mut doc, Pos::body(0, 1), Pos::body(2, 2));
    run(&mut doc, "caret.left", json!({}));
    assert!(doc.sel.is_collapsed() && doc.sel.focus == Pos::body(0, 1), "btLr Left collapses selection to start");
    set(&mut doc, Pos::body(0, 1), Pos::body(2, 2));
    run(&mut doc, "caret.right", json!({}));
    assert!(doc.sel.is_collapsed() && doc.sel.focus == Pos::body(2, 2), "btLr Right collapses selection to end");

    // 3. Single-line vertical table cell fallback: Left/Right stay inside the cell and step along its text.
    let mut tbl = s();
    run(&mut tbl, "insert.table", json!({"rows": 1, "cols": 2}));
    run(&mut tbl, "text.insert", json!({"text": "abc"}));
    run(&mut tbl, "table.textDirection", json!({"value": "down"}));
    let cell0 = |off| Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off };
    set(&mut tbl, cell0(2), cell0(2));
    run(&mut tbl, "caret.left", json!({}));
    assert_eq!(tbl.sel.focus, cell0(1), "single-line vertical cell Left falls back backwards along text");
    run(&mut tbl, "caret.right", json!({}));
    assert_eq!(tbl.sel.focus, cell0(2), "single-line vertical cell Right falls back forwards along text");
}

#[test]
fn pasting_words_right_after_punctuation_adds_the_missing_space() {
    // Issue #6931: "word3." + paste "word4" gave "word3.word4".
    let after = |before: &str, id: &str, v: serde_json::Value| {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": before, "raw": true}));
        run(&mut s, id, v);
        s.doc.plain_text(StoryRef::Body)
    };
    for (id, v) in [
        ("edit.paste", json!({"text": "word4"})),
        ("edit.paste", json!({"html": "<p><b>word4</b></p>"})),
        ("edit.pasteText", json!({"text": "word4"})),
        ("edit.pasteMerge", json!({"html": "<p><i>word4</i></p>"})),
        ("edit.pasteSpecial", json!({"as": "text", "text": "word4"})),
        ("edit.pasteSpecial", json!({"as": "html", "html": "<p>word4</p>"})),
    ] {
        assert_eq!(after("word1 word2 word3.", id, v.clone()), "word1 word2 word3. word4", "{id} {v}");
    }
    // No space where one would change what the text means.
    for (before, pasted) in [
        ("word3. ", "word4"),
        ("word", "s"),
        ("3.", "14"),
        ("(", "word4"),
        ("...", "word4"),
        ("word3.", " word4"),
        ("word3,", "word4"),
        ("word3;", "word4"),
        ("word3:", "word4"),
    ] {
        assert_eq!(after(before, "edit.paste", json!({"text": pasted})), format!("{before}{pasted}"));
    }
    // Inside a word.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "a.b", "raw": true}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 2}}));
    run(&mut s, "edit.paste", json!({"text": "x"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "a.xb");
}

#[test]
fn the_space_added_by_paste_is_one_step_with_it_and_tracked() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "One.", "raw": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "edit.paste", json!({"text": "two"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One. two");
    run(&mut s, "review.rejectAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One.");
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One.", "one undo takes out the space with the paste");
}

#[test]
fn the_other_paste_commands_add_the_missing_space_too() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "alpha beta word3."}));
    for (a, b) in [(0, 5), (6, 10)] {
        run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": a}, "focus": {"block": 0, "off": b}}));
        run(&mut s, "edit.copy", json!({}));
    }
    let base = s.doc.plain_text(StoryRef::Body);
    let pasted = |s: &mut Session, id: &str, v: serde_json::Value| {
        run(s, "caret.docEnd", json!({}));
        run(s, id, v);
        let t = s.doc.plain_text(StoryRef::Body);
        run(s, "edit.undo", json!({}));
        t.strip_prefix(&base).map(str::to_string)
    };
    for (id, v) in [
        ("edit.pasteNestedTable", json!({"html": "<p>word4</p>"})),
        ("edit.pasteSpecial", json!({"as": "rtf", "rtf": r"{\rtf1\ansi word4}"})),
        ("edit.pasteClipboardItem", json!({"index": 0})),
    ] {
        assert!(pasted(&mut s, id, v.clone()).is_some_and(|t| t.starts_with(' ') && !t.starts_with("  ")), "{id} {v}");
    }
    // Paste All: one space before the first item only; the items follow each other as copied.
    assert_eq!(pasted(&mut s, "edit.pasteAllClipboard", json!({})).as_deref(), Some(" alphabeta"));
}

#[test]
fn a_tracked_deleted_period_gets_no_space_and_the_option_turns_it_off() {
    // The deleted period is not part of the text as it reads: no space after `word3`.
    let mut d = s();
    run(&mut d, "text.insert", json!({"text": "word3.", "raw": true}));
    run(&mut d, "review.trackChanges", json!({"value": true}));
    run(&mut d, "text.backspace", json!({}));
    run(&mut d, "caret.set", json!({"pos": {"block": 0, "off": 6}}));
    run(&mut d, "edit.paste", json!({"text": "word4"}));
    run(&mut d, "review.acceptAll", json!({}));
    assert_eq!(d.doc.plain_text(StoryRef::Body), "word3word4");

    // With paste spacing off, the text goes in exactly as copied.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Done!", "raw": true}));
    run(&mut s, "file.options", json!({"pasteAdjustsSpacing": false}));
    run(&mut s, "edit.paste", json!({"text": "user"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Done!user");
}

#[test]
fn a_pasted_fragment_is_judged_by_its_first_visible_character() {
    // Copied text that starts with a tracked deletion (`1`) reads from `two`: it gets the space.
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "1two End."}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 1}}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 4}}));
    run(&mut s, "edit.copy", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "edit.paste", json!({}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "two End. two");
}

#[test]
fn replacing_a_selected_word_with_a_word_adds_no_space() {
    // Review of #6931: `com` selected in `www.example.com`, paste `org`: no space after the period.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "www.example.com", "raw": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 12}, "focus": {"block": 0, "off": 15}}));
    run(&mut s, "edit.paste", json!({"text": "org"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "www.example.org");
    // The same through a formatted paste.
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 12}, "focus": {"block": 0, "off": 15}}));
    run(&mut s, "edit.paste", json!({"html": "<p><b>net</b></p>"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "www.example.net");
    // A selection that does not start with a letter or digit still gets the space.
    run(&mut s, "document.setText", json!({"text": "Hello. x"}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 8}}));
    run(&mut s, "edit.paste", json!({"text": "word"}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hello. word");
}

#[test]
fn only_sentence_ending_punctuation_gets_the_space() {
    let after = |before: &str, pasted: &str| {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": before, "raw": true}));
        run(&mut s, "edit.paste", json!({"text": pasted}));
        s.doc.plain_text(StoryRef::Body)
    };
    for end in ['.', '!', '?'] {
        assert_eq!(after(&format!("word3{end}"), "word4"), format!("word3{end} word4"));
    }
    for mid in [',', ';', ':'] {
        assert_eq!(after(&format!("word3{mid}"), "word4"), format!("word3{mid}word4"));
    }
}

#[test]
fn text_starting_in_a_script_without_word_spaces_gets_no_space() {
    let after = |pasted: &str| {
        let mut s = s();
        run(&mut s, "text.insert", json!({"text": "你好.", "raw": true}));
        run(&mut s, "edit.paste", json!({"text": pasted}));
        s.doc.plain_text(StoryRef::Body)
    };
    // Han, Hiragana, Katakana, halfwidth Katakana, Han extension B, Thai.
    for pasted in ["世界", "ひらがな", "カタカナ", "ｶﾀｶﾅ", "\u{20000}", "สวัสดี"] {
        assert_eq!(after(pasted), format!("你好.{pasted}"), "{pasted}");
    }
    // Other scripts, and Latin text pasted after CJK, still get it.
    assert_eq!(after("word"), "你好. word");
    assert_eq!(after("слово"), "你好. слово");
}

#[test]
fn replacing_a_column_selection_with_a_word_adds_no_space() {
    // Review of #6931: Alt+drag over `com` in two lines, paste `org`.
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "www.example.com\nwww.example.com"}));
    run(&mut s, "select.column", json!({"anchor": {"block": 0, "off": 12}, "focus": {"block": 1, "off": 15}}));
    assert!(s.column_segments().is_some());
    run(&mut s, "edit.paste", json!({"text": "org"}));
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(text.starts_with("www.example.org"), "{text:?}");
    assert!(!text.contains(". org"), "{text:?}");
    // A block that starts with a space still gets the space.
    run(&mut s, "document.setText", json!({"text": "Hello. x\nHello. y"}));
    run(&mut s, "select.column", json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 1, "off": 8}}));
    run(&mut s, "edit.paste", json!({"text": "word"}));
    assert!(s.doc.plain_text(StoryRef::Body).starts_with("Hello. word"));
}

#[test]
fn comment_and_bookmark_markers_are_not_read_as_characters() {
    for (marker, what) in [("review.newComment", json!({"text": "note"})), ("insert.bookmark", json!({"name": "Spot"}))] {
        // The marker ends the paragraph after `word3.`.
        let mut end_case = s();
        run(&mut end_case, "document.setText", json!({"text": "word1 word2 word3."}));
        run(&mut end_case, "select.text", json!({"text": "word3."}));
        run(&mut end_case, marker, what.clone());
        run(&mut end_case, "caret.docEnd", json!({}));
        run(&mut end_case, "edit.paste", json!({"text": "word4"}));
        let text = end_case.doc.plain_text(StoryRef::Body);
        assert!(text.ends_with("word3. word4"), "{marker}: {text:?}");
        // The marker starts at the replaced `com`: a selection beginning before it still starts with a word.
        let mut start_case = s();
        run(&mut start_case, "document.setText", json!({"text": "www.example.com"}));
        run(&mut start_case, "select.text", json!({"text": "com"}));
        run(&mut start_case, marker, what.clone());
        let para = start_case.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let start = para.text.find(wordcraft_doc::para::OBJ).expect("a marker in the text");
        let end = para.text.len();
        run(&mut start_case, "select.range", json!({"anchor": {"block": 0, "off": start}, "focus": {"block": 0, "off": end}}));
        run(&mut start_case, "edit.paste", json!({"text": "org"}));
        let text = start_case.doc.plain_text(StoryRef::Body);
        assert!(text.contains("example.org") && !text.contains(". org"), "{marker}: {text:?}");
    }
}

#[test]
fn a_placeholders_own_full_stop_does_not_trigger_the_space() {
    let mut s = s();
    run(&mut s, "developer.plainText", json!({}));
    run(&mut s, "developer.properties", json!({"placeholder": "Type here."}));
    let end = s.doc.control_at(&s.sel.focus).expect("a control at the caret").end;
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": end.off}}));
    assert!(s.doc.control_at(&s.sel.focus).is_some_and(|c| c.control.showing_placeholder));
    run(&mut s, "edit.paste", json!({"text": "Ada"}));
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(text.contains("Ada") && !text.contains(" Ada") && !text.contains("here"), "{text:?}");
}

#[test]
fn the_space_before_a_tracked_move_goes_with_the_move() {
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "A. Moved text here. B."}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 19}}));
    run(&mut s, "edit.cut", json!({}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 2}}));
    run(&mut s, "edit.paste", json!({}));
    let pending = |s: &Session| {
        let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        p.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| p.text[r].to_string()).collect::<String>()
    };
    assert_eq!(pending(&s), " Moved text here.", "the space is part of the inserted text");
    // Rejecting only the moved text takes the space too.
    let at = s.doc.plain_text(StoryRef::Body).find("Moved").unwrap();
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": at}, "focus": {"block": 0, "off": at + 16}}));
    run(&mut s, "review.reject", json!({}));
    assert_eq!(pending(&s), "", "no insertion is left behind");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "A. Moved text here. B.");
}

#[test]
fn tracked_deletions_after_the_caret_are_skipped_when_reading_what_follows() {
    // `Hi.` + deleted `zzz` + `Q`: the pasted word would land before Q as accepted text reads.
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Hi.zzzQ", "raw": true}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 6}}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 3}}));
    run(&mut s, "edit.paste", json!({"text": "x"}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Hi.xQ");
}

#[test]
fn a_caret_after_a_field_result_checks_what_follows_the_field() {
    use wordcraft_doc::props::CharProps;
    use wordcraft_doc::{InlineObject, Path};
    let build = |tail: &str| {
        let mut doc = wordcraft_doc::Document::from_text("");
        let c = CharProps::default();
        let p = doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
        p.insert_object(0, InlineObject::FieldStart { instr: "ADDIN X".into(), locked: false, dirty: false }, &c).unwrap();
        let n = p.insert_text(p.len(), "One.", &c).unwrap();
        let end = p.len();
        p.insert_object(end, InlineObject::FieldEnd, &c).unwrap();
        let _ = n;
        p.insert_text(p.len(), tail, &c).unwrap();
        let mut s = Session::new(doc);
        // Just before the end marker: where a click after the result lands.
        s.sel = crate::Selection::caret(Pos::body(0, end));
        s
    };
    // A digit follows the field: the pasted word would land beside it, so no space.
    let mut t = build("2");
    run(&mut t, "edit.paste", json!({"text": "two"}));
    assert!(t.doc.plain_text(StoryRef::Body).ends_with("One.two2"), "{:?}", t.doc.plain_text(StoryRef::Body));
    // Nothing follows: the space is added, after the field.
    let mut t = build("");
    run(&mut t, "edit.paste", json!({"text": "two"}));
    assert!(t.doc.plain_text(StoryRef::Body).ends_with("One. two"), "{:?}", t.doc.plain_text(StoryRef::Body));
    let mut t = build(" x");
    run(&mut t, "edit.paste", json!({"html": "<p>two</p>"}));
    assert!(t.doc.plain_text(StoryRef::Body).contains("One. two x"), "{:?}", t.doc.plain_text(StoryRef::Body));
}

#[test]
fn a_deleted_paragraph_mark_is_read_through_when_spacing_a_paste() {
    // `One.` + deleted break + `X`: accepted it reads `One.X`, so the caret is inside a word.
    let build = |deleted: bool| {
        let mut s = s();
        run(&mut s, "document.setText", json!({"text": "One.\nX"}));
        if deleted {
            run(&mut s, "review.trackChanges", json!({"value": true}));
            run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 4}, "focus": {"block": 1, "off": 0}}));
            run(&mut s, "text.delete", json!({}));
        }
        run(&mut s, "caret.set", json!({"pos": {"block": 0, "off": 4}}));
        s
    };
    let mut t = build(true);
    assert!(t.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().mark.del.is_some());
    run(&mut t, "edit.paste", json!({"text": "two"}));
    run(&mut t, "review.acceptAll", json!({}));
    assert_eq!(t.doc.plain_text(StoryRef::Body), "One.twoX");
    // A surviving mark stops the read: the space is added.
    let mut t = build(false);
    run(&mut t, "edit.paste", json!({"text": "two"}));
    assert_eq!(t.doc.plain_text(StoryRef::Body), "One. two\nX");
}

#[test]
fn a_deleted_paragraph_mark_before_the_caret_is_read_through_when_spacing_a_paste() {
    // `One.` + deleted break + empty paragraph: the caret reads as just after `One.`.
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "One.\n"}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.range", json!({"anchor": {"block": 0, "off": 4}, "focus": {"block": 1, "off": 0}}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "caret.set", json!({"pos": {"block": 1, "off": 0}}));
    run(&mut s, "edit.paste", json!({"text": "two"}));
    run(&mut s, "review.acceptAll", json!({}));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "One. two");
}

/// A session holding `text` in one paragraph with the caret at `off`.
fn caret_in(text: &str, off: usize) -> Session {
    let mut s = s();
    typ(&mut s, text);
    s.sel = crate::Selection::caret(Pos::body(0, off));
    s
}

/// The page (from 0) the caret is on.
fn caret_page(s: &mut Session) -> Option<usize> {
    let at = s.sel.focus.clone();
    s.layout().page_of(&at)
}

/// Word for Mac (user-checked; the Windows run agrees): a page break gets a paragraph of its own, and
/// the caret goes on in the paragraph after it, on the new page, so the first Enter adds a line
/// there and not one beside the break on the page before.
#[test]
fn a_page_break_gets_a_paragraph_of_its_own() {
    let brk = wordcraft_doc::para::PAGE_BREAK.to_string();
    for id in ["text.pageBreak", "insert.pageBreak"] {
        // In the middle the paragraph is split before and after the break.
        let mut s = caret_in("onetwo", 3);
        run(&mut s, id, json!({}));
        assert_eq!(texts(&s), ["one", brk.as_str(), "two"], "{id}");
        assert_eq!(s.sel.focus, Pos::body(2, 0), "{id}");
        assert_eq!(caret_page(&mut s), Some(1), "{id}");
        typ(&mut s, "\n");
        assert_eq!(texts(&s), ["one", brk.as_str(), "", "two"], "{id}");
        assert_eq!(caret_page(&mut s), Some(1), "{id}");
        // At the end an empty paragraph follows it.
        let mut s = caret_in("one", 3);
        run(&mut s, id, json!({}));
        assert_eq!(texts(&s), ["one", brk.as_str(), ""], "{id}");
        assert_eq!(caret_page(&mut s), Some(1), "{id}");
        // At the start nothing is split off before it.
        let mut s = caret_in("one", 0);
        run(&mut s, id, json!({}));
        assert_eq!(texts(&s), [brk.as_str(), "one"], "{id}");
        assert_eq!(s.sel.focus, Pos::body(1, 0), "{id}");
        assert_eq!(caret_page(&mut s), Some(1), "{id}");
        // The text after the break is its own paragraph: centring it leaves the rest.
        let mut s = caret_in("onetwo", 3);
        run(&mut s, id, json!({}));
        run(&mut s, "para.alignCenter", json!({}));
        let align = |s: &Session, i: usize| s.doc.body.get(i).and_then(|b| b.as_para()).and_then(|p| p.props.align);
        assert_eq!((align(&s, 0), align(&s, 1), align(&s, 2)), (None, None, Some(wordcraft_doc::props::Align::Center)), "{id}");
    }
    // Blank Page is two breaks: the second one fills the page the first one starts.
    let mut s = caret_in("one", 3);
    run(&mut s, "insert.blankPage", json!({}));
    assert_eq!(texts(&s), ["one", brk.as_str(), brk.as_str(), ""]);
    assert_eq!(caret_page(&mut s), Some(2));
    // One undo takes the break back, whole.
    let mut s = caret_in("onetwo", 3);
    run(&mut s, "text.pageBreak", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(texts(&s), ["onetwo"]);
}

/// A break in a table cell starts no page, and a one-line control refuses a paragraph mark: the
/// break stays inside the paragraph. A selection over the control's edge counts from its start,
/// whichever way it was made.
#[test]
fn a_page_break_stays_in_a_table_cell_and_a_one_line_control() {
    let brk = wordcraft_doc::para::PAGE_BREAK;
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 1, "cols": 1}));
    typ(&mut s, "a");
    run(&mut s, "text.pageBreak", json!({}));
    assert_eq!(s.doc.para_at(&s.sel.focus).map(|p| p.text.clone()), Some(format!("a{brk}")));
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "developer.plainText", json!({}));
    typ(&mut s, "a");
    run(&mut s, "text.pageBreak", json!({}));
    let obj = wordcraft_doc::para::OBJ;
    assert_eq!(texts(&s), [format!("{obj}a{brk}{obj}")]);
    let w = obj.len_utf8();
    let (inside, after) = (1 + w + 1, 1 + 2 * w + 2);
    for (a, b, expect) in [(0, inside, vec![brk.to_string(), format!("{obj}b{obj}y")]), (inside, after, vec![format!("x{obj}a{brk}{obj}y")])] {
        for (anchor, focus) in [(a, b), (b, a)] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            typ(&mut s, "x");
            run(&mut s, "developer.plainText", json!({}));
            typ(&mut s, "ab");
            run(&mut s, "caret.docEnd", json!({}));
            typ(&mut s, "y");
            s.sel = crate::Selection { anchor: Pos::body(0, anchor), focus: Pos::body(0, focus) };
            run(&mut s, "text.pageBreak", json!({}));
            assert_eq!(texts(&s), expect, "{anchor}..{focus}");
        }
    }
}

/// Word for Mac (user-checked): the break is a paragraph like any other, so Backspace after it
/// removes the paragraph mark after the break, not the break, and Delete before it removes the
/// mark before the break, which then joins the paragraph above.
#[test]
fn backspace_and_delete_by_a_page_break_join_paragraphs_as_usual() {
    let brk = wordcraft_doc::para::PAGE_BREAK;
    let mut s = caret_in("onetwo", 3);
    run(&mut s, "text.pageBreak", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(texts(&s), ["one".to_string(), format!("{brk}two")]);
    assert_eq!(s.sel.focus, Pos::body(1, 1));
    assert_eq!(caret_page(&mut s), Some(1));
    let mut s = caret_in("onetwo", 3);
    run(&mut s, "text.pageBreak", json!({}));
    s.sel = crate::Selection::caret(Pos::body(0, 3));
    run(&mut s, "text.delete", json!({}));
    assert_eq!(texts(&s), [format!("one{brk}"), "two".to_string()]);
    assert_eq!(s.sel.focus, Pos::body(0, 3));
    // A break at the end: Backspace in the empty paragraph after it removes that paragraph.
    let mut s = caret_in("one", 3);
    run(&mut s, "text.pageBreak", json!({}));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(texts(&s), ["one".to_string(), brk.to_string()]);
    // A list item after the break loses its number, then its indent, before the paragraphs join.
    let mut s = caret_in("one", 3);
    run(&mut s, "text.pageBreak", json!({}));
    typ(&mut s, "1. two");
    s.sel = crate::Selection::caret(Pos::body(2, 0));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(paras(&s)[2], ("two".into(), None, true));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(paras(&s)[2], ("two".into(), None, false));
    run(&mut s, "text.backspace", json!({}));
    assert_eq!(texts(&s), ["one".to_string(), format!("{brk}two")]);
}

/// A selection is replaced by the break from its start: selecting a paragraph's first word leaves
/// nothing to split off before the break, and a reversed selection acts the same.
#[test]
fn a_page_break_over_a_selection_goes_where_the_selection_starts() {
    let brk = wordcraft_doc::para::PAGE_BREAK.to_string();
    for (anchor, focus) in [(0, 3), (3, 0)] {
        let mut s = caret_in("one two", 0);
        s.sel = crate::Selection { anchor: Pos::body(0, anchor), focus: Pos::body(0, focus) };
        run(&mut s, "text.pageBreak", json!({}));
        assert_eq!(texts(&s), [brk.as_str(), " two"], "{anchor}..{focus}");
        assert_eq!(s.sel.focus, Pos::body(1, 0), "{anchor}..{focus}");
    }
    for (anchor, focus) in [(4, 7), (7, 4)] {
        let mut s = caret_in("one two", 0);
        s.sel = crate::Selection { anchor: Pos::body(0, anchor), focus: Pos::body(0, focus) };
        run(&mut s, "text.pageBreak", json!({}));
        assert_eq!(texts(&s), ["one ", brk.as_str(), ""], "{anchor}..{focus}");
    }
}

/// Layout › Breaks › Page is the same break as Ctrl+Enter.
#[test]
fn layout_break_page_gets_a_paragraph_of_its_own() {
    let brk = wordcraft_doc::para::PAGE_BREAK.to_string();
    let mut s = caret_in("onetwo", 3);
    run(&mut s, "layout.break", json!({"kind": "page"}));
    assert_eq!(texts(&s), ["one", brk.as_str(), "two"]);
    assert_eq!(s.sel.focus, Pos::body(2, 0));
}

/// A break in a header (or any story but the body) stays inside its paragraph.
#[test]
fn a_page_break_in_a_header_stays_in_its_paragraph() {
    let mut s = s();
    let hid = s.doc.add_part(
        wordcraft_doc::PartKind::Header,
        vec![std::sync::Arc::new(wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::with_text("head", Default::default())))],
    );
    s.doc.last_section.headers.default = Some(hid);
    s.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hid), path: wordcraft_doc::Path::top(0), off: 2 });
    run(&mut s, "text.pageBreak", json!({}));
    let head = s.doc.para(StoryRef::Part(hid), &wordcraft_doc::Path::top(0)).map(|p| p.text.clone());
    assert_eq!(head, Some(format!("he{}ad", wordcraft_doc::para::PAGE_BREAK)));
    assert_eq!(s.doc.container(StoryRef::Part(hid), &wordcraft_doc::Path::default()).map(|c| c.len()), Some(1));
}

/// Not compared with Word: the paragraphs a break splits off keep the paragraph's formatting, as
/// Enter does, so a break in a heading or a list item sits in a paragraph of that heading or list.
#[test]
fn a_page_break_in_a_heading_or_list_item_splits_it_like_enter() {
    let brk = wordcraft_doc::para::PAGE_BREAK.to_string();
    let mut s = caret_in("onetwo", 3);
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "text.pageBreak", json!({}));
    assert_eq!(texts(&s), ["one", brk.as_str(), "two"]);
    let style = |s: &Session, i: usize| s.doc.body.get(i).and_then(|b| b.as_para()).and_then(|p| p.props.style.clone());
    assert!((0..3).all(|i| style(&s, i) == style(&s, 0) && style(&s, i).is_some()), "{:?}", (0..3).map(|i| style(&s, i)).collect::<Vec<_>>());
    let mut s = Session::new(wordcraft_doc::Document::new());
    typ(&mut s, "1. onetwo");
    s.sel = crate::Selection::caret(Pos::body(0, 3));
    run(&mut s, "text.pageBreak", json!({}));
    assert_eq!(texts(&s), ["one", brk.as_str(), "two"]);
    assert_eq!(paras(&s).iter().map(|p| p.1.is_some()).collect::<Vec<_>>(), [true, true, true]);
}

/// A heading typed straight after a page break doesn't hold the break, so updating a table of
/// contents before it leaves no blank page: the contents, then the headings on the next page.
#[test]
fn a_heading_typed_after_a_page_break_leaves_no_blank_page_after_a_contents() {
    let mut s = s();
    run(&mut s, "references.toc", json!({}));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "insert.pageBreak", json!({}));
    for i in 1..=15 {
        run(&mut s, "para.style", json!({"style": "Heading 1"}));
        run(&mut s, "text.insert", json!({"text": format!("Heading {i}")}));
        run(&mut s, "text.newParagraph", json!({}));
    }
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "references.toc", json!({}));
    let text: Vec<_> = paras(&s).into_iter().map(|p| p.0).collect();
    // The contents' entries have a tab; the heading itself doesn't.
    let heading = text.iter().position(|t| t.contains("Heading 1") && !t.contains('\t')).expect("the first heading");
    let page = s.layout().caret(&Pos::body(heading, text[heading].len())).map(|c| c.page);
    assert_eq!(page, Some(1), "the first heading is on the page after the contents, with no blank page between");
    let breaks: Vec<_> = text.iter().filter(|t| t.contains('\u{000C}')).collect();
    assert_eq!(breaks, ["\u{000C}"], "the break has a paragraph of its own, not the heading's");
}

/// Tracked, the break and the paragraph marks around it are all insertions, and one undo takes
/// the whole break back.
#[test]
fn a_tracked_page_break_is_one_undo_step() {
    let brk = wordcraft_doc::para::PAGE_BREAK.to_string();
    let mut s = caret_in("onetwo", 3);
    s.doc.settings.track_changes = true;
    run(&mut s, "text.pageBreak", json!({}));
    assert_eq!(texts(&s), ["one", brk.as_str(), "two"]);
    let para = |s: &Session, i: usize| s.doc.body.get(i).and_then(|b| b.as_para()).cloned();
    assert!(para(&s, 0).is_some_and(|p| p.mark.ins.is_some()));
    assert!(para(&s, 1).is_some_and(|p| p.mark.ins.is_some() && p.props_of_char(0).ins.is_some()));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(texts(&s), ["onetwo"]);
}

#[test]
fn undo_right_after_enter_undoes_only_the_autocorrect() {
    let mut s = typed("hello\n");
    let exact = |s: &Session| paras(s).into_iter().map(|p| p.0).collect::<Vec<_>>();
    assert_eq!(exact(&s), ["Hello", ""]);
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(exact(&s), ["hello", ""]);
    assert_eq!(s.sel.focus, Pos::body(1, 0));
}
