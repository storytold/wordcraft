//! Replace puts found text back with `^&` or a group: the objects in it come back too (#11889).

use super::{run, text};
use crate::Session;
use serde_json::{Value, json};
use wordcraft_doc::{Document, InlineObject, Pos, StoryRef};

/// The ways to replace: Replace All, Replace on each match in turn, and Replace All with Track
/// Changes on and the changes accepted.
#[derive(Clone, Copy, Debug)]
enum Way {
    All,
    Each,
    Tracked,
}

const WAYS: [Way; 3] = [Way::All, Way::Each, Way::Tracked];

/// Replace `find` by `with` everywhere; returns how many were replaced and how many left alone.
fn replace(s: &mut Session, way: Way, find: &str, with: &str, mode: &str) -> (u64, u64) {
    let mut params = json!({"text": find, "with": with});
    if !mode.is_empty() {
        params[mode] = json!(true);
    }
    let counts = |r: &Value| (r["replaced"].as_u64().unwrap(), r["skipped"].as_u64().unwrap_or(0));
    // The caret may be in a note that was just made.
    run(s, "caret.set", json!({"pos": Pos::body(0, 0)}));
    match way {
        Way::All => counts(&run(s, "edit.replaceAll", params)),
        Way::Each => {
            // Find selects the first match, and each Replace the next.
            let n = run(s, "edit.find", params.clone())["count"].as_u64().unwrap();
            (0..n).map(|_| counts(&run(s, "edit.replace", params.clone()))).fold((0, 0), |sum, r| (sum.0 + r.0, sum.1 + r.1))
        }
        Way::Tracked => {
            run(s, "review.trackChanges", json!({"value": true}));
            let r = counts(&run(s, "edit.replaceAll", params));
            run(s, "review.acceptAll", json!({}));
            run(s, "review.trackChanges", json!({"value": false}));
            r
        }
    }
}

/// The first paragraph as it is kept: an object is U+FFFC there.
fn written(s: &Session) -> &str {
    &s.doc.body[0].as_para().unwrap().text
}

fn objects(s: &Session) -> Vec<InlineObject> {
    s.doc.body.iter().filter_map(|b| b.as_para()).flat_map(|p| p.objects.clone()).collect()
}

/// "one two" with an object in "one": `at` puts it there, behind "one" or around the selected "ne".
fn one_two(around: bool, at: &dyn Fn(&mut Session)) -> Session {
    let mut s = Session::new(Document::from_text("one two"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, if around { 1 } else { 3 }), "focus": Pos::body(0, 3)}));
    at(&mut s);
    assert!(!objects(&s).is_empty(), "the object is in the text");
    s
}

fn picture(s: &mut Session) {
    let image = InlineObject::Image {
        media: "picture.png".into(),
        w: 10.0,
        h: 10.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    s.doc.insert_object(&Pos::body(0, 3), image, &Default::default()).unwrap();
}

/// A kind of object: its name, whether it is around text, and what puts it in.
type Kind = (&'static str, bool, fn(&mut Session));

/// The eight objects of the issue. The first five stand behind "one", the others are around "ne".
const KINDS: [Kind; 8] = [
    ("footnote", false, |s| drop(run(s, "references.footnote", json!({"text": "the note"})))),
    ("endnote", false, |s| drop(run(s, "references.endnote", json!({"text": "the note"})))),
    ("picture", false, picture),
    ("field", false, |s| drop(run(s, "insert.field", json!({"instr": "AUTHOR", "result": "A. Writer"})))),
    ("equation", false, |s| drop(run(s, "insert.equation", json!({"linear": "x", "edit": false})))),
    ("bookmark", true, |s| drop(run(s, "insert.bookmark", json!({"name": "mark"})))),
    ("comment", true, |s| drop(run(s, "review.newComment", json!({"text": "why"})))),
    ("content control", true, |s| drop(run(s, "developer.richText", json!({})))),
];

#[test]
fn found_text_that_is_put_back_keeps_its_objects() {
    // Each of these puts back exactly what it finds, so the document stays as it is.
    let same = [(r"(o*)( two)", r"\1\2", "wildcards"), (r"o* two", "^&", "wildcards"), (r"(o.*)( two)", "$1$2", "regex"), ("^g", "^&", "")];
    for (kind, around, at) in KINDS {
        for (find, with, mode) in same {
            for way in WAYS {
                let mut s = one_two(around, &at);
                let (body, stories) = (s.doc.body.clone(), s.doc.shown_stories());
                let (replaced, skipped) = replace(&mut s, way, find, with, mode);
                let case = format!("{kind}: {find} by {with}, {way:?}");
                // With Track Changes on, an end of a range that is found alone is left as found: it
                // would be struck out and go when the change is accepted, its other end left behind.
                let alone = around && matches!(way, Way::Tracked) && find == "^g";
                assert_eq!((replaced > 0, skipped > 0), (!alone, alone), "{case}: {replaced} replaced, {skipped} left alone");
                if around && matches!(way, Way::Tracked) && !alone {
                    // A range around text stays with the struck-out text, and goes with it when
                    // the change is accepted (`a_tracked_replacement_does_not_copy_a_range`).
                    assert_eq!(written(&s), "one two", "{case}");
                    continue;
                }
                assert_eq!(s.doc.body, body, "{case}");
                // A note's text is a story of its own, shown as long as its mark is in the text.
                assert_eq!(s.doc.shown_stories(), stories, "{case}");
            }
        }
    }
}

#[test]
fn closing_up_double_spaces_keeps_the_footnote_before_them_and_one_undo_takes_it_back() {
    for way in WAYS {
        let mut s = Session::new(Document::from_text("End.  Next"));
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 4)}));
        run(&mut s, "references.footnote", json!({"text": "the note"}));
        let (body, marks, depth) = (s.doc.body.clone(), objects(&s), s.undo_depth());
        assert_eq!(replace(&mut s, way, "(?) {2,}", r"\1 ", "wildcards"), (1, 0), "{way:?}");
        assert_eq!(written(&s), "End.\u{FFFC} Next", "{way:?}");
        assert_eq!(objects(&s), marks, "{way:?}");
        if matches!(way, Way::All) {
            assert_eq!(s.undo_depth(), depth + 1);
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.doc.body, body);
        }
    }
}

#[test]
fn rejecting_a_tracked_replacement_leaves_the_object_where_it_was() {
    for (kind, around, at) in KINDS {
        let mut s = one_two(around, &at);
        let (body, stories) = (s.doc.body.clone(), s.doc.shown_stories());
        run(&mut s, "review.trackChanges", json!({"value": true}));
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "(o*)( two)", "with": r"\2\1", "wildcards": true}))["replaced"], 1, "{kind}");
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(s.doc.body, body, "{kind}");
        assert_eq!(s.doc.shown_stories(), stories, "{kind}");
    }
}

/// With Track Changes on, a bookmark, comment or content control around replaced text stays with
/// the struck-out text and is not copied into the new text. A file keeps their ends with no mark
/// of who inserted or deleted them, so after a save a copy would be a second range for good.
#[test]
fn a_tracked_replacement_does_not_copy_a_range() {
    let reopened = |d: &Document| Session::new(wordcraft_docx::read(&wordcraft_docx::write(d).unwrap()).unwrap());
    for (kind, around, at) in KINDS.into_iter().filter(|(_, around, _)| *around) {
        let mut s = one_two(around, &at);
        let listed = |s: &mut Session| run(s, "review.comments", json!({})).as_array().map_or(0, Vec::len);
        let (ranges, comments) = (objects(&s), listed(&mut s));
        let untouched = reopened(&s.doc);
        run(&mut s, "review.trackChanges", json!({"value": true}));
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": "o* two", "with": "^&", "wildcards": true}))["replaced"], 1, "{kind}");
        assert_eq!(objects(&s), ranges, "{kind}: no second range beside the struck-out one");
        assert_eq!(listed(&mut s), comments, "{kind}: a comment is listed once");
        // Saved, opened again and rejected, the document is the one that was there before.
        let mut back = reopened(&s.doc);
        run(&mut back, "review.rejectAll", json!({}));
        assert_eq!((written(&back), objects(&back)), (written(&untouched), objects(&untouched)), "{kind}");
    }
}

#[test]
fn objects_move_with_the_text_of_their_group() {
    for way in WAYS {
        // The footnote mark stands behind "one", the bookmark is around "ne".
        let mut s = one_two(true, &|s| {
            run(s, "insert.bookmark", json!({"name": "mark"}));
            run(s, "caret.set", json!({"pos": Pos::body(0, 9)}));
            run(s, "references.footnote", json!({"text": "the note"}));
        });
        let before = objects(&s);
        assert_eq!(replace(&mut s, way, "(o*)( )(two)", r"\3\2\1", "wildcards"), (1, 0), "{way:?}");
        if matches!(way, Way::Tracked) {
            // The note mark moves; the bookmark stayed with the struck-out text.
            let notes: Vec<_> = before.into_iter().filter(|o| matches!(o, InlineObject::NoteRef { .. })).collect();
            assert_eq!(written(&s), "two one\u{FFFC}");
            assert_eq!(objects(&s), notes);
            continue;
        }
        assert_eq!(written(&s), "two o\u{FFFC}ne\u{FFFC}\u{FFFC}", "{way:?}");
        assert_eq!(objects(&s), before, "{way:?}");
    }
}

#[test]
fn a_group_used_twice_repeats_a_picture_and_brings_a_note_once() {
    for way in WAYS {
        let mut s = one_two(false, &|s| {
            picture(s);
            run(s, "caret.set", json!({"pos": Pos::body(0, 6)}));
            run(s, "references.footnote", json!({"text": "the note"}));
        });
        assert_eq!(replace(&mut s, way, "(o*) two", r"\1, \1", "wildcards"), (1, 0), "{way:?}");
        // The picture and the note mark, then the picture alone.
        assert_eq!(written(&s), "one\u{FFFC}\u{FFFC}, one\u{FFFC}", "{way:?}");
        let pictures = objects(&s).iter().filter(|o| matches!(o, InlineObject::Image { .. })).count();
        let notes = objects(&s).iter().filter(|o| matches!(o, InlineObject::NoteRef { .. })).count();
        assert_eq!((pictures, notes), (2, 1), "{way:?}");
    }
}

#[test]
fn a_match_whose_content_control_would_come_apart_is_left_alone_and_reported() {
    // One end of the control put back without the other, and the two ends the wrong way round.
    for (find, with) in [("(o?n)e? two", r"\1"), ("(o?n)(e? )two", r"\2\1")] {
        for way in WAYS {
            let mut s = one_two(true, &|s| drop(run(s, "developer.richText", json!({}))));
            let body = s.doc.body.clone();
            if matches!(way, Way::Tracked) {
                // The control stays whole, with the struck-out text: nothing comes apart.
                assert_eq!(replace(&mut s, way, find, with, "wildcards"), (1, 0), "{find}, {way:?}");
                // Accepted, the control is gone with the struck-out text: no mark of it is left.
                assert!(!written(&s).contains('\u{FFFC}'), "{find}, {way:?}: {:?}", written(&s));
                continue;
            }
            assert_eq!(replace(&mut s, way, find, with, "wildcards"), (0, 1), "{find}, {way:?}");
            assert_eq!(s.doc.body, body, "{find}, {way:?}");
            assert!(s.status.contains("left as found"), "{find}, {way:?}: {}", s.status);
        }
    }
    // The story has more to replace: the rest is replaced and counted.
    let mut s = one_two(true, &|s| drop(run(s, "developer.richText", json!({}))));
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "text.insert", json!({"text": " one two", "raw": true}));
    assert_eq!(replace(&mut s, Way::All, "(o?n)e? two", r"\1", "wildcards"), (0, 1));
    assert_eq!(replace(&mut s, Way::All, "(on)e two", r"\1", "wildcards"), (1, 0));
    assert!(text(&s).ends_with(" on"), "{}", text(&s));
    assert_eq!(s.doc.plain_text(StoryRef::Body).matches("two").count(), 1);
}

#[test]
fn a_match_with_a_linked_text_box_is_left_alone_and_reported() {
    for way in WAYS {
        let mut s = Session::new(Document::from_text("one two"));
        let text_box = |s: &mut Session, off| {
            run(s, "caret.set", json!({"pos": Pos::body(0, off)}));
            run(s, "insert.textBox", json!({}))["story"].as_u64().unwrap() as u32
        };
        let (first, second) = (text_box(&mut s, 3), text_box(&mut s, 0));
        s.doc.parts.get_mut(&first).unwrap().body.next = Some(second);
        assert_eq!(s.doc.text_box_chains(), [[first, second]]);
        let body = s.doc.body.clone();
        // The second box stands before the match, the first one in it.
        assert_eq!(replace(&mut s, way, "o* two", "^&", "wildcards"), (0, 1), "{way:?}");
        assert_eq!(s.doc.body, body, "{way:?}");
        assert_eq!(s.doc.text_box_chains(), [[first, second]], "{way:?}");
    }
}

#[test]
fn a_match_left_alone_keeps_its_place_in_front_of_the_next_quote() {
    let mut s = Session::new(Document::from_text("ax"));
    (s.prefs.autocorrect.enabled, s.prefs.autocorrect.smart_quotes) = (true, true);
    let text_box = |s: &mut Session, off| {
        run(s, "caret.set", json!({"pos": Pos::body(0, off)}));
        run(s, "insert.textBox", json!({}))["story"].as_u64().unwrap() as u32
    };
    // A linked box before each letter.
    let (first, second) = (text_box(&mut s, 1), text_box(&mut s, 0));
    s.doc.parts.get_mut(&first).unwrap().body.next = Some(second);
    assert_eq!(replace(&mut s, Way::All, "?", "'^& ", "wildcards"), (2, 2));
    // Both letters follow a box that stayed, not the space of a replacement that was not made:
    // their quotes curl alike.
    assert_eq!(written(&s), "\u{FFFC}\u{2019}a \u{FFFC}\u{2019}x ");
}

#[test]
fn a_line_break_typed_in_the_replacement_keeps_the_object_in_its_place() {
    for way in WAYS {
        let mut s = one_two(false, &picture);
        assert_eq!(replace(&mut s, way, "(o*) (two)", "\\1\u{000B}\\2", "wildcards"), (1, 0), "{way:?}");
        assert!(written(&s).starts_with("one\u{FFFC}") && written(&s).ends_with("two"), "{way:?}: {:?}", written(&s));
    }
}

/// "one two" with "one" the result of a field that has a start and an end.
fn field_around_one() -> Session {
    one_two(false, &|s| {
        s.doc.insert_object(&Pos::body(0, 3), InlineObject::FieldEnd, &Default::default()).unwrap();
        let start = InlineObject::FieldStart { instr: "AUTHOR".into(), locked: false, dirty: false };
        s.doc.insert_object(&Pos::body(0, 0), start, &Default::default()).unwrap();
    })
}

#[test]
fn a_group_used_twice_repeats_a_whole_field_with_its_two_ends() {
    let ends = |s: &Session| {
        objects(s)
            .iter()
            .filter_map(|o| Some(matches!(o, InlineObject::FieldStart { .. })).filter(|start| *start || *o == InlineObject::FieldEnd))
            .collect::<Vec<_>>()
    };
    for way in WAYS {
        let mut s = field_around_one();
        assert_eq!(replace(&mut s, way, "(?one?) two", r"\1, \1", "wildcards"), (1, 0), "{way:?}");
        assert_eq!(written(&s), "\u{FFFC}one\u{FFFC}, \u{FFFC}one\u{FFFC}", "{way:?}");
        assert_eq!(ends(&s), [true, false, true, false], "{way:?}");
        // A second copy of the start alone would leave a field open: it comes without it.
        let mut s = field_around_one();
        assert_eq!(replace(&mut s, way, "(?on)(e?) two", r"\1\2\1", "wildcards"), (1, 0), "{way:?}");
        assert_eq!(written(&s), "\u{FFFC}one\u{FFFC}on", "{way:?}");
        assert_eq!(ends(&s), [true, false], "{way:?}");
    }
}

#[test]
fn a_tracked_replace_does_not_open_an_editable_range_a_second_time() {
    for way in WAYS {
        let mut s = Session::new(Document::from_text("End.  Next more"));
        // "  Next" stays editable: the range starts just before the two spaces.
        run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 10)}));
        run(&mut s, "review.restrict", json!({"exception": "add"}));
        let done = if matches!(way, Way::Tracked) {
            // The change is still to accept: the struck-out start stands beside any new one.
            run(&mut s, "review.trackChanges", json!({"value": true}));
            let r = run(&mut s, "edit.replaceAll", json!({"text": "(?) {2,}", "with": r"\1 ", "wildcards": true}));
            (r["replaced"].as_u64().unwrap(), r["skipped"].as_u64().unwrap_or(0))
        } else {
            replace(&mut s, way, "(?) {2,}", r"\1 ", "wildcards")
        };
        assert_eq!(done.0 + done.1, 1, "{way:?}");
        // The end of the story as it is now: a range that ran on to it would have no end of its own.
        let (ranges, end) = (s.doc.perm_ranges(), s.doc.end_of(StoryRef::Body));
        assert!(!ranges.is_empty(), "{way:?}");
        assert!(ranges.iter().all(|r| r.end < end && s.doc.plain_text(StoryRef::Body).contains("more")), "{way:?}: {ranges:?}");
        if matches!(way, Way::Tracked) {
            // The start would be struck out with the text and go when the change is accepted.
            assert_eq!((done, ranges.len()), ((0, 1), 1), "left as found and reported");
        } else {
            assert_eq!((done, ranges.len()), ((1, 0), 1), "{way:?}");
        }
    }
}

/// With Track Changes on, a range with one end in the found text is not taken apart: that end
/// stays with the struck-out text and would go when the change is accepted, its other end left
/// behind. A replacement that puts the end back is left as found; accepted, the range is as it was.
#[test]
fn a_tracked_replacement_does_not_take_apart_a_range_it_puts_back() {
    let editable: Kind = ("editable range", true, |s| drop(run(s, "review.restrict", json!({"exception": "add"}))));
    for (kind, _, at) in KINDS.into_iter().filter(|(_, around, _)| *around).chain([editable]) {
        // The range is around "ne": "o" and its start, or its end and " two", are found.
        for find in ["o?", "? two"] {
            let mut s = one_two(true, &at);
            let before = (written(&s).to_string(), objects(&s));
            assert_eq!(replace(&mut s, Way::Tracked, find, "^&", "wildcards"), (0, 1), "{kind}, {find}");
            assert_eq!((written(&s).to_string(), objects(&s)), before, "{kind}, {find}");
        }
    }
}

/// A field start with `instr`, or a field end.
fn field_end(instr: Option<&str>) -> InlineObject {
    match instr {
        Some(instr) => InlineObject::FieldStart { instr: instr.into(), locked: false, dirty: false },
        None => InlineObject::FieldEnd,
    }
}

/// `text` with field ends put in at the given places, last place first.
fn with_fields(text: &str, ends: &[(usize, Option<&str>)]) -> Session {
    let mut s = Session::new(Document::from_text(text));
    for (off, instr) in ends {
        s.doc.insert_object(&Pos::body(0, *off), field_end(*instr), &Default::default()).unwrap();
    }
    s
}

/// The instruction of each field start, and `None` for each field end, in the text's order.
fn field_ends(s: &Session) -> Vec<Option<String>> {
    objects(s)
        .into_iter()
        .filter_map(|o| match o {
            InlineObject::FieldStart { instr, .. } => Some(Some(instr)),
            InlineObject::FieldEnd => Some(None),
            _ => None,
        })
        .collect()
}

/// How many fields the first `letter` of the text stands in.
fn fields_around(s: &Session, letter: char) -> i32 {
    let p = s.doc.body[0].as_para().unwrap();
    let at = p.text.find(letter).unwrap();
    p.objects_with_offsets()
        .filter(|(off, _)| *off < at)
        .map(|(_, o)| i32::from(matches!(o, InlineObject::FieldStart { .. })) - i32::from(*o == InlineObject::FieldEnd))
        .sum()
}

#[test]
fn two_whole_fields_or_content_controls_change_places() {
    let (a, b) = (Some("A".to_string()), Some("B".to_string()));
    for way in WAYS {
        // "one" and "two", each the result of a field of its own.
        let mut s = with_fields("one two", &[(7, None), (4, Some("B")), (3, None), (0, Some("A"))]);
        assert_eq!(replace(&mut s, way, "(?one?) (?two?)", r"\2 \1", "wildcards"), (1, 0), "{way:?}");
        assert_eq!(written(&s), "\u{FFFC}two\u{FFFC} \u{FFFC}one\u{FFFC}", "{way:?}");
        assert_eq!(field_ends(&s), [b.clone(), None, a.clone(), None], "{way:?}");
    }
    // Content controls stay with struck-out text, so these are the ways without Track Changes.
    for way in [Way::All, Way::Each] {
        let mut s = Session::new(Document::from_text("one two"));
        for (from, to) in [(4, 7), (0, 3)] {
            run(&mut s, "select.range", json!({"anchor": Pos::body(0, from), "focus": Pos::body(0, to)}));
            run(&mut s, "developer.richText", json!({}));
        }
        let before = objects(&s);
        assert_eq!(before.len(), 4, "two controls, each with two ends");
        assert_eq!(replace(&mut s, way, "(?one?) (?two?)", r"\2 \1", "wildcards"), (1, 0), "{way:?}");
        assert_eq!(written(&s), "\u{FFFC}two\u{FFFC} \u{FFFC}one\u{FFFC}", "{way:?}");
        assert_eq!(objects(&s), [&before[2..], &before[..2]].concat(), "{way:?}");
    }
}

#[test]
fn only_the_field_copies_that_do_not_close_come_as_text() {
    // Two whole fields; the replacement repeats the start of the second alone, then the first whole.
    let mut s = with_fields("one two", &[(7, None), (4, Some("B")), (3, None), (0, Some("A"))]);
    let find = "((\u{FFFC}one\u{FFFC}) (\u{FFFC})two\u{FFFC})";
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": "$1$3$2", "regex": true}))["replaced"], 1);
    assert_eq!(written(&s), "\u{FFFC}one\u{FFFC} \u{FFFC}two\u{FFFC}\u{FFFC}one\u{FFFC}");
    let (a, b) = (Some("A".to_string()), Some("B".to_string()));
    assert_eq!(field_ends(&s), [a.clone(), None, b, None, a, None]);
}

#[test]
fn a_field_copy_is_not_left_open_across_the_end_of_a_field_from_outside() {
    // "a" and the field around "b" are the result of an outer field that starts before the match;
    // "c" follows that field. The replacement repeats the inner start in front of the outer end
    // and the inner end behind "c", where the outer end would close the copy and "c" would become
    // part of the outer field's result.
    let mut s = with_fields("abc", &[(2, None), (2, None), (1, Some("IN")), (0, Some("OUT"))]);
    assert_eq!(fields_around(&s, 'c'), 0);
    let find = "a(\u{FFFC}b)(\u{FFFC})(\u{FFFC}c)";
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": "$1$2$1$3$2", "regex": true}))["replaced"], 1);
    assert_eq!(fields_around(&s, 'c'), 0, "{:?}", written(&s));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "bbc");
}

/// "abc" in a content control (`whole`) or with one around "ab", and "b" (`whole`) or "bc" the
/// result of a field: the field is inside the control, or starts in it and ends behind it.
fn field_and_control(whole: bool) -> Session {
    let mut s = Session::new(Document::from_text("abc"));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, if whole { 3 } else { 2 })}));
    run(&mut s, "developer.richText", json!({}));
    let p = s.doc.body[0].as_para().unwrap();
    let (b, end) = (p.text.find('b').unwrap(), if whole { p.text.find('c').unwrap() } else { p.text.len() });
    for (off, instr) in [(end, None), (b, Some("F"))] {
        s.doc.insert_object(&Pos::body(0, off), field_end(instr), &Default::default()).unwrap();
    }
    s
}

#[test]
fn a_field_copy_is_not_left_open_across_the_end_of_a_content_control() {
    // The replacement has the field start, the control start, the field start again, the control
    // end and the field end twice: the second copy of the field would start in the control and
    // end behind it.
    let mut s = field_and_control(true);
    let find = "(\u{FFFC})a(\u{FFFC})b(\u{FFFC})c(\u{FFFC})";
    assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": "$2$1$2$4$3$3", "regex": true}))["replaced"], 1);
    let ranges = s.doc.control_ranges(StoryRef::Body);
    assert_eq!(ranges.len(), 1);
    let p = s.doc.body[0].as_para().unwrap();
    let inside =
        |o: &InlineObject| p.objects_with_offsets().filter(|(off, x)| (ranges[0].start.off..ranges[0].end.off).contains(off) && *x == o).count();
    let starts = p
        .objects_with_offsets()
        .filter(|(off, o)| (ranges[0].start.off..ranges[0].end.off).contains(off) && matches!(o, InlineObject::FieldStart { .. }))
        .count();
    assert_eq!(starts, inside(&InlineObject::FieldEnd), "{:?}", written(&s));
    assert_eq!(field_ends(&s), [Some("F".to_string()), None], "the first copy is whole");
}

#[test]
fn a_field_that_ends_behind_its_content_control_is_put_back_as_found() {
    // The field starts in the content control and ends behind it: put back in the order they
    // have, the four ends are as the document had them.
    for way in [Way::All, Way::Each] {
        let mut s = field_and_control(false);
        let before = (written(&s).to_string(), objects(&s));
        assert_eq!(replace(&mut s, way, "\u{FFFC}a\u{FFFC}b\u{FFFC}c\u{FFFC}", "$0", "regex"), (1, 0), "{way:?}");
        assert_eq!((written(&s).to_string(), objects(&s)), before, "{way:?}");
    }
}

#[test]
fn two_pictures_change_places_in_front_of_a_quote_that_stays_curled() {
    for way in WAYS {
        let mut s = Session::new(Document::from_text("\u{2019}"));
        (s.prefs.autocorrect.enabled, s.prefs.autocorrect.smart_quotes) = (true, true);
        for media in ["second.png", "first.png"] {
            let image = InlineObject::Image {
                media: media.into(),
                w: 10.0,
                h: 10.0,
                alt: String::new(),
                float: Default::default(),
                crop: [0.0; 4],
                fx: Default::default(),
                ole: None,
            };
            s.doc.insert_object(&Pos::body(0, 0), image, &Default::default()).unwrap();
        }
        let mut before = objects(&s);
        // The replacement reads as the match does, quote and all, but asks for the pictures the other way round.
        assert_eq!(replace(&mut s, way, "(?)(?)\u{2019}", r"\2\1'", "wildcards"), (1, 0), "{way:?}");
        before.reverse();
        assert_eq!(written(&s), "\u{FFFC}\u{FFFC}\u{2019}", "{way:?}");
        assert_eq!(objects(&s), before, "{way:?}");
    }
}
