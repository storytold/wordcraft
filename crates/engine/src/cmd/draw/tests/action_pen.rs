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

/// A session whose text is laid out at `size` pt: a one-character cluster is then wider than the
/// gesture threshold, so a strike confined to one wrapped cluster is the stroke the gesture reads.
fn session_at_size(text: &str, size: f32) -> Session {
    let mut doc = Document::from_text(text);
    let end = doc.para_at(&Pos::body(0, 0)).expect("the paragraph").len();
    doc.format_range(&Pos::body(0, 0), &Pos::body(0, end), &|c| {
        c.size = Some(size);
        c.size_cs = Some(size);
    })
    .unwrap();
    Session::new(doc)
}

/// A session whose paragraphs are all laid out at `size` pt, for maps that span several lines.
fn paragraphs_at_size(paragraphs: &[String], size: f32) -> Session {
    let text = paragraphs.join("\n");
    let mut doc = Document::from_text(&text);
    for path in doc.para_paths(StoryRef::Body) {
        let end = doc.para(StoryRef::Body, &path).expect("the paragraph").len();
        let from = Pos { story: StoryRef::Body, path: path.clone(), off: 0 };
        let to = Pos { story: StoryRef::Body, path, off: end };
        doc.format_range(&from, &to, &|c| {
            c.size = Some(size);
            c.size_cs = Some(size);
        })
        .unwrap();
    }
    Session::new(doc)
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

/// Save the document, open it again, and check the text and that no ink came along. Returns the
/// reopened session, so a caller can check what survived the file itself.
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

/// A stroke that crosses parts of the first and third paragraphs but passes through the margin
/// beside the second deletes only what it crossed: the untouched middle paragraph stays.
#[test]
fn a_cross_out_through_separate_places_keeps_the_text_it_did_not_cross() {
    let mut s = session("first line of text\nx\nfirst line of text");
    let before = s.doc.plain_text(StoryRef::Body);
    let map = text_map(&mut s);
    assert_eq!(map.rows.len(), 3, "three lines are laid out");
    // Down the right of the long lines, right of the middle line's single character.
    let cut = map.rows[0].cells.get(15).expect("the first line has sixteen characters").pos.off;
    let x0 = map.rows[0].cells[cut].rect;
    let x2 = map.rows[2].cells[cut].rect;
    assert_eq!(x0.x, x2.x, "the two long lines start together");
    let x = x0.x + x0.w / 2.0;
    let pts = down(x, map.rows[0].top - 2.0, map.rows[2].bottom + 2.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    let mut lines: Vec<String> = before.split('\n').map(String::from).collect();
    lines[0].remove(cut);
    lines[2].remove(cut);
    let expect = lines.join("\n");
    assert_eq!(s.doc.plain_text(StoryRef::Body), expect, "only the two crossed characters go");
    assert!(s.doc.plain_text(StoryRef::Body).contains("\nx\n"), "the untouched middle paragraph stays whole");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "one undo step takes both deletions back");
}

/// The backwards L is a point gesture: drawn in the margin, beside every line, it meets no line
/// and breaks no paragraph.
#[test]
fn a_backwards_l_drawn_in_the_margin_stays_ink() {
    let mut s = session("alpha beta gamma");
    let before = s.doc.plain_text(StoryRef::Body);
    let c = cells(&text_map(&mut s));
    let x = c[0].x - 40.0;
    let mut pts = down(x, c[0].y - 6.0, c[0].bottom() + 10.0);
    pts.extend(across(x, x - 26.0, c[0].bottom() + 10.0).into_iter().skip(1));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "no line is under the point: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "the margin edits nothing");
    assert_eq!(super::ink(&s).len(), 1, "the stroke stays ink");
}

/// The layout's own last cluster of the first line of a wrapped word: its byte range and its box
/// on the page. The stroke is aimed with this, not with the gesture map, so a test cannot pass by
/// striking the character before it.
fn last_cluster_of_first_line(s: &mut Session) -> (usize, usize, wordcraft_geom::Rect) {
    let layout = s.layout();
    let page = layout.pages.first().expect("a page");
    let line = wordcraft_layout::hit::page_lines(page, StoryRef::Body).into_iter().next().expect("the first line");
    let para = line.para;
    let l = para.lines.get(line.li).expect("the line");
    let k = l.c1.saturating_sub(1);
    let cluster = para.clusters.get(k).expect("the line's last cluster");
    let (left, right) = (l.cl_left(k).expect("the cluster's left edge"), l.cl_right(k).expect("its right edge"));
    (cluster.start, cluster.end, wordcraft_geom::Rect::new(line.x + left, line.top, right - left, line.bottom - line.top))
}

/// A word wrapping mid-word leaves its last visible character without a caret stop, so a strike
/// through that character must still delete it — and only it.
#[test]
fn a_strike_through_the_last_visible_character_of_a_wrapped_line_deletes_it() {
    let text = "a".repeat(240);
    // 16 pt: the one-character cluster is wider than the 8 pt gesture threshold.
    let mut s = session_at_size(&text, 16.0);
    let (from, to, r) = last_cluster_of_first_line(&mut s);
    assert_eq!(to - from, 1, "the first line ends in one character: {from}..{to}");
    assert!(r.w >= 8.0, "the cluster's box meets the gesture threshold: {r:?}");
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(out["anchor"], crate::cmd::pos_json(&Pos::body(0, from)), "the deletion starts at the layout cluster: {out}");
    assert_eq!(out["focus"], crate::cmd::pos_json(&Pos::body(0, to)), "the deletion ends at the layout cluster: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{}{}", &text[..from], &text[to..]), "exactly that cluster goes");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), text, "one undo step");
}

/// The same for a right-to-left word wrapping mid-word: its last cluster's leading caret is on
/// its right, and a strike confined to that cluster deletes it, as on a left-to-right line.
#[test]
fn a_strike_through_the_last_visible_character_of_a_wrapped_right_to_left_line_deletes_it() {
    let text = "א".repeat(240);
    // 16 pt: the one-character cluster is wider than the 8 pt gesture threshold.
    let mut s = session_at_size(&text, 16.0);
    let (from, to, r) = last_cluster_of_first_line(&mut s);
    assert_eq!(to - from, "א".len(), "the first line ends in one Hebrew letter: {from}..{to}");
    assert!(r.w >= 8.0, "the cluster's box meets the gesture threshold: {r:?}");
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(out["anchor"], crate::cmd::pos_json(&Pos::body(0, from)), "the deletion starts at the layout cluster: {out}");
    assert_eq!(out["focus"], crate::cmd::pos_json(&Pos::body(0, to)), "the deletion ends at the layout cluster: {out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), format!("{}{}", &text[..from], &text[to..]), "exactly that cluster goes");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), text, "one undo step");
}

/// The command classifies the whole stroke the preview does: a loop closed within the first
/// 2,048 points with the pen carrying on past it is no loop, so release must not select from
/// the closed prefix while the preview shows nothing.
#[test]
fn release_classifies_the_whole_stroke_the_preview_does() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5).expand(6.0);
    let mut pts: Vec<[f32; 2]> = (0..2048)
        .map(|i| {
            let t = i as f32 / 2048.0 * std::f32::consts::TAU;
            [r.x + r.w / 2.0 + (r.w / 2.0 + 4.0) * t.cos(), r.y + r.h / 2.0 + (r.h / 2.0 + 4.0) * t.sin()]
        })
        .collect();
    let end = *pts.last().unwrap();
    pts.extend((1..=150).map(|i| [end[0], end[1] + i as f32]));
    assert!(pts.len() > 2048, "longer than the command's old budget");
    let layout = s.layout();
    let preview = action_pen::preview(&s, &layout, 0, &pts).map(|g| g.name());
    assert_ne!(preview, Some("select"), "the whole stroke is no loop");
    let expected = preview.unwrap_or("ink");
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"].as_str(), Some(expected), "release reads the stroke the preview did: {out}");
}

/// The runs of word characters on a line, each with its byte range and its box.
fn words_of(row: &action_pen::RowBox) -> Vec<(usize, usize, wordcraft_geom::Rect)> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(c) = row.cells.get(i) {
        if !c.ch.is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        while row.cells.get(i).is_some_and(|c| c.ch.is_alphanumeric()) {
            i += 1;
        }
        let (Some(a), Some(b)) = (row.cells.get(start), row.cells.get(i.saturating_sub(1))) else { continue };
        out.push((a.pos.off, b.end, a.rect.union(&b.rect)));
    }
    out
}

/// A join takes the gap between the two words the curve touches and nothing else: where that gap
/// leaves the first line, the words of the next line lie in it and must stay.
#[test]
fn a_join_never_takes_the_words_between_the_two_it_touches() {
    let mut s = session("alpha beta gamma");
    {
        // A manual line break after "alpha ": the gap from alpha to gamma holds beta.
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).expect("the paragraph");
        p.text.insert(6, wordcraft_doc::para::LINE_BREAK);
        p.runs.clear();
        p.runs.push(wordcraft_doc::para::Run { len: p.text.len(), props: Default::default() });
        p.touch();
    }
    let before = s.doc.plain_text(StoryRef::Body);
    let map = text_map(&mut s);
    assert_eq!(map.rows.len(), 2, "the line break makes two lines");
    let (r0, r1) = (&map.rows[0], &map.rows[1]);
    let w1 = words_of(r1);
    assert!(w1.len() >= 2, "the second line has more than one word: {w1:?}");
    // From the right of the first line, round the margin, to the right of the second: the curve
    // touches the last word of each line and crosses no text.
    let x0 = r0.right + 6.0;
    let (y0, y1) = (r0.top + 2.0, r1.bottom + 4.0);
    let pts = vec![[x0, y0], [x0 + 30.0, y0], [x0 + 30.0, y1], [r1.right + 6.0, y1]];
    let layout = s.layout();
    assert_eq!(action_pen::preview(&s, &layout, 0, &pts), None, "the gap holds beta: no join");
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "nothing was joined");
}

/// A character's box is the glyph's own: where a right-to-left run is embedded in a
/// left-to-right line, the caret before the run sits at the run's far edge, and a cross-out over
/// the Hebrew must not take the Latin letters beside it.
#[test]
fn a_cross_out_over_an_embedded_right_to_left_run_takes_only_that_run() {
    let mut s = session("xאבz");
    let map = text_map(&mut s);
    let row = &map.rows[0];
    let hebrew: Vec<wordcraft_geom::Rect> = row.cells.iter().filter(|c| c.ch == 'א' || c.ch == 'ב').map(|c| c.rect).collect();
    assert_eq!(hebrew.len(), 2, "the two Hebrew letters are mapped: {:?}", row.cells);
    let x0 = hebrew.iter().map(|r| r.x).fold(f32::INFINITY, f32::min);
    let x1 = hebrew.iter().map(|r| r.right()).fold(f32::NEG_INFINITY, f32::max);
    assert!(x1 > x0, "the Hebrew run has width: {hebrew:?}");
    let pts = across(x0 + 0.5, x1 - 0.5, row.top + (row.bottom - row.top) / 2.0);
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "xz", "only the Hebrew run goes: {out}");
}

/// The ink fallback keeps the whole stroke: one longer than the ink's own point limit is sampled
/// along its length, so its end is not lost to the limit.
#[test]
fn an_unrecognised_stroke_longer_than_the_ink_limit_keeps_its_end() {
    let mut s = session("alpha beta gamma");
    let mut pts: Vec<[f32; 2]> =
        (0..wordcraft_doc::freeform::MAX_POINTS).map(|i| [100.0 + (i % 200) as f32 * 0.5, 500.0 + (i / 200) as f32 * 0.02]).collect();
    pts.push([380.0, 560.0]);
    let last = *pts.last().expect("a stroke");
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    let objs = super::ink(&s);
    let [InlineObject::Shape { freeform: Some(f), .. }] = objs.as_slice() else { panic!("one stroke: {objs:?}") };
    let (fx, fy) = (out["rect"][0].as_f64().unwrap() as f32, out["rect"][1].as_f64().unwrap() as f32);
    let end = f.paths[0].pts.last().copied().expect("the stroke has an end");
    assert!(
        (end[0] + fx - last[0]).abs() < 0.5 && (end[1] + fy - last[1]).abs() < 0.5,
        "the stroke's end is kept: {end:?} in a frame at ({fx}, {fy}), the stroke ended at {last:?}"
    );
}

/// A backwards L inside a one-line content control breaks no paragraph there, as Enter does not:
/// the control's closing marker stays in its own paragraph, and the refusal is a command failure
/// so Repeat reports it and macro playback stops before dependent steps.
#[test]
fn a_backwards_l_inside_a_one_line_control_breaks_no_paragraph() {
    let mut s = session("alpha beta gamma");
    s.run("select.text", &json!({"text": "alpha"})).unwrap();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let before = s.doc.plain_text(StoryRef::Body);
    let map = text_map(&mut s);
    let row = &map.rows[0];
    let r = row.cells.iter().find(|c| c.ch == 'l').expect("the control's text is mapped").rect;
    let x = r.x + r.w / 2.0;
    let mut pts = down(x, r.y - 6.0, r.bottom() + 10.0);
    pts.extend(across(x, x - 26.0, r.bottom() + 10.0).into_iter().skip(1));
    let err = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap_err();
    assert!(format!("{err}").contains("no paragraph breaks"), "the control takes no paragraph break: {err}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "no paragraph was split");
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 1, "still one paragraph");
}

/// A fresh, correctly targeted New Line gesture inside a one-line content control fails, so a
/// macro stops before a following step that assumed the split happened.
#[test]
fn a_refused_new_line_stops_macro_playback_before_dependent_steps() {
    let mut s = session("alpha beta gamma");
    s.run("select.text", &json!({"text": "alpha"})).unwrap();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let before = s.doc.plain_text(StoryRef::Body);
    let map = text_map(&mut s);
    let row = &map.rows[0];
    let r = row.cells.iter().find(|c| c.ch == 'l').expect("the control's text is mapped").rect;
    let x = r.x + r.w / 2.0;
    let mut pts = down(x, r.y - 6.0, r.bottom() + 10.0);
    pts.extend(across(x, x - 26.0, r.bottom() + 10.0).into_iter().skip(1));
    let (params, name) = recorded_stroke(&mut s, &pts);
    assert_eq!(name, "newLine", "the stroke is a correctly targeted backwards L");
    s.run(
        "tools.macros",
        &json!({"define": {"name": "break", "steps": [
            {"command": "draw.actionPenStroke", "params": params},
            {"command": "text.insert", "params": {"text": "Z"}},
        ]}}),
    )
    .unwrap();
    let err = s.run("tools.macros", &json!({"run": "break"})).unwrap_err();
    assert!(format!("{err}").contains("no paragraph breaks"), "{err}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "the refused split stops the dependent insert");
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), 1, "still one paragraph");
}

/// A backwards L inside an empty rich-text content control consumes the placeholder before the
/// split, as Enter does: the placeholder text is not left behind as ordinary document content.
#[test]
fn a_backwards_l_in_an_empty_rich_text_control_consumes_its_placeholder() {
    let setup = || {
        let mut s = session("alpha beta gamma");
        s.sel = crate::Selection::caret(Pos::body(0, 5));
        s.run("developer.richText", &json!({"tag": "notes"})).unwrap();
        s
    };
    let mut enter = setup();
    let range = enter.doc.control_at(&enter.sel.focus).expect("the rich-text control");
    assert!(range.control.showing_placeholder, "the empty control shows its placeholder");
    let (content_start, content_end) = (range.content_start().off, range.end.off);
    let placeholder = enter.doc.para_at(&Pos::body(0, 0)).expect("the paragraph").text[content_start..content_end].to_owned();
    assert!(!placeholder.is_empty(), "the placeholder has text");
    enter.run("text.newParagraph", &json!({})).unwrap();

    let mut s = setup();
    let map = text_map(&mut s);
    let cell = map.rows[0]
        .cells
        .iter()
        .find(|c| c.pos.off > content_start && c.end < content_end && c.ch.is_alphanumeric())
        .expect("the placeholder's text is mapped");
    let r = cell.rect;
    let x = r.x + r.w / 2.0;
    let mut pts = down(x, r.y - 6.0, r.bottom() + 10.0);
    pts.extend(across(x, x - 26.0, r.bottom() + 10.0).into_iter().skip(1));
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("newLine"), "{out}");
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(!text.contains(&placeholder), "the placeholder is consumed, not left as content: {text:?}");
    assert_eq!(text, enter.doc.plain_text(StoryRef::Body), "the split leaves the text Enter leaves");
    assert_eq!(s.doc.para_paths(StoryRef::Body).len(), enter.doc.para_paths(StoryRef::Body).len(), "the paragraph splits as Enter splits it");
}

/// Ink to Shape converts an ordinary pen's straight stroke, but the Action Pen's fallback for a
/// stroke that made no gesture is ink, as its result reports.
#[test]
fn an_unrecognised_action_pen_stroke_stays_ink_even_with_ink_to_shape_on() {
    let mut s = session("alpha beta gamma");
    s.run("draw.inkToShape", &json!({"value": true})).unwrap();
    assert!(s.view.draw.ink_to_shape, "Ink to Shape is on");
    let straight = [[80.0, 400.0], [300.0, 410.0]];
    // An ordinary pen's stroke in blank space becomes a shape…
    let ordinary = s.run("draw.stroke", &json!({"page": 0, "points": straight})).unwrap();
    assert!(ordinary["shape"].is_string(), "Ink to Shape converted the pen's stroke: {ordinary}");
    s.run("edit.undo", &json!({})).unwrap();
    // …but the Action Pen's unrecognised stroke stays the ink it says it is.
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": straight})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    assert_eq!(super::ink(&s).len(), 1, "the stroke is ink, not a converted shape");
}

/// A recorded Action Pen stroke keeps the ink it was drawn as: replayed through a macro after
/// text has moved under its page points, it still draws ink and never becomes a cross-out.
#[test]
fn a_replayed_ink_stroke_stays_ink_after_text_moves_under_its_points() {
    let mut s = session_at_size("alpha", 16.0);
    let map = text_map(&mut s);
    let first = map.rows.first().expect("the first line");
    let first_rect = first.cells[0].rect;
    let last_rect = first.cells.last().expect("the word's cells").rect;
    let y = first_rect.y + first_rect.h / 2.0;
    let x0 = last_rect.right() + 60.0;
    let pts = across(x0, x0 + 60.0, y);
    assert!(x0 + 60.0 < map.w, "the stroke fits on the page");
    let layout = s.layout();
    let gesture = action_pen::preview(&s, &layout, 0, &pts).map_or("ink", |g| g.name());
    assert_eq!(gesture, "ink", "the stroke starts over no text");
    let rev = s.rev();
    s.run("tools.recordMacro", &json!({"name": "pen"})).unwrap();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts, "gesture": gesture, "rev": rev})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    s.run("tools.recordMacro", &json!({})).unwrap();
    assert_eq!(super::ink(&s).len(), 1, "the recorded stroke drew ink");
    // Typed text now runs under the saved page points; the ink stroke stays on the page.
    let typed = "a".repeat(160);
    s.run("text.insert", &json!({"text": typed})).unwrap();
    let after = format!("{typed}alpha");
    assert_eq!(s.doc.plain_text(StoryRef::Body), after);
    let out = s.run("tools.macros", &json!({"run": "pen"})).unwrap();
    assert_eq!(out["ran"], json!("pen"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), after, "the replayed ink stroke deletes nothing");
    assert_eq!(super::ink(&s).len(), 2, "it draws a second ink stroke");
}

/// A direct engine Action Pen call without a recorded classification is recorded as the ink it
/// drew: macro playback still draws ink after text moves under its points.
#[test]
fn a_macro_records_a_direct_stroke_as_the_ink_it_drew() {
    let mut s = session_at_size("alpha", 16.0);
    let map = text_map(&mut s);
    let first = map.rows.first().expect("the first line");
    let first_rect = first.cells[0].rect;
    let last_rect = first.cells.last().expect("the word's cells").rect;
    let y = first_rect.y + first_rect.h / 2.0;
    let x0 = last_rect.right() + 60.0;
    let pts = across(x0, x0 + 60.0, y);
    assert!(x0 + 60.0 < map.w, "the stroke fits on the page");
    let layout = s.layout();
    assert!(action_pen::preview(&s, &layout, 0, &pts).is_none(), "the stroke starts over no text");
    s.run("tools.recordMacro", &json!({"name": "pen"})).unwrap();
    // A null `gesture` is an unclassified direct call, exactly as an omitted one is.
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts, "gesture": null})).unwrap();
    assert_eq!(out["gesture"], json!("ink"), "{out}");
    s.run("tools.recordMacro", &json!({})).unwrap();
    let listed = s.run("tools.macros", &json!({})).unwrap();
    assert_eq!(listed["pen"][0]["params"]["gesture"], json!("ink"), "the engine recorded the classification it ran: {listed}");
    assert_eq!(super::ink(&s).len(), 1, "the recorded stroke drew ink");
    let typed = "a".repeat(160);
    s.run("text.insert", &json!({"text": typed})).unwrap();
    let after = format!("{typed}alpha");
    assert_eq!(s.doc.plain_text(StoryRef::Body), after);
    let out = s.run("tools.macros", &json!({"run": "pen"})).unwrap();
    assert_eq!(out["ran"], json!("pen"), "{out}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), after, "the replayed ink stroke deletes nothing");
    assert_eq!(super::ink(&s).len(), 2, "it draws a second ink stroke");
}

/// A direct engine Action Pen gesture is recorded with its classification, target, document and
/// revision, so macro playback after the document changes fails instead of reclassifying it.
#[test]
fn a_macro_records_a_direct_gesture_with_its_binding() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let (rev, document) = (s.rev(), s.document_id());
    s.run("tools.recordMacro", &json!({"name": "cross"})).unwrap();
    let out = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    s.run("tools.recordMacro", &json!({})).unwrap();
    let listed = s.run("tools.macros", &json!({})).unwrap();
    let step = &listed["cross"][0]["params"];
    assert_eq!(step["gesture"], json!("delete"), "{step}");
    assert_eq!(step["rev"], json!(rev), "{step}");
    assert_eq!(step["document"], json!(document), "{step}");
    assert!(step["target"]["delete"].is_array(), "{step}");
    s.run("document.setText", &json!({"text": "different words here"})).unwrap();
    let err = s.run("tools.macros", &json!({"run": "cross"})).unwrap_err();
    assert!(format!("{err}").contains("recorded Action Pen stroke"), "{err}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "different words here", "the recorded gesture does not reclassify over moved text");
}

/// A failed direct Action Pen stroke publishes no replay state: it adds no macro step and leaves
/// Repeat on the previous command, so a page missing now cannot become an edit on playback.
#[test]
fn a_failed_action_pen_stroke_publishes_no_replay_step() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let previous = s.last_command.clone();
    assert!(previous.is_some(), "document.setText is Repeat's command before the stroke");
    s.run("tools.recordMacro", &json!({"name": "pen"})).unwrap();
    let err = s.run("draw.actionPenStroke", &json!({"page": 99, "points": pts})).unwrap_err();
    assert!(format!("{err}").contains("no page 99"), "{err}");
    let out = s.run("tools.recordMacro", &json!({})).unwrap();
    assert_eq!(out["steps"], json!(0), "the failed stroke is not recorded: {out}");
    assert_eq!(s.last_command, previous, "the failed stroke does not become Repeat's command");
    let listed = s.run("tools.macros", &json!({})).unwrap();
    assert_eq!(listed["pen"], json!([]), "{listed}");
}

/// A refused Action Pen gesture (New Line inside a one-line content control) publishes no replay
/// state either.
#[test]
fn a_refused_action_pen_stroke_publishes_no_replay_step() {
    let mut s = session("alpha beta gamma");
    s.run("select.text", &json!({"text": "alpha"})).unwrap();
    s.run("developer.plainText", &json!({"tag": "name"})).unwrap();
    let map = text_map(&mut s);
    let r = map.rows[0].cells.iter().find(|c| c.ch == 'l').expect("the control's text is mapped").rect;
    let x = r.x + r.w / 2.0;
    let mut pts = down(x, r.y - 6.0, r.bottom() + 10.0);
    pts.extend(across(x, x - 26.0, r.bottom() + 10.0).into_iter().skip(1));
    let previous = s.last_command.clone();
    s.run("tools.recordMacro", &json!({"name": "break"})).unwrap();
    let err = s.run("draw.actionPenStroke", &json!({"page": 0, "points": pts})).unwrap_err();
    assert!(format!("{err}").contains("no paragraph breaks"), "{err}");
    let out = s.run("tools.recordMacro", &json!({})).unwrap();
    assert_eq!(out["steps"], json!(0), "the refused stroke is not recorded: {out}");
    assert_eq!(s.last_command, previous, "the refused stroke does not become Repeat's command");
    let listed = s.run("tools.macros", &json!({})).unwrap();
    assert_eq!(listed["break"], json!([]), "{listed}");
}

/// The params a canvas release records for a gesture: its classification, target, document and
/// revision. Returns the params and the gesture's name.
fn recorded_stroke(s: &mut Session, pts: &[[f32; 2]]) -> (serde_json::Value, &'static str) {
    let layout = s.layout();
    let g = action_pen::preview(s, &layout, 0, pts).expect("a gesture");
    let params = json!({
        "page": 0,
        "points": pts,
        "gesture": g.name(),
        "rev": s.rev(),
        "document": s.document_id(),
        "target": g.target_json(),
    });
    (params, g.name())
}

/// A recorded Action Pen gesture is bound to the revision it was drawn on: replayed after the
/// document changed, it fails and macro playback stops before a later step runs.
#[test]
fn a_replayed_gesture_fails_after_the_document_changed() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let (params, name) = recorded_stroke(&mut s, &pts);
    assert_eq!(name, "delete", "the stroke crosses the word");
    let before = s.doc.plain_text(StoryRef::Body);
    let out = s.run("draw.actionPenStroke", &params).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), before);
    s.run(
        "tools.macros",
        &json!({"define": {"name": "cross", "steps": [
            {"command": "draw.actionPenStroke", "params": params},
            {"command": "text.insert", "params": {"text": "Z"}},
        ]}}),
    )
    .unwrap();
    s.run("document.setText", &json!({"text": "different words here"})).unwrap();
    let err = s.run("tools.macros", &json!({"run": "cross"})).unwrap_err();
    assert!(format!("{err}").contains("recorded Action Pen stroke"), "{err}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "different words here", "the stale gesture edits nothing and stops the next step");
    assert!(super::ink(&s).is_empty(), "a refused gesture adds no ink");
}

/// A stale gesture stops the macro after the steps before it ran; the error names the step and
/// the steps that stay applied, so a retry does not repeat the committed prefix blindly.
#[test]
fn a_macro_reports_the_steps_applied_before_a_stale_gesture_stopped_it() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let (params, name) = recorded_stroke(&mut s, &pts);
    assert_eq!(name, "delete");
    s.run(
        "tools.macros",
        &json!({"define": {"name": "mixed", "steps": [
            {"command": "text.insert", "params": {"text": "Z"}},
            {"command": "draw.actionPenStroke", "params": params},
            {"command": "text.insert", "params": {"text": "Q"}},
        ]}}),
    )
    .unwrap();
    let err = s.run("tools.macros", &json!({"run": "mixed"})).unwrap_err();
    let msg = format!("{err}");
    assert!(msg.contains("recorded Action Pen stroke"), "{msg}");
    assert!(msg.contains("macro `mixed` stopped at step 2 of 3"), "{msg}");
    assert!(msg.contains("earlier steps may remain applied"), "{msg}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Zalpha beta gamma", "the same-document prefix stays applied and the suffix does not run");
}

/// A recorded gesture does not replay in another document that happens to have the same revision.
#[test]
fn a_recorded_gesture_does_not_replay_in_another_document_at_the_same_revision() {
    let mut a = session("alpha beta gamma");
    let mut b = session("alpha beta gamma");
    assert_eq!(a.rev(), b.rev(), "both documents are at the same revision");
    assert_ne!(a.document_id(), b.document_id(), "the documents are distinct");
    let r = word_box(&text_map(&mut a), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let (params, name) = recorded_stroke(&mut a, &pts);
    assert_eq!(name, "delete");
    let out = a.run("draw.actionPenStroke", &params).unwrap();
    assert_eq!(out["gesture"], json!("delete"), "{out}");
    let err = b.run("draw.actionPenStroke", &params).unwrap_err();
    assert!(format!("{err}").contains("recorded Action Pen stroke"), "{err}");
    assert_eq!(b.doc.plain_text(StoryRef::Body), "alpha beta gamma", "the gesture does not edit the other document");
}

/// A recorded gesture replays only against the exact target range it was drawn on.
#[test]
fn a_recorded_gesture_requires_its_original_target() {
    let mut s = session("alpha beta gamma");
    let map = text_map(&mut s);
    let r = word_box(&map, 0, 5);
    let other = word_box(&map, 6, 10);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let other_pts = across(other.x, other.right(), other.y + other.h / 2.0);
    let (mut params, name) = recorded_stroke(&mut s, &pts);
    assert_eq!(name, "delete");
    let layout = s.layout();
    let other = action_pen::preview(&s, &layout, 0, &other_pts).expect("a gesture on the second word");
    params["target"] = other.target_json();
    let err = s.run("draw.actionPenStroke", &params).unwrap_err();
    assert!(format!("{err}").contains("recorded Action Pen stroke"), "{err}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "alpha beta gamma", "a target mismatch edits nothing");
}

/// The text map keeps at most one line's 600 cells: a line cut short records that it is
/// incomplete, so a hit over its omitted text meets nothing instead of resolving to a kept caret.
#[test]
fn a_long_line_truncated_by_the_row_cell_budget_rejects_hits_in_its_omitted_text() {
    let mut s = session_at_size(&"a".repeat(700), 1.0);
    let map = text_map(&mut s);
    let row = map.rows.first().expect("a line");
    assert_eq!(row.cells.len(), 600, "the line keeps MAX_ROW_CELLS");
    assert!(row.truncated, "the omitted text is recorded as truncated");
    let last = row.cells.last().expect("cells").rect;
    let y = last.y + last.h / 2.0;
    assert!(map.hit(last.right() - 1.0, y).is_some(), "a hit on mapped text still resolves");
    assert!(row.right > last.right() + 16.0, "the line continues past the kept cells: {row:?}");
    assert_eq!(map.hit((last.right() + row.right) / 2.0, y), None, "a hit over the omitted text meets nothing");
}

/// The page's total cell budget also marks the row it cuts short incomplete.
#[test]
fn the_page_cell_budget_marks_the_cut_row_incomplete() {
    let paragraphs = vec!["a".repeat(700); 7];
    let mut s = paragraphs_at_size(&paragraphs, 1.0);
    let map = text_map(&mut s);
    let total: usize = map.rows.iter().map(|r| r.cells.len()).sum();
    assert_eq!(total, 4_000, "the page keeps MAX_CELLS");
    let cut = map.rows.iter().find(|r| r.truncated && r.cells.len() < 600).expect("a row cut mid-line by the page budget");
    assert_eq!(cut.cells.len(), 400, "the last row keeps only the remaining budget");
    let last = cut.cells.last().expect("cells").rect;
    let y = last.y + last.h / 2.0;
    assert_eq!(map.hit((last.right() + cut.right) / 2.0, y), None, "a hit over the omitted text meets nothing");
}

/// A stale recorded gesture fails as stale even when its saved page no longer exists; live
/// strokes and recorded ink keep the normal page validation.
#[test]
fn a_stale_recorded_gesture_fails_before_its_saved_page_is_resolved() {
    let mut s = session("alpha beta gamma");
    let r = word_box(&text_map(&mut s), 0, 5);
    let pts = across(r.x, r.right(), r.y + r.h / 2.0);
    let (mut params, name) = recorded_stroke(&mut s, &pts);
    assert_eq!(name, "delete");
    params["page"] = json!(99);
    let err = s.run("draw.actionPenStroke", &params).unwrap_err();
    assert!(format!("{err}").contains("recorded Action Pen stroke"), "a stale gesture is not a page error: {err}");
    let live = s.run("draw.actionPenStroke", &json!({"page": 99, "points": pts})).unwrap_err();
    assert!(format!("{live}").contains("no page 99"), "{live}");
    params["gesture"] = json!("ink");
    let ink = s.run("draw.actionPenStroke", &params).unwrap_err();
    assert!(format!("{ink}").contains("no page 99"), "{ink}");
}
