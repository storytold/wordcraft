//! Synthetic regressions for the Mac paragraph-formatting matrix in #5964.
//! `select.text` selects within one paragraph. `mark=true` below approximates a
//! paragraph-mark selection by ending at offset zero of the next paragraph;
//! it exercises the cross-paragraph branch, not UI paragraph-mark selection.
//! A dash in the native reference matrix means unmeasured, not preservation.

use super::*;

/// Copy Formatting and the brush distinguish partial and whole paragraph sources and targets.
#[test]
fn format_painter_paragraph_selection_matrix() {
    use wordcraft_doc::props::Align;
    for brush in [false, true] {
        for (source, mark) in [("Source", false), ("Source alpha beta.", false), ("Source alpha beta.", true)] {
            for target in ["Target", "middle", "Target first middle last."] {
                let mut s = s();
                run(&mut s, "document.setText", json!({"text": "Source alpha beta.\nTarget first middle last."}));
                run(&mut s, "select.text", json!({"text": "Source alpha beta."}));
                run(&mut s, "para.alignCenter", json!({}));
                run(&mut s, "select.text", json!({"text": source}));
                if mark {
                    s.sel.focus = Pos { story: StoryRef::Body, path: s.doc.para_paths(StoryRef::Body)[1].clone(), off: 0 };
                }
                run(&mut s, if brush { "edit.formatPainter" } else { "edit.copyFormat" }, json!({}));
                run(&mut s, "select.text", json!({"text": target}));
                run(&mut s, "edit.pasteFormat", json!({}));
                let expected = source == "Source alpha beta." && (brush || target == "Target first middle last.");
                assert_eq!(
                    s.doc.para_at(&s.sel.focus).unwrap().props.align == Some(Align::Center),
                    expected,
                    "brush={brush}, source={source:?}, mark={mark}, target={target:?}"
                );
            }
        }
    }
}

/// Paste Formatting applies captured paragraph properties at carets and across touched paragraphs.
#[test]
fn paste_format_paragraph_carets_and_cross_paragraph_targets() {
    use wordcraft_doc::props::Align;
    for source_kind in ["partial", "whole", "caret"] {
        for target_kind in ["caret", "cross", "whole_mark"] {
            let mut s = s();
            run(&mut s, "document.setText", json!({"text": "Source alpha beta.\nTarget first middle last.\nSecond target paragraph."}));
            run(&mut s, "select.text", json!({"text": "Source alpha beta."}));
            run(&mut s, "para.alignCenter", json!({}));
            if source_kind == "partial" {
                run(&mut s, "select.text", json!({"text": "Source"}));
            } else if source_kind == "caret" {
                s.sel = crate::Selection::caret(Pos { off: 3, ..s.sel.anchor.clone() });
            }
            run(&mut s, "edit.copyFormat", json!({}));
            if target_kind == "cross" {
                // select.text searches inside a paragraph; construct the cross-paragraph
                // range explicitly, matching the native first-word to second-word selection.
                let paths = s.doc.para_paths(StoryRef::Body);
                s.sel = crate::Selection {
                    anchor: Pos { story: StoryRef::Body, path: paths[1].clone(), off: 7 },
                    focus: Pos { story: StoryRef::Body, path: paths[2].clone(), off: 13 },
                };
            } else if target_kind == "whole_mark" {
                run(&mut s, "select.text", json!({"text": "Target first middle last."}));
                s.sel.focus = Pos { story: StoryRef::Body, path: s.doc.para_paths(StoryRef::Body)[2].clone(), off: 0 };
            } else {
                run(&mut s, "select.text", json!({"text": "middle"}));
                s.sel = crate::Selection::caret(s.sel.anchor.clone());
            }
            let (a, b) = s.sel.ordered();
            run(&mut s, "edit.pasteFormat", json!({}));
            // An offset-zero end is outside the formatted target paragraphs.
            let targets = if target_kind == "whole_mark" { vec![&a] } else { vec![&a, &b] };
            for p in targets {
                assert_eq!(
                    s.doc.para_at(p).unwrap().props.align == Some(Align::Center),
                    source_kind != "partial",
                    "source_kind={source_kind}, target_kind={target_kind}"
                );
            }
            if target_kind == "whole_mark" {
                assert_ne!(s.doc.para_at(&b).unwrap().props.align, Some(Align::Center), "offset-zero endpoint paragraph is outside the target");
            }
            if source_kind != "partial" {
                run(&mut s, "edit.undo", json!({}));
                assert_ne!(s.doc.para_at(&a).unwrap().props.align, Some(Align::Center), "paragraph changes are undoable");
            }
        }
    }
}

#[test]
fn a_used_up_brush_keeps_its_pick_but_partial_paste_keeps_the_target_alignment() {
    use wordcraft_doc::props::Align;
    let mut s = s();
    run(&mut s, "document.setText", json!({"text": "Source paragraph.\nPaint one.\nPaste two."}));
    run(&mut s, "select.text", json!({"text": "Source paragraph."}));
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "edit.formatPainter", json!({}));

    run(&mut s, "select.text", json!({"text": "Paint"}));
    run(&mut s, "edit.pasteFormat", json!({}));
    assert_eq!(s.doc.para_at(&s.sel.focus).unwrap().props.align, Some(Align::Center));

    run(&mut s, "select.text", json!({"text": "Paste"}));
    run(&mut s, "edit.pasteFormat", json!({}));
    assert_eq!(s.run("format.state", &json!({})).unwrap()["bold"], json!(true));
    assert_ne!(s.doc.para_at(&s.sel.focus).unwrap().props.align, Some(Align::Center));
}

/// Painting a table column takes every selected paragraph, skipping cells between the corners.
#[test]
fn format_painter_keeps_the_column_and_paints_only_its_cells() {
    use wordcraft_doc::props::Align;
    for pick in ["edit.formatPainter", "edit.copyFormat"] {
        let mut s = table3_doc();
        run(&mut s, "select.text", json!({"text":"A1"}));
        run(&mut s, "format.bold", json!({"value":true}));
        run(&mut s, "para.alignCenter", json!({}));
        run(&mut s, pick, json!({}));
        run(&mut s, "select.text", json!({"text":"B2"}));
        run(&mut s, "table.selectColumn", json!({}));
        let before = s.doc.clone();
        let selection = cells(&s).unwrap();
        run(&mut s, "edit.pasteFormat", json!({}));
        assert_eq!(cells(&s), Some(selection), "{pick} keeps the column selected");
        for path in s.doc.para_paths(StoryRef::Body) {
            let Some((_, _, col)) = path.cell() else { continue };
            let p = s.doc.para(StoryRef::Body, &path).unwrap();
            if col == 1 {
                for i in 0..p.text.chars().count() {
                    assert_eq!(p.props_of_char(i).bold, Some(true), "{pick}: {} char {i}", p.text);
                }
                assert_eq!(p.props.align, Some(Align::Center), "{pick}: {}", p.text);
            } else {
                assert_eq!(Some(p), before.para(StoryRef::Body, &path), "neighbour {}", p.text);
            }
        }
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.doc, before, "{pick} is one edit");
    }
}

/// Painting one whole cell reaches its final empty paragraph too, as Word formats the entire cell.
#[test]
fn format_painter_on_a_whole_cell_paints_its_final_empty_paragraph() {
    use wordcraft_doc::props::Align;
    let mut s = table3_doc();
    run(&mut s, "text.newParagraph", json!({}));
    let empty = s.sel.focus.clone();
    assert!(s.doc.para_at(&empty).unwrap().text.is_empty());
    run(&mut s, "select.text", json!({"text":"A1"}));
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "edit.formatPainter", json!({}));
    run(&mut s, "select.text", json!({"text":"C3"}));
    run(&mut s, "table.selectCell", json!({}));
    run(&mut s, "edit.pasteFormat", json!({}));
    assert_eq!(s.doc.para_at(&empty).unwrap().props.align, Some(Align::Center), "the empty paragraph is painted");
    run(&mut s, "edit.undo", json!({}));
    assert_ne!(s.doc.para_at(&empty).unwrap().props.align, Some(Align::Center), "one undo step");
}
