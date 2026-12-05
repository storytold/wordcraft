//! Right-to-left editing commands: paragraph direction, alignment as seen on the page, font
//! commands on Persian text, arrow keys in bidirectional text, DOCX save and open.

use serde_json::json;
use std::sync::Arc;
use wordcraft_doc::props::Align;
use wordcraft_doc::{Pos, StoryRef};

use crate::Session;

fn run(s: &mut Session, id: &str, v: serde_json::Value) -> serde_json::Value {
    s.run(id, &v).unwrap_or_else(|e| panic!("{id}: {e}"))
}

/// A session with `text` (paragraphs split on `\n`), every paragraph right to left when `rtl`.
fn session(text: &str, rtl: bool) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "document.setText", json!({"text": text}));
    if rtl {
        run(&mut s, "select.all", json!({}));
        run(&mut s, "para.rtl", json!({}));
        run(&mut s, "caret.docStart", json!({}));
    }
    s
}

fn props(s: &Session, i: usize) -> wordcraft_doc::props::ParaProps {
    s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(i)).unwrap().props.clone()
}

fn caret_x(s: &mut Session) -> f32 {
    let l = s.layout();
    l.caret(&s.sel.focus).unwrap().x
}

#[test]
fn direction_commands_change_only_the_reading_order() {
    let mut s = session("سلام دنیا\nHello", false);
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "para.rtl", json!({}));
    assert_eq!(props(&s, 0).bidi, Some(true));
    assert_eq!(props(&s, 0).align, Some(Align::Center), "direction doesn't touch alignment");
    // Left-to-right again, and `value: false` means the other direction.
    run(&mut s, "para.ltr", json!({}));
    assert_eq!(props(&s, 0).bidi, Some(false));
    run(&mut s, "para.ltr", json!({"value": false}));
    assert_eq!(props(&s, 0).bidi, Some(true));
    // A new right-to-left paragraph starts at the right margin (start-aligned).
    let mut s = session("متن", true);
    assert!((caret_x(&mut s) - 540.0).abs() < 0.5, "caret at {}", caret_x(&mut s));
}

#[test]
fn alignment_buttons_mean_what_they_show_in_rtl_paragraphs() {
    let mut s = session("متن فارسی", true);
    // Align Left in a right-to-left paragraph moves text to the left: its end edge.
    run(&mut s, "para.alignLeft", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Right));
    let x_end = s.layout().caret(&Pos::body(0, "متن فارسی".len())).unwrap().x;
    assert!((x_end - 72.0).abs() < 0.5, "text ends at the left margin: {x_end}");
    // Align Right is the start edge; pressing it again keeps it there.
    run(&mut s, "para.alignRight", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
    run(&mut s, "para.alignRight", json!({}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
    // Logical values for scripts.
    run(&mut s, "para.align", json!({"value": "end"}));
    assert_eq!(props(&s, 0).align, Some(Align::Right));
    run(&mut s, "para.align", json!({"value": "right"}));
    assert_eq!(props(&s, 0).align, Some(Align::Left));
}

#[test]
fn para_set_on_page_follows_each_paragraphs_own_direction() {
    // The Paragraph dialog's alignment and indents are as seen on the page (#1346): over a
    // right-to-left and a left-to-right paragraph, Left is each one's own left side.
    let mut s = session("سلام دنیا\nHello", false);
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "para.rtl", json!({}));
    run(&mut s, "select.all", json!({}));
    let depth = s.undo_depth();
    run(&mut s, "para.set", json!({"props": {"spaceAfter": 6}, "onPage": {"align": "left", "left": 36}}));
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");
    let (rtl, ltr) = (props(&s, 0), props(&s, 1));
    assert_eq!((rtl.align, rtl.indent_right, rtl.indent_left, rtl.space_after), (Some(Align::Right), Some(36.0), None, Some(6.0)));
    assert_eq!((ltr.align, ltr.indent_left, ltr.indent_right, ltr.space_after), (Some(Align::Left), Some(36.0), None, Some(6.0)));
    // A direction in `props` comes first: both are right to left now, so Right is their start.
    run(&mut s, "para.set", json!({"props": {"bidi": true}, "onPage": {"right": 18}}));
    assert_eq!((props(&s, 1).bidi, props(&s, 1).indent_left, props(&s, 1).indent_right), (Some(true), Some(18.0), None));
    assert!(s.run("para.set", &json!({"props": {}, "onPage": {"align": "middle"}})).is_err());
    // Undo takes each command back whole.
    run(&mut s, "edit.undo", json!({}));
    run(&mut s, "edit.undo", json!({}));
    assert_eq!((props(&s, 0).align, props(&s, 0).indent_right, props(&s, 1).indent_left), (None, None, None));
}

#[test]
fn font_commands_reach_persian_text() {
    let mut s = session("کتاب خوب", true);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.size", json!({"size": 18}));
    run(&mut s, "format.font", json!({"name": "Vazirmatn"}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c = p.props_of_char(0).clone();
    let rc = s.doc.styles.resolve_char(None, &c).complex();
    assert_eq!((rc.font.as_str(), rc.size, rc.bold), ("Vazirmatn", 18.0, true), "the complex-script formatting follows");
    // Saved and reopened, Word sees bold and size for the Persian text too.
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let d = crate::io::open_bytes("x.docx", &bytes).unwrap();
    let c = d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    let rc = d.styles.resolve_char(None, &c).complex();
    assert_eq!((rc.font.as_str(), rc.size, rc.bold), ("Vazirmatn", 18.0, true));
    assert_eq!(d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props.bidi, Some(true));
}

#[test]
fn font_commands_override_inherited_complex_script_properties_explicitly() {
    use wordcraft_doc::props::CharProps;

    let mut s = session("שלום ABC", true);
    Arc::make_mut(&mut s.doc.styles).default_chr.size_cs = Some(30.0);
    Arc::make_mut(&mut s.doc.styles).default_chr.bold_cs = Some(true);
    Arc::make_mut(&mut s.doc.styles).default_chr.italic_cs = Some(true);
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.bold", json!({"value": false}));
    run(&mut s, "format.italic", json!({"value": false}));
    run(&mut s, "format.size", json!({"size": 18}));
    for (command, expected_size) in [
        (None, 18.0),
        (Some("format.growFont"), 20.0),
        (Some("format.shrinkFont"), 18.0),
        (Some("format.growFont1"), 19.0),
        (Some("format.shrinkFont1"), 18.0),
    ] {
        if let Some(command) = command {
            run(&mut s, command, json!({}));
        }
        let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
        let c = p.props_of_char(0);
        assert_eq!((c.size_cs, c.bold_cs, c.italic_cs), (Some(expected_size), Some(false), Some(false)));
        let d = crate::io::open_bytes("x.docx", &crate::io::save_bytes("x.docx", &s.doc).unwrap()).unwrap();
        let c = d.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0);
        let cs = d.styles.resolve_char(None, c).complex();
        assert_eq!((cs.size, cs.bold, cs.italic), (expected_size, false, false));
    }
    // The font dialog's command keeps formatting both scripts when given one value.
    run(&mut s, "format.set", json!({"props": {"font": "TH SarabunIT๙", "size": 10, "bold": true, "italic": true}}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c: &CharProps = p.props_of_char(0);
    assert_eq!((c.font.as_deref(), c.font_cs.as_deref()), (Some("TH SarabunIT๙"), Some("TH SarabunIT๙")));
    assert_eq!((c.size_cs, c.bold_cs, c.italic_cs), (Some(10.0), Some(true), Some(true)));
    // Callers can still supply distinct values explicitly, including false.
    run(&mut s, "format.set", json!({"props": {"font": "Aptos", "fontCs": "TH SarabunIT๙"}}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c = p.props_of_char(0);
    assert_eq!((c.font.as_deref(), c.font_cs.as_deref()), (Some("Aptos"), Some("TH SarabunIT๙")));
    run(&mut s, "format.set", json!({"props": {"size": 12, "sizeCs": 18, "bold": true, "boldCs": false, "italic": true, "italicCs": false}}));
    let p = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let c = p.props_of_char(0);
    assert_eq!((c.size, c.size_cs, c.bold_cs, c.italic_cs), (Some(12.0), Some(18.0), Some(false), Some(false)));
}

#[test]
fn bold_and_italic_buttons_follow_what_a_complex_script_run_shows() {
    // Thai marked `w:cs` with `w:b`/`w:i` and no `w:bCs`/`w:iCs` is drawn plain, so the buttons
    // are off and the first click makes it bold and italic.
    let mut s = session("ทดสอบ", false);
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for r in &mut p.runs {
        (r.props.cs, r.props.bold, r.props.italic) = (Some(true), Some(true), Some(true));
    }
    run(&mut s, "select.all", json!({}));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(false), Some(false)));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.italic", json!({}));
    let c = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    assert_eq!((c.bold_cs, c.italic_cs), (Some(true), Some(true)));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(true), Some(true)));

    // A right-to-left run is drawn with its complex-script values too.
    let mut s = session("שלום", true);
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for r in &mut p.runs {
        (r.props.rtl, r.props.bold, r.props.bold_cs, r.props.italic, r.props.italic_cs) =
            (Some(true), Some(true), Some(false), Some(true), Some(false));
    }
    run(&mut s, "select.all", json!({}));
    let state = run(&mut s, "format.state", json!({}));
    assert_eq!((state["bold"].as_bool(), state["italic"].as_bool()), (Some(false), Some(false)));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "format.italic", json!({}));
    let c = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().props_of_char(0).clone();
    assert_eq!((c.bold, c.bold_cs, c.italic, c.italic_cs), (Some(true), Some(true), Some(true), Some(true)));
}

#[test]
fn arrow_keys_move_visually_in_rtl_text() {
    let fa = "سلام دنیا";
    let mut s = session(fa, true);
    // From the start (the right edge), Left moves forward through the text.
    let x0 = caret_x(&mut s);
    run(&mut s, "caret.left", json!({}));
    assert!(s.sel.focus.off > 0, "Left moves to the next character in right-to-left text");
    assert!(caret_x(&mut s) < x0, "and the caret moves left on the screen");
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 0);
    // Right at the start edge goes nowhere in the first paragraph (no previous one).
    run(&mut s, "caret.right", json!({}));
    assert_eq!(s.sel.focus.off, 0);
    // Left all the way reaches the end, then the next paragraph.
    let mut s = session(&format!("{fa}\nبعدی"), true);
    // (Stepping until the paragraph changes: the لا ligature is one caret position for two letters.)
    let mut steps = 0;
    while s.sel.focus.path.last() == 0 && steps < 40 {
        run(&mut s, "caret.left", json!({}));
        steps += 1;
    }
    assert!(steps <= fa.chars().count() + 1, "{steps} steps");
    assert_eq!(s.sel.focus.path.last(), 1, "past the left end of the line: the next paragraph");
    assert_eq!(s.sel.focus.off, 0, "at its start (right edge)");
    // Shift+Left selects forward in logical order.
    run(&mut s, "caret.docStart", json!({}));
    run(&mut s, "caret.left", json!({"extend": true}));
    let (a, b) = s.sel.ordered();
    assert_eq!((a.off, b.off > 0), (0, true));
    // Left with a selection collapses to its left edge: the logical end.
    run(&mut s, "caret.left", json!({}));
    assert_eq!(s.sel.focus.off, b.off);
}

#[test]
fn arrow_keys_skip_hidden_deletions_in_rtl_text() {
    let text = "אבגדה";
    let mut s = session(text, true);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "בגד"}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));

    for (command, from, to, direction) in [("caret.left", 0, text.len(), -1.0), ("caret.right", text.len(), 0, 1.0)] {
        s.sel = crate::Selection::caret(Pos::body(0, from));
        for _ in 0..2 {
            let before = caret_x(&mut s);
            run(&mut s, command, json!({}));
            assert!((caret_x(&mut s) - before) * direction > 0.01, "{command} moves to the next visual stop");
            assert!(s.sel.focus.off <= "א".len() || s.sel.focus.off >= "אבגד".len());
        }
        assert_eq!(s.sel.focus.off, to);
    }
}

#[test]
fn arrow_keys_in_mixed_text_visit_each_position() {
    // A left-to-right paragraph with a Persian word: Right walks across the screen.
    let t = "ab سلام cd";
    let mut s = session(t, false);
    let mut xs = vec![caret_x(&mut s)];
    for _ in 0..30 {
        let before = s.sel.focus.clone();
        run(&mut s, "caret.right", json!({}));
        if s.sel.focus == before {
            break;
        }
        xs.push(caret_x(&mut s));
    }
    assert!(xs.windows(2).all(|w| w[1] > w[0]), "each Right moves right: {xs:?}");
    assert_eq!(s.sel.focus.off, t.len(), "ends at the end of the paragraph");
}

#[test]
fn word_moves_follow_reading_order() {
    let mut s = session("یک دو سه", true);
    run(&mut s, "caret.wordLeft", json!({}));
    assert!(s.sel.focus.off > 0, "Ctrl+Left goes to the next word in right-to-left text");
    run(&mut s, "caret.wordRight", json!({}));
    assert_eq!(s.sel.focus.off, 0);
}

#[test]
fn word_moves_skip_hidden_deletions_in_rtl_text() {
    let mut s = session("אב גדה וז", true);
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "select.text", json!({"text": "גדה "}));
    run(&mut s, "text.delete", json!({}));
    run(&mut s, "review.markup", json!({"value": "noMarkup"}));

    let third_word = "אב גדה ".len();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    run(&mut s, "caret.wordLeft", json!({}));
    assert_eq!(s.sel.focus.off, third_word, "Ctrl+Left skips the hidden deleted word in RTL text");
    run(&mut s, "caret.wordRight", json!({}));
    assert_eq!(s.sel.focus.off, 0, "Ctrl+Right skips back across the hidden deleted word in RTL text");
}

#[test]
fn typing_persian_keeps_logical_order() {
    let mut s = session("", true);
    for w in ["سلام", " ", "WordCraft", " ", "۱۴۰۳"] {
        run(&mut s, "text.insert", json!({"text": w}));
    }
    assert_eq!(s.doc.plain_text(StoryRef::Body), "سلام WordCraft ۱۴۰۳");
    // The caret after typing a number at the end sits right after it on the screen.
    let l = s.layout();
    let c = l.caret(&s.sel.focus).unwrap();
    assert!(c.x < 540.0 && c.x > 72.0);
    // select.text finds Persian text.
    run(&mut s, "select.text", json!({"text": "سلام"}));
    assert_eq!(s.selected_text(), "سلام");
}

#[test]
fn explicit_alignment_sets_without_toggling() {
    for rtl in [false, true] {
        let mut s = session("متن", rtl);
        for v in ["center", "center", "right", "right", "left", "left"] {
            run(&mut s, "para.align", json!({"value": v}));
            let shown = props(&s, 0).align.unwrap_or_default().visual(rtl);
            let want = match v {
                "center" => Align::Center,
                "right" => Align::Right,
                _ => Align::Left,
            };
            assert_eq!(shown, want, "{v} twice stays {v} (rtl={rtl})");
        }
    }
}

#[test]
fn typing_kurdish_in_new_document_advances_caret_smoothly() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let mut first_x = None;
    let mut last_x = 0.0;
    for ch in ["م", "ن", " ", "ن", "ا", "و", "م", " ", "ه", "ێ", "ڤ", "ا", "ر", "ه"] {
        run(&mut s, "text.insert", json!({"text": ch}));
        let l = s.layout();
        let c = l.caret(&s.sel.focus).unwrap();
        if first_x.is_none() {
            first_x = Some(c.x);
        }
        last_x = c.x;
        // The caret must not jump back to the left margin (72.0), but stay near the right margin (540.0).
        assert!(c.x > 400.0, "caret should not be at left margin: {}", c.x);
    }
    assert!(last_x < first_x.unwrap(), "caret should advance leftwards overall");
    assert_eq!(props(&s, 0).bidi, Some(true), "paragraph auto-detected as right-to-left");
}

/// The runs of the first paragraph in a saved DOCX: (has `w:rtl`, text).
fn saved_runs(s: &Session) -> Vec<(bool, String)> {
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let xml = String::from_utf8(
        craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 })
            .unwrap()
            .read("word/document.xml", 16 << 20)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    let para = xml.split("<w:body>").nth(1).unwrap().split("</w:p>").next().unwrap().to_string();
    para.split("<w:r>")
        .skip(1)
        .map(|r| {
            let r = r.split("</w:r>").next().unwrap();
            let text: String = r.split("<w:t xml:space=\"preserve\">").skip(1).filter_map(|t| t.split("</w:t>").next()).collect();
            (r.contains("<w:rtl/>"), text)
        })
        .collect()
}

#[test]
fn latin_typed_into_reopened_hebrew_is_saved_left_to_right() {
    // #1543: a saved file's Hebrew runs say `w:rtl`. Latin typed next to them after reopening
    // takes its direction from its own letters, as on screen, so it's saved in a run of its own
    // without `w:rtl` (Word would otherwise lay it out right to left again).
    let s = session("לפני אחרי", true);
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let mut s = Session::new(crate::io::open_bytes("x.docx", &bytes).unwrap());
    assert!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().runs.iter().all(|r| r.props.rtl == Some(true)));
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפני ".len()));
    run(&mut s, "text.insert", json!({"text": "Foo Bar 2026 "}));
    let runs = saved_runs(&s);
    assert!(runs.contains(&(false, "Foo Bar 2026".to_string())), "{runs:?}");
    assert!(runs.iter().all(|(rtl, t)| !rtl || !t.chars().any(|c| c.is_ascii_alphanumeric())), "{runs:?}");
    assert_eq!(runs.iter().map(|(_, t)| t.as_str()).collect::<String>(), "לפני Foo Bar 2026 אחרי");
}

#[test]
fn a_latin_link_inserted_into_reopened_hebrew_is_saved_left_to_right() {
    // Other insertions start from the caret's formatting too (#1543): a link's Latin text
    // inserted between reopened Hebrew words isn't saved as right-to-left.
    let s = session("לפני אחרי", true);
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let mut s = Session::new(crate::io::open_bytes("x.docx", &bytes).unwrap());
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפני ".len()));
    run(&mut s, "insert.link", json!({"url": "https://example.com", "text": "WordCraft site"}));
    let runs = saved_runs(&s);
    assert!(runs.contains(&(false, "WordCraft site".to_string())), "{runs:?}");
    // The caret's own formatting, as Reveal Formatting shows it, still says right to left.
    s.sel = crate::Selection::caret(Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), "לפ".len()));
    s.pending = None; // moving the caret by hand doesn't drop the link's pending formatting
    assert_eq!(s.caret_props().rtl, Some(true));
    assert_eq!(s.typing_props().rtl, None);
    assert_eq!(s.typing_props().lang_bidi.as_deref(), Some("he-IL"), "the bidi language stays");
}

/// #4198: inserting a styled table, typing Arabic into the header row with `para.rtl` and
/// saving as DOCX keeps `w:bCs` beside `w:b` in the table style's header row and first column.
#[test]
fn arabic_table_header_row_and_modified_styles_carry_complex_script_bold_and_italic() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    run(&mut s, "insert.table", json!({"rows": 2, "cols": 2, "style": "Grid Table 4 – Blue"}));
    run(&mut s, "para.rtl", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "العنوان"}));
    let bytes = crate::io::save_bytes("x.docx", &s.doc).unwrap();
    let reopened = crate::io::open_bytes("x.docx", &bytes).unwrap();
    let blue = reopened.styles.table_style("GridTable4AccentBlue").unwrap();
    assert_eq!((blue.parts.header_chr.bold, blue.parts.header_chr.bold_cs), (Some(true), Some(true)));
    assert_eq!((blue.parts.first_col_chr.bold, blue.parts.first_col_chr.bold_cs), (Some(true), Some(true)));

    // Modifying a style's bold or italic without an explicit complex-script value formats both
    // scripts, while an explicit `boldCs` / `italicCs` still wins.
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true, "italic": true}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs, h1.chr.italic, h1.chr.italic_cs), (Some(true), Some(true), Some(true), Some(true)));
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true, "boldCs": false, "italic": false}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs, h1.chr.italic, h1.chr.italic_cs), (Some(true), Some(false), Some(false), Some(false)));
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"bold": true}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!((h1.chr.bold, h1.chr.bold_cs), (Some(true), Some(false)), "omitted boldCs keeps a distinct complex-script override");
    run(&mut s, "styles.modify", json!({"style": "TOC Heading", "chr": {"font": "Georgia", "bold": true}}));
    let toc = s.doc.styles.get("TOCHeading").unwrap();
    assert_eq!(toc.chr.bold_cs, None, "child style keeps inheriting parent's distinct complex-script override");
    let styles = std::sync::Arc::make_mut(&mut s.doc.styles);
    styles.default_chr.italic = Some(true);
    styles.default_chr.italic_cs = Some(false);
    run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"italic": true}}));
    let normal = s.doc.styles.get("Normal").unwrap();
    assert_eq!(normal.chr.italic_cs, None, "style keeps inheriting document default's distinct complex-script override");
}

#[test]
fn modified_styles_and_table_styles_mirror_complex_script_font_and_size() {
    let mut s = Session::new(wordcraft_doc::Document::new());

    // Modifying a style's font and size mirrors onto font_cs/size_cs when no distinct override exists.
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"font": "TH SarabunIT๙", "size": 16.0}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!(
        (h1.chr.font.as_deref(), h1.chr.font_cs.as_deref(), h1.chr.size, h1.chr.size_cs),
        (Some("TH SarabunIT๙"), Some("TH SarabunIT๙"), Some(16.0), Some(16.0))
    );

    // Explicit fontCs / sizeCs win over mirroring.
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"font": "Georgia", "fontCs": "TH SarabunPSK", "size": 12.0, "sizeCs": 18.0}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!(
        (h1.chr.font.as_deref(), h1.chr.font_cs.as_deref(), h1.chr.size, h1.chr.size_cs),
        (Some("Georgia"), Some("TH SarabunPSK"), Some(12.0), Some(18.0))
    );

    // Omitting fontCs / sizeCs keeps an existing distinct complex-script override on the style.
    run(&mut s, "styles.modify", json!({"style": "Heading 1", "chr": {"font": "Times New Roman", "size": 14.0}}));
    let h1 = s.doc.styles.get("Heading1").unwrap();
    assert_eq!(
        (h1.chr.font.as_deref(), h1.chr.font_cs.as_deref(), h1.chr.size, h1.chr.size_cs),
        (Some("Times New Roman"), Some("TH SarabunPSK"), Some(14.0), Some(18.0)),
        "omitted fontCs/sizeCs keeps a distinct complex-script override"
    );

    // Child style keeps inheriting parent's distinct complex-script font and size override.
    run(&mut s, "styles.modify", json!({"style": "TOC Heading", "chr": {"font": "Calibri", "size": 13.0}}));
    let toc = s.doc.styles.get("TOCHeading").unwrap();
    assert_eq!((toc.chr.font_cs.as_deref(), toc.chr.size_cs), (None, None));

    // Document default's distinct complex-script override is also preserved.
    let styles = Arc::make_mut(&mut s.doc.styles);
    styles.default_chr.font = Some("Calibri".into());
    styles.default_chr.font_cs = Some("TH SarabunIT๙".into());
    styles.default_chr.size = Some(11.0);
    styles.default_chr.size_cs = Some(16.0);
    run(&mut s, "styles.modify", json!({"style": "Normal", "chr": {"font": "Arial", "size": 12.0}}));
    let normal = s.doc.styles.get("Normal").unwrap();
    assert_eq!((normal.chr.font_cs.as_deref(), normal.chr.size_cs), (None, None));

    // Table styles mirror font -> font_cs on set and clear both on null or empty string.
    run(&mut s, "table.newStyle", json!({"name": "Thai Grid", "headerRow": {"font": "TH SarabunIT๙", "size": 16.0}}));
    let id = s.doc.styles.find("Thai Grid").unwrap().id.clone();
    let ts = s.doc.styles.table_style(&id).unwrap();
    assert_eq!(
        (ts.parts.header_chr.font.as_deref(), ts.parts.header_chr.font_cs.as_deref(), ts.parts.header_chr.size, ts.parts.header_chr.size_cs),
        (Some("TH SarabunIT๙"), Some("TH SarabunIT๙"), Some(16.0), Some(16.0))
    );
    run(&mut s, "table.modifyStyle", json!({"style": "Thai Grid", "headerRow": {"font": "  TH SarabunPSK  "}}));
    let ts = s.doc.styles.table_style(&id).unwrap();
    assert_eq!((ts.parts.header_chr.font.as_deref(), ts.parts.header_chr.font_cs.as_deref()), (Some("TH SarabunPSK"), Some("TH SarabunPSK")));
    run(&mut s, "table.modifyStyle", json!({"style": "Thai Grid", "headerRow": {"font": null}}));
    let ts = s.doc.styles.table_style(&id).unwrap();
    assert_eq!((ts.parts.header_chr.font.as_deref(), ts.parts.header_chr.font_cs.as_deref()), (None, None));
    run(&mut s, "table.modifyStyle", json!({"style": "Thai Grid", "headerRow": {"font": "TH SarabunIT๙"}}));
    run(&mut s, "table.modifyStyle", json!({"style": "Thai Grid", "headerRow": {"font": "   "}}));
    let ts = s.doc.styles.table_style(&id).unwrap();
    assert_eq!((ts.parts.header_chr.font.as_deref(), ts.parts.header_chr.font_cs.as_deref()), (None, None));
}
