//! Replace with `\1`, `\2` (#11810): the text that a group matched keeps its formatting.

use super::run;
use crate::Session;
use serde_json::json;
use wordcraft_doc::{CharProps, Document, Paragraph, Pos};

/// A document with its formatting written into the text: `*bold*`, `/italic/`, `^in the style Strong^`,
/// `[linked]`.
fn doc(written: &str) -> Session {
    let mut s = Session::new(Document::new());
    let (mut at, mut c) = (Pos::body(0, 0), CharProps::default());
    for ch in written.chars() {
        match ch {
            '*' => c.bold = c.bold.is_none().then_some(true),
            '/' => c.italic = c.italic.is_none().then_some(true),
            '^' => c.style = c.style.is_none().then(|| "Strong".into()),
            '[' => (c.link, c.style) = (Some("https://example.com/".into()), Some("Hyperlink".into())),
            ']' => (c.link, c.style) = (None, None),
            '\n' => at = s.doc.split_paragraph(&at).unwrap(),
            _ => at = s.doc.insert_text(&at, &ch.to_string(), &c).unwrap(),
        }
    }
    s
}

/// The body written the way [`doc`] reads it, with `{inserted}` and `~deleted~` text marked too.
fn written(s: &Session) -> String {
    let run = |p: &Paragraph, r: std::ops::Range<usize>, c: &CharProps| {
        assert_eq!(c.link.is_some(), c.style.as_deref() == Some("Hyperlink"), "a link and its look go together: {c:?}");
        let marks = [
            (c.bold.is_some(), "*", "*"),
            (c.italic.is_some(), "/", "/"),
            (c.style.as_deref() == Some("Strong"), "^", "^"),
            (c.link.is_some(), "[", "]"),
            (c.ins.is_some(), "{", "}"),
            (c.del.is_some(), "~", "~"),
        ];
        marks.iter().filter(|m| m.0).fold(p.text[r].to_string(), |t, (_, open, close)| format!("{open}{t}{close}"))
    };
    let paras = s.doc.body.iter().filter_map(|b| b.as_para());
    paras.map(|p| p.run_ranges().map(|(r, c)| run(p, r, c)).collect::<String>()).collect::<Vec<_>>().join("\n")
}

/// `written` between text that has formatting of its own: runs of a wrong length would shift it.
fn between(written: &str) -> String {
    format!("/*0*/.{written}./*9*/")
}

/// `s` with its one match replaced in each way there is: Replace All, Replace, and Replace All with
/// Track Changes on and the changes accepted.
fn each_way(s: impl Fn() -> Session, find: &str, with: &str, regex: bool) -> [Session; 3] {
    let params = json!({"text": find, "with": with, "wildcards": !regex, "regex": regex});
    let (mut all, mut one, mut tracked) = (s(), s(), s());
    assert_eq!(run(&mut all, "edit.replaceAll", params.clone())["replaced"], 1);
    run(&mut one, "caret.docStart", json!({}));
    assert_eq!(run(&mut one, "edit.replace", params.clone())["replaced"], 0, "the first press selects the match");
    assert_eq!(run(&mut one, "edit.replace", params.clone())["replaced"], 1);
    run(&mut tracked, "review.trackChanges", json!({"value": true}));
    assert_eq!(run(&mut tracked, "edit.replaceAll", params)["replaced"], 1);
    run(&mut tracked, "review.acceptAll", json!({}));
    [all, one, tracked]
}

#[test]
fn a_group_keeps_the_formatting_of_each_of_its_runs() {
    for (text, find, with, regex, result) in [
        // The issue's own case, and the same with a regular expression.
        ("one *two*", "(one) (two)", r"\2 \1", false, "*two* one"),
        ("one *two*", "(one) (two)", "$2 $1", true, "*two* one"),
        // Several runs in one group.
        ("a*bc*/de/f xy", "(a*f) (xy)", r"\2 \1", false, "xy a*bc*/de/f"),
        // A group used twice, one that is empty and one that doesn't exist.
        ("one *two*", "(one) (two)(x{0,1})", r"\2\3\9\1\2", false, "*two*one*two*"),
        // What no group brings has the formatting of the match's first character.
        ("*one* two", "(one) (two)", r"<\2-\1>", false, "*<*two*-one>*"),
        // A paragraph mark in a group and one in the replacement.
        ("on*e*\n/two/ x", "(on)(e^13tw)(o)", r"\3\2^p\1", false, "/o/*e*\n/tw/\non x"),
    ] {
        for s in each_way(|| doc(&between(text)), find, with, regex) {
            assert_eq!(written(&s), between(result), "{text:?}, {find} to {with}");
        }
    }
}

#[test]
fn one_undo_takes_back_a_replace_all_with_groups() {
    let mut s = doc("one *two*, one *two*");
    let before = s.doc.body.clone();
    run(&mut s, "edit.replaceAll", json!({"text": "(one) (two)", "with": r"\2 \1", "wildcards": true}));
    assert_eq!(written(&s), "*two* one, *two* one");
    run(&mut s, "edit.undo", json!({}));
    assert_eq!(s.doc.body, before);
}

#[test]
fn a_tracked_replacement_with_groups_is_one_insertion_and_no_change_of_formatting() {
    let mut s = doc("one two");
    run(&mut s, "review.trackChanges", json!({"value": true}));
    // The bold in the match is a change to review, in the new text it is not one more.
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 4), "focus": Pos::body(0, 7)}));
    run(&mut s, "format.bold", json!({}));
    run(&mut s, "edit.replaceAll", json!({"text": "(one) (two)", "with": r"\2 \1", "wildcards": true}));
    assert_eq!(written(&s), "{*two*}{ one}~one ~~*two*~");
    let p = s.doc.body[0].as_para().unwrap();
    let new: Vec<_> = p.runs.iter().map(|r| &r.props).filter(|c| c.ins.is_some()).collect();
    assert!(new.iter().all(|c| c.ins == new[0].ins && c.fmt_change.is_none()), "{new:?}");
}

#[test]
fn an_insertion_to_review_is_still_one_after_a_group_moves_it() {
    let mut s = doc("one ");
    run(&mut s, "caret.docEnd", json!({}));
    run(&mut s, "review.trackChanges", json!({"value": true}));
    run(&mut s, "text.insert", json!({"text": "two"}));
    run(&mut s, "review.trackChanges", json!({"value": false}));
    run(&mut s, "edit.replaceAll", json!({"text": "(one) (two)", "with": r"\2 \1", "wildcards": true}));
    assert_eq!(written(&s), "{two} one");
}

/// A group that is used more than once makes copies, and each is still to be reviewed, like a pasted one.
#[test]
fn every_copy_of_an_insertion_to_review_is_still_one() {
    let inserted = || {
        let mut s = doc("one ");
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "text.insert", json!({"text": "two"}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        s
    };
    let (mut group, mut pasted) = (inserted(), inserted());
    run(&mut group, "edit.replaceAll", json!({"text": "(one )(two)", "with": r"\2\2\1\2", "wildcards": true}));
    run(&mut pasted, "select.text", json!({"text": "two"}));
    for command in ["edit.copy", "caret.docStart", "edit.paste", "caret.docStart", "edit.paste"] {
        run(&mut pasted, command, json!({}));
    }
    for mut s in [group, pasted] {
        assert_eq!(written(&s), "{twotwo}one {two}");
        run(&mut s, "review.rejectAll", json!({}));
        assert_eq!(written(&s), "one ");
    }
}

/// `s` with "two" moved in front of "one": in a group by Replace All and by Replace, and by cut and paste.
fn moved(s: impl Fn() -> Session, find: &str, with: &str) -> [Session; 3] {
    let params = json!({"text": find, "with": with, "regex": true});
    let (mut all, mut one, mut pasted) = (s(), s(), s());
    run(&mut all, "edit.replaceAll", params.clone());
    run(&mut one, "caret.docStart", json!({}));
    for _ in 0..2 {
        run(&mut one, "edit.replace", params.clone());
    }
    run(&mut pasted, "select.text", json!({"text": "two"}));
    for command in ["edit.cut", "caret.docStart", "edit.paste"] {
        run(&mut pasted, command, json!({}));
    }
    [all, one, pasted]
}

/// What the style of a paragraph gives stays with that paragraph.
#[test]
fn a_group_that_moves_to_another_paragraph_looks_like_text_pasted_there() {
    let bold_style = || {
        let mut s = doc("*one*\ntwo");
        run(&mut s, "caret.docEnd", json!({}));
        run(&mut s, "styles.create", json!({"name": "Only Bold"}));
        run(&mut s, "styles.modify", json!({"style": "OnlyBold", "chr": {"bold": true}}));
        let style = s.doc.body[1].as_para().unwrap().props.style.as_deref();
        assert!(s.doc.styles.resolve_char(style, &CharProps::default()).bold, "{style:?}");
        s
    };
    for s in moved(bold_style, r"(one)\n(two)", r"$2$1\n") {
        assert_eq!(written(&s), "two*one*\n");
    }
}

#[test]
fn a_formatting_change_to_review_is_still_one_after_a_group_moves_it() {
    let bolded = || {
        let mut s = doc("onetwo");
        run(&mut s, "review.trackChanges", json!({"value": true}));
        run(&mut s, "select.text", json!({"text": "two"}));
        run(&mut s, "format.bold", json!({}));
        run(&mut s, "review.trackChanges", json!({"value": false}));
        s
    };
    for (review, result) in [("review.acceptAll", "*two*one"), ("review.rejectAll", "twoone")] {
        for mut s in moved(bolded, "(one)(two)", "$2$1") {
            run(&mut s, review, json!({}));
            assert_eq!(written(&s), result, "{review}");
        }
    }
}

/// While Restrict Editing limits formatting to styles, Bold and a locked style are refused. Text that
/// moves keeps what it has, as with cut and paste, and the text beside it gets none of it.
#[test]
fn a_group_keeps_its_formatting_while_formatting_is_limited_to_styles() {
    for (text, result) in [("one*t*^wo^", "*t*^wo^one"), ("*o*^ne^two", "two*o*^ne^")] {
        let limited = || {
            let mut s = doc(text);
            run(&mut s, "review.restrict", json!({"mode": "none", "formatting": true, "lockedStyles": ["Strong"]}));
            for (command, params, why) in [("format.bold", json!({}), "limited"), ("format.charStyle", json!({"style": "Strong"}), "locked")] {
                assert!(s.run(command, &params).unwrap_err().to_string().contains(why), "{command}");
            }
            s
        };
        for s in moved(limited, "(one)(two)", "$2$1") {
            assert_eq!(written(&s), result);
        }
    }
}

#[test]
fn a_link_in_a_group_goes_along_whole() {
    for s in each_way(|| doc(&between("see *[docs]*")), "(see) (d*s)", r"\2 \1", false) {
        assert_eq!(written(&s), between("[*docs*] see"));
    }
}

#[test]
fn objects_that_stay_behind_do_not_shift_the_formatting() {
    let bookmarked = || {
        let mut s = doc(&between("one *two* /three/"));
        run(&mut s, "select.text", json!({"text": "two"}));
        run(&mut s, "insert.bookmark", json!({"name": "mark"}));
        s
    };
    for s in each_way(bookmarked, "(one) (*) (three)", r"\3 \2 \1", false) {
        assert_eq!(written(&s), between("/three/ *two* one"));
    }
}

#[test]
fn placeholder_text_does_not_look_like_a_placeholder_without_its_control() {
    let form = || {
        let mut s = doc("Name: , end");
        run(&mut s, "caret.set", json!({"pos": Pos::body(0, 6)}));
        run(&mut s, "developer.plainText", json!({}));
        s
    };
    for s in each_way(form, "(Name: )(*)(, end)", r"\2", false) {
        let p = s.doc.body[0].as_para().unwrap();
        assert_eq!((p.text.as_str(), p.props_of_char(0)), ("Type here.", &CharProps::default()));
    }
}

/// With smart quotes on, a match that already reads as its replacement is left alone (#7307), unless its
/// groups change places and take their formatting along.
#[test]
fn a_match_that_reads_the_same_is_replaced_if_its_groups_change_places() {
    for s in each_way(|| doc(&between("*a*a’")), "(a)(a)’", r"\2\1'", false) {
        assert_eq!(written(&s), between("a*a’*"));
    }
    // The groups stay in place, or the one that doesn't has no text: an apostrophe that a typed quote
    // would turn round stays too.
    for (find, with) in [("’(90s)", r"'\1"), ("’(*)(90s)", r"'\2\1")] {
        let mut s = doc("’*90*s");
        assert_eq!(run(&mut s, "edit.replaceAll", json!({"text": find, "with": with, "wildcards": true}))["replaced"], 0, "{find}");
        assert_eq!(written(&s), "’*90*s");
    }
}

#[test]
fn a_symbol_in_a_group_stays_that_symbol() {
    for mut s in each_way(super::text_then_symbol, "(ab)(?)", r"\2\1", false) {
        assert_eq!(super::drawn_text(&mut s), "\u{2713}ab");
    }
}
