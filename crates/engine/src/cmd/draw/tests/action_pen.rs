//! Draw › Pens › Action Pen: the natural gestures, driven through the public commands.
//!
//! Each gesture is checked three ways: the document text it leaves, one undo step back to what
//! there was before, and a DOCX save and reopen with the text kept and no ink left behind.
//! Track Changes records each gesture's edit as a revision. The interaction test at the UI level
//! draws the same strokes with the pointer (`crates/ui-egui/src/tests.rs`).

use serde_json::json;
use wordcraft_doc::para::InlineObject;
use wordcraft_doc::{Document, Path, Pos, StoryRef};

use crate::Session;
use crate::cmd::draw::action_pen::{self, PageText};

fn session(text: &str) -> Session {
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": text})).unwrap();
    s
}

/// The characters of page 0 as they are laid out.
fn text_map(s: &mut Session) -> PageText {
    let layout = s.layout();
    action_pen::page_text(s, &layout, 0)
}

fn cells(map: &PageText) -> Vec<wordcraft_geom::Rect> {
    map.rows.first().map(|r| r.cells.iter().map(|c| c.rect).collect()).unwrap_or_default()
}

/// The box covering characters `from..to` of the first line.
fn word_box(map: &PageText, from: usize, to: usize) -> wordcraft_geom::Rect {
    let c = cells(map);
    let (Some(a), Some(b)) = (c.get(from), c.get(to.saturating_sub(1))) else { panic!("no characters {from}..{to}") };
    a.union(b)
}

/// A hand-drawn loop around `r`.
fn around(r: wordcraft_geom::Rect) -> Vec<[f32; 2]> {
    (0..=40)
        .map(|i| {
            let t = i as f32 / 40.0 * std::f32::consts::TAU;
            [r.x + r.w / 2.0 + (r.w / 2.0 + 5.0) * t.cos(), r.y + r.h / 2.0 + (r.h / 2.0 + 5.0) * t.sin()]
        })
        .collect()
}

fn across(x0: f32, x1: f32, y: f32) -> Vec<[f32; 2]> {
    (0..=20).map(|i| [x0 + (x1 - x0) * i as f32 / 20.0, y]).collect()
}

fn down(x: f32, y0: f32, y1: f32) -> Vec<[f32; 2]> {
    (0..=20).map(|i| [x, y0 + (y1 - y0) * i as f32 / 20.0]).collect()
}

/// A fresh scratch directory for the file round trips.
fn scratch(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("wordcraft-action-pen-{tag}-{}-{nanos}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Save the document, open it again, and check the text and that no ink came along.
fn round_trip(s: &mut Session, tag: &str, expect: &str) -> Session {
    let dir = scratch(tag);
    let path = dir.join("gesture.docx");
    s.run("file.saveAs", &json!({"path": path.to_string_lossy()})).unwrap();
    let mut opened = Session::new(Document::new());
    opened.run("file.open", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(opened.doc.plain_text(StoryRef::Body), expect, "{tag}: the saved file keeps the gesture's text");
    assert!(super::ink(&opened).is_empty(), "{tag}: no ink is left in the saved file");
    let _ = std::fs::remove_dir_all(&dir);
    opened
}

fn word_offsets(s: &Session) -> (usize, usize) {
    (s.sel.anchor.off.min(s.sel.focus.off), s.sel.anchor.off.max(s.sel.focus.off))
}

#[test]
fn circle_select_is_a_normal_selection_formatting_uses() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = around(r.expand(4.0));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    assert_eq!(word_offsets(&s), (0, 5), "the word alpha");
    assert_eq!(s.sel.anchor.path, Path::top(0));
    // A normal selection: Home › Bold bolds exactly it.
    s.run("format.bold", &json!({})).unwrap();
    let para = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    let bold: usize = para.runs.iter().filter(|r| r.props.bold == Some(true)).map(|r| r.len).sum();
    assert_eq!(bold, 5, "bold covers the five selected characters: {:?}", para.runs);
    assert!(super::ink(&s).is_empty());
    // Undo, then the gesture again (the two steps undo in order).
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.sel.is_collapsed());
    assert!(!s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().runs.iter().any(|r| r.props.bold == Some(true)));
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    let reopened = round_trip(&mut s, "circle", "alpha beta gamma");
    let bold: usize =
        reopened.doc.para(StoryRef::Body, &Path::top(0)).unwrap().runs.iter().filter(|r| r.props.bold == Some(true)).map(|r| r.len).sum();
    assert_eq!(bold, 5, "the saved selection's formatting is still there");
}

#[test]
fn a_line_through_text_deletes_what_it_crosses_with_one_undo_and_survives_a_save() {
    let c = cells(&text_map(&mut session("alpha beta gamma")));
    let y = (c[0].y + c[0].h / 2.0).round();
    let pts = across(c[0].x - 2.0, c[4].right() + 2.0, y);
    gesture_deletes(pts, " beta gamma", "line");
}

#[test]
fn a_diagonal_through_text_deletes_what_it_crosses() {
    let c = cells(&text_map(&mut session("alpha beta gamma")));
    let pts: Vec<[f32; 2]> = (0..=20)
        .map(|i| {
            let t = i as f32 / 20.0;
            [c[0].x + (c[4].right() - c[0].x) * t, c[0].y + 1.0 + (c[0].h - 2.0) * t]
        })
        .collect();
    // A diagonal crosses the middle of the line's band, so only the letters it passes through go.
    gesture_deletes(pts, "aa beta gamma", "diagonal");
}

#[test]
fn a_squiggle_through_text_deletes_what_it_crosses() {
    let c = cells(&text_map(&mut session("alpha beta gamma")));
    let y = c[0].y + c[0].h / 2.0;
    let pts: Vec<[f32; 2]> = (0..=60)
        .map(|i| {
            let t = i as f32 / 60.0;
            [c[0].x + (c[9].right() - c[0].x) * t, y + (t * 12.0).sin() * 2.5]
        })
        .collect();
    gesture_deletes(pts, " gamma", "squiggle");
}

/// Run a deletion gesture: the text it leaves, no ink, one undo step, and a save and reopen.
fn gesture_deletes(pts: Vec<[f32; 2]>, expect: &str, tag: &str) {
    let mut s = session("alpha beta gamma");
    let before = s.doc.plain_text(StoryRef::Body);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{tag}: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), expect, "{tag}");
    assert!(super::ink(&s).is_empty(), "{tag}: no ink left");
    // One undo step per gesture.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "{tag}: one undo step");
    // Again, and through a file.
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), expect);
    round_trip(&mut s, tag, expect);
}

#[test]
fn a_curve_touching_two_words_joins_them_and_keeps_fields_and_runs() {
    let mut s = session("alpha beta gamma");
    // A field after the words: the join must leave it where it is.
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "PAGE"})).unwrap();
    let before = s.doc.plain_text(StoryRef::Body);
    let c = cells(&text_map(&mut s));
    // From inside "alpha", sagging below the line, up into "beta": a curve touching both.
    let pts: Vec<[f32; 2]> = (0..=30)
        .map(|i| {
            let t = i as f32 / 30.0;
            let x = c[2].x + (c[7].x - c[2].x) * t;
            [x, c[0].bottom() + 8.0 + (t * std::f32::consts::PI).sin() * 14.0]
        })
        .collect();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("join"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before.replacen("alpha beta", "alphabeta", 1));
    assert_eq!(fields(&s), 1, "the field is still there");
    // Undo brings back the space and the same field.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), before);
    assert_eq!(fields(&s), 1);
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    round_trip(&mut s, "join", &before.replacen("alpha beta", "alphabeta", 1));
}

/// A gesture that moves the selection leaves the formatting that was waiting for the next typed
/// text behind, like ordinary caret movement, and the column the caret remembered for a vertical
/// move goes with it.
#[test]
fn a_gesture_leaves_the_pending_formatting_and_the_column_goal_behind() {
    let mut s = session("alpha beta");
    s.run("format.bold", &json!({"value": true})).unwrap();
    assert!(s.pending.is_some(), "bold waits for the next typed text");
    s.goal_x = Some(42.0);
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = around(r.expand(4.0));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    assert!(s.pending.is_none(), "the gesture left the pending formatting behind");
    assert!(s.goal_x.is_none(), "the gesture left the column goal behind");
}

#[test]
fn a_vertical_line_inside_a_word_splits_it() {
    let mut s = session("alpha beta");
    let c = cells(&text_map(&mut s));
    let x = (c[2].right() + c[3].x) / 2.0;
    let pts = down(x, c[0].y - 1.0, c[0].bottom() + 1.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("split"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alp ha beta");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta");
    // A field after the word is kept, and the split is one undo step.
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "PAGE"})).unwrap();
    let before = s.doc.plain_text(StoryRef::Body);
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    let after = before.replacen("alpha", "alp ha", 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body), after);
    assert_eq!(fields(&s), 1);
    round_trip(&mut s, "split", &after);
}

#[test]
fn a_caret_between_words_puts_the_caret_there_and_typing_inserts_the_words() {
    let mut s = session("alpha beta gamma");
    let c = cells(&text_map(&mut s));
    let gap_x = (c[4].right() + c[6].x) / 2.0;
    let y = c[0].bottom() + 8.0;
    let pts: Vec<[f32; 2]> = (0..=10)
        .map(|i| {
            let t = i as f32 / 10.0;
            [gap_x - 9.0 + 9.0 * t, c[0].y - 3.0 + (y - c[0].y + 3.0) * t]
        })
        .chain((1..=10).map(|i| {
            let t = i as f32 / 10.0;
            [gap_x + 9.0 * t, y - (y - c[0].y + 3.0) * t]
        }))
        .collect();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("insert"), "{out}");
    assert!(s.sel.is_collapsed(), "a caret, not a selection");
    assert_eq!(s.sel.focus.off, 6, "before the next word, past the gap's space");
    // The ordinary typing path (what the keyboard and IME do) inserts the words.
    s.run("text.insert", &json!({"text": "new "})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha new beta gamma");
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma");
    // A recogniser seam can hand the words in with the gesture: one undo step for both, with no
    // model or network in the build.
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts, "text": "new "})).unwrap();
    assert_eq!(out["gesture"], json!("insert"));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha new beta gamma");
    assert!(super::ink(&s).is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma", "gesture and text are one step");
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts, "text": "new "})).unwrap();
    round_trip(&mut s, "caret", "alpha new beta gamma");
}

#[test]
fn a_backwards_l_moves_the_following_text_to_a_new_line() {
    let mut s = session("alpha beta gamma");
    let c = cells(&text_map(&mut s));
    let x = (c[4].right() + c[6].x) / 2.0;
    let mut pts = down(x, c[0].y - 6.0, c[0].bottom() + 10.0);
    pts.extend(across(x, x - 26.0, c[0].bottom() + 10.0).into_iter().skip(1));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("newLine"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha \nbeta gamma");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma");
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    round_trip(&mut s, "newline", "alpha \nbeta gamma");
}

/// A stroke drawn out along the text and back over it is a cross-out, not a loop: the doubled
/// back stroke deletes what it crosses.
#[test]
fn a_stroke_drawn_out_and_back_over_text_deletes_what_it_crosses() {
    let c = cells(&text_map(&mut session("alpha beta gamma")));
    let y = c[0].y + c[0].h / 2.0;
    let mut pts = across(c[0].x - 2.0, c[4].right() + 2.0, y);
    pts.extend(across(c[4].right() + 2.0, c[0].x - 2.0, y + 2.0).into_iter().skip(1));
    gesture_deletes(pts, " beta gamma", "out-and-back");
}

/// One paragraph typed with a manual line break (not separate paragraphs).
fn one_paragraph(text: &str) -> Session {
    let mut s = Session::new(Document::new());
    s.run("text.insert", &json!({"text": text})).unwrap();
    s
}

/// A noncrossing curve from the last character of the first row to the first character of the
/// second row, through the blank strip between the rows' glyphs: it touches both words without
/// crossing any glyph.
fn curve_between_rows(map: &PageText, second_ch: char) -> Vec<[f32; 2]> {
    let (row0, row1) = (&map.rows[0], &map.rows[1]);
    let a = row0.cells.iter().rev().find(|c| c.ch.is_alphanumeric()).expect("the first row's last character");
    let b = row1.cells.iter().find(|c| c.ch == second_ch).expect("the second row's target character");
    let h0 = (row0.bottom - row0.top).max(1.0);
    let h1 = (row1.bottom - row1.top).max(1.0);
    // Just inside each row's band (so `hit` picks that row) and in the outer quarter the
    // cross-out inset ignores (so the curve touches the words without crossing their glyphs).
    let start = [a.rect.right() - 0.5, row0.bottom - 0.1 * h0];
    let end = [b.rect.x + 0.5, row1.top + 0.1 * h1];
    (0..=20)
        .map(|i| {
            let t = i as f32 / 20.0;
            let bulge = (t * std::f32::consts::PI).sin();
            [start[0] + (end[0] - start[0]) * t - bulge * 24.0, start[1] + (end[1] - start[1]) * t]
        })
        .collect()
}

/// A join curve from a word on one row of a paragraph to a word on a later row must not delete
/// the non-whitespace text between them.
#[test]
fn a_join_across_rows_keeps_the_text_between_the_words() {
    let mut s = one_paragraph("alpha \nxy gamma");
    let map = text_map(&mut s);
    assert_eq!(map.rows.len(), 2, "one paragraph on two rows");
    assert_eq!(map.rows[0].path, map.rows[1].path, "both rows belong to the same paragraph");
    let pts = curve_between_rows(&map, 'g');
    let before = s.doc.plain_text(StoryRef::Body);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "an ambiguous join stays ink: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "xy is not deleted");
}

/// A join curve across a soft-wrapped line of one paragraph must not delete the text on the
/// wrapped row between the two words.
#[test]
fn a_join_across_a_soft_wrap_keeps_the_text_between_the_words() {
    let mut s = one_paragraph("alpha xy g");
    s.run("layout.margins", &json!({"left": 280.0, "right": 280.0})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 16})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    let map = text_map(&mut s);
    let rows: Vec<String> = map.rows.iter().map(|r| r.cells.iter().map(|c| c.ch).collect()).collect();
    assert_eq!(map.rows.len(), 2, "one soft-wrapped paragraph on two rows: {rows:?}");
    assert_eq!(map.rows[0].path, map.rows[1].path, "both rows belong to the same paragraph");
    assert_eq!(rows, vec!["alpha ".to_string(), "xy g".to_string()], "the wrap falls after \"alpha \"");
    let pts = curve_between_rows(&map, 'g');
    let before = s.doc.plain_text(StoryRef::Body);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "an ambiguous join stays ink: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "xy is not deleted");
}

/// A join curve across a manual line break within one paragraph still joins the two words: the
/// break itself is mapped as whitespace so the gap is covered.
#[test]
fn a_join_across_a_manual_line_break_joins_the_words() {
    let mut s = one_paragraph("alpha \ngamma");
    let map = text_map(&mut s);
    assert_eq!(map.rows.len(), 2, "one paragraph on two rows");
    assert_eq!(map.rows[0].path, map.rows[1].path, "both rows belong to the same paragraph");
    let pts = curve_between_rows(&map, 'g');
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("join"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alphagamma", "the space and the manual break between the words go");
}

/// A cross-out spanning visible characters around hidden text stays ink: the hidden characters
/// are zero-width non-space markers in the map, so an untouched one must refuse the deletion.
#[test]
fn a_cross_out_over_hidden_text_stays_ink() {
    let mut s = one_paragraph("AXYB");
    s.sel = crate::Selection { anchor: Pos::body(0, 1), focus: Pos::body(0, 3) };
    s.run("format.hidden", &json!({"value": true})).unwrap();
    let map = text_map(&mut s);
    let row = map.rows.first().expect("the line");
    let a = row.cells.iter().find(|c| c.ch == 'A').expect("the visible A is mapped");
    let b = row.cells.iter().find(|c| c.ch == 'B').expect("the visible B is mapped");
    assert!(row.cells.iter().any(|c| c.ch == 'X' && c.rect.w == 0.0), "hidden text is a zero-width marker in the map");
    let y = a.rect.y + a.rect.h / 2.0;
    let pts = across(a.rect.x - 1.0, b.rect.right() + 1.0, y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "hidden text between crossed characters is not deleted: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "AXYB");
}

/// A hidden character inside a bidi boundary has no visible span: its zero-width marker must
/// not be given a box stretching over the Hebrew run, or a cross-out there deletes it.
#[test]
fn a_cross_out_over_a_hebrew_run_keeps_a_hidden_marker_before_it() {
    let mut s = one_paragraph("aXגד");
    s.sel = crate::Selection { anchor: Pos::body(0, 1), focus: Pos::body(0, 2) };
    s.run("format.hidden", &json!({"value": true})).unwrap();
    let map = text_map(&mut s);
    let row = map.rows.first().expect("the line");
    let hebrew: Vec<_> = row.cells.iter().filter(|c| c.ch == 'ג' || c.ch == 'ד').collect();
    assert_eq!(hebrew.len(), 2, "the two Hebrew characters are mapped");
    assert!(row.cells.iter().any(|c| c.ch == 'X' && c.rect.w == 0.0), "hidden X is a zero-width marker");
    let left = hebrew.iter().map(|c| c.rect.x).fold(f32::INFINITY, f32::min);
    let right = hebrew.iter().map(|c| c.rect.right()).fold(f32::NEG_INFINITY, f32::max);
    let y = hebrew[0].rect.y + hebrew[0].rect.h / 2.0;
    let pts = across(left, right, y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "aX", "only the Hebrew run goes; hidden X survives: {out}");
}

/// A cross-out confined to an RTL run uses glyph extents, not logical carets, so it does not
/// reach the Latin character whose caret sits at the direction boundary.
#[test]
fn a_cross_out_over_a_hebrew_run_keeps_the_latin_text_before_it() {
    let mut s = one_paragraph("abגד");
    let map = text_map(&mut s);
    let row = map.rows.first().expect("the line");
    let hebrew: Vec<_> = row.cells.iter().filter(|c| c.ch == 'ג' || c.ch == 'ד').collect();
    assert_eq!(hebrew.len(), 2, "the two Hebrew characters are mapped");
    let left = hebrew.iter().map(|c| c.rect.x).fold(f32::INFINITY, f32::min);
    let right = hebrew.iter().map(|c| c.rect.right()).fold(f32::NEG_INFINITY, f32::max);
    let y = hebrew[0].rect.y + hebrew[0].rect.h / 2.0;
    let pts = across(left, right, y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "ab", "only the Hebrew run goes: {out}");
}

/// A join curve touching a mixed-direction word at its visual extreme reaches the word: the
/// first and last logical cells sit inside the run, so the word's hit box must union every glyph.
/// The endpoint lands in the gap beside the visual extreme, where the nearest caret is an
/// interior space boundary and the word is found by its visual box (`word_near`).
#[test]
fn a_join_hit_tests_a_mixed_direction_run_at_its_visual_extreme() {
    let mut s = one_paragraph("abגד   second");
    let map = text_map(&mut s);
    let row = map.rows.first().expect("the line");
    let word: Vec<_> = row.cells.iter().filter(|c| matches!(c.ch, 'a' | 'b' | 'ג' | 'ד')).collect();
    assert_eq!(word.len(), 4, "the mixed-direction word's characters are mapped");
    let first = word.iter().find(|c| c.ch == 'a').expect("the first logical character");
    let last = word.iter().find(|c| c.ch == 'ד').expect("the last logical character");
    let first_last = first.rect.union(&last.rect);
    let visual_right = word.iter().map(|c| c.rect.right()).fold(f32::NEG_INFINITY, f32::max);
    assert!(visual_right > first_last.right(), "a middle logical glyph is the visual extreme: {word:?}");
    let spaces: Vec<_> = row.cells.iter().filter(|c| c.ch == ' ').collect();
    assert_eq!(spaces.len(), 3, "three spaces separate the words");
    let gap_x = spaces.get(2).map(|c| c.start_x).unwrap_or_default();
    assert!(gap_x > first_last.right() + 8.0, "the gap point is beyond the first+last logical box's tolerance");
    assert!(gap_x <= visual_right + 8.0, "the gap point is within the complete visual box's tolerance");
    let second = row.cells.iter().find(|c| c.ch == 'd').expect("the second word ends on the line");
    let second_x = second.rect.right();
    let y = row.bottom + 7.0;
    let pts: Vec<[f32; 2]> = (0..=20)
        .map(|i| {
            let t = i as f32 / 20.0;
            [gap_x + (second_x - gap_x) * t, y + (t * std::f32::consts::PI).sin() * 16.0]
        })
        .collect();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("join"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "abגדsecond", "the three spaces between the words go");
}

/// A long unrecognised stroke is stored as ink with its endpoint kept: the command accepts
/// more points than an ink stroke stores, so the fallback resamples rather than dropping the tail.
#[test]
fn a_long_ink_stroke_keeps_its_last_point() {
    let mut s = session("alpha beta");
    let mut pts: Vec<[f32; 2]> = (0..5000).map(|i| [100.0 + i as f32 * 0.002, 400.0]).collect();
    pts.push([400.0, 500.0]);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    let objs = super::ink(&s);
    let [InlineObject::Shape { w, h, .. }] = objs.as_slice() else { panic!("one ink stroke: {objs:?}") };
    assert!(*w > 200.0 && *h > 70.0, "the stored stroke reaches its endpoint: {w}x{h}");
}

/// Malformed raw entries between two valid points do not hide the second point from ink
/// storage: the fallback stores the validated points even when no resampling is needed.
#[test]
fn ink_fallback_stores_the_validated_points() {
    let mut s = Session::new(Document::new());
    let mut raw: Vec<serde_json::Value> = Vec::new();
    raw.push(json!([100.0, 400.0]));
    for i in 0..5000 {
        raw.push(if i % 2 == 0 { serde_json::Value::Null } else { json!(["x", 1]) });
    }
    raw.push(json!([400.0, 500.0]));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": raw})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    let objs = super::ink(&s);
    let [InlineObject::Shape { w, h, .. }] = objs.as_slice() else { panic!("one ink stroke: {objs:?}") };
    assert!(*w > 200.0 && *h > 70.0, "the stored stroke holds both validated endpoints: {w}x{h}");
}

/// A release endpoint appended past the classifier's sampling cap still classifies the stroke:
/// resampling keeps the final point as well as the first.
#[test]
fn a_release_endpoint_survives_classifier_resampling() {
    let mut s = session("alpha beta gamma");
    let c = cells(&text_map(&mut s));
    let y = c[0].y + c[0].h / 2.0;
    let (x0, x1) = (c[0].x - 2.0, c[4].right() + 2.0);
    let mut pts: Vec<[f32; 2]> = Vec::with_capacity(2049);
    for i in 0..2048 {
        let t = (i % 40) as f32 / 40.0;
        pts.push([x0 + (x1 - x0) * t, y]);
    }
    pts.push([c[9].right() + 2.0, y]);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), " gamma", "both alpha and beta go; the release endpoint reached beta: {out}");
}

/// An upright caret (apex above both tips) is not the insertion caret and must stay ink rather
/// than falling through to a cross-out that deletes the words under its arms.
#[test]
fn an_upright_caret_stays_ink_instead_of_deleting() {
    let mut s = session("alpha beta");
    let c = cells(&text_map(&mut s));
    let gap_x = (c[4].right() + c[6].x) / 2.0;
    let mut pts: Vec<[f32; 2]> = Vec::new();
    let (tip_y, apex_y) = (c[0].bottom() + 8.0, c[0].y - 3.0);
    for i in 0..=10 {
        let t = i as f32 / 10.0;
        pts.push([gap_x - 9.0 + 9.0 * t, tip_y + (apex_y - tip_y) * t]);
    }
    for i in 1..=10 {
        let t = i as f32 / 10.0;
        pts.push([gap_x + 9.0 * t, apex_y + (tip_y - apex_y) * t]);
    }
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "an upright caret is not a cross-out: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta", "nothing is deleted");
}

/// Selection-only gestures keep their undo step without marking the document dirty; caret
/// gestures with typed text and edits still mark it.
#[test]
fn selection_only_gestures_do_not_mark_the_document_dirty() {
    let mut s = session("alpha beta");
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    s.dirty = false;
    let map = text_map(&mut s);
    let pts = around(word_box(&map, 6, 10));
    let history = s.undo_labels().len();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    assert_eq!((s.sel.anchor.off.min(s.sel.focus.off), s.sel.anchor.off.max(s.sel.focus.off)), (6, 10), "beta selected");
    assert!(!s.dirty, "a selection-only gesture marks no unsaved changes");
    assert_eq!(s.undo_labels().len(), history + 1, "the selection gesture keeps its undo step");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, 0), "undo restores the previous selection");
    assert!(!s.dirty, "undoing the selection-only gesture marks no unsaved changes");
    s.run("edit.redo", &json!({})).unwrap();
    assert!(!s.dirty, "redoing the selection-only gesture marks no unsaved changes");
    s.run("edit.undo", &json!({})).unwrap();
    // A caret gesture without text is selection-only too.
    s.dirty = false;
    let c = cells(&text_map(&mut s));
    let gap_x = (c[4].right() + c[6].x) / 2.0;
    let y = c[0].bottom() + 8.0;
    let caret: Vec<[f32; 2]> = (0..=10)
        .map(|i| {
            let t = i as f32 / 10.0;
            [gap_x - 9.0 + 9.0 * t, c[0].y - 3.0 + (y - c[0].y + 3.0) * t]
        })
        .chain((1..=10).map(|i| {
            let t = i as f32 / 10.0;
            [gap_x + 9.0 * t, y - (y - c[0].y + 3.0) * t]
        }))
        .collect();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": caret})).unwrap();
    assert_eq!(out["gesture"], json!("insert"), "{out}");
    assert!(!s.dirty, "placing the caret marks no unsaved changes");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, 0), "undo restores the caret");
}

/// A selection-only step stays clean across a save, which changes the core revision after the
/// step's snapshot was taken.
#[test]
fn a_saved_selection_only_step_stays_clean_across_undo_and_redo() {
    let mut s = session("alpha beta");
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    let dir = scratch("selection-save");
    let path = dir.join("selection.docx");
    let path = path.to_string_lossy().to_string();
    s.run("file.saveAs", &json!({"path": path})).unwrap();
    assert!(!s.dirty, "saving cleans the document");
    let map = text_map(&mut s);
    let pts = around(word_box(&map, 6, 10));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    s.run("file.saveAs", &json!({"path": path})).unwrap();
    assert!(!s.dirty, "the selection gesture and its save are clean");
    let stamps = (s.doc.core.modified.clone(), s.doc.core.revision, s.doc.settings.zoom);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(!s.dirty, "undoing the selection-only step after a save stays clean");
    assert_eq!((s.doc.core.modified.clone(), s.doc.core.revision, s.doc.settings.zoom), stamps, "Undo keeps the save stamps");
    s.run("edit.redo", &json!({})).unwrap();
    assert!(!s.dirty, "redoing the selection-only step after a save stays clean");
    assert_eq!((s.doc.core.modified.clone(), s.doc.core.revision, s.doc.settings.zoom), stamps, "Redo keeps the save stamps");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A gesture in another paragraph ends an active equation editing session, so the words typed
/// after it land at the gesture's caret instead of jumping back into the equation's paragraph.
#[test]
fn a_gesture_in_another_paragraph_ends_equation_editing() {
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": "alpha\nbeta gamma"})).unwrap();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    s.run("insert.equation", &json!({})).unwrap();
    assert!(s.math.is_some(), "editing the equation");
    let map = text_map(&mut s);
    let row = map.rows.iter().find(|r| r.cells.iter().any(|c| c.ch == 'b')).expect("the beta gamma row");
    let cells: Vec<_> = row.cells.iter().map(|c| c.rect).collect();
    let bi = row.cells.iter().position(|c| c.ch == 'b').expect("beta starts the row");
    let gi = row.cells.iter().position(|c| c.ch == 'g').expect("gamma follows beta");
    let gap_x = (cells[bi + 3].right() + cells[gi].x) / 2.0;
    let y = cells[0].bottom() + 8.0;
    let pts: Vec<[f32; 2]> = (0..=10)
        .map(|i| {
            let t = i as f32 / 10.0;
            [gap_x - 9.0 + 9.0 * t, cells[0].y - 3.0 + (y - cells[0].y + 3.0) * t]
        })
        .chain((1..=10).map(|i| {
            let t = i as f32 / 10.0;
            [gap_x + 9.0 * t, y - (y - cells[0].y + 3.0) * t]
        }))
        .collect();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("insert"), "{out}");
    assert!(s.math.is_none(), "the equation editing session ended");
    s.run("text.insert", &json!({"text": "new "})).unwrap();
    assert!(s.doc.plain_text(StoryRef::Body).contains("beta new gamma"), "text lands at the gesture caret: {}", s.doc.plain_text(StoryRef::Body));
}

/// An Action Pen stroke is not queued for Repeat/F4 or recorded into a macro, and a macro never
/// replays a raw stroke: its page points belong to the layout it was drawn on.
#[test]
fn an_action_pen_stroke_is_not_repeated_or_replayed_by_macros() {
    let mut s = Session::new(Document::from_text("alpha beta gamma"));
    let c = cells(&text_map(&mut s));
    let y = c[0].y + c[0].h / 2.0;
    let pts = across(c[0].x - 2.0, c[4].right() + 2.0, y);
    s.run("tools.recordMacro", &json!({"name": "m"})).unwrap();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), " beta gamma");
    assert!(s.last_command.is_none(), "the stroke is not queued for Repeat/F4");
    s.run("tools.recordMacro", &json!({})).unwrap();
    let macros = s.run("tools.macros", &json!({})).unwrap();
    assert!(macros["m"].as_array().is_some_and(|steps| steps.is_empty()), "the stroke is not recorded: {macros}");
    assert!(s.run("edit.repeat", &json!({})).is_err(), "nothing to repeat after the stroke");
    let mut t = Session::new(Document::from_text("alpha beta gamma"));
    let c = cells(&text_map(&mut t));
    let y = c[0].y + c[0].h / 2.0;
    let pts = across(c[0].x - 2.0, c[4].right() + 2.0, y);
    t.run(
        "tools.macros",
        &json!({"define": {"name": "raw", "steps": [
            {"command": "draw.actionPenStroke", "params": {"page": 0, "points": pts}},
            {"command": "text.insert", "params": {"text": "later"}}
        ]}}),
    )
    .unwrap();
    assert!(t.run("tools.macros", &json!({"run": "raw"})).is_err(), "playback reports the unreplayable stroke instead of skipping it");
    assert_eq!(t.doc.plain_text(StoryRef::Body), "alpha beta gamma", "neither the stroke nor a later step ran");
    assert!(super::ink(&t).is_empty(), "and the refused stroke leaves no ink");
}

/// A backwards L over a content control follows Enter's rules: a one-line text control takes
/// no paragraph break, and a locked control refuses the edit.
#[test]
fn a_backwards_l_respects_content_controls_like_enter() {
    let mut s = session("alpha beta gamma");
    s.sel = crate::Selection { anchor: Pos::body(0, 6), focus: Pos::body(0, 10) };
    s.run("developer.plainText", &json!({"title": "Word", "tag": "word"})).unwrap();
    let map = text_map(&mut s);
    let row = map.rows.first().expect("the line");
    let e = row.cells.iter().find(|c| c.ch == 'e').expect("the control's text is mapped");
    let next = row.cells.iter().find(|c| c.pos.off == e.end).expect("the character after it");
    let x = (e.rect.right() + next.rect.x) / 2.0;
    let mut pts = down(x, e.rect.y - 6.0, e.rect.bottom() + 10.0);
    pts.extend(across(x, x - 26.0, e.rect.bottom() + 10.0).into_iter().skip(1));
    let sel_before = s.sel.clone();
    assert!(s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).is_err(), "the refused break is reported as an error");
    assert_eq!(s.sel, sel_before, "a refused paragraph break leaves the selection alone");
    assert_eq!(s.doc.body.len(), 1, "a one-line text control takes no paragraph break");
    assert_eq!(s.doc.plain_text(StoryRef::Body).replace(wordcraft_doc::para::OBJ, ""), "alpha beta gamma");
    assert!(super::ink(&s).is_empty());
    // A multi-line control takes a break, but a locked one refuses the edit.
    s.run("developer.properties", &json!({"control": "word", "multiLine": true, "lockEdit": true})).unwrap();
    assert!(s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).is_err(), "a locked control refuses the split");
    assert_eq!(s.doc.body.len(), 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body).replace(wordcraft_doc::para::OBJ, ""), "alpha beta gamma");
}

/// The backwards L is the shape, not the order it is drawn in or a level arm: drawn from the
/// left end to the corner and up the arm, with the leftward arm sloping down, it still breaks
/// the line there.
#[test]
fn a_backwards_l_drawn_backwards_with_a_sloping_arm_still_breaks_the_line() {
    let mut s = session("alpha beta gamma");
    let c = cells(&text_map(&mut s));
    let x = (c[4].right() + c[6].x) / 2.0;
    let corner_y = c[0].bottom() + 10.0;
    let mut pts: Vec<[f32; 2]> = (0..=20)
        .map(|i| {
            let t = i as f32 / 20.0;
            [x - 26.0 + 26.0 * t, corner_y + 4.0 - 4.0 * t]
        })
        .collect();
    pts.extend(down(x, corner_y, c[0].y - 6.0).into_iter().skip(1));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("newLine"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha \nbeta gamma");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma");
}

/// Track Changes: each gesture's edit is a revision the review commands can accept or reject.
#[test]
fn tracked_gestures_record_revisions() {
    let mut s = session("alpha beta gamma");
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    let c = cells(&text_map(&mut s));
    let y = c[0].y + c[0].h / 2.0;
    let pts = across(c[0].x - 2.0, c[4].right() + 2.0, y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"));
    assert!(!s.doc.revisions.is_empty(), "the deletion is a revision");
    assert_eq!(s.doc.final_text(StoryRef::Body), " beta gamma", "it reads as deleted");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma", "the text is still there to accept or reject");
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc.revisions.is_empty(), "one undo step takes the revision back");
    assert!(s.doc.settings.track_changes, "the setting is not the edit");
    // Split under tracking inserts its space as a tracked insertion.
    s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.final_text(StoryRef::Body), " beta gamma", "accepted: alpha is gone");
    assert!(s.doc.revisions.is_empty());
    let c = cells(&text_map(&mut s));
    let x = (c[1].right() + c[2].x) / 2.0;
    let split = down(x, c[0].y - 1.0, c[0].bottom() + 1.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": split})).unwrap();
    assert_eq!(out["gesture"], json!("split"), "{out}");
    assert_eq!(s.doc.final_text(StoryRef::Body), " b eta gamma", "the split's space reads as a tracked insertion");
    assert!(!s.doc.revisions.is_empty(), "the split's space is a revision");
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.final_text(StoryRef::Body), " beta gamma", "rejecting the split takes the space out");
}

/// Fields in the body: how many inline field objects the first paragraph holds.
fn fields(s: &Session) -> usize {
    s.doc.para(StoryRef::Body, &Path::top(0)).map_or(0, |p| p.objects.iter().filter(|o| matches!(o, InlineObject::Field { .. })).count())
}

/// A tiny, hostile stroke never edits anything and never panics.
#[test]
fn tiny_ambiguous_and_hostile_strokes_stay_ink_or_fail_cleanly() {
    let mut s = session("alpha beta");
    let before = s.doc.plain_text(StoryRef::Body);
    // Too small: ink stays ink.
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": [[100, 100], [101, 100]]})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    assert_eq!(super::ink(&s).len(), 1, "an unrecognised stroke is drawn as ink");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "and changes no text");
    s.run("edit.undo", &json!({})).unwrap();
    assert!(super::ink(&s).is_empty());
    // Non-finite or malformed points never panic.
    assert!(s.run("draw.actionPenStroke", &json!({"page": 0, "points": [[1e30, 1e30], [f64::NAN, 2], ["x", 3]]})).is_ok());
    s.run("edit.undo", &json!({})).ok();
    // A stroke on no page is refused.
    assert!(s.run("draw.actionPenStroke", &json!({"page": 99, "points": [[1, 1], [2, 2]]})).is_err());
    // The caret command toggles the tool.
    assert_eq!(s.run("draw.actionPen", &json!({})).unwrap()["value"], json!(true));
    assert_eq!(s.view.draw.mode, crate::cmd::draw::DrawMode::ActionPen);
    assert_eq!(s.run("draw.actionPen", &json!({})).unwrap()["value"], json!(false));
    assert_eq!(s.view.draw.mode, crate::cmd::draw::DrawMode::Select);
    // Pen and stroke behaviour is untouched by the Action Pen.
    s.run("draw.pen", &json!({})).unwrap();
    s.run("draw.stroke", &json!({"page": 0, "points": [[80, 80], [200, 90]]})).unwrap();
    assert_eq!(super::ink(&s).len(), 1);
    assert_eq!((s.sel.anchor.off, s.sel.focus.off), (0, 0), "a pen stroke selects nothing");
    let _ = Pos::body(0, 0);
}

/// The gesture map builds only the lines a stroke's vertical band can reach: on a page of
/// several paragraphs the map holds the one the stroke is drawn on, so the count cap can't leave
/// the text under the stroke out of a dense page.
#[test]
fn the_gesture_map_keeps_only_the_lines_near_the_stroke() {
    let mut s = session("alpha\n\nbeta\n\ngamma");
    let layout = s.layout();
    let full = action_pen::page_text(&s, &layout, 0);
    assert_eq!(full.rows.len(), 3, "three paragraphs are laid out");
    let second = full.rows.get(1).unwrap().clone();
    let near = action_pen::page_text_near(&s, &layout, 0, second.top, second.bottom);
    assert_eq!(near.rows.len(), 1, "only the paragraph the band holds");
    let row = near.rows.first().unwrap();
    let (first, last) = (second.cells.first().unwrap().pos.off, second.cells.last().unwrap().end);
    assert!(row.cells.iter().all(|c| c.pos.off >= first && c.end <= last), "beta's characters only: {:?}", row.cells.first().map(|c| c.pos.off));
    // The live preview maps the same band and still reads the stroke.
    let cells = cells(&near);
    let (a, b) = (cells.first().unwrap(), cells.get(2).unwrap());
    let stroke = across(a.x - 1.0, b.right() + 1.0, (a.y + b.bottom()) / 2.0);
    assert_eq!(action_pen::preview(&s, &layout, 0, &stroke).map(|g| g.name()), Some("delete"));
    // A stroke drawn far below every line reaches none of them.
    let below = full.rows.last().map_or(0.0, |r| r.bottom);
    assert!(action_pen::preview(&s, &layout, 0, &across(100.0, 200.0, below + 200.0)).is_none());
}

/// A word wrapping mid-word leaves its last visible character without a caret stop, so a strike
/// through that character must still delete it — and nothing else.
#[test]
fn a_strike_through_the_last_visible_character_of_a_wrapped_line_deletes_it() {
    let text = "a".repeat(240);
    let mut s = session(&text);
    s.run("select.all", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 40})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    let map = text_map(&mut s);
    let (first, second) = (map.rows.first().expect("a first line"), map.rows.get(1).expect("a second line"));
    let line_end = second.cells.first().expect("the second line has characters").pos.off;
    let last = first.cells.last().expect("the first line has characters");
    assert_eq!(
        last.end,
        line_end,
        "the first line's last cell is its final grapheme: {:?}",
        first.cells.iter().map(|c| (c.pos.off, c.end)).collect::<Vec<_>>()
    );
    let y = (first.top + first.bottom) / 2.0;
    let pts = across(last.rect.x, last.rect.right(), y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    let mut expect = text.clone();
    expect.remove(line_end - 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body), expect, "only the first line's last character goes");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), text, "one undo step");
}

/// A wrapped line holding one visible grapheme has no caret pair to map it, so the map adds it
/// from the line's own clusters: striking it deletes that grapheme, never the text after it.
#[test]
fn a_strike_through_a_wrapped_line_of_one_character_deletes_only_that_character() {
    let mut s = session("abcdef");
    s.run("layout.margins", &json!({"left": 280.0, "right": 280.0})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 150})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    let map = text_map(&mut s);
    let (first, second) = (map.rows.first().expect("a first line"), map.rows.get(1).expect("a second line"));
    assert_eq!(first.cells.len(), 1, "one grapheme on the first line: {:?}", first.cells.iter().map(|c| c.ch).collect::<Vec<_>>());
    assert_eq!(second.cells.len(), 1, "one grapheme on the second line");
    let c = first.cells[0].rect;
    let y = (first.top + first.bottom) / 2.0;
    let pts = across(c.x, c.right(), y);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "bcdef", "only the struck character goes, not the lines after it");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "abcdef", "one undo step");
}

/// Undoing only the selection a circle made keeps the pending link from a tracked cut to the
/// paste that follows: the cut itself is still in the document.
#[test]
fn undoing_a_circle_selection_before_the_paste_keeps_the_tracked_move() {
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
    s.run("file.setAuthor", &json!({"name": "Ana"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    // A circle around a word: a selection-only stroke with its own undo step.
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = around(r.expand(4.0));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    s.run("edit.undo", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    let moved = s.doc.revisions.iter().filter(|r| r.move_name.as_deref() == Some("move1")).count();
    let names: Vec<Option<String>> = s.doc.revisions.iter().map(|r| r.move_name.clone()).collect();
    assert_eq!(moved, 2, "the cut and the paste are the two halves of move1: {names:?}");
}

/// Undoing a tracked cut ends the pending link; Redoing the cut does not revive it, so the
/// paste after Redo is an ordinary insertion, as it was before a selection-only step existed.
#[test]
fn redoing_a_tracked_cut_does_not_revive_the_pending_move() {
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
    s.run("file.setAuthor", &json!({"name": "Ana"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.redo", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    let names: Vec<Option<String>> = s.doc.revisions.iter().map(|r| r.move_name.clone()).collect();
    assert!(names.iter().all(|n| n.is_none()), "the undo ended the link; the paste after Redo is not a move: {names:?}");
}

/// A recognised gesture takes no connector finalizer: a text gesture inside a Restrict Editing
/// exception is not refused because a stale connector outside the exception would move.
#[test]
fn a_text_gesture_in_an_editable_exception_is_not_refused_by_a_stale_connector() {
    use wordcraft_doc::connector::{ConnEnd, ShapeExtra};
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    fn shape(kind: ShapeKind, extra: ShapeExtra, x: f32, y: f32) -> InlineObject {
        InlineObject::Shape {
            kind,
            w: 40.0,
            h: 20.0,
            fill: None,
            stroke: None,
            stroke_width: 1.0,
            float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x, y, ..Default::default() },
            story: None,
            freeform: None,
            effects: Default::default(),
            extra,
        }
    }
    let mut d = Document::from_text("alpha beta gamma");
    let after_a = d
        .insert_object(&Pos::body(0, 16), shape(ShapeKind::Rectangle, ShapeExtra { id: 1, ..Default::default() }, 100.0, 200.0), &Default::default())
        .unwrap();
    let after_b =
        d.insert_object(&after_a, shape(ShapeKind::Ellipse, ShapeExtra { id: 2, ..Default::default() }, 300.0, 200.0), &Default::default()).unwrap();
    let connector = shape(
        ShapeKind::ElbowConnector,
        ShapeExtra { start: Some(ConnEnd { id: 1, site: 3 }), end: Some(ConnEnd { id: 2, site: 2 }), ..Default::default() },
        0.0,
        200.0,
    );
    d.insert_object(&after_b, connector, &Default::default()).unwrap();
    // The exception covers the text of the first paragraph; the drawings stay protected.
    d.insert_object(&Pos::body(0, 16), InlineObject::PermEnd { id: 1 }, &Default::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), InlineObject::PermStart { id: 1, group: "everyone".into(), editor: String::new() }, &Default::default())
        .unwrap();
    d.settings.protection = Some("readOnly".into());
    let mut s = Session::new(d);
    let frame = |s: &Session| -> (f32, f32, f32, f32) {
        let para = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        let InlineObject::Shape { w, h, float, .. } =
            para.objects.iter().find(|o| matches!(o, InlineObject::Shape { kind: ShapeKind::ElbowConnector, .. })).unwrap()
        else {
            panic!("connector")
        };
        (*w, *h, float.x, float.y)
    };
    let stored = frame(&s);
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.x + r.w, r.y + r.h / 2.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    let text = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text.clone();
    assert!(!text.contains("alpha"), "the crossed-out word is gone: {text:?}");
    assert_eq!(frame(&s), stored, "the stale connector keeps its frame");
}

/// A selection-only gesture takes no connector finalizer: a glued connector whose stored frame is
/// stale keeps it (a circle never rewrites a connector), while a content edit still reroutes it.
#[test]
fn a_selection_only_gesture_leaves_a_stale_connector_untouched() {
    use wordcraft_doc::connector::{ConnEnd, ShapeExtra};
    use wordcraft_doc::para::{Anchor, Float, InlineObject, ShapeKind, Wrap};
    fn shape(kind: ShapeKind, extra: ShapeExtra, x: f32, y: f32) -> InlineObject {
        InlineObject::Shape {
            kind,
            w: 40.0,
            h: 20.0,
            fill: None,
            stroke: None,
            stroke_width: 1.0,
            float: Float { wrap: Wrap::InFrontOfText, h_rel: Anchor::Page, v_rel: Anchor::Page, x, y, ..Default::default() },
            story: None,
            freeform: None,
            effects: Default::default(),
            extra,
        }
    }
    let mut d = Document::from_text("alpha beta gamma");
    let after_a = d
        .insert_object(&Pos::body(0, 16), shape(ShapeKind::Rectangle, ShapeExtra { id: 1, ..Default::default() }, 100.0, 200.0), &Default::default())
        .unwrap();
    let after_b =
        d.insert_object(&after_a, shape(ShapeKind::Ellipse, ShapeExtra { id: 2, ..Default::default() }, 300.0, 200.0), &Default::default()).unwrap();
    let connector = shape(
        ShapeKind::ElbowConnector,
        ShapeExtra { start: Some(ConnEnd { id: 1, site: 3 }), end: Some(ConnEnd { id: 2, site: 2 }), ..Default::default() },
        0.0,
        200.0,
    );
    d.insert_object(&after_b, connector, &Default::default()).unwrap();
    let mut s = Session::new(d);
    let frame = |s: &Session| -> (f32, f32, f32, f32) {
        let para = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        let InlineObject::Shape { w, h, float, .. } =
            para.objects.iter().find(|o| matches!(o, InlineObject::Shape { kind: ShapeKind::ElbowConnector, .. })).unwrap()
        else {
            panic!("connector")
        };
        (*w, *h, float.x, float.y)
    };
    let stored = frame(&s);
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = around(r.expand(4.0));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    assert_eq!(frame(&s), stored, "the selection-only gesture left the stale connector as it was");
    // A shape move still runs the finalizer and moves the connector to its routed frame.
    let off = s
        .doc
        .para(StoryRef::Body, &Path::top(0))
        .unwrap()
        .objects_with_offsets()
        .into_iter()
        .find(|(_, o)| matches!(o, InlineObject::Shape { extra: ShapeExtra { id: 1, .. }, .. }))
        .map(|(off, _)| off)
        .expect("shape A");
    let anchor = Pos::body(0, off);
    s.sel = crate::Selection { anchor: anchor.clone(), focus: Pos { off: anchor.off + wordcraft_doc::para::OBJ.len_utf8(), ..anchor } };
    s.run("arrange.nudge", &json!({"dx": 20.0, "dy": 0.0})).unwrap();
    assert_ne!(frame(&s), stored, "a shape move reroutes the connector");
}

/// A selection-only gesture stores a selection-only step and takes no document cleanup: a
/// protected document's unreferenced text box (outside the editable exception) is not pruned
/// by a circle. A content edit inside the exception still prunes it.
#[test]
fn a_selection_only_gesture_leaves_an_unreferenced_text_box_in_a_protected_document() {
    use wordcraft_doc::para::InlineObject;
    use wordcraft_doc::{CharProps, Paragraph, PartKind, para_block};
    let mut d = Document::from_text("alpha beta gamma\nLocked.");
    let para_of = |t: &str| vec![para_block(Paragraph::with_text(t, CharProps::default()))];
    let orphan = d.add_part(PartKind::TextBox, para_of("orphan box"));
    // The exception covers the first paragraph; the orphan text-box story stays protected.
    d.insert_object(&Pos::body(0, 16), InlineObject::PermEnd { id: 1 }, &CharProps::default()).unwrap();
    d.insert_object(&Pos::body(0, 0), InlineObject::PermStart { id: 1, group: "everyone".into(), editor: String::new() }, &CharProps::default())
        .unwrap();
    d.settings.protection = Some("readOnly".into());
    let mut s = Session::new(d);
    let map = text_map(&mut s);
    let alpha: Vec<wordcraft_geom::Rect> = map.rows[0].cells.iter().filter(|c| c.ch.is_alphabetic()).map(|c| c.rect).take(5).collect();
    let r = alpha.iter().cloned().reduce(|a, b| a.union(&b)).expect("five letters of alpha");
    let pts = around(r.expand(4.0));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("select"), "{out}");
    let m = wordcraft_doc::para::OBJ.len_utf8();
    assert_eq!(word_offsets(&s), (m, m + 5), "the word alpha, after its exception marker");
    assert!(s.doc.parts.contains_key(&orphan), "a selection-only gesture takes no cleanup: the unreferenced text box is still there");
    // An edit inside the exception still runs the cleanup.
    s.run("select.text", &json!({"text": "beta"})).unwrap();
    s.run("text.insert", &json!({"text": "X"})).unwrap();
    assert!(!s.doc.parts.contains_key(&orphan), "a content edit prunes the unreferenced box as before");
}
