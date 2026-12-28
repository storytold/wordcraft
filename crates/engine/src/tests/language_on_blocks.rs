//! Review › Language on cells that aren't one run of the text and on a column selection: it goes on
//! every piece of the block and leaves the block selected, as Bold does.

use super::run;
use crate::{CmdError, Session};
use serde_json::json;
use wordcraft_doc::{CharProps, Document, Path, Pos, StoryRef};

/// Every kind of block, and for comparison a row, which is one run of the text: the selection made,
/// and its text. The table has the cells "a" to "i" in three rows.
fn blocks() -> [(Session, &'static str); 5] {
    let cells = |(r0, c0): (u32, u32), (r1, c1): (u32, u32)| {
        let mut s = super::s();
        run(&mut s, "insert.table", json!({"rows": 3, "cols": 3}));
        for text in ["a", "b", "c", "d", "e", "f", "g", "h", "i"] {
            run(&mut s, "text.insert", json!({"text": text, "raw": true}));
            if text != "i" {
                run(&mut s, "text.tab", json!({}));
            }
        }
        let cell = |r, c| Pos::new(StoryRef::Body, Path(vec![0, r, c, 0]), 0);
        run(&mut s, "caret.set", json!({"pos": cell(r0, c0)}));
        run(&mut s, "caret.set", json!({"pos": cell(r1, c1), "extend": true}));
        s
    };
    let mut column = cells((1, 1), (1, 1));
    run(&mut column, "table.selectColumn", json!({}));
    let mut text = Session::new(Document::from_text("abcd\nabcd\nabcd"));
    run(&mut text, "select.column", json!({"anchor": Pos::body(0, 1), "focus": Pos::body(1, 3)}));
    [
        (column, "b\ne\nh"),
        (cells((0, 1), (1, 1)), "b\ne"),
        (cells((0, 0), (1, 1)), "a\nb\nd\ne"),
        (text, "bc\nbc"),
        (cells((1, 0), (1, 2)), "d\ne\nf"),
    ]
}

/// The runs of the body that `has` picks, a line each.
fn marked(s: &Session, has: fn(&CharProps) -> bool) -> String {
    let mut out = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        let p = s.doc.para(StoryRef::Body, &path).unwrap();
        out.extend(p.run_ranges().filter(|(_, c)| has(c)).map(|(r, _)| p.text[r].to_string()));
    }
    out.join("\n")
}

#[test]
fn language_goes_on_every_piece_of_a_block_and_leaves_it_selected() {
    for (mut s, text) in blocks() {
        for (params, has) in [
            (json!({"lang": "de-DE"}), (|c| c.lang.as_deref() == Some("de-DE")) as fn(&CharProps) -> bool),
            (json!({"noProof": true}), |c| c.no_proof == Some(true)),
        ] {
            assert_eq!(s.selected_text(), text);
            run(&mut s, "review.language", params.clone());
            assert_eq!(marked(&s, has), text, "{params}");
            assert_eq!(s.selected_text(), text, "still selected after {params}");
            // One step, and the block is selected again for the next one.
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(marked(&s, has), "", "{params}");
        }
    }
}

/// The block runs down inside the last word of three lines and holds no text. The language goes on the
/// word at its first corner, not on the lines between its corners.
#[test]
fn language_on_a_block_without_text_goes_on_the_word_at_its_first_corner() {
    let mut s = Session::new(Document::from_text("ab cd\nab cd\nab cd"));
    run(&mut s, "select.column", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(2, 4)}));
    run(&mut s, "review.language", json!({"lang": "de-DE"}));
    assert_eq!(marked(&s, |c| c.lang.is_some()), "cd");
}

/// With Track Changes on, every piece has a change to review, as with Bold.
#[test]
fn language_on_a_block_is_tracked_like_bold() {
    for (command, params) in [("review.language", json!({"lang": "de-DE"})), ("format.bold", json!({}))] {
        for (mut s, text) in blocks() {
            s.doc.settings.track_changes = true;
            run(&mut s, command, params.clone());
            assert_eq!(marked(&s, |c| c.fmt_change.is_some()), text, "{command}");
            run(&mut s, "review.rejectAll", json!({}));
            assert_eq!(marked(&s, |c| c.lang.is_some() || c.bold.is_some()), "", "{command}");
        }
    }
}

/// Of a protected document only the first line may be edited. A block that reaches further is
/// refused, and the auto-detect preference sent with the command stays as it was.
#[test]
fn language_refused_on_a_block_leaves_the_detect_preference() {
    let mut s = Session::new(Document::from_text("abcd\nabcd"));
    run(&mut s, "select.text", json!({"text": "abcd"}));
    run(&mut s, "review.restrict", json!({"exception": "add"}));
    run(&mut s, "review.restrict", json!({"mode": "readOnly"}));
    let (anchor, _) = s.sel.ordered();
    run(&mut s, "select.column", json!({"anchor": anchor, "focus": Pos::body(1, 3)}));
    let (doc, detect) = (s.doc.clone(), s.prefs.detect_language);
    let e = s.run("review.language", &json!({"lang": "de-DE", "detect": !detect})).unwrap_err();
    assert!(matches!(e, CmdError::Disabled(_)), "{e:?}");
    assert!(s.doc == doc);
    assert_eq!(s.prefs.detect_language, detect);
}
