use serde_json::json;
use wordcraft_doc::Document;
use wordcraft_layout::display::{DisplayOptions, Draw, page_display};

use crate::Session;

/// What the first page draws with the session's Track Changes Options.
fn draws(s: &mut Session) -> (Vec<Draw>, f32) {
    let l = s.layout();
    let page = &l.pages[0];
    let opts = DisplayOptions { revisions: s.prefs.markup.clone(), ..Default::default() };
    (page_display(&s.doc, page, &opts), page.body.x)
}

fn glyph_colors(d: &[Draw]) -> Vec<(wordcraft_doc::Rgb, bool)> {
    d.iter().filter_map(|x| if let Draw::Glyphs { color, synth_bold, .. } = x { Some((*color, *synth_bold)) } else { None }).collect()
}

fn lines(d: &[Draw]) -> Vec<(f32, f32, f32, f32)> {
    d.iter().filter_map(|x| if let Draw::Line { x0, y0, x1, y1, .. } = x { Some((*x0, *y0, *x1, *y1)) } else { None }).collect()
}

/// #328: Track Changes Options change how an insertion and a deletion are drawn, the bar
/// beside changed lines, and whether deletions take room.
#[test]
fn tracking_options_change_how_revisions_are_drawn() {
    let mut s = Session::new(Document::new());
    // No proofing squiggles among the lines.
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "keep gone"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "new "})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 9}, "focus": {"block": 0, "off": 13}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();

    // Defaults: underlined insertion and struck deletion in the author's colour, a bar left of
    // the text.
    let (d, body_x) = draws(&mut s);
    let bars: Vec<_> = lines(&d).into_iter().filter(|(x0, _, x1, _)| x0 == x1 && *x0 < body_x).collect();
    assert_eq!(bars.len(), 1, "one changed line, one bar in the left margin");
    let horizontal = lines(&d).into_iter().filter(|(_, y0, _, y1)| y0 == y1).count();
    assert_eq!(horizontal, 2, "an underline and a strikethrough: {:?}", lines(&d));
    let author = glyph_colors(&d).iter().filter(|(c, _)| *c != wordcraft_doc::Rgb::BLACK).count();
    assert!(author >= 2, "insertion and deletion in the author's colour");

    // Bold, fixed-colour insertions; hidden deletions; no bars.
    let r = s
        .run(
            "review.trackingOptions",
            &json!({"insertMark": "bold", "insertColor": "00AA00", "deleteMark": "hidden", "changedLines": "none", "balloons": "inline"}),
        )
        .unwrap();
    assert_eq!((r["insertMark"].as_str(), r["deleteColor"].as_str(), r["balloons"].as_str()), (Some("bold"), Some("byAuthor"), Some("inline")));
    let (d, _) = draws(&mut s);
    assert!(lines(&d).is_empty(), "no underline, no strikethrough, no bar: {:?}", lines(&d));
    assert!(glyph_colors(&d).contains(&(wordcraft_doc::Rgb(0, 0xAA, 0), true)), "a bold green insertion");
    let text: String = d.iter().filter_map(|x| if let Draw::Glyphs { text, .. } = x { Some(text.as_str()) } else { None }).collect();
    assert!(!text.contains("gone"), "the deletion takes no room: {text:?}");

    // Unknown choices are refused; reading changes nothing.
    assert!(s.run("review.trackingOptions", &json!({"deleteMark": "sparkles"})).is_err());
    assert_eq!(s.run("review.trackingOptions", &json!({})).unwrap()["insertColor"], "00AA00");
}

/// #1055: comments show in the margin as in Word unless the option says otherwise.
#[test]
fn comment_display_defaults_to_margin_and_is_validated() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    assert_eq!(s.run("review.trackingOptions", &json!({})).unwrap()["commentDisplay"], "margin");
    assert_eq!(s.run("review.trackingOptions", &json!({"commentDisplay": "selected"})).unwrap()["commentDisplay"], "selected");
    assert_eq!(s.run("review.trackingOptions", &json!({})).unwrap()["commentDisplay"], "selected");
    assert!(s.run("review.trackingOptions", &json!({"commentDisplay": "never"})).is_err());
    assert_eq!(s.run("review.trackingOptions", &json!({"commentDisplay": "margin"})).unwrap()["commentDisplay"], "margin");
}

/// Gap #5 (Track Changes Options › Moves): moved text is drawn with the Moved from / Moved
/// to marks and colours, by default green with a double strikethrough where it was and a
/// double underline where it went.
#[test]
fn move_marks_and_colours_change_how_moved_text_is_drawn() {
    use wordcraft_doc::Rgb;
    use wordcraft_layout::display::{MOVE_COLOR, Stroke};
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    // Horizontal lines (underlines, strikethroughs) with their colour and stroke.
    let strokes = |d: &[Draw]| -> Vec<(Rgb, Stroke)> {
        d.iter()
            .filter_map(|x| if let Draw::Line { y0, y1, color, stroke, .. } = x { (y0 == y1).then_some((*color, *stroke)) } else { None })
            .collect()
    };

    let r = s.run("review.trackingOptions", &json!({})).unwrap();
    assert_eq!(
        (r["moveFromMark"].as_str(), r["moveFromColor"].as_str(), r["moveToMark"].as_str(), r["moveToColor"].as_str()),
        (Some("doubleStrikethrough"), Some(MOVE_COLOR.hex().as_str()), Some("doubleUnderline"), Some(MOVE_COLOR.hex().as_str())),
    );
    let (d, _) = draws(&mut s);
    let st = strokes(&d);
    assert_eq!(st.iter().filter(|(c, k)| *c == MOVE_COLOR && *k == Stroke::Double).count(), 2, "green double underline and strikethrough: {st:?}");
    assert!(glyph_colors(&d).contains(&(MOVE_COLOR, false)));

    // Red single strikethrough where it was; bold blue where it went.
    let r = s
        .run(
            "review.trackingOptions",
            &json!({"moveFromMark": "strikethrough", "moveFromColor": "FF0000", "moveToMark": "bold", "moveToColor": "0000FF"}),
        )
        .unwrap();
    assert_eq!((r["moveFromMark"].as_str(), r["moveToColor"].as_str()), (Some("strikethrough"), Some("0000FF")));
    let (d, _) = draws(&mut s);
    let st = strokes(&d);
    assert_eq!(st, vec![(Rgb(0xFF, 0, 0), Stroke::Solid)], "only a red strikethrough is left");
    let g = glyph_colors(&d);
    assert!(g.contains(&(Rgb(0, 0, 0xFF), true)) && g.contains(&(Rgb(0xFF, 0, 0), false)), "{g:?}");
    assert!(!g.iter().any(|(c, _)| *c == MOVE_COLOR), "{g:?}");

    // By author: the insertion and deletion colour of the author.
    s.run("review.trackingOptions", &json!({"moveToColor": "byAuthor"})).unwrap();
    let (d, _) = draws(&mut s);
    let author = wordcraft_layout::display::revision_color(0);
    assert!(glyph_colors(&d).contains(&(author, true)), "{:?}", glyph_colors(&d));

    // Unknown choices are refused.
    assert!(s.run("review.trackingOptions", &json!({"moveToMark": "sparkles"})).is_err());
    assert!(s.run("review.trackingOptions", &json!({"moveFromColor": "green"})).is_err());
}

/// Three paragraphs; with Track Changes on, the second cut and pasted before the first, then
/// the Track Changes Options `opts` applied.
fn moved_with(opts: serde_json::Value) -> Session {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    s.run("review.trackingOptions", &opts).unwrap();
    s
}

/// The caret at body paragraph `block`, offset `off`: (x, top).
fn caret_at(s: &mut Session, block: usize, off: usize) -> (f32, f32) {
    let c = s.layout().caret(&wordcraft_doc::Pos::body(block, off)).unwrap();
    (c.x, c.top)
}

/// Review of gap #5: Moved from = Hidden takes the moved-away paragraph out of the layout,
/// as Hidden does for deletions: the text below closes up as if the move were accepted, the
/// caret can't land inside it, and nothing of it is drawn, not even its ¶.
#[test]
fn hidden_moved_from_text_takes_no_room() {
    let mut accepted = moved_with(json!({}));
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let third_accepted = caret_at(&mut accepted, 2, 0).1;

    let mut s = moved_with(json!({"moveFromMark": "hidden"}));
    assert_eq!(s.doc.body.len(), 4, "the moved-away paragraph is still in the document");
    assert!((caret_at(&mut s, 3, 0).1 - third_accepted).abs() < 0.01, "no blank line where it was");
    // Inside it is the same place as its start and as the paragraph after it.
    assert_eq!(caret_at(&mut s, 2, 5), caret_at(&mut s, 2, 0));
    assert_eq!(caret_at(&mut s, 2, 0), caret_at(&mut s, 3, 0));
    let (d, _) = draws(&mut s);
    assert_eq!(glyph_text(&d).matches("Second").count(), 1, "{:?}", glyph_text(&d));
    // Formatting marks shown: one ¶ per visible paragraph.
    let l = s.layout();
    let opts = DisplayOptions { marks: true, revisions: s.prefs.markup.clone(), ..Default::default() };
    let d = page_display(&s.doc, &l.pages[0], &opts);
    assert_eq!(d.iter().filter(|x| matches!(x, Draw::Mark { ch: '¶', .. })).count(), 3);
}

/// Each "Second" run drawn, in page order (the moved-to paragraph first, then the moved-from
/// one): (colour, bold, italic).
fn seconds(d: &[Draw]) -> Vec<(wordcraft_doc::Rgb, bool, bool)> {
    d.iter()
        .filter_map(|x| match x {
            Draw::Glyphs { text, color, synth_bold, synth_italic, .. } if text.starts_with("Second") => Some((*color, *synth_bold, *synth_italic)),
            _ => None,
        })
        .collect()
}

/// Horizontal lines (underlines and strikethroughs): their strokes.
fn h_strokes(d: &[Draw]) -> Vec<wordcraft_layout::display::Stroke> {
    d.iter().filter_map(|x| if let Draw::Line { y0, y1, stroke, .. } = x { (y0 == y1).then_some(*stroke) } else { None }).collect()
}

/// Change bars: vertical lines left of the body.
fn bars(d: &[Draw], body_x: f32) -> usize {
    lines(d).into_iter().filter(|(x0, _, x1, _)| x0 == x1 && *x0 < body_x).count()
}

/// Gap #5, Word for Mac 16.113.4 (2026-10-15): Moved to = (none) draws the moved text as
/// plain text, no mark and no colour, although the colour stays set; the change bar stays.
#[test]
fn moved_to_none_is_plain_text_with_its_change_bar() {
    use wordcraft_layout::display::{MOVE_COLOR, Stroke};
    let mut s = moved_with(json!({}));
    let (d, body_x) = draws(&mut s);
    let default_bars = bars(&d, body_x);
    assert!(default_bars > 0);
    let mut s = moved_with(json!({"moveToMark": "none"}));
    assert_eq!(s.run("review.trackingOptions", &json!({})).unwrap()["moveToColor"], MOVE_COLOR.hex());
    let (d, body_x) = draws(&mut s);
    let sec = seconds(&d);
    assert_eq!(sec.first().map(|c| c.0), Some(wordcraft_doc::Rgb::BLACK), "{sec:?}");
    assert_eq!(sec.get(1).map(|c| c.0), Some(MOVE_COLOR), "the moved-from end keeps its colour");
    assert_eq!(h_strokes(&d), vec![Stroke::Double], "only the moved-from strikethrough");
    assert_eq!(bars(&d, body_x), default_bars, "the change bars stay");
}

/// Gap #5, Word for Mac 16.113.4: Deletions and Moved from offer (none), Bold, Italic and
/// Double underline too. Moved from (none) is plain text, as Moved to (none); an ordinary
/// deletion marked (none) keeps its colour.
#[test]
fn deletion_marks_none_bold_italic_and_double_underline() {
    use wordcraft_layout::display::{MOVE_COLOR, Stroke};
    let plain = json!({"moveToMark": "none", "moveToColor": "byAuthor"});
    let with = |extra: serde_json::Value| {
        let mut o = plain.clone();
        o.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        moved_with(o)
    };
    let mut s = with(json!({"moveFromMark": "none"}));
    let (d, _) = draws(&mut s);
    assert_eq!(seconds(&d).get(1).map(|c| c.0), Some(wordcraft_doc::Rgb::BLACK), "{:?}", seconds(&d));
    assert!(h_strokes(&d).is_empty(), "{:?}", h_strokes(&d));
    let mut s = with(json!({"moveFromMark": "bold"}));
    let (d, _) = draws(&mut s);
    assert_eq!(seconds(&d).get(1), Some(&(MOVE_COLOR, true, false)));
    assert!(h_strokes(&d).is_empty());
    let mut s = with(json!({"moveFromMark": "italic"}));
    let (d, _) = draws(&mut s);
    assert_eq!(seconds(&d).get(1), Some(&(MOVE_COLOR, false, true)));
    let mut s = with(json!({"moveFromMark": "doubleUnderline"}));
    let (d, _) = draws(&mut s);
    assert_eq!(h_strokes(&d), vec![Stroke::Double]);
    let r = s.run("review.trackingOptions", &json!({"deleteMark": "none"})).unwrap();
    assert_eq!((r["deleteMark"].as_str(), r["moveFromMark"].as_str()), (Some("none"), Some("doubleUnderline")));

    // An ordinary deletion marked (none): no line, the author's colour.
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "keep gone"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 5}, "focus": {"block": 0, "off": 9}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    s.run("review.trackingOptions", &json!({"deleteMark": "none"})).unwrap();
    let (d, _) = draws(&mut s);
    assert!(h_strokes(&d).is_empty());
    let gone = d.iter().find_map(|x| if let Draw::Glyphs { text, color, .. } = x { text.contains("gone").then_some(*color) } else { None });
    assert_eq!(gone, Some(wordcraft_layout::display::revision_color(0)));
}

/// Review of gap #5: Deletions = Hidden hides deletions, not moved-away text, which follows
/// Moved from (left at its default: shown, green, double strikethrough) and keeps its room,
/// as in Word for Mac 16.113.4 (user-checked 2026-10-15).
#[test]
fn hidden_deletions_leave_moved_from_text_shown() {
    use wordcraft_layout::display::{MOVE_COLOR, Stroke};
    let mut accepted = moved_with(json!({}));
    accepted.run("review.acceptAll", &json!({})).unwrap();
    let third_accepted = caret_at(&mut accepted, 2, 0).1;
    let mut s = moved_with(json!({"deleteMark": "hidden"}));
    assert!(caret_at(&mut s, 3, 0).1 > third_accepted + 1.0, "the moved-away paragraph keeps its line");
    let (d, _) = draws(&mut s);
    assert_eq!(glyph_text(&d).matches("Second").count(), 2, "{:?}", glyph_text(&d));
    let struck = d.iter().any(|x| matches!(x, Draw::Line { color, stroke: Stroke::Double, y0, y1, .. } if *color == MOVE_COLOR && y0 == y1));
    assert!(struck, "green double lines");
}

/// Gap #5: Track moves is a document setting (`w:doNotTrackMoves`): turning it off is one
/// undo step, and setting it to what it is adds none.
#[test]
fn track_moves_is_a_document_setting_with_one_undo_step() {
    let mut s = Session::new(Document::new());
    assert_eq!(s.run("review.trackingOptions", &json!({})).unwrap()["trackMoves"], true);
    assert!(s.doc.settings.track_moves);
    assert!(!s.can_undo());
    assert_eq!(s.run("review.trackingOptions", &json!({"trackMoves": true})).unwrap()["trackMoves"], true);
    assert!(!s.can_undo(), "no change, no undo step");
    assert_eq!(s.run("review.trackingOptions", &json!({"trackMoves": false})).unwrap()["trackMoves"], false);
    assert!(!s.doc.settings.track_moves && s.dirty);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc.settings.track_moves);
    assert!(!s.can_undo());
    // A refused parameter changes nothing.
    assert!(s.run("review.trackingOptions", &json!({"trackMoves": false, "moveToMark": "sparkles"})).is_err());
    assert!(s.doc.settings.track_moves);
    // Documents saved before the setting existed keep tracking moves.
    let old: wordcraft_doc::Settings = serde_json::from_value(json!({"trackChanges": true})).unwrap();
    assert!(old.track_moves);
}

/// #1055: the caret's own comment is the one whose range holds it, not any in its paragraph.
#[test]
fn comment_range_at_caret_needs_the_caret_inside_the_range() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("one two three"));
    s.run("select.text", &json!({"text": "two"})).unwrap();
    let id = s.run("review.newComment", &json!({"text": "note"})).unwrap()["id"].as_u64().unwrap() as u32;
    s.run("select.text", &json!({"text": "two"})).unwrap();
    s.run("caret.left", &json!({})).unwrap();
    assert_eq!(super::comment_range_at_caret(&s), Some(id), "inside the commented text");
    s.run("select.text", &json!({"text": "three"})).unwrap();
    assert_eq!(super::comment_range_at_caret(&s), None, "elsewhere in the paragraph");
    assert_eq!(super::comments::comment_at_caret(&s), Some(id), "the older lookup still falls back to the paragraph's comment");
}

fn glyph_text(d: &[Draw]) -> String {
    d.iter().filter_map(|x| if let Draw::Glyphs { text, .. } = x { Some(text.as_str()) } else { None }).collect()
}

/// Show revisions in balloons: a tracked deletion leaves the text for a balloon at its place
/// and keeps its change bar; it comes back inline in the other modes and wherever no balloons
/// are shown (here the Comments pane, which changes the view without a relayout call).
#[test]
fn revisions_in_balloons_take_deletions_out_of_the_text() {
    use super::{DeletionBalloon, deletion_balloons};
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "keep gone stay"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 5}, "focus": {"block": 0, "off": 10}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();

    // The default (only comments and formatting in balloons): struck through inline.
    assert!(!s.revisions_in_balloons());
    let (d, _) = draws(&mut s);
    assert!(glyph_text(&d).contains("gone"), "{:?}", glyph_text(&d));

    s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
    assert!(s.revisions_in_balloons());
    let (d, body_x) = draws(&mut s);
    assert!(!glyph_text(&d).contains("gone"), "the deletion left the text: {:?}", glyph_text(&d));
    let horizontal = lines(&d).into_iter().filter(|(_, y0, _, y1)| y0 == y1).count();
    assert_eq!(horizontal, 0, "no strikethrough left behind: {:?}", lines(&d));
    assert_eq!(lines(&d).into_iter().filter(|(x0, _, x1, _)| x0 == x1 && *x0 < body_x).count(), 1, "the changed line keeps its bar");
    let at = wordcraft_doc::Pos::body(0, 5);
    assert_eq!(deletion_balloons(&s), vec![DeletionBalloon { at: at.clone(), author: "Ana".into(), text: "gone ".into() }]);
    // The balloon's anchor is where the deletion was: between "keep " and "stay".
    let l = s.layout();
    let (anchor, stay) = (l.caret(&at).unwrap().x, l.caret(&wordcraft_doc::Pos::body(0, 10)).unwrap().x);
    assert!((anchor - stay).abs() < 0.01, "the deletion takes no room: {anchor} vs {stay}");

    // No balloons beside the page while the Comments pane lists comments: inline again.
    s.run("view.commentsPane", &json!({"value": true})).unwrap();
    assert!(!s.revisions_in_balloons());
    assert!(glyph_text(&draws(&mut s).0).contains("gone"));
    s.run("view.commentsPane", &json!({"value": false})).unwrap();
    assert!(!glyph_text(&draws(&mut s).0).contains("gone"));
    s.run("review.trackingOptions", &json!({"balloons": "inline"})).unwrap();
    assert!(!s.revisions_in_balloons());
    assert!(glyph_text(&draws(&mut s).0).contains("gone"));
}

/// Deleted text running on across runs, separate deletions and a paragraph mark is one balloon
/// per author; a long deletion shows its start.
#[test]
fn deletion_balloons_join_runs_and_paragraph_marks_and_stay_short() {
    use super::{DELETION_TEXT_CHARS, deletion_balloons};
    let mut s = Session::new(Document::new());
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "one two\nthree four"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    // "two", then the paragraph mark and "three" in a second deletion: one balloon.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 4}, "focus": {"block": 0, "off": 7}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 7}, "focus": {"block": 1, "off": 5}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    // Bo's deletion right after Ana's is a balloon of its own.
    s.author = "Bo".into();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 5}, "focus": {"block": 1, "off": 10}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    let b = deletion_balloons(&s);
    let got: Vec<(&str, &str)> = b.iter().map(|d| (d.author.as_str(), d.text.as_str())).collect();
    assert_eq!(got, vec![("Ana", "two¶three"), ("Bo", " four")]);
    assert_eq!(b[0].at, wordcraft_doc::Pos::body(0, 4));

    // A deletion far longer than a balloon shows: its first characters and an ellipsis.
    let mut s = Session::new(Document::new());
    let long = "word ".repeat(400);
    s.run("document.setText", &json!({"text": long})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    let b = deletion_balloons(&s);
    assert_eq!(b.len(), 1);
    assert_eq!(b[0].text.chars().count(), DELETION_TEXT_CHARS + 1);
    assert!(b[0].text.starts_with("word word") && b[0].text.ends_with('…'));
}

/// #404: the source of a move is a deletion revision with a move name. With revisions in
/// balloons it leaves the text like a deletion but has only its "Moved from" balloon, not a
/// "Deleted: …" one as well; a plain deletion right after it is a balloon of its own.
#[test]
fn a_moves_source_gets_no_deletion_balloon() {
    use super::{DeletionBalloon, deletion_balloons, has_deletions, move_changes};
    use wordcraft_doc::Pos;
    let mut s = Session::new(Document::new());
    s.run("document.setText", &json!({"text": "First one.\nSecond one.\nThird one."})).unwrap();
    s.run("file.setAuthor", &json!({"name": "Ana"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    // The second paragraph, with its mark, cut and pasted before the first: a move.
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"block": 0, "off": 0}})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
    assert!(s.revisions_in_balloons());

    let ends: Vec<(Pos, bool)> = move_changes(&s).into_iter().map(|(at, _, from)| (at, from)).collect();
    assert_eq!(ends, vec![(Pos::body(0, 0), false), (Pos::body(2, 0), true)]);
    assert!(deletion_balloons(&s).is_empty(), "the move's source has its \"Moved from\" balloon only: {:?}", deletion_balloons(&s));
    assert!(!has_deletions(&s.doc), "a move alone needs no deletion balloons");
    assert_eq!(glyph_text(&draws(&mut s).0), "Second one.First one.Third one.", "the moved-away text left the text");

    // "Third " deleted right where the moved-away paragraph ends: not joined to it.
    s.run("select.range", &json!({"anchor": {"block": 3, "off": 0}, "focus": {"block": 3, "off": 6}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    assert!(has_deletions(&s.doc));
    assert_eq!(deletion_balloons(&s), vec![DeletionBalloon { at: Pos::body(3, 0), author: "Ana".into(), text: "Third ".into() }]);
    assert_eq!(move_changes(&s).len(), 2, "the move keeps both its balloons");
}

/// Revisions in balloons take deletions out of the body only, where their balloons are:
/// headers, footers, footnotes, endnotes and text boxes get no balloons, so their deletions
/// stay in the text, struck through, as in the other modes.
#[test]
fn deletions_outside_the_body_stay_inline_when_revisions_go_in_balloons() {
    use super::{DeletionBalloon, deletion_balloons};
    use wordcraft_doc::{Path, Pos, StoryRef};
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "Body zeta keep"})).unwrap();
    let part = |v: serde_json::Value, key: &str| StoryRef::Part(v[key].as_u64().unwrap() as u32);
    let header = part(s.run("insert.header", &json!({"text": "Head alpha"})).unwrap(), "story");
    s.run("insert.closeHeader", &json!({})).unwrap();
    let footer = part(s.run("insert.footer", &json!({"text": "Foot beta"})).unwrap(), "story");
    s.run("insert.closeHeader", &json!({})).unwrap();
    let in_body = json!({"pos": {"block": 0, "off": 4}});
    s.run("caret.set", &in_body).unwrap();
    let footnote = part(s.run("references.footnote", &json!({"text": "Note gamma"})).unwrap(), "id");
    s.run("caret.set", &in_body).unwrap();
    let endnote = part(s.run("references.endnote", &json!({"text": "End delta"})).unwrap(), "id");
    s.run("caret.set", &in_body).unwrap();
    let text_box = part(s.run("insert.textBox", &json!({"text": "Box epsilon"})).unwrap(), "story");

    // With Track Changes on, a word deleted in each story.
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    let words = [(StoryRef::Body, "zeta"), (header, "alpha"), (footer, "beta"), (footnote, "gamma"), (endnote, "delta"), (text_box, "epsilon")];
    for (story, word) in words {
        let at = s.doc.para(story, &Path::top(0)).and_then(|p| p.text.find(word)).unwrap();
        let pos = |off: usize| json!({"story": story, "path": [0], "off": off});
        s.run("select.range", &json!({"anchor": pos(at), "focus": pos(at + word.len())})).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        let p = s.doc.para(story, &Path::top(0)).unwrap();
        assert!(p.run_ranges().any(|(r, c)| c.del.is_some() && p.text.get(r) == Some(word)), "{word} is a tracked deletion");
    }
    let struck = |d: &[Draw]| lines(d).into_iter().filter(|(_, y0, _, y1)| y0 == y1).count();

    // Comments and formatting in balloons: every deletion struck through where it was.
    let (d, _) = draws(&mut s);
    let text = glyph_text(&d);
    for (_, word) in words {
        assert!(text.contains(word), "{word} in {text:?}");
    }
    let all_struck = struck(&d);

    // Revisions in balloons: only the body's deletion leaves the text, for its balloon.
    s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
    assert!(s.revisions_in_balloons());
    let (d, _) = draws(&mut s);
    let text = glyph_text(&d);
    assert!(!text.contains("zeta"), "the body's deletion left the text: {text:?}");
    for (_, word) in &words[1..] {
        assert!(text.contains(word), "{word} stays inline: {text:?}");
    }
    assert_eq!(struck(&d), all_struck - 1, "the other deletions stay struck through");
    // Its balloon is the only one: the notes' and text box's objects sit before "zeta".
    let at = s.doc.para(StoryRef::Body, &Path::top(0)).and_then(|p| p.text.find("zeta")).unwrap();
    assert_eq!(deletion_balloons(&s), vec![DeletionBalloon { at: Pos::body(0, at), author: "Ana".into(), text: "zeta".into() }]);
}

fn assert_revision_arrow_stops(s: &mut Session, story: wordcraft_doc::StoryRef, from: [usize; 2], to: [usize; 2]) {
    use wordcraft_doc::{Path, Pos};

    let pos = |off| Pos::new(story, Path::top(0), off);
    for (key, start, end) in [("Right", from[0], to[0]), ("Left", from[1], to[1])] {
        let cmd = s.registry.by_shortcut(key).unwrap().id;
        for extend in [false, true] {
            s.run("caret.set", &json!({"pos": pos(start)})).unwrap();
            s.run(cmd, &json!({"extend": extend})).unwrap();
            assert_eq!(s.sel.focus, pos(end), "{key}, Shift {extend}, from {start}");
            assert_eq!(s.sel.anchor, pos(if extend { start } else { end }));
        }
    }
}

#[test]
fn horizontal_arrows_follow_revision_balloon_visibility_by_story() {
    use wordcraft_doc::{Path, Pos, StoryRef};

    let mut s = Session::new(Document::from_text("AQRSZ"));
    let id = s.run("insert.header", &json!({"text": "ABCDZ"})).unwrap()["story"].as_u64().unwrap() as u32;
    let header = StoryRef::Part(id);
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    for story in [StoryRef::Body, header] {
        let at = |off| Pos::new(story, Path::top(0), off);
        s.run("select.range", &json!({"anchor": at(1), "focus": at(4)})).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        assert!(s.doc.para_at(&at(1)).unwrap().props_of_char(1).del.is_some());
    }

    s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
    assert!(s.revisions_in_balloons());
    assert_revision_arrow_stops(&mut s, StoryRef::Body, [1, 4], [5, 0]);
    assert_revision_arrow_stops(&mut s, header, [1, 4], [2, 3]);

    s.run("view.commentsPane", &json!({"value": true})).unwrap();
    assert!(!s.revisions_in_balloons());
    assert_revision_arrow_stops(&mut s, StoryRef::Body, [1, 4], [2, 3]);

    s.run("review.trackingOptions", &json!({"balloons": "inline"})).unwrap();
    s.run("view.commentsPane", &json!({"value": false})).unwrap();
    assert_revision_arrow_stops(&mut s, StoryRef::Body, [1, 4], [2, 3]);

    s.run("review.markup", &json!({"value": "noMarkup"})).unwrap();
    for story in [StoryRef::Body, header] {
        assert_revision_arrow_stops(&mut s, story, [1, 4], [5, 0]);
    }
}

#[test]
fn horizontal_arrows_distinguish_hidden_deletions_from_hidden_move_sources() {
    use wordcraft_doc::{Pos, Revision, RevisionKind, StoryRef};

    let mut doc = Document::from_text("AxyuvZuv");
    let deletion = Revision::new(RevisionKind::Delete, "Author", "");
    let source = Revision { move_name: Some("Move1".into()), ..deletion.clone() };
    let destination = Revision { kind: RevisionKind::Insert, ..source.clone() };
    doc.revisions.extend([deletion, source, destination]);
    doc.format_range(&Pos::body(0, 1), &Pos::body(0, 3), &|c| c.del = Some(0)).unwrap();
    doc.format_range(&Pos::body(0, 3), &Pos::body(0, 5), &|c| c.del = Some(1)).unwrap();
    doc.format_range(&Pos::body(0, 6), &Pos::body(0, 8), &|c| c.ins = Some(2)).unwrap();
    let mut s = Session::new(doc);

    for (delete_mark, move_from_mark, expected) in [
        ("strikethrough", "strikethrough", [2, 4]),
        ("hidden", "strikethrough", [4, 4]),
        ("strikethrough", "hidden", [2, 2]),
        ("hidden", "hidden", [6, 0]),
    ] {
        s.run("review.trackingOptions", &json!({"balloons": "inline", "deleteMark": delete_mark, "moveFromMark": move_from_mark})).unwrap();
        assert_revision_arrow_stops(&mut s, StoryRef::Body, [1, 5], expected);
    }
}

#[test]
fn word_moves_follow_layout_visibility_for_balloons_and_hidden_marks() {
    use wordcraft_doc::{Path, Pos, Revision, RevisionKind, StoryRef};

    let mut s = Session::new(Document::from_text("one del two"));
    let id = s.run("insert.header", &json!({"text": "one del two"})).unwrap()["story"].as_u64().unwrap() as u32;
    let header = StoryRef::Part(id);
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    let del_start = "one ".len();
    let two_start = "one del ".len();
    for story in [StoryRef::Body, header] {
        s.run("select.range", &json!({"anchor": Pos::new(story, Path::top(0), del_start), "focus": Pos::new(story, Path::top(0), two_start)}))
            .unwrap();
        s.run("text.delete", &json!({})).unwrap();
    }

    s.run("review.trackingOptions", &json!({"balloons": "revisions"})).unwrap();
    assert!(s.revisions_in_balloons());
    s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    s.run("caret.wordRight", &json!({})).unwrap();
    assert_eq!(s.sel.focus, Pos::body(0, two_start), "Body in balloons skips deleted word on Ctrl+Right");
    s.run("caret.wordLeft", &json!({})).unwrap();
    assert_eq!(s.sel.focus, Pos::body(0, 0), "Body in balloons skips deleted word on Ctrl+Left");

    s.run("caret.set", &json!({"pos": Pos::new(header, Path::top(0), 0)})).unwrap();
    s.run("caret.wordRight", &json!({})).unwrap();
    assert_eq!(s.sel.focus, Pos::new(header, Path::top(0), del_start), "Header inline keeps deleted word stop on Ctrl+Right");

    s.run("view.commentsPane", &json!({"value": true})).unwrap();
    assert!(!s.revisions_in_balloons());
    s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    s.run("caret.wordRight", &json!({})).unwrap();
    assert_eq!(s.sel.focus, Pos::body(0, del_start), "Body stops at deleted word once revisions move inline");

    let mut doc = Document::from_text("one del mov two");
    let deletion = Revision::new(RevisionKind::Delete, "Author", "");
    let source = Revision { move_name: Some("Move1".into()), ..deletion.clone() };
    let destination = Revision { kind: RevisionKind::Insert, ..source.clone() };
    doc.revisions.extend([deletion, source, destination]);
    let mov_start = "one del ".len();
    let end_two_start = "one del mov ".len();
    doc.format_range(&Pos::body(0, del_start), &Pos::body(0, mov_start), &|c| c.del = Some(0)).unwrap();
    doc.format_range(&Pos::body(0, mov_start), &Pos::body(0, end_two_start), &|c| c.del = Some(1)).unwrap();
    doc.format_range(&Pos::body(0, end_two_start), &Pos::body(0, "one del mov two".len()), &|c| c.ins = Some(2)).unwrap();
    let mut s = Session::new(doc);

    for (delete_mark, move_from_mark, right_from, right_to, left_to) in [
        ("strikethrough", "strikethrough", del_start, mov_start, mov_start),
        ("hidden", "strikethrough", 0, mov_start, mov_start),
        ("strikethrough", "hidden", del_start, end_two_start, del_start),
        ("hidden", "hidden", 0, end_two_start, 0),
    ] {
        s.run("review.trackingOptions", &json!({"balloons": "inline", "deleteMark": delete_mark, "moveFromMark": move_from_mark})).unwrap();
        s.run("caret.set", &json!({"pos": Pos::body(0, right_from)})).unwrap();
        s.run("caret.wordRight", &json!({})).unwrap();
        assert_eq!(s.sel.focus, Pos::body(0, right_to), "Ctrl+Right ({delete_mark}, {move_from_mark})");
        s.run("caret.set", &json!({"pos": Pos::body(0, end_two_start)})).unwrap();
        s.run("caret.wordLeft", &json!({})).unwrap();
        assert_eq!(s.sel.focus, Pos::body(0, left_to), "Ctrl+Left ({delete_mark}, {move_from_mark})");
    }
    s.run("review.trackingOptions", &json!({"balloons": "inline", "deleteMark": "hidden", "moveFromMark": "strikethrough"})).unwrap();
    s.run("caret.set", &json!({"pos": Pos::body(0, mov_start)})).unwrap();
    s.run("caret.wordLeft", &json!({})).unwrap();
    assert_eq!(s.sel.focus, Pos::body(0, 0), "Ctrl+Left from mov skips hidden del");
}

fn body_para(s: &Session) -> &wordcraft_doc::Paragraph {
    s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap()
}

/// A comment inside a tracked insertion splits it into several runs; Accept and Reject at the
/// caret resolve the whole insertion, not just the run around the caret.
#[test]
fn accept_and_reject_cover_a_change_split_by_a_comment() {
    for accept in [true, false] {
        let mut s = Session::new(Document::new());
        s.view.proofing = false;
        s.author = "Ana".into();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("text.insert", &json!({"text": "hello world"})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 3}, "focus": {"block": 0, "off": 8}})).unwrap();
        s.run("review.newComment", &json!({"text": "note"})).unwrap();
        assert!(body_para(&s).runs.len() > 3, "the comment anchors split the insertion");
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 1}, "focus": {"block": 0, "off": 1}})).unwrap();
        s.run(if accept { "review.accept" } else { "review.reject" }, &json!({})).unwrap();
        let p = body_para(&s);
        assert!(p.runs.iter().all(|r| r.props.ins.is_none()), "no tracked insertion is left");
        // The comment's anchors are objects in the text; read past them.
        let shown: String = p.text.chars().filter(|c| *c != wordcraft_doc::para::OBJ).collect();
        assert_eq!(shown.contains("hello"), accept, "{:?}", p.text);
    }
}

/// "one two three" with "new " typed at the start, "two " deleted and " end" typed at the end,
/// under Track Changes: three changes.
fn three_changes() -> Session {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "one two three"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "new "})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 8}, "focus": {"block": 0, "off": 12}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " end"})).unwrap();
    s
}

fn change_spans(s: &mut Session) -> Vec<(String, u64, u64)> {
    let list = s.run("review.changes", &json!({})).unwrap();
    list.as_array()
        .unwrap()
        .iter()
        .map(|c| (c["kind"].as_str().unwrap().to_string(), c["start"]["off"].as_u64().unwrap(), c["end"]["off"].as_u64().unwrap()))
        .collect()
}

fn selected(s: &Session) -> (usize, usize) {
    let (a, b) = s.sel.ordered();
    (a.off, b.off)
}

/// Two edits an hour apart in the repeated hour as daylight saving time ends are two changes,
/// though both were made at 01:30 local time: each keeps its UTC time (#6851). Rejecting one at
/// the caret leaves the other pending. Saved as DOCX or Word XML, both are dated 01:30, as Word
/// dates them, with their UTC times beside it (`w16du:dateUtc`), so they reopen as two changes,
/// and a second save writes them as read.
#[test]
fn edits_in_the_repeated_hour_stay_separate_changes() {
    use crate::cmd::{TEST_NOW, TEST_ZONE};
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_NOW.with(|c| c.set(None));
            TEST_ZONE.with(|z| z.set(None));
        }
    }
    let _reset = Reset;
    TEST_ZONE.with(|z| z.set(Some(crate::io_ext::tests::new_york)));

    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Draft."})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    // 1 November 2026, 01:30 EDT (05:30 UTC) and then 01:30 EST (06:30 UTC).
    for (now, text) in [(1_793_511_000, " One"), (1_793_514_600, " Two")] {
        TEST_NOW.with(|c| c.set(Some(now)));
        s.run("text.insert", &json!({"text": text})).unwrap();
    }
    assert_eq!(change_spans(&mut s), [("insert".into(), 6, 10), ("insert".into(), 10, 14)]);
    let utc = ["2026-11-01T05:30:00Z", "2026-11-01T06:30:00Z"];
    let instants = |d: &Document| d.revisions.iter().map(|r| r.instant().to_string()).collect::<Vec<_>>();
    assert_eq!(instants(&s.doc), utc);
    let listed = s.run("review.changes", &json!({})).unwrap();
    assert_eq!(listed.as_array().map(|l| l.iter().map(|c| c["date"].clone()).collect::<Vec<_>>()), Some(vec![json!(utc[0]), json!(utc[1])]));

    let local = |d: &Document| d.revisions.iter().map(|r| r.date.clone()).collect::<Vec<_>>();
    for name in ["repeated.docx", "repeated.xml"] {
        let bytes = crate::io::save_bytes(name, &s.doc).unwrap();
        let read = |bytes: &[u8]| if name.ends_with(".xml") { wordcraft_docx::read_xml(bytes) } else { wordcraft_docx::read(bytes) }.unwrap();
        let written = read(&bytes);
        assert_eq!(local(&written), ["2026-11-01T01:30:00Z"; 2], "{name}");
        assert_eq!(instants(&written), utc, "{name}");

        let mut opened = Session::new(crate::io::open_bytes(name, &bytes).unwrap());
        opened.view.proofing = false;
        assert_eq!(change_spans(&mut opened), [("insert".into(), 6, 10), ("insert".into(), 10, 14)], "{name}");
        // Saved again, the changes are written as read: their local time doesn't move.
        let again = read(&crate::io::save_bytes(name, &opened.doc).unwrap());
        assert_eq!((local(&again), instants(&again)), (local(&written), instants(&written)), "{name}");

        opened.run("caret.set", &json!({"pos": {"block": 0, "off": 12}})).unwrap();
        opened.run("review.reject", &json!({})).unwrap();
        assert_eq!(opened.doc.plain_text(wordcraft_doc::StoryRef::Body), "Draft. One", "{name}");
        assert_eq!(change_spans(&mut opened), [("insert".into(), 6, 10)], "{name}: the earlier insertion is still pending");
    }
    assert_eq!(instants(&s.doc), utc, "saving leaves the session's changes as they were");

    s.run("caret.set", &json!({"pos": {"block": 0, "off": 12}})).unwrap();
    s.run("review.reject", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body), "Draft. One");
    assert_eq!(change_spans(&mut s), [("insert".into(), 6, 10)], "the earlier insertion is still pending");
}

/// A change made at 08:33 UTC at UTC+8 is dated 16:33 in a Word file, as Word dates it, and 08:33
/// UTC in an OpenDocument file, whose `dc:date` is an instant (#6851).
#[test]
fn a_new_change_is_dated_in_utc_in_opendocument() {
    use crate::cmd::{TEST_NOW, TEST_ZONE};
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_NOW.with(|c| c.set(None));
            TEST_ZONE.with(|z| z.set(None));
        }
    }
    let _reset = Reset;
    TEST_ZONE.with(|z| z.set(Some(|_| 8 * 3600)));
    TEST_NOW.with(|c| c.set(Some(1_794_818_004)));

    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Draft."})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " One"})).unwrap();
    let utc = "2026-11-16T08:33:24Z";
    let dates = |d: &Document| d.revisions.iter().map(|r| r.date.clone()).collect::<Vec<_>>();
    for (name, date) in [("new.odt", utc), ("new.fodt", utc), ("new.docx", "2026-11-16T16:33:24Z"), ("new.xml", "2026-11-16T16:33:24Z")] {
        let opened = crate::io::open_bytes(name, &crate::io::save_bytes(name, &s.doc).unwrap()).unwrap();
        assert_eq!(dates(&opened), [date], "{name}");
        assert!(opened.revisions.iter().all(|r| r.instant() == utc), "{name}: {:?}", opened.revisions);
    }
}

/// A tracked change read from a file keeps its `w:date` and `w16du:dateUtc` as read through open
/// and save in another zone (#6851): one without a UTC time (an older Word, another program), whose
/// zone WordCraft doesn't guess, and one written in UTC, where the two are the same.
#[test]
fn a_file_date_is_written_as_read() {
    use crate::cmd::TEST_ZONE;
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_ZONE.with(|z| z.set(None));
        }
    }
    let _reset = Reset;
    TEST_ZONE.with(|z| z.set(Some(|_| 8 * 3600)));

    let date = "2026-11-16T08:33:24Z";
    for utc in [None, Some(date)] {
        let mut doc = Document::from_text("Draft.");
        let mut rev = wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Insert, "Ada", date);
        rev.date_utc = utc.map(String::from);
        doc.revisions.push(rev);
        doc.para_mut(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().mark.ins = Some(0);
        let dates = |d: &Document| d.revisions.iter().map(|r| (r.date.clone(), r.date_utc.clone())).collect::<Vec<_>>();
        let want = vec![(date.to_string(), utc.map(String::from))];
        for name in ["file.docx", "file.xml"] {
            let bytes = crate::io::save_bytes(name, &doc).unwrap();
            let opened = crate::io::open_bytes(name, &bytes).unwrap();
            assert_eq!(dates(&opened), want, "{name} {utc:?}: opened");
            let saved = crate::io::save_bytes(name, &opened).unwrap();
            let again = if name.ends_with(".xml") { wordcraft_docx::read_xml(&saved) } else { wordcraft_docx::read(&saved) }.unwrap();
            assert_eq!(dates(&again), want, "{name} {utc:?}: saved again");
        }
    }
}

/// Accept and Move to Next, Reject and Move to Next: the change at the caret is resolved and
/// the next one is selected; without `next` the caret stays where the change was.
#[test]
fn accept_and_reject_can_move_to_the_next_change() {
    for (cmd, accept) in [("review.accept", true), ("review.reject", false)] {
        let mut s = three_changes();
        let before = change_spans(&mut s);
        assert_eq!(before.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["insert", "delete", "insert"], "{cmd}");
        s.run("caret.docStart", &json!({})).unwrap();
        s.run(cmd, &json!({"next": true})).unwrap();
        let after = change_spans(&mut s);
        assert_eq!(after.len(), 2, "{cmd}: the first insertion is resolved");
        assert_eq!(after[0].0, "delete", "{cmd}");
        let deletion = (after[0].1 as usize, after[0].2 as usize);
        assert_eq!(selected(&s), deletion, "{cmd}: the deletion is selected next");
        assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).starts_with("new "), accept, "{cmd}");

        // Without `next`, the caret stays at the resolved change.
        let mut s = three_changes();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(selected(&s), (0, 0), "{cmd}");
    }
}

#[test]
fn review_shortcut_commands_resolve_and_select_the_next_change_without_parameters() {
    for (command, accept) in [("review.acceptAndNext", true), ("review.rejectAndNext", false)] {
        let mut s = three_changes();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run(command, &serde_json::Value::Null).unwrap();
        let remaining = change_spans(&mut s);
        assert_eq!(remaining.iter().map(|change| change.0.as_str()).collect::<Vec<_>>(), ["delete", "insert"], "{command}");
        let (_, start, end) = remaining[0];
        assert_eq!(selected(&s), (start as usize, end as usize), "{command}: the deletion is selected next");
        assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).starts_with("new "), accept, "{command}");
    }
}

/// With the caret on no change, Accept and Move to Next selects the next change without
/// resolving it, as Accept and Next Change do.
#[test]
fn accept_and_move_to_next_off_a_change_selects_it_unresolved() {
    let mut s = three_changes();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 5}, "focus": {"block": 0, "off": 5}})).unwrap();
    s.run("review.accept", &json!({"next": true})).unwrap();
    let after = change_spans(&mut s);
    assert_eq!(after.len(), 3, "nothing is resolved");
    assert_eq!(selected(&s), (after[1].1 as usize, after[1].2 as usize), "the deletion after the caret is selected");
}

/// Reject and Move to Next on the only text of a centered paragraph: the paragraph's formatting
/// change, now empty at the caret, is selected next, not the insertion after it.
#[test]
fn move_to_next_selects_a_change_left_at_the_caret() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "one\n\nthree"})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
    s.run("para.align", &json!({"value": "center"})).unwrap();
    s.run("text.insert", &json!({"text": "x"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "!"})).unwrap();
    let before = change_spans(&mut s);
    assert_eq!(before.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["format", "insert", "insert"], "{before:?}");
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 1}, "focus": {"block": 1, "off": 1}})).unwrap();
    s.run("review.reject", &json!({"next": true})).unwrap();
    let after = change_spans(&mut s);
    assert_eq!(after.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["format", "insert"], "{after:?}");
    let (a, b) = s.sel.ordered();
    let at = (wordcraft_doc::Path::top(1), 0);
    assert_eq!(((a.path.clone(), a.off), (b.path.clone(), b.off)), (at.clone(), at), "the centering is selected");
}

/// Accept All Changes and Stop Tracking, Reject All Changes and Stop Tracking: every change is
/// resolved and Track Changes is off; plain Accept All and Reject All leave it on.
#[test]
fn accept_and_reject_all_can_stop_tracking() {
    for cmd in ["review.acceptAll", "review.rejectAll"] {
        let mut s = three_changes();
        s.run(cmd, &json!({"stopTracking": true})).unwrap();
        assert!(change_spans(&mut s).is_empty(), "{cmd}");
        assert!(!s.doc.settings.track_changes, "{cmd}: Track Changes is off");
        s.run("edit.undo", &json!({})).unwrap();
        assert!(s.doc.settings.track_changes, "{cmd}: one undo step brings tracking and the changes back");
        assert_eq!(change_spans(&mut s).len(), 3, "{cmd}");

        let mut s = three_changes();
        s.run(cmd, &json!({})).unwrap();
        assert!(change_spans(&mut s).is_empty(), "{cmd}");
        assert!(s.doc.settings.track_changes, "{cmd}: Track Changes stays on");
    }
}

/// "plain words here" with "words" made bold, then 14 pt, and the paragraph centred, under
/// Track Changes by Ana.
fn formatted_while_tracking() -> Session {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.author = "Ana".into();
    s.run("document.setText", &json!({"text": "plain words here"})).unwrap();
    // Untracked formatting is no revision.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 12}, "focus": {"block": 0, "off": 16}})).unwrap();
    s.run("format.italic", &json!({})).unwrap();
    assert!(body_para(&s).runs.iter().all(|r| r.props.fmt_change.is_none()));
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("format.size", &json!({"size": 14})).unwrap();
    s.run("para.alignCenter", &json!({})).unwrap();
    s
}

/// #41: formatting with Track Changes on records the formatting before the author's first
/// change; it's listed in the Reviewing Pane and marked by a bar beside the line.
#[test]
fn formatting_is_tracked_while_tracking_changes() {
    let mut s = formatted_while_tracking();
    let p = body_para(&s);
    let ch = p.props_of_char(6).fmt_change.as_deref().expect("a formatting change on \"words\"");
    assert_eq!((ch.old.bold, ch.old.size), (None, None), "the formatting before the first change is kept");
    let rev = &s.doc.revisions[ch.rev as usize];
    assert_eq!((rev.kind, rev.author.as_str()), (wordcraft_doc::RevisionKind::Format, "Ana"));
    assert!(p.props_of_char(0).fmt_change.is_none() && p.props_of_char(13).fmt_change.is_none());
    assert_eq!(p.props.fmt_change.as_deref().map(|c| c.old.align), Some(None));

    let list = s.run("review.changes", &json!({})).unwrap();
    let desc: Vec<&str> = list.as_array().unwrap().iter().filter(|c| c["kind"] == "format").filter_map(|c| c["description"].as_str()).collect();
    assert_eq!(desc, ["Formatted: Align: center", "Formatted: Bold, Bold cs, Size: 14, Size cs: 14"], "{list:#}");

    let (d, body_x) = draws(&mut s);
    let bars = lines(&d).into_iter().filter(|(x0, _, x1, _)| x0 == x1 && *x0 < body_x).count();
    assert_eq!(bars, 1, "one changed line, one bar");

    // Formatting changed back is no change any more.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
    s.run("format.set", &json!({"props": {"bold": false}})).unwrap();
    s.run("format.size", &json!({"size": 11})).unwrap();
    assert!(body_para(&s).props_of_char(6).fmt_change.is_some(), "explicit Not Bold and 11 pt differ from inherited");
}

/// #41: rejecting restores the formatting before the change; accepting keeps the new
/// formatting and drops the record. Both find formatting changes at the caret too.
#[test]
fn formatting_changes_are_accepted_and_rejected() {
    let mut s = formatted_while_tracking();
    s.run("review.rejectAll", &json!({})).unwrap();
    let p = body_para(&s);
    let c = p.props_of_char(6);
    assert_eq!((c.bold, c.size, c.fmt_change.is_none()), (None, None, true));
    assert_eq!((p.props.align, p.props.fmt_change.is_none()), (None, true));
    assert_eq!(p.props_of_char(13).italic, Some(true), "untracked formatting stays");

    s.run("edit.undo", &json!({})).unwrap();
    // Accept at the caret: just the run's change.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 8}, "focus": {"block": 0, "off": 8}})).unwrap();
    s.run("review.accept", &json!({})).unwrap();
    let p = body_para(&s);
    assert_eq!((p.props_of_char(6).bold, p.props_of_char(6).fmt_change.is_none()), (Some(true), true));
    assert!(p.props.fmt_change.is_some(), "the paragraph's change is still there");
    s.run("review.acceptAll", &json!({})).unwrap();
    let p = body_para(&s);
    assert_eq!((p.props.align, p.props.fmt_change.is_none()), (Some(wordcraft_doc::props::Align::Center), true));
    assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
}

/// Clearing formatting in the Style Inspector keeps pending formatting revisions.
#[test]
fn inspector_clear_keeps_formatting_changes() {
    let mut s = formatted_while_tracking();
    s.run("review.trackChanges", &json!({"value": false})).unwrap();
    s.run("styles.inspectorClear", &json!({"level": "paragraphFormatting"})).unwrap();
    assert!(body_para(&s).props.fmt_change.is_some(), "paragraph formatting change survives");

    let mut s = formatted_while_tracking();
    s.run("review.trackChanges", &json!({"value": false})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 6}, "focus": {"block": 0, "off": 11}})).unwrap();
    s.run("styles.inspectorClear", &json!({"level": "characterFormatting"})).unwrap();
    assert!(body_para(&s).props_of_char(6).fmt_change.is_some(), "character formatting change survives");
}

/// Comment anchors left in any story (the body, headers, footers, notes and text boxes), with
/// the story each sits in.
fn anchors(s: &Session) -> Vec<(wordcraft_doc::StoryRef, u32)> {
    use wordcraft_doc::StoryRef;
    use wordcraft_doc::para::InlineObject;
    let stories = std::iter::once(StoryRef::Body).chain(s.doc.parts.keys().map(|k| StoryRef::Part(*k)));
    let mut ids = Vec::new();
    for story in stories {
        for path in s.doc.para_paths(story) {
            let p = s.doc.para(story, &path).unwrap();
            for o in p.object_offsets() {
                if let Some(InlineObject::CommentStart { id } | InlineObject::CommentEnd { id }) = p.object_at(o) {
                    ids.push((story, *id));
                }
            }
        }
    }
    ids
}

#[test]
fn overlong_comment_edits_preserve_the_original() {
    let mut s = Session::new(Document::from_text("Review"));
    let id = s.run("review.newComment", &json!({"text": "Original"})).unwrap()["id"].as_u64().unwrap() as u32;
    let story = wordcraft_doc::StoryRef::Part(s.doc.comments[&id].part);
    let too_long = "line\n".repeat(10_000);
    assert!(matches!(s.run("review.editComment", &json!({"id": id, "text": too_long})), Err(crate::CmdError::Params(_))));
    assert_eq!(s.doc.plain_text(story), "Original");
    s.run("review.editComment", &json!({"id": id, "text": "First\r\nSecond"})).unwrap();
    assert_eq!(s.doc.plain_text(story), "First\nSecond");
}

/// #1345: deleting a comment anchored in a header removes its anchors there, not just in the
/// body; Undo brings the comment and its anchors back.
#[test]
fn deleting_a_header_comment_removes_its_anchors() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Body text"})).unwrap();
    let hdr = s.run("insert.header", &json!({"text": "Header text"})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("select.all", &json!({})).unwrap();
    let id = s.run("review.newComment", &json!({"text": "in the header"})).unwrap()["id"].as_u64().unwrap() as u32;
    let in_header = vec![(wordcraft_doc::StoryRef::Part(hdr), id); 2];
    assert_eq!(anchors(&s), in_header, "both anchors sit in the header");
    s.run("review.deleteComment", &json!({"id": id})).unwrap();
    assert!(anchors(&s).is_empty(), "no anchor points at the deleted comment");
    assert!(s.doc.comments.is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(anchors(&s), in_header);
    assert!(s.doc.comments.contains_key(&id));
}

/// #1345: deleting a comment deletes the whole thread below it, replies to replies included,
/// with their text parts; Undo restores all of them.
#[test]
fn deleting_a_comment_deletes_replies_to_replies() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "hello world"})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 0, "off": 5}})).unwrap();
    let root = s.run("review.newComment", &json!({"text": "root"})).unwrap()["id"].as_u64().unwrap();
    let reply = s.run("review.reply", &json!({"id": root, "text": "reply"})).unwrap()["id"].as_u64().unwrap();
    let nested = s.run("review.reply", &json!({"id": reply, "text": "reply to reply"})).unwrap()["id"].as_u64().unwrap();
    let parts = |s: &Session| s.doc.comments.values().map(|c| c.part).collect::<Vec<_>>();
    let before = parts(&s);
    let deleted = s.run("review.deleteComment", &json!({"id": root})).unwrap();
    assert_eq!(deleted["deleted"], json!([root, reply, nested]));
    assert!(s.doc.comments.is_empty(), "no reply is left without its parent: {:?}", s.doc.comments);
    assert!(before.iter().all(|p| !s.doc.parts.contains_key(p)), "the comments' text parts are gone");
    assert!(anchors(&s).is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.comments.keys().map(|k| u64::from(*k)).collect::<Vec<_>>(), vec![root, reply, nested]);
    assert_eq!(parts(&s), before);
    assert_eq!(anchors(&s).len(), 2);
}

/// Resolving from the root, the caret or a nested reply changes the whole discussion in one
/// undo step. Reopening is also thread-wide, and unrelated discussions stay untouched.
#[test]
fn resolving_a_comment_changes_its_whole_thread() {
    let mut s = Session::new(Document::from_text("first second"));
    s.run("select.text", &json!({"text": "first"})).unwrap();
    let root = s.run("review.newComment", &json!({"text": "root"})).unwrap()["id"].as_u64().unwrap();
    let reply = s.run("review.reply", &json!({"id": root, "text": "reply"})).unwrap()["id"].as_u64().unwrap();
    let nested = s.run("review.reply", &json!({"id": reply, "text": "nested"})).unwrap()["id"].as_u64().unwrap();
    s.run("review.reply", &json!({"id": root, "text": "sibling"})).unwrap();
    s.run("select.text", &json!({"text": "second"})).unwrap();
    let other = s.run("review.newComment", &json!({"text": "other"})).unwrap()["id"].as_u64().unwrap() as u32;
    s.run("select.text", &json!({"text": "first"})).unwrap();
    let before = s.doc.comments.clone();
    let body = s.doc.body.clone();
    let parts = s.doc.parts.clone();
    let depth = s.undo_depth();
    let mut resolved = before.clone();
    for (id, c) in &mut resolved {
        c.resolved = *id != other;
    }

    for params in [json!({"id": root, "value": true}), json!({}), json!({"id": nested})] {
        s.run("review.resolveComment", &params).unwrap();
        assert_eq!(s.doc.comments, resolved, "{params}: all replies resolve, not the other discussion");
        assert_eq!(s.undo_depth(), depth + 1, "one undo step for the whole thread");
        s.run("review.resolveComment", &json!({"id": reply, "value": true})).unwrap();
        assert_eq!(s.undo_depth(), depth + 1, "resolving an already resolved thread adds no step");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.comments, before, "one undo restores every comment");
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(s.doc.comments, resolved);
        s.run("review.resolveComment", &json!({"id": nested})).unwrap();
        assert_eq!(s.doc.comments, before, "toggling a reply reopens the whole thread");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.comments, resolved);
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.comments, before);
    }
    assert_eq!(s.doc.body, body, "resolution leaves the body and anchors alone");
    assert_eq!(s.doc.parts, parts, "resolution leaves the comments' text alone");
}

/// Imported comments can have mixed resolved flags, missing parents or a parent cycle. A
/// thread operation reconciles the connected comments without following a missing parent.
#[test]
fn resolving_a_comment_handles_mixed_state_and_broken_parent_links() {
    use wordcraft_doc::Comment;
    for parent in [None, Some(99), Some(2)] {
        let mut doc = Document::new();
        doc.comments.insert(0, Comment { resolved: true, parent, ..Default::default() });
        doc.comments.insert(1, Comment { parent: Some(0), ..Default::default() });
        doc.comments.insert(2, Comment { parent: Some(1), ..Default::default() });
        doc.comments.insert(3, Comment { parent: Some(99), ..Default::default() });
        let mut s = Session::new(doc);
        s.run("review.resolveComment", &json!({"id": 2})).unwrap();
        assert!(
            s.doc.comments.iter().all(|(id, c)| c.resolved == (*id != 3)),
            "a reply's Resolve action must not reopen its resolved parent: {parent:?}"
        );
        s.run("review.resolveComment", &json!({"id": 1, "value": false})).unwrap();
        assert!(s.doc.comments.values().all(|c| !c.resolved), "{parent:?}");
    }
}

/// A parent cycle (possible in a hostile file) doesn't hang Delete; both comments go.
#[test]
fn deleting_a_comment_in_a_parent_cycle_ends() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "hello"})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    let a = s.run("review.newComment", &json!({"text": "a"})).unwrap()["id"].as_u64().unwrap() as u32;
    let b = s.run("review.reply", &json!({"id": a, "text": "b"})).unwrap()["id"].as_u64().unwrap() as u32;
    s.doc.comments.get_mut(&a).unwrap().parent = Some(b);
    s.run("review.deleteComment", &json!({"id": a})).unwrap();
    assert!(s.doc.comments.is_empty());
}

/// Comments on "one", "two" and "three" with a reply on the first; the ids, in that order.
fn three_commented_words(s: &mut Session) -> [u64; 4] {
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "one two three"})).unwrap();
    let on = |s: &mut Session, word: &str| {
        s.run("select.text", &json!({"text": word})).unwrap();
        s.run("review.newComment", &json!({"text": word})).unwrap()["id"].as_u64().unwrap()
    };
    let (one, two, three) = (on(s, "one"), on(s, "two"), on(s, "three"));
    let reply = s.run("review.reply", &json!({"id": one, "text": "reply"})).unwrap()["id"].as_u64().unwrap();
    [one, reply, two, three]
}

/// #7818: Review › Delete › Delete All Resolved Comments deletes each resolved comment with its
/// replies and their text, and keeps the open ones with their anchors; Undo brings them back.
#[test]
fn delete_all_resolved_comments_keeps_the_open_ones() {
    let mut s = Session::new(Document::new());
    let [one, reply, two, three] = three_commented_words(&mut s);
    for id in [one, three] {
        s.run("review.resolveComment", &json!({"id": id, "value": true})).unwrap();
    }
    let part = |s: &Session, id: u64| s.doc.comments[&(id as u32)].part;
    let kept_part = part(&s, two);
    let gone_parts: Vec<u32> = [one, reply, three].iter().map(|id| part(&s, *id)).collect();
    // The caret sits in the open comment, which Delete alone would take.
    s.run("select.text", &json!({"text": "two"})).unwrap();
    let depth = s.undo_depth();

    let out = s.run("review.deleteComment", &json!({"resolved": true})).unwrap();

    let mut deleted: Vec<u64> = out["deleted"].as_array().unwrap().iter().filter_map(|v| v.as_u64()).collect();
    let mut want = vec![one, reply, three];
    deleted.sort_unstable();
    want.sort_unstable();
    assert_eq!(deleted, want, "the resolved comments and the reply below one of them");
    assert_eq!(s.doc.comments.keys().map(|k| u64::from(*k)).collect::<Vec<_>>(), vec![two], "the open comment stays");
    assert!(s.doc.parts.contains_key(&kept_part));
    assert!(gone_parts.iter().all(|p| !s.doc.parts.contains_key(p)), "the deleted comments' text parts are gone");
    assert_eq!(anchors(&s), vec![(wordcraft_doc::StoryRef::Body, two as u32); 2], "only the open comment's anchors are left");
    assert_eq!(s.undo_depth(), depth + 1, "one undo step");

    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.comments.len(), 4);
    assert_eq!(anchors(&s).len(), 6);
}

/// #7818: with nothing resolved, Delete All Resolved Comments leaves every comment.
#[test]
fn delete_all_resolved_comments_without_resolved_ones_keeps_all() {
    let mut s = Session::new(Document::new());
    three_commented_words(&mut s);
    let out = s.run("review.deleteComment", &json!({"resolved": true})).unwrap();
    assert_eq!(out["deleted"], json!([]));
    assert_eq!(s.doc.comments.len(), 4);
    assert_eq!(anchors(&s).len(), 6);
}

/// #7818: Review › Delete › Delete All Comments in Document deletes every comment, reply and
/// anchor, resolved or not.
#[test]
fn delete_all_comments_in_document_deletes_every_comment() {
    let mut s = Session::new(Document::new());
    let [one, ..] = three_commented_words(&mut s);
    s.run("review.resolveComment", &json!({"id": one, "value": true})).unwrap();
    s.run("review.deleteComment", &json!({"all": true})).unwrap();
    assert!(s.doc.comments.is_empty());
    assert!(s.doc.parts.is_empty(), "no comment text is left: {:?}", s.doc.parts.keys());
    assert!(anchors(&s).is_empty());
}

/// A very long reply chain (as a hostile file could hold) is deleted in one pass over the
/// comments, not one pass per reply: 50,000 replies would otherwise freeze the app.
#[test]
#[cfg_attr(coverage, ignore = "coverage instrumentation skews the measured time")]
fn deleting_a_long_reply_chain_stays_fast() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "hello"})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    let root = s.run("review.newComment", &json!({"text": "root"})).unwrap()["id"].as_u64().unwrap() as u32;
    let template = s.doc.comments.get(&root).unwrap().clone();
    for k in 1..=50_000u32 {
        s.doc.comments.insert(root + k, wordcraft_doc::Comment { parent: Some(root + k - 1), ..template.clone() });
    }
    let started = std::time::Instant::now();
    s.run("review.deleteComment", &json!({"id": root})).unwrap();
    assert!(s.doc.comments.is_empty());
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "took {:?}", started.elapsed());
}

/// A comment on the whole of the story the caret is in; its id and that story.
fn comment_here(s: &mut Session, text: &str) -> (u64, wordcraft_doc::StoryRef) {
    let story = s.sel.focus.story;
    s.run("select.all", &json!({})).unwrap();
    (s.run("review.newComment", &json!({"text": text})).unwrap()["id"].as_u64().unwrap(), story)
}

/// Comments in a header, a footer, a text box and a footnote, made in that order, then one
/// on a word of the body. Returns each comment's id and story in reading order, which isn't
/// the order they were made: the body, the text box and footnote it shows, then the header
/// and the footer.
fn comments_in_every_story(s: &mut Session) -> Vec<(u64, wordcraft_doc::StoryRef)> {
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Body text with a comment on it."})).unwrap();
    s.run("insert.header", &json!({"text": "header"})).unwrap();
    let header = comment_here(s, "header");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("insert.footer", &json!({"text": "footer"})).unwrap();
    let footer = comment_here(s, "footer");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.textBox", &json!({"text": "boxed"})).unwrap();
    let text_box = comment_here(s, "text box");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.footnote", &json!({"text": "noted"})).unwrap();
    let note = comment_here(s, "footnote");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("select.text", &json!({"text": "comment"})).unwrap();
    let body = (s.run("review.newComment", &json!({"text": "body"})).unwrap()["id"].as_u64().unwrap(), wordcraft_doc::StoryRef::Body);
    s.run("caret.docStart", &json!({})).unwrap();
    vec![body, text_box, note, header, footer]
}

/// `review.comments` as (id, the anchor's story).
fn listed(s: &mut Session) -> Vec<(u64, Option<wordcraft_doc::StoryRef>)> {
    let list = s.run("review.comments", &json!({})).unwrap();
    list.as_array().unwrap().iter().map(|c| (c["id"].as_u64().unwrap(), serde_json::from_value(c["anchor"]["story"].clone()).ok())).collect()
}

/// The stories Next Comment visits, `n` presses from the caret.
fn next_stories(s: &mut Session, n: usize) -> Vec<wordcraft_doc::StoryRef> {
    (0..n)
        .map(|_| {
            s.run("review.nextComment", &json!({})).unwrap();
            s.sel.focus.story
        })
        .collect()
}

/// #2289: comments in headers, footers, text boxes and footnotes are listed with their
/// anchors, in reading order rather than the order their stories were made.
#[test]
fn comments_outside_the_body_are_listed_with_their_anchors() {
    let mut s = Session::new(Document::new());
    let want: Vec<_> = comments_in_every_story(&mut s).into_iter().map(|(id, st)| (id, Some(st))).collect();
    assert_eq!(listed(&mut s), want);
}

/// #2289: Next and Previous Comment go through every story's comments in reading order and
/// wrap around.
#[test]
fn next_and_previous_comment_reach_comments_outside_the_body() {
    let mut s = Session::new(Document::new());
    let want: Vec<_> = comments_in_every_story(&mut s).into_iter().map(|(_, st)| st).collect();
    let mut wrapped = want.clone();
    wrapped.push(want[0]);
    assert_eq!(next_stories(&mut s, want.len() + 1), wrapped, "Next visits each comment, then wraps to the first");
    let back: Vec<_> = (0..want.len())
        .map(|_| {
            s.run("review.previousComment", &json!({})).unwrap();
            s.sel.focus.story
        })
        .collect();
    let mut rev = want.clone();
    rev.reverse();
    assert_eq!(back, rev, "Previous from the first comment wraps to the last");
}

/// #2289: a header comes before the footer whichever was made first.
#[test]
fn next_comment_reaches_the_header_before_the_footer() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Body"})).unwrap();
    s.run("insert.footer", &json!({"text": "footer"})).unwrap();
    let footer = comment_here(&mut s, "footer").1;
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("insert.header", &json!({"text": "header"})).unwrap();
    let header = comment_here(&mut s, "header").1;
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(next_stories(&mut s, 2), vec![header, footer]);
}

/// #2289: a comment left in a story nothing shows any more (a removed header, a deleted
/// footnote's text) has no anchor, and Next never takes the caret into that hidden story.
#[test]
fn comments_in_hidden_stories_are_not_navigated_to() {
    let mut s = Session::new(Document::new());
    let all = comments_in_every_story(&mut s);
    let (note, header) = (all[2], all[3]);
    s.run("insert.removeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.backspace", &json!({})).unwrap();
    assert!(!s.doc.shown_stories().contains(&note.1), "the footnote's reference is gone");
    let list = listed(&mut s);
    for hidden in [note, header] {
        assert!(list.contains(&(hidden.0, None)), "comment {} sits in a hidden story: {list:?}", hidden.0);
    }
    let shown = [all[0].1, all[1].1, all[4].1];
    for st in next_stories(&mut s, all.len()) {
        assert!(shown.contains(&st), "Next went to hidden {st:?}");
    }
}

/// A body comment, then, with `option` on, a comment in the header of page `page`; `option`
/// is turned off again. Returns the header comment's id and story.
fn comment_in_header_version(s: &mut Session, option: &str, page: usize) -> (u64, wordcraft_doc::StoryRef) {
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Body text with a comment on it."})).unwrap();
    s.run("select.text", &json!({"text": "comment"})).unwrap();
    s.run("review.newComment", &json!({"text": "body"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run(option, &json!({"value": true})).unwrap();
    s.run("insert.editHeader", &json!({"page": page})).unwrap();
    s.run("text.insert", &json!({"text": "header"})).unwrap();
    let header = comment_here(s, "header");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run(option, &json!({"value": false})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    header
}

/// A first-page or even-page header is hidden while its option is off: its comments have no
/// anchor and Next skips them.
#[test]
fn comments_in_header_versions_whose_option_is_off_are_not_navigated_to() {
    for (option, page, slot) in [("layout.differentFirstPage", 0, "first"), ("layout.differentOddEven", 1, "even")] {
        let mut s = Session::new(Document::new());
        let (id, story) = comment_in_header_version(&mut s, option, page);
        let headers = s.doc.sections().first().map(|(_, sec)| sec.headers).unwrap();
        let want = if slot == "first" { headers.first } else { headers.even };
        assert_eq!(want.map(wordcraft_doc::StoryRef::Part), Some(story), "{option}: the comment is in the {slot} header");
        assert!(listed(&mut s).contains(&(id, None)), "{option} off: no anchor");
        for st in next_stories(&mut s, 3) {
            assert_eq!(st, wordcraft_doc::StoryRef::Body, "{option} off: Next went to the hidden {slot} header");
        }
        s.run(option, &json!({"value": true})).unwrap();
        assert!(listed(&mut s).contains(&(id, Some(story))), "{option} on: anchored again");
    }
}

/// With Different First Page on, the first page's header comes before the later pages'
/// header, in the list and for Next.
#[test]
fn first_page_header_comes_before_the_default_header() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Page one"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    let mut header = |page: usize| {
        s.run("insert.editHeader", &json!({"page": page})).unwrap();
        s.run("text.insert", &json!({"text": "header"})).unwrap();
        let c = comment_here(&mut s, "header");
        s.run("insert.closeHeader", &json!({})).unwrap();
        c
    };
    let (first, default) = (header(0), header(1));
    assert_ne!(first.1, default.1);
    s.run("caret.docStart", &json!({})).unwrap();
    assert_eq!(listed(&mut s), vec![(first.0, Some(first.1)), (default.0, Some(default.1))]);
    assert_eq!(next_stories(&mut s, 2), vec![first.1, default.1]);
}

/// A linked text box shows the first box's text: comments in its own text have no anchor and
/// Next skips them.
#[test]
fn comments_in_a_linked_text_box_own_text_are_not_navigated_to() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "Body text with a comment on it."})).unwrap();
    s.run("select.text", &json!({"text": "comment"})).unwrap();
    s.run("review.newComment", &json!({"text": "body"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.textBox", &json!({"text": "first box"})).unwrap();
    let first = s.sel.focus.story;
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    // Only a blank box can be linked to.
    s.run("insert.textBox", &json!({"text": " "})).unwrap();
    let (id, follower) = comment_here(&mut s, "follower");
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": {"story": first, "path": [0], "off": 0}})).unwrap();
    s.run("shape.link", &json!({"target": 1})).unwrap();
    assert_eq!(s.doc.text_box_chains().first().and_then(|c| c.get(1)).copied().map(wordcraft_doc::StoryRef::Part), Some(follower));
    s.run("caret.docStart", &json!({})).unwrap();
    assert!(listed(&mut s).contains(&(id, None)), "linked: no anchor");
    for st in next_stories(&mut s, 3) {
        assert_ne!(st, follower, "Next went into the linked box's own text");
    }
    s.run("caret.set", &json!({"pos": {"story": first, "path": [0], "off": 0}})).unwrap();
    s.run("shape.breakLink", &json!({})).unwrap();
    assert!(listed(&mut s).contains(&(id, Some(follower))), "unlinked: anchored again");
}

/// Text inside a comment isn't an anchor: a comment marker in a comment's own story is not
/// listed as that comment's place in the document.
#[test]
fn comment_list_skips_comment_text() {
    let mut s = Session::new(Document::new());
    s.view.proofing = false;
    s.run("document.setText", &json!({"text": "hello"})).unwrap();
    s.run("select.all", &json!({})).unwrap();
    let id = s.run("review.newComment", &json!({"text": "note"})).unwrap()["id"].as_u64().unwrap() as u32;
    let part = s.doc.comments.get(&id).unwrap().part;
    let at = wordcraft_doc::Pos { story: wordcraft_doc::StoryRef::Part(part), path: wordcraft_doc::Path::top(0), off: 0 };
    s.doc.insert_object(&at, wordcraft_doc::InlineObject::CommentStart { id }, &Default::default()).unwrap();
    let list = super::comment_list(&s);
    assert_eq!(list.iter().filter(|(x, _)| *x == id).count(), 1);
    assert_eq!(list.first().and_then(|(_, p)| p.as_ref()).map(|p| p.story), Some(wordcraft_doc::StoryRef::Body));
}

#[test]
fn rtf_tracked_changes_accept_and_reject_after_opening_and_round_trip() {
    // Gap 19: an RTF file's tracked insertions and deletions open as tracked changes, also
    // after a WordCraft → RTF → WordCraft round trip.
    let rtf: &[u8] = br"{\rtf1\ansi\deff0{\fonttbl{\f0 Arial;}}{\*\revtbl {Unknown;}{Alice;}{Bob;}}
\pard Keep {\revised\revauth1\revdttm-1480361314 added }text{\deleted\revauthdel2\revdttmdel-2016341499  gone} end{\revised\revauth1\revdttm-1480361314\deleted\revauthdel2\revdttmdel-2016341499  both}.\par}";
    let opened = wordcraft_formats::rtf::import(rtf).unwrap();
    let again = wordcraft_formats::rtf::import(wordcraft_formats::rtf::export(&opened).unwrap().as_bytes()).unwrap();
    for doc in [opened, again] {
        for (cmd, want) in [("review.acceptAll", "Keep added text end."), ("review.rejectAll", "Keep text gone end.")] {
            let mut s = Session::new(doc.clone());
            assert!(!s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty(), "{cmd}");
            s.run(cmd, &json!({})).unwrap();
            assert_eq!(s.doc.plain_text(wordcraft_doc::StoryRef::Body).trim_end(), want, "{cmd}");
            assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty(), "{cmd}");
        }
    }
}

#[cfg(test)]
mod spelling_navigation_tests {
    use super::*;
    use wordcraft_doc::{Document, Pos, StoryRef};

    use crate::Selection;

    #[test]
    fn spelling_review_dialog_navigation_moves_forward_and_wraps_only_when_requested() {
        for text in ["The brwn fox and brwn dog.", "The brwn fox.\nThe brwn dog."] {
            let mut s = Session::new(Document::from_text(text));
            let first = s.run("review.spelling", &json!({"wrap": false})).unwrap();
            assert_eq!(first["text"], "brwn");
            let first_selection = s.sel.clone();
            let second = s.run("review.spelling", &json!({"wrap": false})).unwrap();
            assert_eq!(second["text"], "brwn");
            assert_ne!(s.sel, first_selection);
            assert_eq!(s.run("review.spelling", &json!({"wrap": false})).unwrap()["done"], true);
            assert_eq!(s.run("review.spelling", &json!({})).unwrap()["start"], first["start"]);
        }
    }
    #[test]
    fn spelling_review_dialog_navigation_resolves_selected_spelling_before_overlapping_grammar() {
        for reverse in [false, true] {
            let mut s = Session::new(Document::from_text("A sentense sentense."));
            s.sel = Selection::caret(Pos::body(0, 11));
            let selected = s.run("review.spelling", &json!({"wrap": false})).unwrap();
            assert_eq!(selected["kind"], "spelling");
            assert_eq!(selected["start"]["off"], 11);
            assert_eq!(selected["text"], "sentense");
            let issues = s.run("review.issues", &json!({})).unwrap();
            assert!(issues.as_array().unwrap().iter().any(|i| i["kind"] == "grammar" && i["text"] == "sentense sentense"));
            if reverse {
                std::mem::swap(&mut s.sel.anchor, &mut s.sel.focus);
            }
            assert_eq!(s.run("review.suggestions", &json!({})).unwrap(), selected);
            let before_lookup = s.sel.clone();
            let focus = s.sel.focus.off;
            let explicit = s.run("review.suggestions", &json!({"pos": {"block": 0, "off": focus}})).unwrap();
            assert_eq!(explicit["kind"], "grammar", "an explicit focus is a point lookup in either selection direction");
            assert_eq!(explicit["text"], "sentense sentense");
            assert_eq!(explicit["start"]["off"], 2);
            assert_eq!(explicit["end"]["off"], 19);
            assert_eq!(s.sel, before_lookup, "suggestion lookups do not move the selection");
            for pos in [serde_json::Value::Null, json!({"off": "invalid"})] {
                assert_eq!(
                    s.run("review.suggestions", &json!({"pos": pos})).unwrap(),
                    selected,
                    "unparseable positions preserve implicit selection lookup"
                );
            }
            assert_eq!(s.run("review.suggestions", &json!({})).unwrap(), selected);
            let elsewhere = s.run("review.suggestions", &json!({"pos": {"block": 0, "off": 5}})).unwrap();
            assert_eq!(elsewhere["kind"], "spelling");
            assert_eq!(elsewhere["start"]["off"], 2, "an explicit other position keeps point lookup");
            s.run("review.applySuggestion", &json!({"text": "sentence"})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), "A sentense sentence.");
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), "A sentense sentense.");
        }
    }
}

/// #6086 review: A pre-existing table whose cell paragraphs and runs are all redlined (including an
/// empty cell with a deleted/inserted paragraph mark) is not a structural table revision; Accept
/// All / Reject All and whole-table selection resolution must preserve the table shell.
#[test]
fn preexisting_table_with_redlined_cell_content_preserves_table_shell() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef, table::Table};

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("wc-review-preexisting-tbl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());

    let make_redlined_table = |del: bool| -> Document {
        let mut d = Document::new();
        let kind = if del { RevisionKind::Delete } else { RevisionKind::Insert };
        d.revisions.push(Revision::new(kind, "Alice", "2026-11-24T00:00:00Z"));
        let rev = Some(0);
        let mark_props = if del { CharProps { del: rev, ..Default::default() } } else { CharProps { ins: rev, ..Default::default() } };

        let mut p0 = Paragraph::with_text("Cell text", mark_props.clone());
        p0.mark = mark_props.clone();
        let mut p1 = Paragraph::new();
        p1.mark = mark_props;

        let mut t = Table::new(1, 2, 240.0);
        t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(p0))];
        t.rows[0].cells[1].blocks = vec![Arc::new(Block::Para(p1))];
        d.body = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        d
    };

    let assert_shell_preserved = |doc: &Document, label: &str| {
        let tables: Vec<&Table> = doc.body.iter().filter_map(|b| b.as_table()).collect();
        assert_eq!(tables.len(), 1, "{label}: pre-existing table shell must remain");
        assert_eq!(tables[0].rows.len(), 1, "{label}: row count must remain 1");
        assert_eq!(tables[0].rows[0].cells.len(), 2, "{label}: cell count must remain 2");
        assert_eq!(tables[0].rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "", "{label}: cell 0 text cleared");
        assert_eq!(tables[0].rows[0].cells[1].blocks[0].as_para().unwrap().plain_text(), "", "{label}: cell 1 stays empty");
    };

    for (del, all_cmd, sel_cmd, label) in [
        (true, "review.acceptAll", "review.accept", "deleted cell content + Accept"),
        (false, "review.rejectAll", "review.reject", "inserted cell content + Reject"),
    ] {
        let doc = make_redlined_table(del);

        // Global Accept All / Reject All in memory.
        let mut s_all = Session::new(doc.clone());
        s_all.run(all_cmd, &json!({})).unwrap();
        assert_shell_preserved(&s_all.doc, &format!("{label} (in-memory all)"));
        assert!(s_all.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());

        // Whole-body selection Accept / Reject.
        let mut s_body = Session::new(doc.clone());
        s_body.run("select.all", &json!({})).unwrap();
        s_body.run(sel_cmd, &json!({})).unwrap();
        assert_shell_preserved(&s_body.doc, &format!("{label} (whole-body sel)"));

        // Whole-table selection Accept / Reject.
        let mut s_tbl = Session::new(doc.clone());
        s_tbl.sel = crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 1, 0]), off: 0 },
        };
        s_tbl.run(sel_cmd, &json!({})).unwrap();
        assert_shell_preserved(&s_tbl.doc, &format!("{label} (whole-table sel)"));

        // DOCX save/open round-trip followed by Accept All / Reject All.
        let path = dir.join(format!("preexisting-{del}.docx"));
        crate::io::save_path(&path, &doc).unwrap();
        let reopened = crate::io::open_path(&path).unwrap();
        let mut s_rt = Session::new(reopened);
        s_rt.run(all_cmd, &json!({})).unwrap();
        assert_shell_preserved(&s_rt.doc, &format!("{label} (DOCX round-trip all)"));
        assert!(s_rt.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
    }
}

/// Helper for #8093 tests: a paragraph whose text and paragraph mark are wholly marked with `rev`
/// as a deletion (`del = true`) or insertion (`del = false`).
fn tracked_para(text: &str, rev: u32, del: bool) -> wordcraft_doc::Paragraph {
    let mut props = wordcraft_doc::CharProps::default();
    if del {
        props.del = Some(rev);
    } else {
        props.ins = Some(rev);
    }
    let mut p = wordcraft_doc::Paragraph::with_text(text, props.clone());
    p.mark = props;
    p
}

/// Helper for #8093 tests: a 2×2 table with text A1/B1/A2/B2.
fn sample_table_2x2() -> wordcraft_doc::table::Table {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, table::Table};

    let mut t = Table::new(2, 2, 240.0);
    for (r, row_texts) in [["A1", "B1"], ["A2", "B2"]].iter().enumerate() {
        for (c, txt) in row_texts.iter().enumerate() {
            t.rows[r].cells[c].blocks = vec![Arc::new(Block::Para(Paragraph::with_text(txt, CharProps::default())))];
        }
    }
    t
}

/// Block summary (`"P:<text>"` or `"T:<r>x<c>"`) for asserting block-level structure cleanly.
fn block_shapes(blocks: &[std::sync::Arc<wordcraft_doc::Block>]) -> Vec<String> {
    blocks
        .iter()
        .map(|b| match &**b {
            wordcraft_doc::Block::Para(p) => format!("P:{}", p.plain_text()),
            wordcraft_doc::Block::Table(t) => format!("T:{}x{}", t.rows.len(), t.rows.first().map(|r| r.cells.len()).unwrap_or(0)),
        })
        .collect()
}

/// #8093: Accepting a wholly-deleted paragraph before a table removes it outright (no stray empty
/// paragraph), while Reject restores it with text, formatting, and position intact. Symmetric for
/// rejecting an inserted paragraph before a table; a partially deleted paragraph stays.
#[test]
fn accept_removes_deleted_para_before_table_and_reject_restores_it() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

    let mut doc = Document::new();
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let mut middle = tracked_para("Middle", 0, true);
    middle.props.style = Some("Heading1".into());
    middle.runs[0].props.bold = Some(true);
    let table = sample_table_2x2();
    doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(middle)),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    // Accept All removes the deleted paragraph; table and surrounding paragraphs are untouched.
    let mut s_acc = Session::new(doc.clone());
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_acc.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(s_acc.doc.body[1].as_table().unwrap(), &table);
    assert!(s_acc.doc.revisions.is_empty());

    // Reject All restores the deleted paragraph with its text, formatting, and position.
    let mut s_rej = Session::new(doc.clone());
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:Before", "P:Middle", "T:2x2", "P:After"]);
    let restored = s_rej.doc.body[1].as_para().unwrap();
    assert_eq!(restored.props.style.as_deref(), Some("Heading1"));
    assert_eq!(restored.runs[0].props.bold, Some(true));
    assert_eq!((restored.mark.del, restored.runs[0].props.del), (None, None));
    assert!(s_rej.doc.revisions.is_empty());

    // Ranged `review.accept` spanning across the deleted paragraph into the table also removes it.
    let mut s_sel = Session::new(doc.clone());
    s_sel.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 0 },
    };
    s_sel.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_sel.doc.body), ["P:Before", "T:2x2", "P:After"]);

    // Symmetric case: rejecting a wholly-inserted paragraph before a table removes it too.
    let mut ins_doc = Document::new();
    ins_doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));
    ins_doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(tracked_para("Inserted", 0, false))),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];
    let mut s_ins_rej = Session::new(ins_doc);
    s_ins_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_ins_rej.doc.body), ["P:Before", "T:2x2", "P:After"]);

    // Partially deleted paragraph before a table keeps its live text and clears the deleted mark.
    let mut partial = Document::new();
    partial.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let mut p = Paragraph::with_text("Keep drop", CharProps::default());
    p.format(4, 9, &|c| c.del = Some(0)).unwrap();
    p.mark.del = Some(0);
    partial.body =
        vec![Arc::new(Block::Para(p)), Arc::new(Block::Table(table)), Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default())))];
    let mut s_part = Session::new(partial);
    s_part.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_part.doc.body), ["P:Keep", "T:2x2", "P:After"]);
}

/// #8093: Multiple consecutive deleted paragraphs before a table (and a leading deleted paragraph
/// at block 0 before a table) all vanish on Accept All and return in order on Reject All.
#[test]
fn accept_removes_consecutive_deleted_paras_before_table() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Revision, RevisionKind};

    let table = sample_table_2x2();

    // Consecutive deleted paragraphs mid-body before a table.
    let mut doc = Document::new();
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(tracked_para("Gone 1", 0, true))),
        Arc::new(Block::Para(tracked_para("Gone 2", 0, true))),
        Arc::new(Block::Para(tracked_para("Gone 3", 0, true))),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let mut s_acc = Session::new(doc.clone());
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_acc.doc.body), ["P:Before", "T:2x2", "P:After"]);

    let mut s_rej = Session::new(doc);
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:Before", "P:Gone 1", "P:Gone 2", "P:Gone 3", "T:2x2", "P:After"]);

    // Leading deleted paragraph at index 0 immediately before a table.
    let mut lead = Document::new();
    lead.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    lead.body = vec![
        Arc::new(Block::Para(tracked_para("Lead gone", 0, true))),
        Arc::new(Block::Table(table)),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];
    let mut s_lead = Session::new(lead);
    s_lead.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_lead.doc.body), ["T:2x2", "P:After"]);
}

/// #8093 (resolver-only): `resolve_all` removes a pre-existing tracked-deleted paragraph before
/// a table inside part stories (headers, footers, footnotes, endnotes, text boxes), inside an
/// outer table cell before a nested table, and when the deleted paragraph before a body table
/// carries a section break.
///
/// Note on scope: this test constructs the tracked document directly to verify resolver removal
/// behaviour only. End-to-end `review.compare` endpoints for section-break/header diffs (#8146)
/// and edited cells before nested tables (#8147) have pre-existing Compare-side defects not
/// addressed by #8093.
#[test]
fn accept_removes_deleted_para_before_table_in_parts_nested_tables_and_sections() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Revision, RevisionKind, table::Table};

    let mut base = Session::new(Document::new());
    base.run("text.insert", &json!({"text": "Intro"})).unwrap();
    let header = base.run("insert.header", &json!({"text": "H"})).unwrap()["story"].as_u64().unwrap() as u32;
    base.run("insert.closeHeader", &json!({})).unwrap();
    let footer = base.run("insert.footer", &json!({"text": "F"})).unwrap()["story"].as_u64().unwrap() as u32;
    base.run("insert.closeHeader", &json!({})).unwrap();
    let in_body = json!({"pos": {"block": 0, "off": 5}});
    base.run("caret.set", &in_body).unwrap();
    let footnote = base.run("references.footnote", &json!({"text": "N"})).unwrap()["id"].as_u64().unwrap() as u32;
    base.run("caret.set", &in_body).unwrap();
    let endnote = base.run("references.endnote", &json!({"text": "E"})).unwrap()["id"].as_u64().unwrap() as u32;
    base.run("caret.set", &in_body).unwrap();
    let text_box = base.run("insert.textBox", &json!({"text": "B"})).unwrap()["story"].as_u64().unwrap() as u32;

    let mut doc = base.doc;
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let rev = (doc.revisions.len() - 1) as u32;

    // Body: keep the Intro paragraph (which holds the footnote/endnote/textbox anchors), then a
    // deleted paragraph carrying a section break immediately before a table whose cell (0, 0) has
    // a deleted paragraph before a nested table.
    let mut sec = doc.last_section.clone();
    sec.margin_left = 108.0;
    let mut sec_para = tracked_para("Sectioned gone", rev, true);
    sec_para.section = Some(Box::new(sec));

    let nested = Table::new(1, 1, 120.0);
    let mut outer = Table::new(1, 1, 240.0);
    outer.rows[0].cells[0].blocks = vec![
        Arc::new(Block::Para(Paragraph::with_text("Cell keep", CharProps::default()))),
        Arc::new(Block::Para(tracked_para("Cell gone", rev, true))),
        Arc::new(Block::Table(nested)),
        Arc::new(Block::Para(Paragraph::with_text("Cell tail", CharProps::default()))),
    ];
    let intro = doc.body[0].clone();
    doc.body = vec![
        intro,
        Arc::new(Block::Para(sec_para)),
        Arc::new(Block::Table(outer)),
        Arc::new(Block::Para(Paragraph::with_text("Outro", CharProps::default()))),
    ];

    // Part stories walked by `resolve_all`: Header, Footer, Footnote, Endnote, TextBox.
    let part_ids = [("header", header), ("footer", footer), ("footnote", footnote), ("endnote", endnote), ("text_box", text_box)];
    for &(_, id) in &part_ids {
        doc.parts.get_mut(&id).unwrap().blocks = vec![
            Arc::new(Block::Para(Paragraph::with_text("Part keep", CharProps::default()))),
            Arc::new(Block::Para(tracked_para("Part gone", rev, true))),
            Arc::new(Block::Table(Table::new(1, 1, 180.0))),
            Arc::new(Block::Para(Paragraph::with_text("Part tail", CharProps::default()))),
        ];
    }

    let mut s_acc = Session::new(doc.clone());
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_acc.doc.body.len(), 3);
    assert!(s_acc.doc.body[1].as_table().is_some());
    assert_eq!(s_acc.doc.body[2].as_para().unwrap().plain_text(), "Outro");
    // Resolver drops the deleted section break before the table; the surviving section keeps its
    // own setup and shared header/footer references (end-to-end Compare section diffs: #8146).
    assert_eq!(s_acc.doc.sections().len(), 1, "section break on deleted para before table discarded");
    assert_eq!(s_acc.doc.last_section.margin_left, 72.0, "surviving section keeps its own margin");
    assert_eq!(s_acc.doc.last_section.headers.default, Some(header), "surviving section keeps its own header");
    assert_eq!(s_acc.doc.last_section.footers.default, Some(footer), "surviving section keeps its own footer");
    // Resolver removes the deleted paragraph before the nested table (Compare cell diffs: #8147).
    let cell_blocks = &s_acc.doc.body[1].as_table().unwrap().rows[0].cells[0].blocks;
    assert_eq!(block_shapes(cell_blocks), ["P:Cell keep", "T:1x1", "P:Cell tail"]);
    for &(label, id) in &part_ids {
        let bl = &s_acc.doc.parts.get(&id).unwrap().blocks;
        assert_eq!(block_shapes(bl), ["P:Part keep", "T:1x1", "P:Part tail"], "{label}");
    }

    let mut s_rej = Session::new(doc);
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s_rej.doc.body.len(), 4);
    assert_eq!(s_rej.doc.body[1].as_para().unwrap().plain_text(), "Sectioned gone");
    assert!(s_rej.doc.body[2].as_table().is_some());
    assert_eq!(s_rej.doc.body[3].as_para().unwrap().plain_text(), "Outro");
    assert_eq!(s_rej.doc.sections().len(), 2);
    assert_eq!(s_rej.doc.sections()[0].1.margin_left, 108.0);
    assert_eq!(s_rej.doc.sections()[1].1.margin_left, 72.0);
    let cell_blocks = &s_rej.doc.body[2].as_table().unwrap().rows[0].cells[0].blocks;
    assert_eq!(block_shapes(cell_blocks), ["P:Cell keep", "P:Cell gone", "T:1x1", "P:Cell tail"]);
    for &(label, id) in &part_ids {
        let bl = &s_rej.doc.parts.get(&id).unwrap().blocks;
        assert_eq!(block_shapes(bl), ["P:Part keep", "P:Part gone", "T:1x1", "P:Part tail"], "{label}");
    }
}

/// Pin story-terminal deleted paragraph behaviour after #3750: when a paragraph precedes the
/// trailing deleted paragraph (`[First, Terminal]`), `resolve_all` removes the trailing deleted
/// paragraph (`remove_trailing_para`); when a table precedes it (`[First, Table, Trailing]` or
/// `[Table, Sole]`), the story-ending paragraph after the table stays empty with its mark cleared.
#[test]
fn accept_keeps_story_terminal_deleted_para_unchanged() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Revision, RevisionKind};

    let mut plain = Document::new();
    plain.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    plain.body =
        vec![Arc::new(Block::Para(Paragraph::with_text("First", CharProps::default()))), Arc::new(Block::Para(tracked_para("Terminal", 0, true)))];
    let mut s_plain = Session::new(plain);
    s_plain.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_plain.doc.body), ["P:First"]);

    let mut after_tbl = Document::new();
    after_tbl.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    after_tbl.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("First", CharProps::default()))),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(tracked_para("Trailing", 0, true))),
    ];
    let mut s_after = Session::new(after_tbl);
    s_after.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_after.doc.body), ["P:First", "T:2x2", "P:"]);
    assert_eq!(s_after.doc.body[2].as_para().unwrap().mark.del, None);

    let mut sole_after_tbl = Document::new();
    sole_after_tbl.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    sole_after_tbl.body = vec![Arc::new(Block::Table(sample_table_2x2())), Arc::new(Block::Para(tracked_para("Sole", 0, true)))];
    let mut s_sole = Session::new(sole_after_tbl);
    s_sole.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_sole.doc.body), ["T:2x2", "P:"]);
    assert_eq!(s_sole.doc.body[1].as_para().unwrap().mark.del, None);
}

/// #8093 end-to-end: `review.compare` + `review.acceptAll` on `[Para, Para-to-delete, Table, Para]`
/// yields the revised block structure with no empty paragraph before the table, and `rejectAll`
/// restores the original exactly.
#[test]
fn compare_and_accept_all_removes_deleted_para_before_table() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph};

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("wc-review-compare-8093-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());

    let table = sample_table_2x2();

    let mut orig = Document::new();
    orig.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(Paragraph::with_text("Middle to delete", CharProps::default()))),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let mut rev = Document::new();
    rev.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Table(table)),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let rev_path = dir.join("revised.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    let mut compared = Session::new(orig);
    compared.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    assert_eq!(block_shapes(&compared.doc.body), ["P:Before", "P:Middle to delete", "T:2x2", "P:After"]);
    let del_para = compared.doc.body[1].as_para().unwrap();
    assert!(del_para.mark.del.is_some(), "compare marks the deleted paragraph's mark");
    assert!(del_para.runs.iter().all(|r| r.props.del.is_some()), "compare marks the deleted paragraph's runs");

    let mut accepted = Session::new(compared.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&accepted.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert!(accepted.doc.revisions.is_empty());

    let mut rejected = Session::new(compared.doc);
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&rejected.doc.body), ["P:Before", "P:Middle to delete", "T:2x2", "P:After"]);
    assert!(rejected.doc.revisions.is_empty());
}

/// #8093 fix round 1: When a deleted paragraph before a table owns a section carrying a header
/// ("A header") and the surviving section leaves its header unspecified (matching a headerless
/// one-section revised document), Accept All must NOT absorb "A header" into the surviving
/// section or ship a header part in the saved DOCX package, while Reject All restores the two
/// sections with "A header" intact. Symmetric for rejecting an inserted sectioned paragraph before
/// a table; the established before-paragraph path (#5667 / #2127) keeps its `absorb` behaviour.
#[test]
fn accept_deleted_sectioned_para_before_table_does_not_resurrect_header() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Revision, RevisionKind, section::HeaderSet};

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("wc-review-compare-8093-hdr-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());

    let table = sample_table_2x2();

    // Original: [Before, Middle (owns section 0 with header "A header"), Table, After],
    // with `last_section` leaving headers unspecified.
    let mut orig = Document::new();
    let hdr_id = orig.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("A header", CharProps::default())))]);
    let mut sec0 = orig.last_section.clone();
    sec0.headers.default = Some(hdr_id);
    sec0.margin_left = 108.0;
    let mut middle = Paragraph::with_text("Middle", CharProps::default());
    middle.section = Some(Box::new(sec0));
    orig.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(middle)),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    // Revised: omits Middle and has one headerless section (no header parts at all).
    let mut rev = Document::new();
    rev.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Table(table.clone())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let rev_path = dir.join("revised.docx");
    crate::io::save_path(&rev_path, &rev).unwrap();

    let mut compared = Session::new(orig);
    compared.run("review.compare", &json!({"path": rev_path.to_string_lossy()})).unwrap();
    assert_eq!(block_shapes(&compared.doc.body), ["P:Before", "P:Middle", "T:2x2", "P:After"]);
    assert_eq!(compared.doc.sections().len(), 2);

    // Accept All: blocks and sections match the headerless revised endpoint, and no header part
    // ships in the saved DOCX package.
    let mut accepted = Session::new(compared.doc.clone());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&accepted.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(accepted.doc.sections().len(), 1);
    assert_eq!(accepted.doc.last_section.headers, HeaderSet::default(), "final sectPr must not resurrect deleted section's header");
    assert_eq!(accepted.doc.last_section.footers, HeaderSet::default());
    assert_eq!(accepted.doc.last_section.margin_left, 72.0);
    assert!(accepted.doc.parts.values().all(|p| p.kind != PartKind::Header), "unreferenced header part must not remain");

    let acc_bytes = crate::io::save_bytes("accepted.docx", &accepted.doc).unwrap();
    let mut acc_zip = craft_zip::Archive::open(&acc_bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let acc_names: Vec<String> = acc_zip.names().map(|n| n.into_owned()).collect();
    assert!(acc_names.iter().all(|n| !n.starts_with("word/header")), "accepted DOCX package must not ship any header part: {acc_names:?}");
    let acc_doc_xml = String::from_utf8(acc_zip.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(!acc_doc_xml.contains("headerReference"), "accepted document.xml must not carry a headerReference: {acc_doc_xml}");
    let acc_reopened = crate::io::open_bytes("accepted.docx", &acc_bytes).unwrap();
    assert_eq!(acc_reopened.sections().len(), 1);
    assert_eq!(acc_reopened.last_section.headers, HeaderSet::default());
    assert!(acc_reopened.parts.values().all(|p| p.kind != PartKind::Header));

    // Reject All: restores the original two sections with "A header" intact in model and DOCX.
    let mut rejected = Session::new(compared.doc);
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&rejected.doc.body), ["P:Before", "P:Middle", "T:2x2", "P:After"]);
    let rej_sections = rejected.doc.sections();
    assert_eq!(rej_sections.len(), 2);
    let rej_hdr_id = rej_sections[0].1.headers.default.expect("original section 0 keeps its default header");
    assert_eq!(rej_sections[0].1.margin_left, 108.0);
    assert_eq!(rej_sections[1].1.headers, HeaderSet::default());
    assert_eq!(rej_sections[1].1.margin_left, 72.0);
    let rej_hdr_text = rejected.doc.parts[&rej_hdr_id].blocks[0].as_para().unwrap().plain_text();
    assert_eq!(rej_hdr_text, "A header");

    let rej_bytes = crate::io::save_bytes("rejected.docx", &rejected.doc).unwrap();
    let mut rej_zip = craft_zip::Archive::open(&rej_bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let rej_hdr_name = rej_zip.names().map(|n| n.into_owned()).find(|n| n.starts_with("word/header")).expect("rejected DOCX ships header part");
    let rej_hdr_xml = String::from_utf8(rej_zip.read(&rej_hdr_name, 16 << 20).unwrap().unwrap()).unwrap();
    assert!(rej_hdr_xml.contains("A header"), "rejected header part preserves text: {rej_hdr_xml}");
    let rej_doc_xml = String::from_utf8(rej_zip.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(rej_doc_xml.contains("headerReference"), "rejected document.xml carries headerReference");

    // Symmetric case: rejecting an inserted sectioned paragraph before a table also discards its
    // header without absorbing it into the headerless surviving section.
    let mut ins_doc = Document::new();
    ins_doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));
    let ins_hdr = ins_doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Inserted header", CharProps::default())))]);
    let mut ins_sec = ins_doc.last_section.clone();
    ins_sec.headers.default = Some(ins_hdr);
    let mut ins_middle = tracked_para("Inserted middle", 0, false);
    ins_middle.section = Some(Box::new(ins_sec));
    ins_doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(ins_middle)),
        Arc::new(Block::Table(table)),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];
    let mut s_ins_rej = Session::new(ins_doc);
    s_ins_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_ins_rej.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(s_ins_rej.doc.sections().len(), 1);
    assert_eq!(s_ins_rej.doc.last_section.headers, HeaderSet::default());
    assert!(s_ins_rej.doc.parts.values().all(|p| p.kind != PartKind::Header));

    // Non-regression pin (#5667 / #2127): the ordinary before-paragraph path keeps its
    // `remove_section_break` (`SectionProps::absorb`) semantics.
    let mut before_para = Document::new();
    before_para.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let bp_hdr = before_para.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("A header", CharProps::default())))]);
    let mut bp_sec = before_para.last_section.clone();
    bp_sec.headers.default = Some(bp_hdr);
    let mut bp_middle = tracked_para("Middle", 0, true);
    bp_middle.section = Some(Box::new(bp_sec));
    before_para.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(bp_middle)),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];
    let mut s_bp = Session::new(before_para);
    s_bp.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_bp.doc.body), ["P:Before", "P:After"]);
    assert_eq!(s_bp.doc.sections().len(), 1);
    assert_eq!(s_bp.doc.last_section.headers.default, Some(bp_hdr), "before-paragraph path keeps established absorb semantics");
}

/// #8093 (review thread 4733406809): `review.accept` / `review.reject` with `next: true` removing
/// an empty tracked paragraph before a table must advance to the table-side pending change rather
/// than letting `clamp` jump backward to an earlier change in the preceding paragraph. When the
/// selection's start paragraph survives, existing behaviour is unchanged.
#[test]
fn accept_and_move_next_on_deleted_para_before_table_advances_into_table() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

    let make_doc = |middle_del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));

        let mut before = Paragraph::with_text("Before ", CharProps::default());
        before.insert_text(before.len(), "earlier", &CharProps { ins: Some(1), ..Default::default() }).unwrap();

        let mut middle = Paragraph::new();
        if middle_del {
            middle.mark.del = Some(0);
        } else {
            middle.mark.ins = Some(1);
        }

        let mut table = sample_table_2x2();
        let mut cell0 = Paragraph::with_text("A1 ", CharProps::default());
        cell0.insert_text(cell0.len(), "later", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
        table.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(cell0))];

        doc.body = vec![
            Arc::new(Block::Para(before)),
            Arc::new(Block::Para(middle)),
            Arc::new(Block::Table(table)),
            Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
        ];
        doc
    };

    // Accept and Move to Next on the empty deleted paragraph before the table: lands on "later" in
    // the table (which moved to index 1), NOT "earlier" in paragraph 0.
    let mut s_acc = Session::new(make_doc(true));
    s_acc.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1]), off: 0 });
    s_acc.run("review.accept", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_acc.doc.body), ["P:Before earlier", "T:2x2", "P:After"]);
    let (a, b) = s_acc.sel.ordered();
    assert_eq!(a, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 3 });
    assert_eq!(b, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 8 });

    // Symmetric Reject and Move to Next on an empty inserted paragraph before the table.
    let mut s_rej = Session::new(make_doc(false));
    s_rej.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1]), off: 0 });
    s_rej.run("review.reject", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:Before earlier", "T:2x2", "P:After"]);
    let (a, b) = s_rej.sel.ordered();
    assert_eq!(a, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 3 });
    assert_eq!(b, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 8 });

    // Surviving-start case: when paragraph 1 is only partially deleted (so paragraph 1 survives at
    // index 1), accepting the deleted run with `next: true` preserves existing behaviour and lands
    // on the table-side change at index 2.
    let mut surviving = Document::new();
    surviving.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    surviving.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));
    let mut before = Paragraph::with_text("Before ", CharProps::default());
    before.insert_text(before.len(), "earlier", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    let mut partial = Paragraph::with_text("Keep ", CharProps::default());
    partial.insert_text(partial.len(), "gone", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    let mut table = sample_table_2x2();
    let mut cell0 = Paragraph::with_text("A1 ", CharProps::default());
    cell0.insert_text(cell0.len(), "later", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    table.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(cell0))];
    surviving.body = vec![
        Arc::new(Block::Para(before)),
        Arc::new(Block::Para(partial)),
        Arc::new(Block::Table(table)),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let mut s_surv = Session::new(surviving);
    s_surv.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1]), off: 6 });
    s_surv.run("review.accept", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_surv.doc.body), ["P:Before earlier", "P:Keep ", "T:2x2", "P:After"]);
    let (a, b) = s_surv.sel.ordered();
    assert_eq!(a, Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 3 });
    assert_eq!(b, Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 8 });
}

/// #8093 (review thread 4733406815): copying a body range containing a deleted sectioned
/// paragraph before a table as an interior block, accepting the deletion (which prunes the
/// unreferenced header/footer parts), and pasting back must restore and remap the header/footer
/// parts so both the model and DOCX export carry them. Copy without accept still pastes cleanly,
/// and accept without paste does not resurrect the pruned parts.
#[test]
fn copied_sectioned_para_before_table_survives_copy_accept_paste() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef, section::HeaderSet};

    let build_doc = || {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        let hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("A header", CharProps::default())))]);
        let ftr = doc.add_part(PartKind::Footer, vec![Arc::new(Block::Para(Paragraph::with_text("A footer", CharProps::default())))]);
        let mut sec = doc.last_section.clone();
        sec.headers.default = Some(hdr);
        sec.footers.default = Some(ftr);
        let mut middle = tracked_para("Middle", 0, true);
        middle.section = Some(Box::new(sec));
        doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
            Arc::new(Block::Para(middle)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
        ];
        (doc, hdr, ftr)
    };

    // 1. Copy -> Accept -> Paste round trip (header and footer present, referenced, and exported).
    let (doc, _, _) = build_doc();
    let mut s = Session::new(doc);
    s.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![3]), off: 5 },
    };
    s.run("edit.copy", &json!({})).unwrap();

    // Accept the deleted paragraph before the table: its header/footer parts are pruned.
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(s.doc.sections().len(), 1);
    assert_eq!(s.doc.last_section.headers, HeaderSet::default());
    assert_eq!(s.doc.last_section.footers, HeaderSet::default());
    assert!(s.doc.parts.values().all(|p| !matches!(p.kind, PartKind::Header | PartKind::Footer)));

    // Paste the copied fragment into the same document.
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("edit.paste", &json!({})).unwrap();
    let sections = s.doc.sections();
    assert_eq!(sections.len(), 2, "pasted interior section break creates two sections");
    let pasted_hdr = sections[0].1.headers.default.expect("pasted section references restored header");
    let pasted_ftr = sections[0].1.footers.default.expect("pasted section references restored footer");
    assert_eq!(s.doc.parts.get(&pasted_hdr).map(|p| p.kind), Some(PartKind::Header));
    assert_eq!(s.doc.parts.get(&pasted_ftr).map(|p| p.kind), Some(PartKind::Footer));
    assert_eq!(s.doc.plain_text(StoryRef::Part(pasted_hdr)), "A header");
    assert_eq!(s.doc.plain_text(StoryRef::Part(pasted_ftr)), "A footer");

    // DOCX export carries both headerReference and footerReference and their part XML.
    let bytes = crate::io::save_bytes("copied_accept_paste.docx", &s.doc).unwrap();
    let mut zip = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let names: Vec<String> = zip.names().map(|n| n.into_owned()).collect();
    let hdr_name = names.iter().find(|n| n.starts_with("word/header")).expect("exported DOCX ships header part").clone();
    let ftr_name = names.iter().find(|n| n.starts_with("word/footer")).expect("exported DOCX ships footer part").clone();
    let hdr_xml = String::from_utf8(zip.read(&hdr_name, 16 << 20).unwrap().unwrap()).unwrap();
    let ftr_xml = String::from_utf8(zip.read(&ftr_name, 16 << 20).unwrap().unwrap()).unwrap();
    assert!(hdr_xml.contains("A header"), "exported header preserves text: {hdr_xml}");
    assert!(ftr_xml.contains("A footer"), "exported footer preserves text: {ftr_xml}");
    let doc_xml = String::from_utf8(zip.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(doc_xml.contains("headerReference"), "document.xml carries headerReference");
    assert!(doc_xml.contains("footerReference"), "document.xml carries footerReference");
    let reopened = crate::io::open_bytes("copied_accept_paste.docx", &bytes).unwrap();
    assert_eq!(reopened.sections().len(), 2);
    let re_hdr = reopened.sections()[0].1.headers.default.expect("reopened section keeps header");
    let re_ftr = reopened.sections()[0].1.footers.default.expect("reopened section keeps footer");
    assert_eq!(reopened.plain_text(StoryRef::Part(re_hdr)), "A header");
    assert_eq!(reopened.plain_text(StoryRef::Part(re_ftr)), "A footer");

    // 2. Copy WITHOUT a subsequent Accept still pastes correctly with independent remapped parts.
    let (doc2, orig_hdr, orig_ftr) = build_doc();
    let mut s_no_acc = Session::new(doc2);
    s_no_acc.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![3]), off: 5 },
    };
    s_no_acc.run("edit.copy", &json!({})).unwrap();
    s_no_acc.sel = crate::Selection::caret(s_no_acc.doc.end_of(StoryRef::Body));
    s_no_acc.run("edit.paste", &json!({})).unwrap();
    let secs2 = s_no_acc.doc.sections();
    assert_eq!(secs2.len(), 3);
    assert_eq!(secs2[0].1.headers.default, Some(orig_hdr));
    assert_eq!(secs2[0].1.footers.default, Some(orig_ftr));
    let copy_hdr = secs2[1].1.headers.default.expect("pasted section has header");
    let copy_ftr = secs2[1].1.footers.default.expect("pasted section has footer");
    assert_ne!(copy_hdr, orig_hdr);
    assert_ne!(copy_ftr, orig_ftr);
    assert_eq!(s_no_acc.doc.plain_text(StoryRef::Part(copy_hdr)), "A header");
    assert_eq!(s_no_acc.doc.plain_text(StoryRef::Part(copy_ftr)), "A footer");

    // 3. Copy followed by Accept WITHOUT Paste does not resurrect the pruned parts in the doc.
    let (doc3, _, _) = build_doc();
    let mut s_no_paste = Session::new(doc3);
    s_no_paste.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![3]), off: 5 },
    };
    s_no_paste.run("edit.copy", &json!({})).unwrap();
    s_no_paste.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_no_paste.doc.sections().len(), 1);
    assert_eq!(s_no_paste.doc.last_section.headers, HeaderSet::default());
    assert_eq!(s_no_paste.doc.last_section.footers, HeaderSet::default());
    assert!(s_no_paste.doc.parts.values().all(|p| !matches!(p.kind, PartKind::Header | PartKind::Footer)));
}

/// #8093 (review thread 4734880859): when Accept/Reject and Move to Next removes an empty tracked
/// paragraph before a table and linked-move resolution subsequently joins earlier paragraphs, the
/// post-resolution navigation anchor must track that index shift so the next-change search lands
/// on a pending change inside the table rather than skipping to the paragraph after the table.
#[test]
fn accept_and_move_next_remaps_table_anchor_through_linked_move_join() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

    let build_doc = |move_del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision {
            kind: if move_del { RevisionKind::Delete } else { RevisionKind::Insert },
            author: "Alice".into(),
            date: "2026-11-29T00:00:00Z".into(),
            move_name: Some("move1".into()),
            date_utc: None,
        });
        doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));

        let mut p0 = Paragraph::with_text("P0", CharProps::default());
        let p1 = Paragraph::with_text("P1", CharProps::default());
        let mut p2 = Paragraph::new();
        if move_del {
            p0.mark.del = Some(0);
            p2.mark.del = Some(0);
        } else {
            p0.mark.ins = Some(0);
            p2.mark.ins = Some(0);
        }

        let mut table = sample_table_2x2();
        let mut cell0 = Paragraph::with_text("T ", CharProps::default());
        cell0.insert_text(cell0.len(), "tbl", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
        table.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(cell0))];

        let mut p4 = Paragraph::with_text("End ", CharProps::default());
        p4.insert_text(p4.len(), "p4", &CharProps { ins: Some(1), ..Default::default() }).unwrap();

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Para(p1)),
            Arc::new(Block::Para(p2)),
            Arc::new(Block::Table(table)),
            Arc::new(Block::Para(p4)),
        ];
        doc
    };

    // Accept and Move to Next at empty P2: P2 is removed, then linked-move resolution joins P0
    // with P1, shifting the table from [2] to [1]. Next-change search must land on "tbl" in the
    // table at [1, 0, 0, 0], not skip to "p4" in P4 at [2].
    let mut s_acc = Session::new(build_doc(true));
    s_acc.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 });
    s_acc.run("review.accept", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_acc.doc.body), ["P:P0P1", "T:2x2", "P:End p4"]);
    let (a, b) = s_acc.sel.ordered();
    assert_eq!(a, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 2 });
    assert_eq!(b, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 5 });

    // Symmetric Reject and Move to Next when P0 and P2 belong to a tracked move insertion.
    let mut s_rej = Session::new(build_doc(false));
    s_rej.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 });
    s_rej.run("review.reject", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:P0P1", "T:2x2", "P:End p4"]);
    let (a, b) = s_rej.sel.ordered();
    assert_eq!(a, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 2 });
    assert_eq!(b, Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 5 });

    // With next: false and the earlier join, the remapped caret itself lands at [1, 0, 0, 0].
    let mut s_acc_stay = Session::new(build_doc(true));
    s_acc_stay.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 });
    s_acc_stay.run("review.accept", &json!({"next": false})).unwrap();
    assert_eq!(block_shapes(&s_acc_stay.doc.body), ["P:P0P1", "T:2x2", "P:End p4"]);
    assert_eq!(s_acc_stay.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }));

    // Without an earlier join, the post-resolution position still lands on the table at the
    // vacated index [2, 0, 0, 0] (with next: false, caret sits at start of the table's first cell).
    let mut no_join = build_doc(true);
    no_join.para_mut(StoryRef::Body, &Path(vec![0])).unwrap().mark.del = None;
    let mut s_no_join = Session::new(no_join);
    s_no_join.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 });
    s_no_join.run("review.accept", &json!({"next": false})).unwrap();
    assert_eq!(block_shapes(&s_no_join.doc.body), ["P:P0", "P:P1", "T:2x2", "P:End p4"]);
    assert_eq!(s_no_join.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 0 }));
}

/// #8093 (review thread 4824264214): saving a body range with a deleted sectioned paragraph as an
/// interior block into the document's Quick Parts glossary (`"in": "document"`) keeps references
/// to the header/footer part ids in `Document::glossary`. Accepting the deletion must preserve
/// those parts without giving the surviving body section a header or footer, so inserting the
/// saved Quick Part in memory restores them intact. (DOCX round-trip persistence of newly saved
/// glossary sections and glossary-only header/footer stories is currently limited by pinned
/// `craft-libs@476e89c`, whose glossary writer passes `top = false` and flushes `wr.hf` earlier.)
#[test]
fn accept_keeps_hf_parts_referenced_by_document_quick_parts() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef, section::HeaderSet};

    let mut doc = Document::new();
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("A header", CharProps::default())))]);
    let ftr = doc.add_part(PartKind::Footer, vec![Arc::new(Block::Para(Paragraph::with_text("A footer", CharProps::default())))]);
    let mut sec = doc.last_section.clone();
    sec.headers.default = Some(hdr);
    sec.footers.default = Some(ftr);
    let mut middle = tracked_para("Middle", 0, true);
    middle.section = Some(Box::new(sec));
    doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(middle)),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let mut s = Session::new(doc);
    s.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 0 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![3]), off: 5 },
    };
    s.run("insert.quickParts", &json!({"save": "SavedSec", "in": "document"})).unwrap();

    // Accepting the deletion removes the body section break without giving the surviving body
    // section a header or footer, yet keeps the header/footer parts alive for the document Quick
    // Part that still references them.
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(s.doc.sections().len(), 1);
    assert_eq!(s.doc.last_section.headers, HeaderSet::default());
    assert_eq!(s.doc.last_section.footers, HeaderSet::default());
    assert_eq!(s.doc.parts.get(&hdr).map(|p| p.kind), Some(PartKind::Header), "glossary-referenced header stays live");
    assert_eq!(s.doc.parts.get(&ftr).map(|p| p.kind), Some(PartKind::Footer), "glossary-referenced footer stays live");

    // Inserting the saved document Quick Part restores its interior section's header and footer.
    s.sel = crate::Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.quickParts", &json!({"insert": "SavedSec"})).unwrap();
    let sections = s.doc.sections();
    assert_eq!(sections.len(), 2, "inserted Quick Part restores its interior section break");
    let inserted_hdr = sections[0].1.headers.default.expect("inserted Quick Part keeps its header");
    let inserted_ftr = sections[0].1.footers.default.expect("inserted Quick Part keeps its footer");
    assert_eq!(s.doc.plain_text(StoryRef::Part(inserted_hdr)), "A header");
    assert_eq!(s.doc.plain_text(StoryRef::Part(inserted_ftr)), "A footer");
    assert_eq!(s.doc.last_section.headers, HeaderSet::default(), "surviving trailing body section stays headerless");
    assert_eq!(s.doc.last_section.footers, HeaderSet::default(), "surviving trailing body section stays footerless");
}

/// #8093 (review thread 4824264224): single `review.accept` on a deleted sectioned paragraph
/// before a table must keep header/footer parts still referenced by an unresolved surviving
/// section's `fmt_change.old` snapshot, while still pruning parts with no surviving reference
/// anywhere. (Once `fmt_change` is consumed by Accept All / Reject All, those unreferenced
/// snapshot parts are pruned; `fmt_revisions::resolve_section` intentionally keeps current
/// headers/footers on Reject per ECMA-376 §17.13.5.32 `CT_SectPrBase`.)
#[test]
fn accept_keeps_hf_parts_referenced_by_pending_section_revision() {
    use std::sync::Arc;
    use wordcraft_doc::{
        Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef,
        props::PropChange,
        section::{HeaderSet, SectionProps},
    };

    let mut doc = Document::new();
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-11-29T00:00:00Z"));

    let hist_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Historical header", CharProps::default())))]);
    let hist_ftr = doc.add_part(PartKind::Footer, vec![Arc::new(Block::Para(Paragraph::with_text("Historical footer", CharProps::default())))]);
    let orphan_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Orphan header", CharProps::default())))]);

    // Deleted section before the table references both the historical parts and an orphan header.
    let mut dropped_sec = doc.last_section.clone();
    dropped_sec.headers.default = Some(hist_hdr);
    dropped_sec.headers.first = Some(orphan_hdr);
    dropped_sec.footers.default = Some(hist_ftr);
    let mut middle = Paragraph::new();
    middle.mark.del = Some(0);
    middle.section = Some(Box::new(dropped_sec));

    // Surviving section has no current header/footer slots, but its pending `fmt_change.old`
    // snapshot still references `hist_hdr` and `hist_ftr`.
    let mut old_sec = SectionProps::default();
    old_sec.headers.default = Some(hist_hdr);
    old_sec.footers.default = Some(hist_ftr);
    doc.last_section.fmt_change = PropChange::boxed(1, old_sec);

    doc.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(middle)),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
    ];

    let mut s = Session::new(doc);
    s.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1]), off: 0 });
    s.run("review.accept", &json!({})).unwrap();

    assert_eq!(block_shapes(&s.doc.body), ["P:Before", "T:2x2", "P:After"]);
    assert_eq!(s.doc.sections().len(), 1);
    assert_eq!(s.doc.last_section.headers, HeaderSet::default(), "surviving section keeps its current headerless slots");
    assert_eq!(s.doc.last_section.footers, HeaderSet::default(), "surviving section keeps its current footerless slots");
    assert_eq!(
        s.doc.last_section.fmt_change.as_deref().and_then(|ch| ch.old.headers.default),
        Some(hist_hdr),
        "surviving section's pending fmt_change still references hist_hdr"
    );
    assert_eq!(s.doc.parts.get(&hist_hdr).map(|p| p.kind), Some(PartKind::Header), "hist_hdr referenced by fmt_change.old must stay live");
    assert_eq!(s.doc.parts.get(&hist_ftr).map(|p| p.kind), Some(PartKind::Footer), "hist_ftr referenced by fmt_change.old must stay live");
    assert!(!s.doc.parts.contains_key(&orphan_hdr), "unreferenced orphan_hdr must still be pruned");
}

/// #8093 (#8152): Accept All / Reject All must not leave historical header/footer parts orphaned
/// in `doc.parts` once a section's `fmt_change` snapshot is consumed (both when the snapshot lived
/// on a surviving section like `last_section` and when it lived on the dropped section carrier).
#[test]
fn accept_all_prunes_hf_parts_from_consumed_section_fmt_change_snapshots() {
    use std::sync::Arc;
    use wordcraft_doc::{
        Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef,
        props::PropChange,
        section::{HeaderSet, SectionProps},
    };

    // Reproduction A: snapshot on surviving `last_section`, deleted/inserted carrier before table.
    let build_doc_a = |del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        doc.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-11-29T00:00:00Z"));
        let hist_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Historical header", CharProps::default())))]);
        let hist_ftr = doc.add_part(PartKind::Footer, vec![Arc::new(Block::Para(Paragraph::with_text("Historical footer", CharProps::default())))]);
        let orphan_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Orphan header", CharProps::default())))]);
        let mut dropped = doc.last_section.clone();
        dropped.headers.default = Some(hist_hdr);
        dropped.headers.first = Some(orphan_hdr);
        dropped.footers.default = Some(hist_ftr);
        let mut mid = Paragraph::new();
        if del {
            mid.mark.del = Some(0);
        } else {
            mid.mark.ins = Some(0);
        }
        mid.section = Some(Box::new(dropped));
        let mut old = SectionProps::default();
        old.headers.default = Some(hist_hdr);
        old.footers.default = Some(hist_ftr);
        doc.last_section.fmt_change = PropChange::boxed(1, old);
        doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
            Arc::new(Block::Para(mid)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
        ];
        (doc, hist_hdr, hist_ftr, orphan_hdr)
    };

    for (del, cmd) in [(true, "review.acceptAll"), (false, "review.rejectAll")] {
        let (doc_a, hist_hdr_a, hist_ftr_a, orphan_hdr_a) = build_doc_a(del);
        let mut sa = Session::new(doc_a);
        sa.run(cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&sa.doc.body), ["P:Before", "T:2x2", "P:After"], "Repro A ({cmd})");
        assert!(sa.doc.last_section.fmt_change.is_none(), "Repro A ({cmd}): snapshot consumed");
        assert_eq!(sa.doc.last_section.headers, HeaderSet::default(), "Repro A ({cmd})");
        assert_eq!(sa.doc.last_section.footers, HeaderSet::default(), "Repro A ({cmd})");
        assert!(!sa.doc.parts.contains_key(&orphan_hdr_a), "Repro A ({cmd}): orphan_hdr pruned");
        assert!(!sa.doc.parts.contains_key(&hist_hdr_a), "Repro A ({cmd}): hist_hdr pruned once last_section fmt_change is consumed");
        assert!(!sa.doc.parts.contains_key(&hist_ftr_a), "Repro A ({cmd}): hist_ftr pruned once last_section fmt_change is consumed");
    }

    // Reproduction B: snapshot on the dropped carrier itself (historical ids only in fmt_change.old).
    let build_doc_b = |del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        doc.revisions.push(Revision::new(RevisionKind::Format, "Bob", "2026-11-29T00:00:00Z"));
        let hist_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Historical header", CharProps::default())))]);
        let hist_ftr = doc.add_part(PartKind::Footer, vec![Arc::new(Block::Para(Paragraph::with_text("Historical footer", CharProps::default())))]);
        let orphan_hdr = doc.add_part(PartKind::Header, vec![Arc::new(Block::Para(Paragraph::with_text("Orphan header", CharProps::default())))]);
        let mut old_sec = SectionProps::default();
        old_sec.headers.default = Some(hist_hdr);
        old_sec.footers.default = Some(hist_ftr);
        let mut dropped = doc.last_section.clone();
        dropped.headers.first = Some(orphan_hdr);
        dropped.fmt_change = PropChange::boxed(1, old_sec);
        let mut mid = Paragraph::new();
        if del {
            mid.mark.del = Some(0);
        } else {
            mid.mark.ins = Some(0);
        }
        mid.section = Some(Box::new(dropped));
        doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
            Arc::new(Block::Para(mid)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("After", CharProps::default()))),
        ];
        (doc, hist_hdr, hist_ftr, orphan_hdr)
    };

    for (del, all_cmd, one_cmd) in [(true, "review.acceptAll", "review.accept"), (false, "review.rejectAll", "review.reject")] {
        let (doc_b_all, hist_hdr_b, hist_ftr_b, orphan_hdr_b) = build_doc_b(del);
        let mut sb_all = Session::new(doc_b_all);
        sb_all.run(all_cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&sb_all.doc.body), ["P:Before", "T:2x2", "P:After"], "Repro B ({all_cmd})");
        assert!(!sb_all.doc.parts.contains_key(&orphan_hdr_b), "Repro B ({all_cmd}): orphan_hdr pruned");
        assert!(!sb_all.doc.parts.contains_key(&hist_hdr_b), "Repro B ({all_cmd}): hist_hdr pruned");
        assert!(!sb_all.doc.parts.contains_key(&hist_ftr_b), "Repro B ({all_cmd}): hist_ftr pruned");

        let (doc_b_one, hist_hdr_one, hist_ftr_one, orphan_hdr_one) = build_doc_b(del);
        let mut sb_one = Session::new(doc_b_one);
        sb_one.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1]), off: 0 });
        sb_one.run(one_cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&sb_one.doc.body), ["P:Before", "T:2x2", "P:After"], "Repro B ({one_cmd})");
        assert!(!sb_one.doc.parts.contains_key(&orphan_hdr_one), "Repro B ({one_cmd}): orphan_hdr pruned");
        assert!(!sb_one.doc.parts.contains_key(&hist_hdr_one), "Repro B ({one_cmd}): hist_hdr pruned");
        assert!(!sb_one.doc.parts.contains_key(&hist_ftr_one), "Repro B ({one_cmd}): hist_ftr pruned");
    }

    // Control: a historical header still referenced by a document Quick Part must survive Accept All
    // even after `last_section.fmt_change` is consumed, while unreferenced parts are still pruned.
    let (mut doc_ctrl, hist_hdr_c, hist_ftr_c, orphan_hdr_c) = build_doc_a(true);
    let mut qp_sec = SectionProps::default();
    qp_sec.headers.default = Some(hist_hdr_c);
    let mut qp_para = Paragraph::with_text("Saved", CharProps::default());
    qp_para.section = Some(Box::new(qp_sec));
    doc_ctrl.glossary.push(wordcraft_doc::BuildingBlock {
        name: "KeepHistHdr".into(),
        gallery: "Quick Parts".into(),
        category: "General".into(),
        blocks: vec![Arc::new(Block::Para(qp_para))],
        ..Default::default()
    });
    let mut sc = Session::new(doc_ctrl);
    sc.run("review.acceptAll", &json!({})).unwrap();
    assert!(sc.doc.parts.contains_key(&hist_hdr_c), "control: glossary-referenced hist_hdr survives");
    assert!(!sc.doc.parts.contains_key(&hist_ftr_c), "control: unreferenced hist_ftr is pruned");
    assert!(!sc.doc.parts.contains_key(&orphan_hdr_c), "control: unreferenced orphan_hdr is pruned");
}

/// #8093 (review thread 4824264195): when Accept All (or Reject All) removes a tracked-deleted
/// (or tracked-inserted) empty paragraph before a table, a caret or selection endpoint inside the
/// shifted table cell must remap with the table instead of clamping into the trailing paragraph,
/// while positions before the removed block stay unchanged.
#[test]
fn accept_all_keeps_caret_in_table_cell_after_removing_deleted_para() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

    let build_doc = |del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        let mut middle = Paragraph::new();
        if del {
            middle.mark.del = Some(0);
        } else {
            middle.mark.ins = Some(0);
        }
        doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
            Arc::new(Block::Para(middle)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        doc
    };

    // Caret in first table cell [2, 0, 0, 0] remaps to [1, 0, 0, 0] instead of clamping to Tail.
    let mut s_acc = Session::new(build_doc(true));
    s_acc.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 1 });
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_acc.doc.body), ["P:Before", "T:2x2", "P:Tail"]);
    assert_eq!(s_acc.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 }));

    // Range selection spanning from Before [0] into the table cell [2, 0, 0, 0]: anchor before
    // the removed block stays unchanged while focus in the table cell remaps to [1, 0, 0, 0].
    let mut s_range = Session::new(build_doc(true));
    s_range.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 3 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 1 },
    };
    s_range.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(
        s_range.sel,
        crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 3 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 },
        }
    );

    // Caret before the removed block stays completely unchanged.
    let mut s_before = Session::new(build_doc(true));
    s_before.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![0]), off: 4 });
    s_before.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_before.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![0]), off: 4 }));

    // Caret in Tail [3] remaps once to [2] (no double-decrement).
    let mut s_tail = Session::new(build_doc(true));
    s_tail.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![3]), off: 2 });
    s_tail.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_tail.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 2 }));

    // Symmetric Reject All on an empty tracked-inserted paragraph before the table.
    let mut s_rej = Session::new(build_doc(false));
    s_rej.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 1 });
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:Before", "T:2x2", "P:Tail"]);
    assert_eq!(s_rej.sel, crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 }));
}

/// #8093 (#8152): when Accept All or Reject All removes two adjacent tracked empty paragraphs
/// before a table, an endpoint in the removed paragraph adjacent to the table must move into the
/// table's first cell and shift with the table through the earlier removal instead of staying at
/// a stale block index and landing past the table in Tail.
#[test]
fn bulk_resolve_two_adjacent_empty_paras_before_table_keeps_endpoint_before_tail() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};

    let build_doc = |del: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        let make_empty = || {
            let mut p = Paragraph::new();
            if del {
                p.mark.del = Some(0);
            } else {
                p.mark.ins = Some(0);
            }
            p
        };
        doc.body = vec![
            Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
            Arc::new(Block::Para(make_empty())),
            Arc::new(Block::Para(make_empty())),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        doc
    };

    for (del, cmd) in [(true, "review.acceptAll"), (false, "review.rejectAll")] {
        // Range from P2 [2]@0 into Table cell [3, 0, 0, 0]@1: anchor must not end up past Table in Tail [2]@0.
        let mut s_range = Session::new(build_doc(del));
        s_range.sel = crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![3, 0, 0, 0]), off: 1 },
        };
        s_range.run(cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_range.doc.body), ["P:Before", "T:2x2", "P:Tail"], "{cmd}");
        assert_eq!(
            s_range.sel,
            crate::Selection {
                anchor: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 },
                focus: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 },
            },
            "{cmd}: range anchor from P2 must land at start of first table cell, before focus"
        );

        // Caret in P2 [2]@0 must also move into the table's first cell [1, 0, 0, 0]@0, not Tail [2]@0.
        let mut s_caret = Session::new(build_doc(del));
        s_caret.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![2]), off: 0 });
        s_caret.run(cmd, &json!({})).unwrap();
        assert_eq!(
            s_caret.sel,
            crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 }),
            "{cmd}: caret in P2 must land at start of first table cell"
        );

        // Range from P1 [1]@0 into Table cell [3, 0, 0, 0]@1 stays ordered inside the shifted table.
        let mut s_p1 = Session::new(build_doc(del));
        s_p1.sel = crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![1]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![3, 0, 0, 0]), off: 1 },
        };
        s_p1.run(cmd, &json!({})).unwrap();
        assert_eq!(
            s_p1.sel,
            crate::Selection {
                anchor: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 },
                focus: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 },
            },
            "{cmd}: range anchor from P1 must land at start of first table cell"
        );
    }
}

/// #8093 (#8152, thread 4830744370): in a three-section document where section 1's header is open
/// and section 2 inherits it, dropping section 0's break before a table during Accept All (or
/// Reject All) must remap `hf_section` from 1 to 0 so subsequent page-setup edits still target the
/// section whose header is open rather than the inheriting later section. When no earlier break is
/// removed, `hf_section` stays unchanged.
#[test]
fn accept_all_dropping_earlier_section_break_before_table_remaps_hf_section() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let build_doc = |del: bool, drop_sec0_break: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        let h1 = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Sec1 Header", CharProps::default()))]);

        let mut p0 = if drop_sec0_break { Paragraph::new() } else { Paragraph::with_text("Keep", CharProps::default()) };
        if drop_sec0_break {
            if del {
                p0.mark.del = Some(0);
            } else {
                p0.mark.ins = Some(0);
            }
        } else {
            // Tracked text change in section 0 that does NOT drop its section break.
            p0.runs[0].props = CharProps { del: del.then_some(0), ins: (!del).then_some(0), ..Default::default() };
        }
        p0.section = Some(Box::new(SectionProps::default()));

        let mut sec1 = SectionProps { margin_top: 72.0, ..Default::default() };
        sec1.headers.default = Some(h1);
        let mut p2 = Paragraph::with_text("Sec1 body", CharProps::default());
        p2.section = Some(Box::new(sec1));

        let p3 = Paragraph::with_text("Sec2 body", CharProps::default());
        doc.last_section = SectionProps { margin_top: 72.0, ..Default::default() };
        // Section 2 leaves headers.default = None, inheriting h1 from section 1.
        doc.body = vec![Arc::new(Block::Para(p0)), Arc::new(Block::Table(sample_table_2x2())), Arc::new(Block::Para(p2)), Arc::new(Block::Para(p3))];
        (doc, h1)
    };

    for (del, cmd) in [(true, "review.acceptAll"), (false, "review.rejectAll")] {
        let (doc, h1) = build_doc(del, true);
        let mut s = Session::new(doc);
        // Open section 1's header via page 1 (section 1) so `hf_section` is set to Some(1).
        s.run("insert.editHeader", &json!({"page": 1})).unwrap();
        assert_eq!(s.sel.focus.story, StoryRef::Part(h1));
        assert_eq!(s.hf_section, Some(1), "{cmd}: precondition hf_section == Some(1)");

        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.sections().len(), 2, "{cmd}: section 0 break before table dropped");
        assert_eq!(s.sel.focus.story, StoryRef::Part(h1), "{cmd}: open header survives");
        assert_eq!(s.hf_section, Some(0), "{cmd}: hf_section must remap 1 -> 0");

        // A subsequent margin edit must change new section 0 (formerly section 1), not new section 1 (formerly section 2).
        s.run("layout.margins", &json!({"top": 108.0})).unwrap();
        let secs = s.doc.sections();
        assert!((secs[0].1.margin_top - 108.0).abs() < 0.01, "{cmd}: former section 1 (now 0) must get top=108, got {}", secs[0].1.margin_top);
        assert!((secs[1].1.margin_top - 72.0).abs() < 0.01, "{cmd}: former section 2 (now 1) must keep top=72, got {}", secs[1].1.margin_top);
    }

    // Control: when no earlier section break is removed, `hf_section` stays at Some(1) and a
    // margin edit continues targeting section 1.
    let (doc_ctrl, h1_ctrl) = build_doc(true, false);
    let mut sc = Session::new(doc_ctrl);
    sc.run("insert.editHeader", &json!({"page": 1})).unwrap();
    assert_eq!(sc.sel.focus.story, StoryRef::Part(h1_ctrl));
    assert_eq!(sc.hf_section, Some(1));
    sc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(sc.doc.sections().len(), 3, "control: section 0 break preserved");
    assert_eq!(sc.hf_section, Some(1), "control: hf_section preserved when no earlier break dropped");
    sc.run("layout.margins", &json!({"top": 108.0})).unwrap();
    let secs = sc.doc.sections();
    assert!((secs[1].1.margin_top - 108.0).abs() < 0.01, "control: section 1 must get top=108");
    assert!((secs[2].1.margin_top - 72.0).abs() < 0.01, "control: section 2 must keep top=72");
}

/// #8093 (#8152, thread 4871746092): gating `section_index_of` in `remove_resolved_mark` on
/// `hf_section.is_some()` must still drop tracked section breaks before tables and prune their
/// orphan header/footer parts when no header/footer is open, and still remap `hf_section`
/// accurately across multiple earlier dropped section breaks when one is open.
#[test]
fn remove_resolved_mark_drops_section_breaks_with_and_without_open_hf() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let build_doc = || {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        let h0 = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Sec0 Orphan", CharProps::default()))]);
        let h1 = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Sec1 Orphan", CharProps::default()))]);
        let h2 = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Sec2 Live", CharProps::default()))]);

        let mut sec0 = SectionProps::default();
        sec0.headers.default = Some(h0);
        let mut p0 = Paragraph::new();
        p0.mark.del = Some(0);
        p0.section = Some(Box::new(sec0));

        let mut sec1 = SectionProps::default();
        sec1.headers.default = Some(h1);
        let mut p2 = Paragraph::new();
        p2.mark.del = Some(0);
        p2.section = Some(Box::new(sec1));

        let mut sec2 = SectionProps { margin_top: 72.0, ..Default::default() };
        sec2.headers.default = Some(h2);
        let mut p4 = Paragraph::with_text("Sec2 body", CharProps::default());
        p4.section = Some(Box::new(sec2));

        let p5 = Paragraph::with_text("Sec3 body", CharProps::default());
        doc.last_section = SectionProps { margin_top: 72.0, ..Default::default() };

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(p2)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(p4)),
            Arc::new(Block::Para(p5)),
        ];
        (doc, h0, h1, h2)
    };

    // No header/footer open (`hf_section == None`): both deleted section breaks before tables still
    // drop and prune their orphan headers (while the separator between the two tables survives).
    let (doc_closed, h0, h1, h2) = build_doc();
    let mut s_closed = Session::new(doc_closed);
    assert_eq!(s_closed.hf_section, None);
    s_closed.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_closed.hf_section, None);
    assert!(!s_closed.doc.parts.contains_key(&h0), "sec0 orphan header must be pruned when hf_section is None");
    assert!(s_closed.doc.parts.contains_key(&h1), "sec1 separator between two tables stays, keeping h1");
    assert!(s_closed.doc.parts.contains_key(&h2), "live sec2 header must survive");
    assert_eq!(s_closed.doc.sections().len(), 3, "sec0 break before table dropped, sec1 separator between tables kept");

    // With header open on section 2 (`hf_section == Some(2)`), dropping two earlier section breaks
    // before tables (separated by a body paragraph so both are removable) remaps `hf_section` 2 -> 0.
    let mut doc_open = Document::new();
    doc_open.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let oh0 = doc_open.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Orphan0", CharProps::default()))]);
    let oh1 = doc_open.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Orphan1", CharProps::default()))]);
    let oh2 = doc_open.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Live2", CharProps::default()))]);

    let mut s0 = SectionProps::default();
    s0.headers.default = Some(oh0);
    let mut op0 = Paragraph::new();
    op0.mark.del = Some(0);
    op0.section = Some(Box::new(s0));

    let mut s1 = SectionProps::default();
    s1.headers.default = Some(oh1);
    let mut op3 = Paragraph::new();
    op3.mark.del = Some(0);
    op3.section = Some(Box::new(s1));

    let mut s2 = SectionProps { margin_top: 72.0, ..Default::default() };
    s2.headers.default = Some(oh2);
    let mut op5 = Paragraph::with_text("Sec2 body", CharProps::default());
    op5.section = Some(Box::new(s2));

    let op6 = Paragraph::with_text("Sec3 body", CharProps::default());
    doc_open.last_section = SectionProps { margin_top: 72.0, ..Default::default() };
    doc_open.body = vec![
        Arc::new(Block::Para(op0)),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(Paragraph::with_text("Between", CharProps::default()))),
        Arc::new(Block::Para(op3)),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(op5)),
        Arc::new(Block::Para(op6)),
    ];

    let mut s_open = Session::new(doc_open);
    s_open.run("insert.editHeader", &json!({"page": 2})).unwrap();
    assert_eq!(s_open.sel.focus.story, StoryRef::Part(oh2));
    assert_eq!(s_open.hf_section, Some(2));
    s_open.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s_open.doc.sections().len(), 2, "both earlier section breaks before tables dropped");
    assert!(!s_open.doc.parts.contains_key(&oh0));
    assert!(!s_open.doc.parts.contains_key(&oh1));
    assert!(s_open.doc.parts.contains_key(&oh2));
    assert_eq!(s_open.hf_section, Some(0), "hf_section must remap 2 -> 0 across two dropped breaks");
    s_open.run("layout.margins", &json!({"top": 108.0})).unwrap();
    let secs = s_open.doc.sections();
    assert!((secs[0].1.margin_top - 108.0).abs() < 0.01);
    assert!((secs[1].1.margin_top - 72.0).abs() < 0.01);
}

/// #8093 (#8152, thread 4901554039): when a protected document rejects a review resolution after
/// `remove_resolved_mark` has already remapped `hf_section`, command rollback must restore
/// `hf_section` alongside the document, selection, and `hf_return`, while keeping the remapped
/// hint when resolution succeeds.
#[test]
fn rejected_review_resolve_restores_hf_section() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, InlineObject, Paragraph, PartKind, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let mut doc = Document::new();
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
    let h0 = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Sec0 Header", CharProps::default()))]);
    let shared_hdr = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Shared Header", CharProps::default()))]);

    let mut sec0 = SectionProps::default();
    sec0.headers.default = Some(h0);
    let mut p0 = Paragraph::new();
    p0.mark.del = Some(0);
    p0.section = Some(Box::new(sec0));

    let mut sec1 = SectionProps::default();
    sec1.headers.default = Some(shared_hdr);
    let mut p2 = Paragraph::with_text("Sec1 body", CharProps::default());
    p2.section = Some(Box::new(sec1));

    let mut p3 = Paragraph::with_text("Sec2 editable", CharProps::default());
    p3.insert_object(p3.len(), InlineObject::PermEnd { id: 1 }, &CharProps::default()).unwrap();
    p3.insert_object(0, InlineObject::PermStart { id: 1, group: "everyone".into(), editor: String::new() }, &CharProps::default()).unwrap();

    doc.body = vec![Arc::new(Block::Para(p0)), Arc::new(Block::Table(sample_table_2x2())), Arc::new(Block::Para(p2)), Arc::new(Block::Para(p3))];
    doc.settings.protection = Some("readOnly".into());

    let mut s = Session::new(doc);
    s.run("insert.editHeader", &json!({"page": 2})).unwrap();
    assert_eq!(s.sel.focus.story, StoryRef::Part(shared_hdr));
    assert_eq!(s.hf_section, Some(2));
    assert_eq!(crate::cmd::page::section_of_part(&s, shared_hdr), 2);

    let err = s.run("review.acceptAll", &json!({})).unwrap_err();
    assert!(matches!(err, crate::CmdError::Disabled(_)), "protection post-check must reject section removal: {err:?}");
    assert_eq!(s.doc.sections().len(), 3, "rejected acceptAll must roll back the section break");
    assert_eq!(s.sel.focus.story, StoryRef::Part(shared_hdr));
    assert_eq!(s.hf_section, Some(2), "rollback must restore hf_section to section 2");
    assert_eq!(crate::cmd::page::section_of_part(&s, shared_hdr), 2, "section lookup must stay on section 2");

    // Once protection is lifted, Accept All succeeds and keeps the remapped section hint (2 -> 1).
    s.run("review.restrict", &json!({"stop": true})).unwrap();
    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.sections().len(), 2);
    assert_eq!(s.hf_section, Some(1), "successful acceptAll must keep remapped hf_section");
    assert_eq!(crate::cmd::page::section_of_part(&s, shared_hdr), 1);
}

/// #8093 (#8152, thread 4871746128): when pruning removes the active header or footer story during
/// Accept All / Reject All (or linked-move resolve), selection must move to the remapped
/// `hf_return` and `hf_return`/`hf_section` must be cleared; when the active story survives, the
/// selection stays in it and Close Header still returns to the remapped body position.
#[test]
fn pruning_active_hf_restores_remapped_return_and_clears_hf_state() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Pos, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let build_bulk_doc = |del: bool, footer: bool, shared_with_last: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(if del { RevisionKind::Delete } else { RevisionKind::Insert }, "Alice", "2026-11-29T00:00:00Z"));
        let kind = if footer { PartKind::Footer } else { PartKind::Header };
        let active_id = doc.add_part(kind, vec![para_block(Paragraph::with_text("Active HF", CharProps::default()))]);
        let other_id = doc.add_part(kind, vec![para_block(Paragraph::with_text("Other HF", CharProps::default()))]);

        let mut sec0 = SectionProps::default();
        if footer {
            sec0.footers.default = Some(active_id);
        } else {
            sec0.headers.default = Some(active_id);
        }
        let mut p0 = Paragraph::new();
        if del {
            p0.mark.del = Some(0);
        } else {
            p0.mark.ins = Some(0);
        }
        p0.section = Some(Box::new(sec0));

        let last_ref = if shared_with_last { active_id } else { other_id };
        if footer {
            doc.last_section.footers.default = Some(last_ref);
        } else {
            doc.last_section.headers.default = Some(last_ref);
        }

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        (doc, active_id)
    };

    // 1. Accept All (header + footer) and Reject All (header) pruning the sole-referenced active story.
    for (del, footer, resolve_cmd, edit_cmd) in [
        (true, false, "review.acceptAll", "insert.editHeader"),
        (true, true, "review.acceptAll", "insert.editFooter"),
        (false, false, "review.rejectAll", "insert.editHeader"),
    ] {
        let (doc, active_id) = build_bulk_doc(del, footer, false);
        let mut s = Session::new(doc);
        s.sel = crate::Selection::caret(Pos::body(3, 2)); // "Tail"@2
        s.run(edit_cmd, &json!({"page": 0})).unwrap();
        assert_eq!(s.sel.focus.story, StoryRef::Part(active_id));
        assert_eq!(s.hf_return, Some(crate::Selection::caret(Pos::body(3, 2))));
        assert_eq!(s.hf_section, Some(0));

        s.run(resolve_cmd, &json!({})).unwrap();
        assert!(!s.doc.parts.contains_key(&active_id), "{resolve_cmd} ({edit_cmd}): active part must be pruned");
        assert_eq!(s.sel, crate::Selection::caret(Pos::body(2, 2)), "{resolve_cmd} ({edit_cmd}): selection must move to remapped hf_return (Tail@2)");
        assert_eq!(s.hf_return, None, "{resolve_cmd} ({edit_cmd}): hf_return must be cleared");
        assert_eq!(s.hf_section, None, "{resolve_cmd} ({edit_cmd}): hf_section must be cleared");
    }

    // 2. Control: active header survives because last_section also references it -> stay in header
    //    and Close Header still returns to the remapped body position (Tail@2).
    let (doc_keep, active_id) = build_bulk_doc(true, false, true);
    let mut s_keep = Session::new(doc_keep);
    s_keep.sel = crate::Selection::caret(Pos::body(3, 2));
    s_keep.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s_keep.sel.focus.story, StoryRef::Part(active_id));

    s_keep.run("review.acceptAll", &json!({})).unwrap();
    assert!(s_keep.doc.parts.contains_key(&active_id), "shared header must survive");
    assert_eq!(s_keep.sel.focus.story, StoryRef::Part(active_id), "selection must remain in surviving header");
    assert_eq!(s_keep.hf_return, Some(crate::Selection::caret(Pos::body(2, 2))));

    s_keep.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s_keep.sel, crate::Selection::caret(Pos::body(2, 2)), "Close Header returns to remapped Tail@2");
    assert_eq!(s_keep.hf_return, None);
    assert_eq!(s_keep.hf_section, None);

    // 3. Linked-move resolve inside the active header pruning that header when the body source
    //    section before a table is its sole reference.
    let mut doc_mv = Document::new();
    doc_mv.revisions.push(Revision {
        kind: RevisionKind::Delete,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_mv.revisions.push(Revision {
        kind: RevisionKind::Insert,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    let mv_hdr = doc_mv.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Moved", CharProps { ins: Some(1), ..Default::default() }))]);
    let other_hdr = doc_mv.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Other", CharProps::default()))]);
    let mut sec0 = SectionProps::default();
    sec0.headers.default = Some(mv_hdr);
    let mut src_p = Paragraph::with_text("Moved", CharProps { del: Some(0), ..Default::default() });
    src_p.mark.del = Some(0);
    src_p.section = Some(Box::new(sec0));
    doc_mv.last_section.headers.default = Some(other_hdr);
    doc_mv.body = vec![
        Arc::new(Block::Para(src_p)),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
        Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
    ];

    let mut s_mv = Session::new(doc_mv);
    s_mv.sel = crate::Selection::caret(Pos::body(3, 2));
    s_mv.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s_mv.sel.focus.story, StoryRef::Part(mv_hdr));
    s_mv.run("review.accept", &json!({})).unwrap();
    assert!(!s_mv.doc.parts.contains_key(&mv_hdr), "sole-referenced active header must be pruned after linked-move resolve");
    assert_eq!(s_mv.sel, crate::Selection::caret(Pos::body(2, 2)), "selection must move to remapped hf_return (Tail@2)");
    assert_eq!(s_mv.hf_return, None);
    assert_eq!(s_mv.hf_section, None);
}

/// #8093 (#8152, thread 4901554044): when Accept All removes the only body section referencing the
/// open header while a saved Quick Part keeps the part alive, the part must remain in `doc.parts`
/// for the Quick Part, but header editing must exit to the remapped `hf_return`; when a surviving
/// body section still references the header, editing must remain in the header.
#[test]
fn accept_all_exits_header_editing_when_only_quick_part_references_it() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, BuildingBlock, CharProps, Paragraph, PartKind, Pos, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let build_doc = |shared_with_last: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        let active_id = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("QP Header", CharProps::default()))]);
        let other_id = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Other Header", CharProps::default()))]);

        let mut sec0 = SectionProps::default();
        sec0.headers.default = Some(active_id);
        let mut p0 = Paragraph::new();
        p0.mark.del = Some(0);
        p0.section = Some(Box::new(sec0));

        doc.last_section.headers.default = Some(if shared_with_last { active_id } else { other_id });

        let mut qp_sec = SectionProps::default();
        qp_sec.headers.default = Some(active_id);
        let mut qp_para = Paragraph::with_text("Saved", CharProps::default());
        qp_para.section = Some(Box::new(qp_sec));
        doc.glossary.push(BuildingBlock {
            name: "KeepHdr".into(),
            gallery: "Quick Parts".into(),
            category: "General".into(),
            blocks: vec![Arc::new(Block::Para(qp_para))],
            ..Default::default()
        });

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        (doc, active_id)
    };

    // Only Quick Part still references the header: keep part alive, but exit header editing to remapped Tail@2.
    let (doc_qp_only, active_id) = build_doc(false);
    let mut s = Session::new(doc_qp_only);
    s.sel = crate::Selection::caret(Pos::body(3, 2)); // "Tail"@2
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s.sel.focus.story, StoryRef::Part(active_id));

    s.run("review.acceptAll", &json!({})).unwrap();
    assert!(s.doc.parts.contains_key(&active_id), "Quick Part must keep the header part alive");
    assert_eq!(s.sel, crate::Selection::caret(Pos::body(2, 2)), "must exit header editing to remapped Tail@2");
    assert_eq!(s.hf_return, None);
    assert_eq!(s.hf_section, None);

    // Control: surviving body section still references the header (alongside Quick Part) -> stay in header.
    let (doc_shared, shared_id) = build_doc(true);
    let mut s_shared = Session::new(doc_shared);
    s_shared.sel = crate::Selection::caret(Pos::body(3, 2));
    s_shared.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s_shared.sel.focus.story, StoryRef::Part(shared_id));

    s_shared.run("review.acceptAll", &json!({})).unwrap();
    assert!(s_shared.doc.parts.contains_key(&shared_id));
    assert_eq!(s_shared.sel.focus.story, StoryRef::Part(shared_id), "header still used by surviving section must stay open");
    assert_eq!(s_shared.hf_return, Some(crate::Selection::caret(Pos::body(2, 2))));
}

/// #8093 (#8152, thread 4902632037): a surviving section that references the open header only
/// in an inactive variant (first-page slot with Different First Page off, or even slot with
/// Different Odd & Even Pages off) keeps the part alive for later use, but no surviving page
/// displays it, so Accept All must exit header editing to the remapped `hf_return` instead of
/// leaving the caret in an undisplayed header. When the variant is active, editing stays open.
#[test]
fn accept_all_exits_header_editing_when_only_inactive_variant_references_it() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Pos, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    // `first_slot`: surviving section references the header in its first-page slot (else the
    // even slot); `variant_active`: the matching document/section option is on.
    let build_doc = |first_slot: bool, variant_active: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        let active_id = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Active H", CharProps::default()))]);
        let other_id = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Surviving J", CharProps::default()))]);

        let mut sec0 = SectionProps::default();
        sec0.headers.default = Some(active_id);
        let mut p0 = Paragraph::new();
        p0.mark.del = Some(0);
        p0.section = Some(Box::new(sec0));

        doc.last_section.headers.default = Some(other_id);
        if first_slot {
            doc.last_section.headers.first = Some(active_id);
            doc.last_section.title_page = variant_active;
        } else {
            doc.last_section.headers.even = Some(active_id);
            doc.settings.even_odd_headers = variant_active;
        }

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        (doc, active_id)
    };

    for first_slot in [true, false] {
        let (doc, active_id) = build_doc(first_slot, false);
        let mut s = Session::new(doc);
        s.sel = crate::Selection::caret(Pos::body(3, 2)); // "Tail"@2
        s.run("insert.editHeader", &json!({"page": 0})).unwrap();
        assert_eq!(s.sel.focus.story, StoryRef::Part(active_id));

        s.run("review.acceptAll", &json!({})).unwrap();
        assert!(s.doc.parts.contains_key(&active_id), "first_slot={first_slot}: inactive reference must keep the part alive");
        assert_eq!(s.sel, crate::Selection::caret(Pos::body(2, 2)), "first_slot={first_slot}: must exit header editing to remapped Tail@2");
        assert_eq!(s.hf_return, None, "first_slot={first_slot}");
        assert_eq!(s.hf_section, None, "first_slot={first_slot}");

        // Control: with the variant active, the surviving section is eligible to display the
        // header on that variant's pages, so it stays open.
        let (doc_on, on_id) = build_doc(first_slot, true);
        let mut s_on = Session::new(doc_on);
        s_on.sel = crate::Selection::caret(Pos::body(3, 2));
        s_on.run("insert.editHeader", &json!({"page": 0})).unwrap();
        assert_eq!(s_on.sel.focus.story, StoryRef::Part(on_id));
        s_on.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(s_on.sel.focus.story, StoryRef::Part(on_id), "first_slot={first_slot}: active variant must keep the header open");
        assert_eq!(s_on.hf_return, Some(crate::Selection::caret(Pos::body(2, 2))), "first_slot={first_slot}");
    }
}

/// #8093 (#8152, thread 4902632042): when Accept All removes the very section the open header
/// was opened from, the surviving section that shifts into `hf_section`'s index may not display
/// the header (it references it only in an inactive variant) even though an earlier section
/// still displays it. The hint must be rebound to a section that displays the header, so Page
/// Setup / margin edits target that section; if the shifted section itself displays the
/// header, the hint stays.
#[test]
fn accept_all_rebinds_hf_section_when_hint_section_no_longer_displays_header() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    // `last_displays`: the final section uses the header as its default (else only in its
    // disabled first-page slot, with a different default).
    let build_doc = |last_displays: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision::new(RevisionKind::Delete, "Alice", "2026-11-29T00:00:00Z"));
        let h = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Shared H", CharProps::default()))]);
        let j = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Final J", CharProps::default()))]);

        let mut sec0 = SectionProps::default();
        sec0.headers.default = Some(h);
        let p0 = Paragraph::with_text("Sec0 body", CharProps::default());
        let mut p0 = p0;
        p0.section = Some(Box::new(sec0));

        let mut sec1 = SectionProps::default();
        sec1.headers.default = Some(h);
        let mut p1 = Paragraph::new();
        p1.mark.del = Some(0);
        p1.section = Some(Box::new(sec1));

        if last_displays {
            doc.last_section.headers.default = Some(h);
        } else {
            doc.last_section.headers.default = Some(j);
            doc.last_section.headers.first = Some(h);
        }

        doc.body = vec![
            Arc::new(Block::Para(p0)),
            Arc::new(Block::Para(p1)),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Sec2 body", CharProps::default()))),
        ];
        (doc, h)
    };

    let (doc, h) = build_doc(false);
    let mut s = Session::new(doc);
    s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    assert_eq!(s.sel.focus.story, StoryRef::Part(h));
    assert_eq!(s.hf_section, Some(1), "precondition: header opened from section 1");

    s.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(s.doc.sections().len(), 2, "section 1 break before table dropped");
    assert_eq!(s.sel.focus.story, StoryRef::Part(h), "header stays open: section 0 still displays it");
    assert_eq!(s.hf_section, Some(0), "hint must rebind to section 0, the section that displays the header");
    s.run("layout.margins", &json!({"top": 108.0})).unwrap();
    let secs = s.doc.sections();
    assert!((secs[0].1.margin_top - 108.0).abs() < 0.01, "margin edit must target section 0, got {}", secs[0].1.margin_top);
    assert!((secs[1].1.margin_top - 72.0).abs() < 0.01, "former final section must keep top=72, got {}", secs[1].1.margin_top);

    // Control: the shifted section displays the header itself, so the hint stays at index 1.
    let (doc_ctrl, h_ctrl) = build_doc(true);
    let mut sc = Session::new(doc_ctrl);
    sc.run("insert.editHeader", &json!({"page": 1})).unwrap();
    assert_eq!(sc.hf_section, Some(1));
    sc.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(sc.doc.sections().len(), 2);
    assert_eq!(sc.sel.focus.story, StoryRef::Part(h_ctrl));
    assert_eq!(sc.hf_section, Some(1), "control: hint stays when the shifted section displays the header");
    sc.run("layout.margins", &json!({"top": 108.0})).unwrap();
    let secs = sc.doc.sections();
    assert!((secs[1].1.margin_top - 108.0).abs() < 0.01, "control: margin edit must target section 1");
    assert!((secs[0].1.margin_top - 72.0).abs() < 0.01, "control: section 0 must keep top=72");
}

/// #8093 (#8152, thread 4901554055): when Accept/Reject and Move to Next resolves a linked move
/// from a header and exits that header to `hf_return`, the next-change search must use the
/// pre-restore navigation origin (wrapping to the first body change, such as one inside the body
/// table) rather than the restored `hf_return` position, while still preserving `hf_return` when
/// `next` is false or no unresolved change remains.
#[test]
fn accept_and_next_pruning_header_wraps_to_first_body_change_not_hf_return() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let build_doc = |with_body_changes: bool| {
        let mut doc = Document::new();
        doc.revisions.push(Revision {
            kind: RevisionKind::Delete,
            author: "Alice".into(),
            date: "2026-11-29T00:00:00Z".into(),
            move_name: Some("move1".into()),
            date_utc: None,
        });
        doc.revisions.push(Revision {
            kind: RevisionKind::Insert,
            author: "Alice".into(),
            date: "2026-11-29T00:00:00Z".into(),
            move_name: Some("move1".into()),
            date_utc: None,
        });
        let mv_hdr =
            doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Moved", CharProps { ins: Some(1), ..Default::default() }))]);
        let other_hdr = doc.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Other", CharProps::default()))]);
        let mut sec0 = SectionProps::default();
        sec0.headers.default = Some(mv_hdr);
        let mut src_p = Paragraph::with_text("Moved", CharProps { del: Some(0), ..Default::default() });
        src_p.mark.del = Some(0);
        src_p.section = Some(Box::new(sec0));
        doc.last_section.headers.default = Some(other_hdr);

        let mut table = sample_table_2x2();
        let mut tail = Paragraph::with_text("Tail", CharProps::default());
        if with_body_changes {
            doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));
            table.rows[0].cells[0].blocks = vec![para_block(Paragraph::with_text("TblIns", CharProps { ins: Some(2), ..Default::default() }))];
            tail.insert_text(tail.len(), "End", &CharProps { ins: Some(2), ..Default::default() }).unwrap();
        }
        doc.body = vec![
            Arc::new(Block::Para(src_p)),
            Arc::new(Block::Table(table)),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(tail)),
        ];
        (doc, mv_hdr)
    };

    // 1. With a pending change in the table and another after Tail@2: Accept and Move to Next from
    //    the pruned header must wrap to the table change rather than jumping past it to Tail.
    let (doc_both, mv_hdr) = build_doc(true);
    let mut s = Session::new(doc_both);
    s.sel = crate::Selection::caret(Pos::body(3, 2)); // "Tail"@2
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s.sel.focus.story, StoryRef::Part(mv_hdr));
    s.run("review.accept", &json!({"next": true})).unwrap();
    assert!(!s.doc.parts.contains_key(&mv_hdr));
    assert_eq!(
        s.sel,
        crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 6 },
        },
        "Accept and Move to Next from a pruned header must select the first body change (in the table), not skip to Tail"
    );

    // 2. With no unresolved changes left: Accept and Move to Next still preserves the remapped hf_return.
    let (doc_none, mv_hdr_none) = build_doc(false);
    let mut s_none = Session::new(doc_none);
    s_none.sel = crate::Selection::caret(Pos::body(3, 2));
    s_none.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s_none.sel.focus.story, StoryRef::Part(mv_hdr_none));
    s_none.run("review.accept", &json!({"next": true})).unwrap();
    assert!(!s_none.doc.parts.contains_key(&mv_hdr_none));
    assert_eq!(s_none.sel, crate::Selection::caret(Pos::body(2, 2)), "with no changes remaining, restored Tail@2 must be preserved");
    assert_eq!(s_none.hf_return, None);
    assert_eq!(s_none.hf_section, None);

    // 3. With `next: false` and pending body changes present: restored Tail@2 is preserved.
    let (doc_stay, mv_hdr_stay) = build_doc(true);
    let mut s_stay = Session::new(doc_stay);
    s_stay.sel = crate::Selection::caret(Pos::body(3, 2));
    s_stay.run("insert.editHeader", &json!({"page": 0})).unwrap();
    assert_eq!(s_stay.sel.focus.story, StoryRef::Part(mv_hdr_stay));
    s_stay.run("review.accept", &json!({"next": false})).unwrap();
    assert!(!s_stay.doc.parts.contains_key(&mv_hdr_stay));
    assert_eq!(s_stay.sel, crate::Selection::caret(Pos::body(2, 2)), "with next=false, restored Tail@2 must be preserved");
    assert_eq!(s_stay.hf_return, None);
    assert_eq!(s_stay.hf_section, None);
}

/// #8093 (#8152, thread 4830744380): accepting or rejecting a tracked move via either linked
/// endpoint must apply the same empty-paragraph removal rules before a table as resolving a range
/// covering the paragraph mark directly, preserve a separating paragraph between two tables, and
/// remap the navigation anchor through any additional paragraph removal.
#[test]
fn accept_or_reject_linked_move_endpoint_removes_empty_para_before_table_and_remaps_anchor() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, SectionProps, StoryRef, para_block};

    let move_para = |text: &str, rev: u32, is_from: bool| {
        let mut props = CharProps::default();
        if is_from {
            props.del = Some(rev);
        } else {
            props.ins = Some(rev);
        }
        let mut p = Paragraph::with_text(text, props.clone());
        p.mark = props;
        p
    };

    // 1. Move destination [0] ("Moved" moveTo), [1] ("Keep"), move source [2] ("Moved" moveFrom),
    //    [3] Table, [4] ("Tail"). Accepting at destination [0] must match accepting the source
    //    range covering [2]'s mark: no blank paragraph left before the table.
    let build_dest_before_src = || {
        let mut doc = Document::new();
        doc.revisions.push(Revision {
            kind: RevisionKind::Delete,
            author: "Alice".into(),
            date: "2026-11-29T00:00:00Z".into(),
            move_name: Some("move1".into()),
            date_utc: None,
        });
        doc.revisions.push(Revision {
            kind: RevisionKind::Insert,
            author: "Alice".into(),
            date: "2026-11-29T00:00:00Z".into(),
            move_name: Some("move1".into()),
            date_utc: None,
        });
        doc.body = vec![
            Arc::new(Block::Para(move_para("Moved", 1, false))),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(move_para("Moved", 0, true))),
            Arc::new(Block::Table(sample_table_2x2())),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        doc
    };

    // Accept via destination caret at [0]@2.
    let mut s_dest = Session::new(build_dest_before_src());
    s_dest.sel = crate::Selection::caret(Pos::body(0, 2));
    s_dest.run("review.accept", &json!({})).unwrap();
    assert_eq!(
        block_shapes(&s_dest.doc.body),
        ["P:Moved", "P:Keep", "T:2x2", "P:Tail"],
        "accepting move destination must remove empty move source before table"
    );
    assert!(s_dest.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());

    // Accept via source range covering [2]'s mark -> identical document structure.
    let mut s_src_range = Session::new(build_dest_before_src());
    s_src_range.sel = crate::Selection { anchor: Pos::body(2, 0), focus: Pos { story: StoryRef::Body, path: Path(vec![3, 0, 0, 0]), off: 0 } };
    s_src_range.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_src_range.doc.body), block_shapes(&s_dest.doc.body));

    // 2. Accept and Move to Next from source text caret [2]@1 (not covering mark) when the table
    //    cell has an unresolved change: empty source [2] is removed by moves::resolve and the
    //    navigation anchor moves into the table so the cell change is selected next.
    let mut doc_nav = build_dest_before_src();
    doc_nav.revisions.push(Revision::new(RevisionKind::Insert, "Bob", "2026-11-30T00:00:00Z"));
    if let Block::Table(t) = Arc::make_mut(&mut doc_nav.body[3]) {
        t.rows[0].cells[0].blocks[0] = Arc::new(Block::Para(Paragraph::with_text("NewCell", CharProps { ins: Some(2), ..Default::default() })));
    }
    let mut s_nav = Session::new(doc_nav);
    s_nav.sel = crate::Selection::caret(Pos::body(2, 1));
    s_nav.run("review.accept", &json!({"next": true})).unwrap();
    assert_eq!(block_shapes(&s_nav.doc.body), ["P:Moved", "P:Keep", "T:2x2", "P:Tail"]);
    assert_eq!(
        s_nav.sel,
        crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 0 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![2, 0, 0, 0]), off: 7 },
        },
        "accept+next at move source before table must land on the table cell's change"
    );

    // 3. Move source [0] before Table [1] whose cell holds the move destination (or a change),
    //    plus destination after table: accepting at destination inside Table [1, 0, 0, 0] removes
    //    empty source [0] and shifts the caret with the table to [0, 0, 0, 0].
    let mut doc_in_tbl = Document::new();
    doc_in_tbl.revisions.push(Revision {
        kind: RevisionKind::Delete,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_in_tbl.revisions.push(Revision {
        kind: RevisionKind::Insert,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    let mut tbl_dest = sample_table_2x2();
    tbl_dest.rows[0].cells[0].blocks[0] = Arc::new(Block::Para(Paragraph::with_text("Moved", CharProps { ins: Some(1), ..Default::default() })));
    doc_in_tbl.body = vec![
        Arc::new(Block::Para(move_para("Moved", 0, true))),
        Arc::new(Block::Table(tbl_dest)),
        Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
    ];
    let mut s_in_tbl = Session::new(doc_in_tbl);
    s_in_tbl.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 2 });
    s_in_tbl.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_in_tbl.doc.body), ["T:2x2", "P:Tail"]);
    assert_eq!(
        s_in_tbl.sel,
        crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 }),
        "caret in shifted table cell must remap from [1, 0, 0, 0] to [0, 0, 0, 0]"
    );

    // 4. Symmetric Reject: move destination [1] before Table [2], move source [3]: rejecting at
    //    source [3] removes empty destination [1] and shifts anchor from [3] to [2].
    let mut doc_rej = Document::new();
    doc_rej.revisions.push(Revision {
        kind: RevisionKind::Delete,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_rej.revisions.push(Revision {
        kind: RevisionKind::Insert,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_rej.body = vec![
        Arc::new(Block::Para(Paragraph::with_text("Before", CharProps::default()))),
        Arc::new(Block::Para(move_para("Moved", 1, false))),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(move_para("Moved", 0, true))),
        Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
    ];
    let mut s_rej = Session::new(doc_rej);
    s_rej.sel = crate::Selection::caret(Pos::body(3, 2));
    s_rej.run("review.reject", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_rej.doc.body), ["P:Before", "T:2x2", "P:Moved", "P:Tail"]);
    assert_eq!(s_rej.sel, crate::Selection::caret(Pos::body(2, 0)));

    // 5. Separator between two tables: move source [2] between Table [1] and Table [3] must keep
    //    an empty separating paragraph when accepted from destination [0].
    let mut doc_sep = Document::new();
    doc_sep.revisions.push(Revision {
        kind: RevisionKind::Delete,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_sep.revisions.push(Revision {
        kind: RevisionKind::Insert,
        author: "Alice".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: Some("move1".into()),
        date_utc: None,
    });
    doc_sep.body = vec![
        Arc::new(Block::Para(move_para("Moved", 1, false))),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(move_para("Moved", 0, true))),
        Arc::new(Block::Table(sample_table_2x2())),
        Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
    ];
    let mut s_sep = Session::new(doc_sep);
    s_sep.sel = crate::Selection::caret(Pos::body(0, 2));
    s_sep.run("review.accept", &json!({})).unwrap();
    assert_eq!(
        block_shapes(&s_sep.doc.body),
        ["P:Moved", "T:2x2", "P:", "T:2x2", "P:Tail"],
        "sole separating paragraph between two tables must be preserved"
    );

    // 6. Sectioned move source before a table: accepting from destination drops the section break,
    //    removes the empty source paragraph, and prunes its unreferenced header part.
    let mut doc_sec = build_dest_before_src();
    let orphan_hdr = doc_sec.add_part(PartKind::Header, vec![para_block(Paragraph::with_text("Orphan", CharProps::default()))]);
    if let Block::Para(p) = Arc::make_mut(&mut doc_sec.body[2]) {
        let mut sec = SectionProps::default();
        sec.headers.default = Some(orphan_hdr);
        p.section = Some(Box::new(sec));
    }
    let mut s_sec = Session::new(doc_sec);
    s_sec.sel = crate::Selection::caret(Pos::body(0, 2));
    s_sec.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_sec.doc.body), ["P:Moved", "P:Keep", "T:2x2", "P:Tail"]);
    assert_eq!(s_sec.doc.sections().len(), 1);
    assert!(!s_sec.doc.parts.contains_key(&orphan_hdr), "orphaned header part from removed sectioned move source must be pruned");
}

/// #8093 (#8152): resolving a linked move whose source or destination is the final paragraph must
/// remove the emptied terminal paragraph (matching Accept All / Reject All), preserve the required
/// trailing paragraph after a table, keep surviving text in a partial terminal move, and clamp the
/// caret cleanly regardless of which endpoint resolves the move.
#[test]
fn accept_or_reject_linked_move_with_terminal_endpoint_matches_bulk() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, Pos, Revision, RevisionKind};

    let move_revs = || {
        vec![
            Revision {
                kind: RevisionKind::Delete,
                author: "Alice".into(),
                date: "2026-11-29T00:00:00Z".into(),
                move_name: Some("move1".into()),
                date_utc: None,
            },
            Revision {
                kind: RevisionKind::Insert,
                author: "Alice".into(),
                date: "2026-11-29T00:00:00Z".into(),
                move_name: Some("move1".into()),
                date_utc: None,
            },
        ]
    };
    let move_para = |text: &str, is_from: bool| {
        let mut props = CharProps::default();
        if is_from {
            props.del = Some(0);
        } else {
            props.ins = Some(1);
        }
        let mut p = Paragraph::with_text(text, props.clone());
        p.mark = props;
        p
    };

    // 1. Source-terminal ([Moved(dest), Keep, Moved(src)]) and destination-terminal
    //    ([Moved(src), Keep, Moved(dest)]), probed under both Accept and Reject from either
    //    endpoint as well as via bulk resolution.
    for (src_terminal, label) in [(true, "source-terminal"), (false, "dest-terminal")] {
        let build = || {
            let mut doc = Document::new();
            doc.revisions = move_revs();
            doc.body = vec![
                Arc::new(Block::Para(move_para("Moved", !src_terminal))),
                Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
                Arc::new(Block::Para(move_para("Moved", src_terminal))),
            ];
            doc
        };

        // Direction that removes the terminal endpoint: Accept when source is terminal,
        // Reject when destination is terminal.
        let (remove_cmd, remove_all) = if src_terminal { ("review.accept", "review.acceptAll") } else { ("review.reject", "review.rejectAll") };
        let (keep_cmd, keep_all) = if src_terminal { ("review.reject", "review.rejectAll") } else { ("review.accept", "review.acceptAll") };

        let mut s_bulk = Session::new(build());
        s_bulk.run(remove_all, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_bulk.doc.body), ["P:Moved", "P:Keep"], "{label} {remove_all}");

        for (caret, expected_sel, end_label) in
            [(Pos::body(0, 2), Pos::body(0, 0), "leading endpoint"), (Pos::body(2, 2), Pos::body(1, 4), "terminal endpoint")]
        {
            let mut s = Session::new(build());
            s.sel = crate::Selection::caret(caret);
            s.run(remove_cmd, &json!({})).unwrap();
            assert_eq!(block_shapes(&s.doc.body), block_shapes(&s_bulk.doc.body), "{label} {remove_cmd} via {end_label}");
            assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty(), "{label} {remove_cmd} via {end_label}");
            assert_eq!(s.sel, crate::Selection::caret(expected_sel), "{label} {remove_cmd} via {end_label} caret");
        }

        // Terminal endpoint with only its paragraph mark remaining (caret on the mark).
        let mut mark_only = build();
        mark_only.body[2] = Arc::new(Block::Para(move_para("", src_terminal)));
        let mut s_mark = Session::new(mark_only);
        s_mark.sel = crate::Selection::caret(Pos::body(2, 0));
        s_mark.run(remove_cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_mark.doc.body), ["P:Moved", "P:Keep"], "{label} {remove_cmd} via terminal mark");
        assert!(s_mark.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
        assert_eq!(s_mark.sel, crate::Selection::caret(Pos::body(1, 4)));

        // Opposite direction removes the leading endpoint and keeps the terminal one.
        let mut s_keep_bulk = Session::new(build());
        s_keep_bulk.run(keep_all, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_keep_bulk.doc.body), ["P:Keep", "P:Moved"], "{label} {keep_all}");
        for (caret, expected_sel, end_label) in
            [(Pos::body(0, 2), Pos::body(0, 0), "leading endpoint"), (Pos::body(2, 2), Pos::body(1, 0), "terminal endpoint")]
        {
            let mut s = Session::new(build());
            s.sel = crate::Selection::caret(caret);
            s.run(keep_cmd, &json!({})).unwrap();
            assert_eq!(block_shapes(&s.doc.body), block_shapes(&s_keep_bulk.doc.body), "{label} {keep_cmd} via {end_label}");
            assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty(), "{label} {keep_cmd} via {end_label}");
            assert_eq!(s.sel, crate::Selection::caret(expected_sel), "{label} {keep_cmd} via {end_label} caret");
        }

        // 2. Terminal endpoint directly after a table must keep the mandatory empty paragraph
        //    after the table (with its revision mark cleared) on both linked and bulk paths.
        let build_after_tbl = || {
            let mut doc = Document::new();
            doc.revisions = move_revs();
            doc.body = vec![
                Arc::new(Block::Para(move_para("Moved", !src_terminal))),
                Arc::new(Block::Table(sample_table_2x2())),
                Arc::new(Block::Para(move_para("Moved", src_terminal))),
            ];
            doc
        };
        let mut s_tbl_bulk = Session::new(build_after_tbl());
        s_tbl_bulk.run(remove_all, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_tbl_bulk.doc.body), ["P:Moved", "T:2x2", "P:"], "{label} after table {remove_all}");

        let mut s_tbl_linked = Session::new(build_after_tbl());
        s_tbl_linked.sel = crate::Selection::caret(Pos::body(0, 2));
        s_tbl_linked.run(remove_cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_tbl_linked.doc.body), block_shapes(&s_tbl_bulk.doc.body), "{label} after table {remove_cmd}");
        assert!(s_tbl_linked.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());

        // 3. Multi-paragraph terminal endpoint: both terminal paragraphs go away.
        let build_multi = || {
            let mut doc = Document::new();
            doc.revisions = move_revs();
            doc.body = vec![
                Arc::new(Block::Para(move_para("M1", !src_terminal))),
                Arc::new(Block::Para(move_para("M2", !src_terminal))),
                Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
                Arc::new(Block::Para(move_para("M1", src_terminal))),
                Arc::new(Block::Para(move_para("M2", src_terminal))),
            ];
            doc
        };
        let mut s_multi_bulk = Session::new(build_multi());
        s_multi_bulk.run(remove_all, &json!({})).unwrap();
        let mut s_multi_linked = Session::new(build_multi());
        s_multi_linked.sel = crate::Selection::caret(Pos::body(0, 1));
        s_multi_linked.run(remove_cmd, &json!({})).unwrap();
        assert_eq!(block_shapes(&s_multi_linked.doc.body), ["P:M1", "P:M2", "P:Keep"], "{label} multi-para {remove_cmd}");
        assert_eq!(block_shapes(&s_multi_linked.doc.body), block_shapes(&s_multi_bulk.doc.body));
    }

    // 4. Partial move in a terminal paragraph keeps surviving text and clears the mark.
    let mut partial = Document::new();
    partial.revisions = move_revs();
    let mut tail = Paragraph::with_text("Stay", CharProps::default());
    tail.insert_text(4, "Moved", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    tail.mark.del = Some(0);
    partial.body = vec![
        Arc::new(Block::Para(move_para("Moved", false))),
        Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
        Arc::new(Block::Para(tail)),
    ];
    let mut s_partial_bulk = Session::new(partial.clone());
    s_partial_bulk.run("review.acceptAll", &json!({})).unwrap();
    let mut s_partial_linked = Session::new(partial);
    s_partial_linked.sel = crate::Selection::caret(Pos::body(0, 2));
    s_partial_linked.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_partial_linked.doc.body), ["P:Moved", "P:Keep", "P:Stay"]);
    assert_eq!(block_shapes(&s_partial_linked.doc.body), block_shapes(&s_partial_bulk.doc.body));
    assert!(s_partial_linked.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
}

/// #8093 (#8152): resolving a linked move from an open header or footer (via Accept/Reject or
/// Accept All/Reject All) must remap `hf_return` through any body deletions, empty-paragraph
/// removals, paragraph joins, and terminal-paragraph removals so Close Header restores the caret
/// (or selection) to the right body paragraph.
#[test]
fn resolving_linked_move_in_header_or_footer_remaps_saved_body_selection() {
    use std::sync::Arc;
    use wordcraft_doc::{Block, CharProps, Paragraph, PartKind, Path, Pos, Revision, RevisionKind, StoryRef, para_block};

    let move_revs = || {
        vec![
            Revision {
                kind: RevisionKind::Delete,
                author: "Alice".into(),
                date: "2026-11-29T00:00:00Z".into(),
                move_name: Some("move1".into()),
                date_utc: None,
            },
            Revision {
                kind: RevisionKind::Insert,
                author: "Alice".into(),
                date: "2026-11-29T00:00:00Z".into(),
                move_name: Some("move1".into()),
                date_utc: None,
            },
        ]
    };
    let move_para = |text: &str, is_from: bool| {
        let mut props = CharProps::default();
        if is_from {
            props.del = Some(0);
        } else {
            props.ins = Some(1);
        }
        let mut p = Paragraph::with_text(text, props.clone());
        p.mark = props;
        p
    };

    // 1. Body: [Moved(body_is_from), Table, Keep, Tail]; Header (or Footer): [Moved(!body_is_from)].
    //    Body caret at Keep ([2]@2); open header/footer; resolve move (linked and bulk); close
    //    header -> caret must return to Keep at [1]@2 (not Tail at [2]@2).
    for (body_is_from, linked_cmd, bulk_cmd, dir_label) in
        [(true, "review.accept", "review.acceptAll", "accept-src-in-body"), (false, "review.reject", "review.rejectAll", "reject-dest-in-body")]
    {
        for (is_header, edit_cmd, story_label) in [(true, "insert.editHeader", "header"), (false, "insert.editFooter", "footer")] {
            let build_before_tbl = || {
                let mut doc = Document::new();
                doc.revisions = move_revs();
                let kind = if is_header { PartKind::Header } else { PartKind::Footer };
                let part_id = doc.add_part(kind, vec![para_block(move_para("Moved", !body_is_from))]);
                if is_header {
                    doc.last_section.headers.default = Some(part_id);
                } else {
                    doc.last_section.footers.default = Some(part_id);
                }
                doc.body = vec![
                    Arc::new(Block::Para(move_para("Moved", body_is_from))),
                    Arc::new(Block::Table(sample_table_2x2())),
                    Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
                    Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
                ];
                (doc, part_id)
            };

            for cmd in [linked_cmd, bulk_cmd] {
                let (doc, part_id) = build_before_tbl();
                let mut s = Session::new(doc);
                s.sel = crate::Selection::caret(Pos::body(2, 2));
                s.run(edit_cmd, &json!({})).unwrap();
                assert_eq!(s.sel.focus.story, StoryRef::Part(part_id));
                s.sel = crate::Selection::caret(Pos { story: StoryRef::Part(part_id), path: Path::top(0), off: 2 });

                s.run(cmd, &json!({})).unwrap();
                assert_eq!(block_shapes(&s.doc.body), ["T:2x2", "P:Keep", "P:Tail"], "{dir_label} {story_label} {cmd}");

                s.run("insert.closeHeader", &json!({})).unwrap();
                assert_eq!(s.sel, crate::Selection::caret(Pos::body(1, 2)), "{dir_label} {story_label} {cmd}: closeHeader must restore Keep ([1]@2)");
            }
        }

        // 2. Source/dest AFTER the caret paragraph: [Keep, Moved, Table, Tail], caret at Keep [0]@2.
        //    Removing block [1] must leave the saved body caret at Keep ([0]@2) unchanged.
        let build_after_caret = || {
            let mut doc = Document::new();
            doc.revisions = move_revs();
            let hdr_id = doc.add_part(PartKind::Header, vec![para_block(move_para("Moved", !body_is_from))]);
            doc.last_section.headers.default = Some(hdr_id);
            doc.body = vec![
                Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
                Arc::new(Block::Para(move_para("Moved", body_is_from))),
                Arc::new(Block::Table(sample_table_2x2())),
                Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
            ];
            (doc, hdr_id)
        };
        for cmd in [linked_cmd, bulk_cmd] {
            let (doc, hdr_id) = build_after_caret();
            let mut s = Session::new(doc);
            s.sel = crate::Selection::caret(Pos::body(0, 2));
            s.run("insert.editHeader", &json!({})).unwrap();
            s.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hdr_id), path: Path::top(0), off: 2 });
            s.run(cmd, &json!({})).unwrap();
            assert_eq!(block_shapes(&s.doc.body), ["P:Keep", "T:2x2", "P:Tail"], "{dir_label} after-caret {cmd}");
            s.run("insert.closeHeader", &json!({})).unwrap();
            assert_eq!(s.sel, crate::Selection::caret(Pos::body(0, 2)), "{dir_label} after-caret {cmd}: closeHeader must keep caret at Keep ([0]@2)");
        }
    }

    // 3. Saved body range selection spanning into a shifted table cell and a caret directly on the
    //    removed source paragraph before a table.
    let build_header_before_tbl = || {
        let mut doc = Document::new();
        doc.revisions = move_revs();
        let hdr_id = doc.add_part(PartKind::Header, vec![para_block(move_para("Moved", false))]);
        doc.last_section.headers.default = Some(hdr_id);
        let mut tbl = sample_table_2x2();
        tbl.rows[0].cells[0].blocks[0] = Arc::new(Block::Para(Paragraph::with_text("Cell", CharProps::default())));
        doc.body = vec![
            Arc::new(Block::Para(move_para("Moved", true))),
            Arc::new(Block::Table(tbl)),
            Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
            Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
        ];
        (doc, hdr_id)
    };

    // Range selection in shifted table cell [1, 0, 0, 0]@1..3 -> [0, 0, 0, 0]@1..3.
    let (doc_tbl_sel, hdr_id) = build_header_before_tbl();
    let mut s_tbl = Session::new(doc_tbl_sel);
    s_tbl.sel = crate::Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 1 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 3 },
    };
    s_tbl.run("insert.editHeader", &json!({})).unwrap();
    s_tbl.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hdr_id), path: Path::top(0), off: 2 });
    s_tbl.run("review.accept", &json!({})).unwrap();
    s_tbl.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(
        s_tbl.sel,
        crate::Selection {
            anchor: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 1 },
            focus: Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 3 },
        },
        "saved range inside shifted table cell must remap with the table"
    );

    // Caret directly on the removed source paragraph [0]@2 before Table [1] -> lands in table's
    // first paragraph [0, 0, 0, 0]@0.
    let (doc_on_src, hdr_id) = build_header_before_tbl();
    let mut s_on_src = Session::new(doc_on_src);
    s_on_src.sel = crate::Selection::caret(Pos::body(0, 2));
    s_on_src.run("insert.editHeader", &json!({})).unwrap();
    s_on_src.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hdr_id), path: Path::top(0), off: 2 });
    s_on_src.run("review.accept", &json!({})).unwrap();
    s_on_src.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(
        s_on_src.sel,
        crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![0, 0, 0, 0]), off: 0 }),
        "saved caret on removed source paragraph before table must move into table's first cell"
    );

    // 4. Saved body caret across a paragraph join (partial move in body [0] joins Keep [1]) and
    //    on a removed terminal move source in body ([Keep, Moved(src)]).
    let mut doc_join = Document::new();
    doc_join.revisions = move_revs();
    let hdr_join = doc_join.add_part(PartKind::Header, vec![para_block(move_para("Moved", false))]);
    doc_join.last_section.headers.default = Some(hdr_join);
    let mut prefix = Paragraph::with_text("Pre", CharProps::default());
    prefix.insert_text(3, "Moved", &CharProps { del: Some(0), ..Default::default() }).unwrap();
    prefix.mark.del = Some(0);
    doc_join.body = vec![
        Arc::new(Block::Para(prefix)),
        Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))),
        Arc::new(Block::Para(Paragraph::with_text("Tail", CharProps::default()))),
    ];
    let mut s_join = Session::new(doc_join);
    s_join.sel = crate::Selection::caret(Pos::body(1, 2));
    s_join.run("insert.editHeader", &json!({})).unwrap();
    s_join.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hdr_join), path: Path::top(0), off: 2 });
    s_join.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_join.doc.body), ["P:PreKeep", "P:Tail"]);
    s_join.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s_join.sel, crate::Selection::caret(Pos::body(0, 5)), "saved caret in joined paragraph must shift by surviving prefix length");

    let mut doc_term = Document::new();
    doc_term.revisions = move_revs();
    let hdr_term = doc_term.add_part(PartKind::Header, vec![para_block(move_para("Moved", false))]);
    doc_term.last_section.headers.default = Some(hdr_term);
    doc_term.body = vec![Arc::new(Block::Para(Paragraph::with_text("Keep", CharProps::default()))), Arc::new(Block::Para(move_para("Moved", true)))];
    let mut s_term = Session::new(doc_term);
    s_term.sel = crate::Selection::caret(Pos::body(1, 2));
    s_term.run("insert.editHeader", &json!({})).unwrap();
    s_term.sel = crate::Selection::caret(Pos { story: StoryRef::Part(hdr_term), path: Path::top(0), off: 2 });
    s_term.run("review.accept", &json!({})).unwrap();
    assert_eq!(block_shapes(&s_term.doc.body), ["P:Keep"]);
    s_term.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s_term.sel, crate::Selection::caret(Pos::body(0, 4)), "saved caret in removed terminal source must clamp to end of Keep");
}

/// Collect every revision reference `(location, idx, expected_kind)` surviving anywhere in `doc`
/// and assert that each resolves to an existing entry in `doc.revisions` of the expected kind.
fn assert_all_revision_refs_valid(doc: &Document, label: &str) -> usize {
    use wordcraft_doc::{
        Block, Blocks, CharProps, InlineObject, ParaProps, RevisionKind, SectionProps,
        props::{CellProps, RowProps, TableProps},
    };

    fn check_idx(doc: &Document, label: &str, loc: &str, idx: u32, expected: RevisionKind, count: &mut usize) {
        *count += 1;
        let rev = doc.revisions.get(idx as usize).unwrap_or_else(|| {
            panic!("{label}: dangling revision index {idx} at {loc} (revisions.len() == {})", doc.revisions.len());
        });
        assert_eq!(rev.kind, expected, "{label}: revision index {idx} at {loc} has kind {:?}, expected {expected:?}", rev.kind);
    }

    fn walk_char(doc: &Document, label: &str, loc: &str, c: &CharProps, count: &mut usize) {
        if let Some(i) = c.ins {
            check_idx(doc, label, &format!("{loc}.ins"), i, RevisionKind::Insert, count);
        }
        if let Some(i) = c.del {
            check_idx(doc, label, &format!("{loc}.del"), i, RevisionKind::Delete, count);
        }
        if let Some(ch) = &c.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_char(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_para_props(doc: &Document, label: &str, loc: &str, p: &ParaProps, count: &mut usize) {
        if let Some(nc) = &p.num_change {
            check_idx(doc, label, &format!("{loc}.num_change"), nc.rev, RevisionKind::Format, count);
        }
        if let Some(ch) = &p.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_para_props(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_section(doc: &Document, label: &str, loc: &str, s: &SectionProps, count: &mut usize) {
        if let Some(ch) = &s.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_section(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_table_props(doc: &Document, label: &str, loc: &str, t: &TableProps, count: &mut usize) {
        if let Some(ch) = &t.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_table_props(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_row_props(doc: &Document, label: &str, loc: &str, r: &RowProps, count: &mut usize) {
        if let Some(ex) = r.exceptions.as_deref() {
            walk_table_props(doc, label, &format!("{loc}.exceptions"), ex, count);
        }
        if let Some(ch) = &r.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_row_props(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_cell_props(doc: &Document, label: &str, loc: &str, c: &CellProps, count: &mut usize) {
        if let Some(ch) = &c.fmt_change {
            check_idx(doc, label, &format!("{loc}.fmt_change"), ch.rev, RevisionKind::Format, count);
            walk_cell_props(doc, label, &format!("{loc}.fmt_change.old"), &ch.old, count);
        }
    }

    fn walk_object(doc: &Document, label: &str, loc: &str, obj: &InlineObject, count: &mut usize) {
        match obj {
            InlineObject::Ruby { props, .. } => walk_char(doc, label, &format!("{loc}.ruby.props"), props, count),
            InlineObject::ControlStart { control } => {
                if let Some(rp) = &control.run_props {
                    walk_char(doc, label, &format!("{loc}.control.run_props"), rp, count);
                }
            }
            InlineObject::Group { children, .. } => {
                for (i, ch) in children.iter().enumerate() {
                    walk_object(doc, label, &format!("{loc}.group[{i}]"), &ch.obj, count);
                }
            }
            _ => {}
        }
    }

    fn walk_blocks(doc: &Document, label: &str, loc: &str, blocks: &Blocks, count: &mut usize) {
        for (bi, b) in blocks.iter().enumerate() {
            match &**b {
                Block::Para(p) => {
                    let ploc = format!("{loc}[{bi}]");
                    walk_para_props(doc, label, &format!("{ploc}.props"), &p.props, count);
                    for (ri, r) in p.runs.iter().enumerate() {
                        walk_char(doc, label, &format!("{ploc}.runs[{ri}]"), &r.props, count);
                    }
                    walk_char(doc, label, &format!("{ploc}.mark"), &p.mark, count);
                    if let Some(sec) = p.section.as_deref() {
                        walk_section(doc, label, &format!("{ploc}.section"), sec, count);
                    }
                    for (oi, obj) in p.objects.iter().enumerate() {
                        walk_object(doc, label, &format!("{ploc}.objects[{oi}]"), obj, count);
                    }
                }
                Block::Table(t) => {
                    let tloc = format!("{loc}[{bi}]");
                    walk_table_props(doc, label, &format!("{tloc}.props"), &t.props, count);
                    for (ci, ctl) in t.controls.open.iter().enumerate() {
                        if let Some(rp) = &ctl.run_props {
                            walk_char(doc, label, &format!("{tloc}.controls[{ci}].run_props"), rp, count);
                        }
                    }
                    for (ri, row) in t.rows.iter().enumerate() {
                        walk_row_props(doc, label, &format!("{tloc}.rows[{ri}].props"), &row.props, count);
                        for (ci, ctl) in row.controls.open.iter().enumerate() {
                            if let Some(rp) = &ctl.run_props {
                                walk_char(doc, label, &format!("{tloc}.rows[{ri}].controls[{ci}].run_props"), rp, count);
                            }
                        }
                        for (ci, cell) in row.cells.iter().enumerate() {
                            walk_cell_props(doc, label, &format!("{tloc}.rows[{ri}].cells[{ci}].props"), &cell.props, count);
                            for (ki, ctl) in cell.controls.open.iter().enumerate() {
                                if let Some(rp) = &ctl.run_props {
                                    walk_char(doc, label, &format!("{tloc}.rows[{ri}].cells[{ci}].controls[{ki}].run_props"), rp, count);
                                }
                            }
                            walk_blocks(doc, label, &format!("{tloc}.rows[{ri}].cells[{ci}].blocks"), &cell.blocks, count);
                        }
                    }
                }
            }
        }
    }

    let mut count = 0;
    walk_blocks(doc, label, "body", &doc.body, &mut count);
    walk_section(doc, label, "last_section", &doc.last_section, &mut count);
    for (id, part) in &doc.parts {
        walk_blocks(doc, label, &format!("part({:?}#{id})", part.kind), &part.blocks, &mut count);
    }
    for (sname, sep) in [("footnote_separators", &doc.footnote_separators), ("endnote_separators", &doc.endnote_separators)] {
        for (fname, blocks) in [
            ("separator", &sep.separator),
            ("continuation_separator", &sep.continuation_separator),
            ("continuation_notice", &sep.continuation_notice),
        ] {
            if let Some(bl) = blocks {
                walk_blocks(doc, label, &format!("{sname}.{fname}"), bl, &mut count);
            }
        }
    }
    for (gi, bb) in doc.glossary.iter().enumerate() {
        walk_blocks(doc, label, &format!("glossary[{gi}]"), &bb.blocks, &mut count);
    }
    walk_char(doc, label, "styles.default_chr", &doc.styles.default_chr, &mut count);
    walk_para_props(doc, label, "styles.default_para", &doc.styles.default_para, &mut count);
    for st in &doc.styles.styles {
        walk_para_props(doc, label, &format!("styles[{}].para", st.id), &st.para, &mut count);
        walk_char(doc, label, &format!("styles[{}].chr", st.id), &st.chr, &mut count);
        if let Some(ch) = &st.para_change {
            check_idx(doc, label, &format!("styles[{}].para_change", st.id), ch.rev, RevisionKind::Format, &mut count);
            walk_para_props(doc, label, &format!("styles[{}].para_change.old", st.id), &ch.old, &mut count);
        }
        if let Some(ch) = &st.chr_change {
            check_idx(doc, label, &format!("styles[{}].chr_change", st.id), ch.rev, RevisionKind::Format, &mut count);
            walk_char(doc, label, &format!("styles[{}].chr_change.old", st.id), &ch.old, &mut count);
        }
        if let Some(tbl) = &st.table {
            for (k, c) in [
                ("header_chr", &tbl.header_chr),
                ("band_chr", &tbl.band_chr),
                ("first_col_chr", &tbl.first_col_chr),
                ("total_chr", &tbl.total_chr),
                ("last_col_chr", &tbl.last_col_chr),
                ("col_band_chr", &tbl.col_band_chr),
            ] {
                walk_char(doc, label, &format!("styles[{}].table.{k}", st.id), c, &mut count);
            }
            for (rk, pf) in &tbl.regions {
                walk_char(doc, label, &format!("styles[{}].table.regions[{rk:?}].chr", st.id), &pf.chr, &mut count);
            }
        }
    }
    for (ai, abs) in doc.numbering.abstracts.iter().enumerate() {
        for (li, lvl) in abs.levels.iter().enumerate() {
            walk_char(doc, label, &format!("numbering.abstracts[{ai}].levels[{li}].chr"), &lvl.chr, &mut count);
        }
    }
    for (ni, num) in doc.numbering.nums.iter().enumerate() {
        for (li, (_, lvl)) in num.level_overrides.iter().enumerate() {
            walk_char(doc, label, &format!("numbering.nums[{ni}].level_overrides[{li}].chr"), &lvl.chr, &mut count);
        }
    }
    count
}

/// #8129: Accept All / Reject All must not invalidate revision references that survive in
/// preserved annotation properties (e.g., a Ruby guide in a header story carrying a Format record
/// into the document's own revision table).
#[test]
fn accept_and_reject_all_keep_surviving_header_ruby_revision_valid() {
    use wordcraft_doc::{
        CharProps, InlineObject, Paragraph, PartKind, Revision, RevisionKind, StoryRef, para::RubyAlign, para_block, props::PropChange,
    };

    let mut orig = Document::from_text("Original body text.");
    // Populate indices 0..=4 so the header Ruby guide owns Format revision at index 4.
    for i in 0..4 {
        orig.revisions.push(Revision::new(RevisionKind::Insert, format!("Prior {i}"), "2026-11-28T00:00:00Z"));
    }
    orig.revisions.push(Revision::new(RevisionKind::Format, "HeaderOwner", "2026-11-29T00:00:00Z"));

    let mut header_para = Paragraph::new();
    let ruby = InlineObject::Ruby {
        base: "漢字".into(),
        ruby: "かんじ".into(),
        align: RubyAlign::Center,
        size: 6.0,
        raise: 10.0,
        base_size: 12.0,
        lang: "ja-JP".into(),
        props: Box::new(CharProps { bold: Some(true), fmt_change: PropChange::boxed(4, CharProps::default()), ..Default::default() }),
    };
    header_para.insert_object(0, ruby, &CharProps::default()).unwrap();
    let header_id = orig.add_part(PartKind::Header, vec![para_block(header_para)]);
    orig.last_section.headers.default = Some(header_id);

    // Body-only edit compared against `orig`: compare preserves the header and its index-4 record.
    let mut compared = Session::new(orig);
    compared.run("review.compare", &json!({"text": "Revised body text.", "author": "Reviewer"})).unwrap();
    assert!(assert_all_revision_refs_valid(&compared.doc, "after compare") >= 3);

    for (cmd, want_body) in [("review.acceptAll", "Revised body text."), ("review.rejectAll", "Original body text.")] {
        let mut s = Session::new(compared.doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), want_body, "{cmd}: body endpoint");
        let surviving = assert_all_revision_refs_valid(&s.doc, cmd);
        assert_eq!(surviving, 1, "{cmd}: header Ruby revision reference survives");
        let header = s.doc.parts.get(&header_id).expect("header preserved");
        let hp = header.blocks[0].as_para().expect("header paragraph");
        let InlineObject::Ruby { props, .. } = &hp.objects[0] else { panic!("expected Ruby") };
        let rev_idx = props.fmt_change.as_ref().expect("Ruby fmt_change preserved").rev;
        let rev = &s.doc.revisions[rev_idx as usize];
        assert_eq!(rev.kind, RevisionKind::Format);
        assert_eq!(rev.author, "HeaderOwner");
        assert_eq!(rev.date, "2026-11-29T00:00:00Z");
    }
}

/// #8129: Surviving revision references across footer, footnote, comment, and text-box stories
/// (including shared indices and ContentControl run_props) remain valid and compacted after both
/// Accept All and Reject All, and repeated resolution is idempotent.
#[test]
fn accept_and_reject_all_keep_surviving_refs_across_other_stories() {
    use wordcraft_doc::{
        CharProps, Comment, ContentControl, ControlKind, InlineObject, Paragraph, PartKind, Revision, RevisionKind, StoryRef,
        para::{NoteKind, RubyAlign, ShapeKind},
        para_block,
        props::PropChange,
    };

    let make_ruby = |rev: u32| InlineObject::Ruby {
        base: "漢".into(),
        ruby: "かん".into(),
        align: RubyAlign::Center,
        size: 6.0,
        raise: 10.0,
        base_size: 12.0,
        lang: "ja-JP".into(),
        props: Box::new(CharProps { bold: Some(true), fmt_change: PropChange::boxed(rev, CharProps::default()), ..Default::default() }),
    };

    let mut doc = Document::from_text("");
    // Indices 0..=7; only 2 (Footer/TextBox) and 5 (Footnote/Comment) survive resolution.
    doc.revisions.push(Revision::new(RevisionKind::Insert, "Unused0", "2026-11-20T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Unused1", "2026-11-21T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Format, "FooterOwner", "2026-11-22T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Insert, "Unused3", "2026-11-23T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Unused4", "2026-11-24T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Format, "FootnoteOwner", "2026-11-25T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Insert, "Reviewer", "2026-11-29T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Reviewer", "2026-11-29T00:00:00Z"));

    let mut footer_para = Paragraph::new();
    footer_para.insert_object(0, make_ruby(2), &CharProps::default()).unwrap();
    let footer_id = doc.add_part(PartKind::Footer, vec![para_block(footer_para)]);
    doc.last_section.footers.default = Some(footer_id);

    let mut footnote_para = Paragraph::new();
    let mut ctl = ContentControl::new(ControlKind::RichText);
    ctl.run_props = Some(CharProps { italic: Some(true), fmt_change: PropChange::boxed(5, CharProps::default()), ..Default::default() });
    footnote_para.insert_object(0, InlineObject::ControlStart { control: Box::new(ctl) }, &CharProps::default()).unwrap();
    footnote_para.insert_object(footnote_para.len(), InlineObject::ControlEnd, &CharProps::default()).unwrap();
    let footnote_id = doc.add_part(PartKind::Footnote, vec![para_block(footnote_para)]);

    let mut textbox_para = Paragraph::new();
    textbox_para.insert_object(0, make_ruby(2), &CharProps::default()).unwrap();
    let textbox_id = doc.add_part(PartKind::TextBox, vec![para_block(textbox_para)]);

    let mut comment_para = Paragraph::new();
    comment_para.insert_object(0, make_ruby(5), &CharProps::default()).unwrap();
    let comment_id = doc.add_part(PartKind::Comment, vec![para_block(comment_para)]);
    doc.comments.insert(1, Comment { author: "Alice".into(), part: comment_id, ..Default::default() });

    let body_p = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    body_p.insert_text(body_p.len(), "Revised", &CharProps { ins: Some(6), ..Default::default() }).unwrap();
    body_p.insert_text(body_p.len(), "Original", &CharProps { del: Some(7), ..Default::default() }).unwrap();
    body_p.insert_text(body_p.len(), " body.", &CharProps::default()).unwrap();
    body_p
        .insert_object(
            body_p.len(),
            InlineObject::NoteRef { kind: NoteKind::Footnote, id: footnote_id, custom: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    body_p
        .insert_object(
            body_p.len(),
            InlineObject::Shape {
                kind: ShapeKind::Rectangle,
                w: 72.0,
                h: 36.0,
                fill: None,
                stroke: None,
                stroke_width: 0.0,
                float: Default::default(),
                story: Some(textbox_id),
                freeform: None,
                effects: Default::default(),
                extra: Default::default(),
            },
            &CharProps::default(),
        )
        .unwrap();
    body_p.insert_object(0, InlineObject::CommentStart { id: 1 }, &CharProps::default()).unwrap();
    body_p.insert_object(body_p.len(), InlineObject::CommentEnd { id: 1 }, &CharProps::default()).unwrap();
    assert_eq!(assert_all_revision_refs_valid(&doc, "before resolution"), 6);

    for (cmd, want_body) in [("review.acceptAll", "Revised body."), ("review.rejectAll", "Original body.")] {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), want_body, "{cmd}: body endpoint");
        assert_eq!(assert_all_revision_refs_valid(&s.doc, cmd), 4, "{cmd}: 4 surviving references");
        assert_eq!(s.doc.revisions.len(), 2, "{cmd}: compacted to 2 distinct referenced revisions");

        let InlineObject::Ruby { props: footer_props, .. } = &s.doc.parts[&footer_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected footer Ruby");
        };
        let InlineObject::ControlStart { control: fn_ctl } = &s.doc.parts[&footnote_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected footnote ControlStart");
        };
        let InlineObject::Ruby { props: tb_props, .. } = &s.doc.parts[&textbox_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected textbox Ruby");
        };
        let InlineObject::Ruby { props: cm_props, .. } = &s.doc.parts[&comment_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected comment Ruby");
        };

        let footer_rev = footer_props.fmt_change.as_ref().unwrap().rev;
        let tb_rev = tb_props.fmt_change.as_ref().unwrap().rev;
        let fn_rev = fn_ctl.run_props.as_ref().unwrap().fmt_change.as_ref().unwrap().rev;
        let cm_rev = cm_props.fmt_change.as_ref().unwrap().rev;

        assert_eq!(footer_rev, tb_rev, "{cmd}: shared index preserved across footer and textbox");
        assert_eq!(fn_rev, cm_rev, "{cmd}: shared index preserved across footnote and comment");
        assert_eq!(s.doc.revisions[footer_rev as usize].author, "FooterOwner");
        assert_eq!(s.doc.revisions[fn_rev as usize].author, "FootnoteOwner");

        // Second pass must be idempotent.
        let after_first = s.doc.clone();
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc, after_first, "{cmd}: second pass must be a no-op");
    }
}

/// #8129: Common path — when Accept All or Reject All leaves no surviving revision references
/// anywhere in the document, the revision table is cleared completely as before.
#[test]
fn accept_and_reject_all_clear_revision_table_when_no_refs_survive() {
    use wordcraft_doc::{CharProps, Paragraph, PartKind, Revision, RevisionKind, StoryRef, para_block};

    let mut doc = Document::from_text("Body ");
    doc.revisions.push(Revision::new(RevisionKind::Insert, "Alice", "2026-11-29T00:00:00Z"));
    doc.revisions.push(Revision::new(RevisionKind::Delete, "Bob", "2026-11-29T00:00:00Z"));
    let body_p = doc.para_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    body_p.insert_text(body_p.len(), "new", &CharProps { ins: Some(0), ..Default::default() }).unwrap();
    body_p.insert_text(body_p.len(), "old", &CharProps { del: Some(1), ..Default::default() }).unwrap();

    let mut header_p = Paragraph::with_text("Hdr ", CharProps::default());
    header_p.insert_text(header_p.len(), "ins", &CharProps { ins: Some(0), ..Default::default() }).unwrap();
    let header_id = doc.add_part(PartKind::Header, vec![para_block(header_p)]);
    doc.last_section.headers.default = Some(header_id);

    for (cmd, want_body, want_hdr) in [("review.acceptAll", "Body new", "Hdr ins"), ("review.rejectAll", "Body old", "Hdr ")] {
        let mut s = Session::new(doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), want_body, "{cmd}: body endpoint");
        assert_eq!(s.doc.plain_text(StoryRef::Part(header_id)), want_hdr, "{cmd}: header endpoint");
        assert_eq!(assert_all_revision_refs_valid(&s.doc, cmd), 0);
        assert!(s.doc.revisions.is_empty(), "{cmd}: revision table cleared when no references survive");
    }
}

/// #8129: Malformed input — an out-of-bounds outer `PropChange` burying a valid inner revision
/// index must reach its fixed point in a single Accept All / Reject All pass: the buried record
/// is discarded along with its invalid outer change, the table contains only records still
/// referenced, and a second resolution pass leaves the document identical.
#[test]
fn accept_and_reject_all_reach_fixed_point_with_buried_rev_in_invalid_outer_change() {
    use wordcraft_doc::{
        CharProps, InlineObject, Paragraph, PartKind, Revision, RevisionKind, StoryRef, para::RubyAlign, para_block, props::PropChange,
    };

    let make_ruby = |props: CharProps| InlineObject::Ruby {
        base: "漢".into(),
        ruby: "かん".into(),
        align: RubyAlign::Center,
        size: 6.0,
        raise: 10.0,
        base_size: 12.0,
        lang: "ja-JP".into(),
        props: Box::new(props),
    };

    // Case 1: Only surviving reference carrier is malformed (invalid outer rev 99 burying valid
    // inner rev 0). One pass must clear both the malformed PropChange and the revision table.
    let mut sole_doc = Document::from_text("");
    sole_doc.revisions.push(Revision::new(RevisionKind::Format, "BuriedInner", "2026-11-28T00:00:00Z"));
    sole_doc.revisions.push(Revision::new(RevisionKind::Insert, "Reviewer", "2026-11-29T00:00:00Z"));
    sole_doc.revisions.push(Revision::new(RevisionKind::Delete, "Reviewer", "2026-11-29T00:00:00Z"));

    let mut hdr_para = Paragraph::new();
    let buried_props = CharProps {
        bold: Some(true),
        fmt_change: PropChange::boxed(99, CharProps { fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() }),
        ..Default::default()
    };
    hdr_para.insert_object(0, make_ruby(buried_props), &CharProps::default()).unwrap();
    let hdr_id = sole_doc.add_part(PartKind::Header, vec![para_block(hdr_para)]);
    sole_doc.last_section.headers.default = Some(hdr_id);

    let body_p = sole_doc.para_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    body_p.insert_text(body_p.len(), "New", &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    body_p.insert_text(body_p.len(), "Old", &CharProps { del: Some(2), ..Default::default() }).unwrap();

    for (cmd, want_body) in [("review.acceptAll", "New"), ("review.rejectAll", "Old")] {
        let mut s = Session::new(sole_doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), want_body, "{cmd} sole: body endpoint");
        assert_eq!(assert_all_revision_refs_valid(&s.doc, &format!("{cmd} sole")), 0);
        assert!(s.doc.revisions.is_empty(), "{cmd} sole: buried revision must not linger after pass 1");
        let InlineObject::Ruby { props, .. } = &s.doc.parts[&hdr_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected Ruby");
        };
        assert!(props.fmt_change.is_none(), "{cmd} sole: invalid outer fmt_change discarded");

        let after_first = s.doc.clone();
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc, after_first, "{cmd} sole: second pass must be a no-op");
    }

    // Case 2: Mixed malformed and valid surviving carriers, including a valid -> invalid -> valid
    // chain. After one pass, only the genuinely surviving records remain and pass 2 is a no-op.
    let mut mixed_doc = Document::from_text("");
    mixed_doc.revisions.push(Revision::new(RevisionKind::Format, "BuriedInOuter", "2026-11-20T00:00:00Z"));
    mixed_doc.revisions.push(Revision::new(RevisionKind::Format, "KeptOuter", "2026-11-21T00:00:00Z"));
    mixed_doc.revisions.push(Revision::new(RevisionKind::Format, "BuriedInMid", "2026-11-22T00:00:00Z"));
    mixed_doc.revisions.push(Revision::new(RevisionKind::Format, "KeptOther", "2026-11-23T00:00:00Z"));
    mixed_doc.revisions.push(Revision::new(RevisionKind::Insert, "Reviewer", "2026-11-29T00:00:00Z"));
    mixed_doc.revisions.push(Revision::new(RevisionKind::Delete, "Reviewer", "2026-11-29T00:00:00Z"));

    let mut hdr_mixed = Paragraph::new();
    // Ruby 0: invalid outer (99) burying valid rev 0.
    let outer_invalid = CharProps {
        fmt_change: PropChange::boxed(99, CharProps { ins: Some(0), fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() }),
        ..Default::default()
    };
    // Ruby 1: valid outer (1) containing invalid middle (88) burying valid rev 2.
    let nested_invalid = CharProps {
        fmt_change: PropChange::boxed(
            1,
            CharProps {
                fmt_change: PropChange::boxed(88, CharProps { fmt_change: PropChange::boxed(2, CharProps::default()), ..Default::default() }),
                ..Default::default()
            },
        ),
        ..Default::default()
    };
    hdr_mixed.insert_object(0, make_ruby(outer_invalid), &CharProps::default()).unwrap();
    hdr_mixed.insert_object(hdr_mixed.len(), make_ruby(nested_invalid), &CharProps::default()).unwrap();
    let hdr_mixed_id = mixed_doc.add_part(PartKind::Header, vec![para_block(hdr_mixed)]);
    mixed_doc.last_section.headers.default = Some(hdr_mixed_id);

    let mut ftr_mixed = Paragraph::new();
    let valid_other = CharProps { fmt_change: PropChange::boxed(3, CharProps::default()), ..Default::default() };
    ftr_mixed.insert_object(0, make_ruby(valid_other), &CharProps::default()).unwrap();
    let ftr_mixed_id = mixed_doc.add_part(PartKind::Footer, vec![para_block(ftr_mixed)]);
    mixed_doc.last_section.footers.default = Some(ftr_mixed_id);

    let body_m = mixed_doc.para_mut(StoryRef::Body, &wordcraft_doc::Path(vec![0])).unwrap();
    body_m.insert_text(body_m.len(), "New", &CharProps { ins: Some(4), ..Default::default() }).unwrap();
    body_m.insert_text(body_m.len(), "Old", &CharProps { del: Some(5), ..Default::default() }).unwrap();

    for (cmd, want_body) in [("review.acceptAll", "New"), ("review.rejectAll", "Old")] {
        let mut s = Session::new(mixed_doc.clone());
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), want_body, "{cmd} mixed: body endpoint");
        assert_eq!(assert_all_revision_refs_valid(&s.doc, &format!("{cmd} mixed")), 2);
        let authors: Vec<&str> = s.doc.revisions.iter().map(|r| r.author.as_str()).collect();
        assert_eq!(authors, vec!["KeptOuter", "KeptOther"], "{cmd} mixed: only genuinely referenced records retained");

        let hdr_objs = &s.doc.parts[&hdr_mixed_id].blocks[0].as_para().unwrap().objects;
        let InlineObject::Ruby { props: p0, .. } = &hdr_objs[0] else { panic!("expected Ruby 0") };
        let InlineObject::Ruby { props: p1, .. } = &hdr_objs[1] else { panic!("expected Ruby 1") };
        let InlineObject::Ruby { props: pf, .. } = &s.doc.parts[&ftr_mixed_id].blocks[0].as_para().unwrap().objects[0] else {
            panic!("expected footer Ruby");
        };
        assert!(p0.fmt_change.is_none(), "{cmd} mixed: invalid outer discarded");
        let p1_outer = p1.fmt_change.as_ref().expect("valid outer retained");
        assert_eq!(s.doc.revisions[p1_outer.rev as usize].author, "KeptOuter");
        assert!(p1_outer.old.fmt_change.is_none(), "{cmd} mixed: invalid middle and buried inner discarded");
        let pf_outer = pf.fmt_change.as_ref().expect("valid footer ref retained");
        assert_eq!(s.doc.revisions[pf_outer.rev as usize].author, "KeptOther");

        let after_first = s.doc.clone();
        s.run(cmd, &json!({})).unwrap();
        assert_eq!(s.doc, after_first, "{cmd} mixed: second pass must be a no-op");
    }
}

/// wordcraft#7207: a tracked merge or split of a cell (`w:cellMerge`) is listed as Word for Windows
/// lists it, keeps naming its revision when other changes are resolved, and accepting or rejecting
/// it drops only the record: the cells stay as they are.
#[test]
fn a_tracked_cell_merge_is_listed_and_resolved_as_word_does() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellMergeChange, MergeMark, VMerge};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Path, Pos, Revision, RevisionKind, StoryRef};
    let merges = |s: &Session| -> Vec<Option<CellMergeChange>> {
        let t = s.doc.body.iter().find_map(|b| b.as_table()).expect("table");
        t.rows.iter().flat_map(|r| r.cells.iter().map(|c| c.props.merge_change)).collect()
    };
    for (accept, one, all) in [(true, "review.accept", "review.acceptAll"), (false, "review.reject", "review.rejectAll")] {
        let mut d = Document::from_text("Intro\nafter");
        d.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
        d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", "2020-03-01T12:00:00Z"));
        d.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|c| c.ins = Some(0)).unwrap();
        let mut t = Table::new(2, 2, 288.0);
        // The right column merged down: resolving the records leaves it so.
        t.rows[0].cells[1].props.vmerge = VMerge::Restart;
        t.rows[1].cells[1].props.vmerge = VMerge::Continue;
        t.rows[1].cells[0].props.merge_change =
            Some(CellMergeChange { rev: 1, v_merge: Some(MergeMark::Continue), v_merge_orig: Some(MergeMark::Restart) });
        t.rows[1].cells[1].props.merge_change = Some(CellMergeChange { rev: 1, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
        d.body.insert(1, Arc::new(Block::Table(t)));
        let mut s = Session::new(d);

        let list = s.run("review.changes", &json!({})).unwrap();
        let cells: Vec<(String, String, String)> = list
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["kind"].as_str().is_some_and(|k| k.starts_with("cell")))
            .map(|c| (c["kind"].as_str().unwrap().into(), c["description"].as_str().unwrap_or("").into(), c["author"].as_str().unwrap_or("").into()))
            .collect();
        let want = |k: &str, d: &str| (k.to_string(), d.to_string(), "Reviewer".to_string());
        assert_eq!(cells, [want("cellMerge", "Merged cells"), want("cellSplit", "Split cells")]);

        // The insertion alone: the records still name the reviewer's revision.
        s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 5) };
        s.run(one, &json!({})).unwrap();
        let named: Vec<Option<&str>> =
            merges(&s).into_iter().flatten().map(|m| s.doc.revisions.get(m.rev as usize).map(|r| r.author.as_str())).collect();
        assert_eq!(named, [Some("Reviewer"), Some("Reviewer")], "accept {accept}");

        // The caret in the split cell: its record alone goes; the cells keep their merges.
        let table = s.doc.body.iter().position(|b| b.as_table().is_some()).unwrap();
        s.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![table as u32, 1, 1, 0]), off: 0 });
        s.run(one, &json!({})).unwrap();
        assert_eq!(merges(&s).iter().map(Option::is_some).collect::<Vec<_>>(), [false, false, true, false], "accept {accept}");
        s.run(all, &json!({})).unwrap();
        assert!(merges(&s).iter().all(Option::is_none));
        let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
        let vmerges: Vec<VMerge> = t.rows.iter().flat_map(|r| &r.cells).map(|c| c.props.vmerge).collect();
        assert_eq!(vmerges, [VMerge::None, VMerge::Restart, VMerge::None, VMerge::Continue], "the cells stay as they are");
        assert!(s.run("review.changes", &json!({})).unwrap().as_array().unwrap().is_empty());
        assert!(s.doc.revisions.is_empty(), "{:?}", s.doc.revisions);
    }
}

/// wordcraft#7207: pasted content keeps its tracked cell merges naming the revisions it brings.
#[test]
fn an_adopted_tracked_cell_merge_names_its_revision() {
    use wordcraft_doc::props::{CellMergeChange, MergeMark};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Path, Revision, RevisionKind, StoryRef};
    let mut ours = Document::from_text("ours");
    ours.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
    let mut theirs = Document::from_text("theirs");
    theirs.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    let mut t = Table::new(2, 1, 144.0);
    t.rows[1].cells[0].props.merge_change = Some(CellMergeChange { rev: 0, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
    // One naming a revision theirs doesn't have is dropped.
    t.rows[0].cells[0].props.merge_change = Some(CellMergeChange { rev: 7, ..CellMergeChange::default() });
    theirs.insert_block(StoryRef::Body, &Path::top(0), Block::Table(t)).unwrap();
    let frag = ours.adopt(theirs);
    let Some(Block::Table(t)) = frag.blocks.first() else { panic!("{:?}", frag.blocks) };
    assert_eq!(t.rows[0].cells[0].props.merge_change, None);
    let m = t.rows[1].cells[0].props.merge_change.expect("kept");
    assert_eq!(m.v_merge_orig, Some(MergeMark::Continue));
    assert_eq!(ours.revisions.get(m.rev as usize).map(|r| r.author.as_str()), Some("Reviewer"));
}

/// wordcraft#7207: a tracked cell merge Accept All leaves (in a table nested past the depth it
/// resolves) keeps naming its revision when the revisions are compacted.
#[test]
fn a_tracked_cell_merge_left_by_accept_all_keeps_its_revision() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellMergeChange, MergeMark};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Paragraph, Pos, Revision, RevisionKind};
    let mut d = Document::from_text("Intro\nafter");
    d.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
    d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    d.format_range(&Pos::body(0, 0), &Pos::body(0, 5), &|c| c.ins = Some(0)).unwrap();
    let mut t = Table::new(1, 1, 144.0);
    t.rows[0].cells[0].props.merge_change = Some(CellMergeChange { rev: 1, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
    // A formatting change whose properties before it hold a merge record too.
    d.revisions.push(Revision::new(RevisionKind::Format, "Earlier", ""));
    let old = wordcraft_doc::props::CellProps { merge_change: Some(CellMergeChange { rev: 2, ..CellMergeChange::default() }), ..Default::default() };
    t.rows[0].cells[0].props.fmt_change = wordcraft_doc::props::PropChange::boxed(1, old);
    for _ in 0..20 {
        let mut outer = Table::new(1, 1, 144.0);
        outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(t)), Arc::new(Block::Para(Paragraph::new()))];
        t = outer;
    }
    d.body.insert(1, Arc::new(Block::Table(t)));
    let mut s = Session::new(d);
    s.run("review.acceptAll", &json!({})).unwrap();
    let mut t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    while let Some(inner) = t.rows[0].cells[0].blocks.iter().find_map(|b| b.as_table()) {
        t = inner;
    }
    let m = t.rows[0].cells[0].props.merge_change.expect("past the depth Accept All resolves");
    assert_eq!(s.doc.revisions.get(m.rev as usize).map(|r| r.author.as_str()), Some("Reviewer"), "{:?}", s.doc.revisions);
    let before = t.rows[0].cells[0].props.fmt_change.as_ref().and_then(|c| c.old.merge_change).expect("kept with the formatting change");
    assert_eq!(s.doc.revisions.get(before.rev as usize).map(|r| r.author.as_str()), Some("Earlier"));
}

/// wordcraft#7207 review: Next Change on a cell's tracked split, where tracked text starts the
/// cell too, then Reject resolves the split, not the text. A cell that starts with a nested table
/// lists its tracked merge at its own first paragraph, which resolves it.
#[test]
fn a_navigated_cell_merge_is_the_one_resolved() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellMergeChange, MergeMark};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};
    let mut d = Document::from_text("before\nafter");
    d.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
    d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    let mut t = Table::new(1, 2, 288.0);
    t.rows[0].cells[0].props.merge_change = Some(CellMergeChange { rev: 1, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
    t.rows[0].cells[0].blocks = vec![Arc::new(Block::Para(Paragraph::with_text("new", CharProps { ins: Some(0), ..Default::default() })))];
    t.rows[0].cells[1].props.merge_change = Some(CellMergeChange { rev: 1, v_merge: Some(MergeMark::Continue), v_merge_orig: None });
    t.rows[0].cells[1].blocks = vec![Arc::new(Block::Table(Table::new(1, 1, 100.0))), Arc::new(Block::Para(Paragraph::new()))];
    d.body.insert(1, Arc::new(Block::Table(t)));
    let mut s = Session::new(d);
    let kinds = |s: &mut Session| -> Vec<String> {
        let list = s.run("review.changes", &json!({})).unwrap();
        list.as_array().unwrap().iter().map(|c| c["kind"].as_str().unwrap_or("").to_string()).collect()
    };
    // The inserted text and its paragraph mark are two insertions.
    assert_eq!(kinds(&mut s), ["cellSplit", "insert", "insert", "cellMerge"]);

    s.sel = crate::Selection::caret(Pos::body(0, 0));
    s.run("review.nextChange", &json!({})).unwrap();
    s.run("review.reject", &json!({})).unwrap();
    assert_eq!(kinds(&mut s), ["insert", "insert", "cellMerge"], "the split's record went, the inserted text stays");
    let t = s.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    assert_eq!(t.rows[0].cells[0].blocks[0].as_para().map(|p| p.plain_text()), Some("new".to_string()));

    s.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: Path(vec![1, 0, 1, 1]), off: 0 });
    s.run("review.accept", &json!({})).unwrap();
    assert_eq!(kinds(&mut s), ["insert", "insert"]);
}

/// wordcraft#9768 review: a table's and its first cell's formatting changes from one revision share
/// the cell's start; Next Change steps from one to the other and on, without sticking.
#[test]
fn next_change_steps_through_changes_sharing_a_cells_start() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellProps, PropChange, TableProps};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Path, Pos, Revision, RevisionKind};
    let mut d = Document::from_text("before\nafter");
    d.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
    d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    d.format_range(&Pos::body(1, 0), &Pos::body(1, 5), &|c| c.ins = Some(0)).unwrap();
    let mut t = Table::new(1, 1, 144.0);
    t.props.fmt_change = PropChange::boxed(1, TableProps::default());
    t.rows[0].cells[0].props.fmt_change = PropChange::boxed(1, CellProps::default());
    d.body.insert(1, Arc::new(Block::Table(t)));
    let mut s = Session::new(d);
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    let mut seen = Vec::new();
    for _ in 0..3 {
        s.run("review.nextChange", &json!({})).unwrap();
        seen.push((s.sel.anchor.path.clone(), s.review_target.as_ref().and_then(|t| t.scope)));
    }
    use super::changes::Scope;
    let cell = Path(vec![1, 0, 0, 0]);
    assert_eq!(seen, [(cell.clone(), Some(Scope::Table)), (cell, Some(Scope::Cell)), (Path::top(2), None)]);
}

/// wordcraft#9768 review: Reject on a navigated tracked merge resolves that record alone, not the
/// cell's formatting change from another revision nor tracked text at the cell's start. A click
/// elsewhere and back ends the navigation: Reject then takes the text, as at any caret.
#[test]
fn a_navigated_merge_resolves_alone_until_a_click_elsewhere() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellMergeChange, CellProps, MergeMark, PropChange};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, CharProps, Paragraph, Path, Pos, Revision, RevisionKind, StoryRef};
    let doc = || {
        let mut d = Document::from_text("before\nafter");
        d.revisions.push(Revision::new(RevisionKind::Insert, "Ada", ""));
        d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
        d.revisions.push(Revision::new(RevisionKind::Format, "Formatter", ""));
        let mut t = Table::new(1, 1, 144.0);
        let cell = &mut t.rows[0].cells[0];
        cell.props.fmt_change = PropChange::boxed(2, CellProps::default());
        cell.props.merge_change = Some(CellMergeChange { rev: 1, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
        cell.blocks = vec![Arc::new(Block::Para(Paragraph::with_text("new", CharProps { ins: Some(0), ..Default::default() })))];
        d.body.insert(1, Arc::new(Block::Table(t)));
        Session::new(d)
    };
    let cell_of = |s: &Session| s.doc.body.iter().find_map(|b| b.as_table()).map(|t| t.rows[0].cells[0].clone()).unwrap();
    let start = Pos { story: StoryRef::Body, path: Path(vec![1, 0, 0, 0]), off: 0 };

    let mut s = doc();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    // The cell's formatting change, then its merge.
    s.run("review.nextChange", &json!({})).unwrap();
    s.run("review.nextChange", &json!({})).unwrap();
    s.run("review.reject", &json!({})).unwrap();
    let cell = cell_of(&s);
    assert!(cell.props.merge_change.is_none(), "the merge record went");
    assert!(cell.props.fmt_change.is_some(), "the other revision's formatting stays");
    assert_eq!(cell.blocks[0].as_para().map(|p| p.plain_text()), Some("new".to_string()), "the text stays");

    let mut s = doc();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    s.run("review.nextChange", &json!({})).unwrap();
    s.run("review.nextChange", &json!({})).unwrap();
    s.set_selection(crate::Selection::caret(Pos::body(0, 2)));
    s.set_selection(crate::Selection::caret(start));
    s.run("review.reject", &json!({})).unwrap();
    let cell = cell_of(&s);
    assert!(cell.props.merge_change.is_some(), "no longer the navigated merge");
    assert_eq!(cell.blocks[0].as_para().map(|p| p.plain_text()), Some(String::new()), "the tracked text at the caret was rejected");
}

/// #9768 review: a command that moves the selection away from a navigated cell change (Next
/// Comment here) ends it, as a click or caret command does; coming back to it is not navigating.
#[test]
fn a_selection_moving_command_ends_the_navigated_change() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellMergeChange, MergeMark};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, Pos, Revision, RevisionKind};
    let mut d = Document::from_text("before\nafter");
    d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    let mut t = Table::new(1, 1, 144.0);
    t.rows[0].cells[0].props.merge_change = Some(CellMergeChange { rev: 0, v_merge: None, v_merge_orig: Some(MergeMark::Continue) });
    d.body.insert(1, Arc::new(Block::Table(t)));
    let mut s = Session::new(d);
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, 6) };
    s.run("review.newComment", &json!({"text": "A note."})).unwrap();
    s.sel = crate::Selection::caret(Pos::body(0, 0));
    s.run("review.nextChange", &json!({})).unwrap();
    assert!(s.review_target.is_some(), "the merge is the navigated change");
    s.run("review.nextComment", &json!({})).unwrap();
    assert!(s.review_target.is_none(), "Next Comment moved the selection: {:?}", s.sel);
}

/// #9768 review: a cell's formatting change and its first run's, from one revision setting the
/// same property, stay two changes: the run's is not folded into the cell's.
#[test]
fn a_cells_and_its_first_runs_formatting_changes_stay_apart() {
    use std::sync::Arc;
    use wordcraft_doc::props::{CellProps, PropChange};
    use wordcraft_doc::table::Table;
    use wordcraft_doc::{Block, CharProps, Paragraph, Revision, RevisionKind, Rgb};
    let mut d = Document::from_text("before\nafter");
    d.revisions.push(Revision::new(RevisionKind::Format, "Reviewer", ""));
    let shade = Some(Rgb(0xFF, 0xC0, 0));
    let mut t = Table::new(1, 1, 144.0);
    let cell = &mut t.rows[0].cells[0];
    // The cell as it was differs only in its shading, as the run does.
    let old = CellProps { ..cell.props.clone() };
    cell.props.shading = shade;
    cell.props.fmt_change = PropChange::boxed(0, old);
    let run = CharProps { shading: shade, fmt_change: PropChange::boxed(0, CharProps::default()), ..Default::default() };
    let mut p = Paragraph::with_text("Shaded", run);
    p.mark = CharProps::default();
    cell.blocks = vec![Arc::new(Block::Para(p))];
    d.body.insert(1, Arc::new(Block::Table(t)));
    let mut s = Session::new(d);
    let list = s.run("review.changes", &json!({})).unwrap();
    let formats = list.as_array().unwrap().iter().filter(|c| c["kind"] == "format").count();
    assert_eq!(formats, 2, "{list}");
}

/// #10027: adding a comment keeps the Comments pane closed when balloons are shown, and opens it
/// only as a fallback when balloons cannot display the new comment.
#[test]
fn new_comment_keeps_comments_pane_closed_when_balloons_show() {
    let mut s = Session::new(Document::from_text("First word and target word."));
    s.run("select.text", &json!({"text": "target"})).unwrap();
    s.run("review.newComment", &json!({})).unwrap();
    assert!(!s.view.comments_pane, "Print Layout shows balloons instead of opening the full Comments pane");

    // When balloons cannot be shown (e.g. Inline revisions/comments), fall back to opening the pane.
    let mut inline = Session::new(Document::from_text("First word and target word."));
    inline.run("review.trackingOptions", &json!({"balloons": "inline"})).unwrap();
    inline.run("select.text", &json!({"text": "target"})).unwrap();
    inline.run("review.newComment", &json!({})).unwrap();
    assert!(inline.view.comments_pane, "Inline mode opens the Comments pane so the comment has a box");
}
