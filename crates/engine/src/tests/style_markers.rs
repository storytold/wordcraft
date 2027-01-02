//! Style markers: the numbers styles get and what counts as direct formatting.

use super::*;
use crate::cmd::style_markers::numbers;

/// A style keeps its number while text is edited and other styles come into use, and a linked pair
/// is one style: both halves have one number.
#[test]
fn numbers_are_stable_unique_and_shared_by_linked_styles() {
    let mut s = s();
    let of = |s: &Session, id: &str| numbers(&s.doc.styles).get(id).copied();
    let heading = of(&s, "Heading1").unwrap();
    run(&mut s, "text.insert", json!({"text": "Title"}));
    run(&mut s, "para.heading2", json!({}));
    assert_eq!(of(&s, "Heading1"), Some(heading));

    let mut linked = s.doc.styles.get("Heading1").unwrap().clone();
    linked.id = "Heading1Char".into();
    linked.name = "Heading 1 Char".into();
    linked.kind = wordcraft_doc::StyleKind::Character;
    linked.linked = Some("Heading1".into());
    let mut sheet = (*s.doc.styles).clone();
    sheet.get_mut("Heading1").unwrap().linked = Some("Heading1Char".into());
    // Either half can come first in a file.
    for at in [0, s.doc.styles.styles.len()] {
        let mut sheet = sheet.clone();
        sheet.styles.insert(at, linked.clone());
        let n = numbers(&sheet);
        assert_eq!(n["Heading1"], n["Heading1Char"]);
        let sharing = n.values().filter(|v| **v == n["Heading1"]).count();
        assert_eq!(sharing, 2, "only the linked pair shares a number");
    }
}

/// A style used only in a header or only by a piece of text is in use; one nobody uses isn't.
#[test]
fn styles_in_use_cover_headers_and_text() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "plain word"}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 6), "focus": Pos::body(0, 10)}));
    run(&mut s, "format.charStyle", json!({"style": "Emphasis"}));
    let mut header = s.doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().clone();
    header.props.style = Some("Header".into());
    let id = s.doc.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::Block::Para(header).into()]);
    assert!(s.doc.parts.contains_key(&id));
    let used = crate::cmd::style_markers::in_use(&s.doc);
    assert!(["Normal", "Emphasis", "Header"].iter().all(|id| used.contains_key(*id)), "{used:?}");
    assert!(!used.contains_key("Heading1"), "{used:?}");
}

/// Only formatting that departs from the style counts as direct, neighbouring runs count once, and
/// reading the report changes nothing.
#[test]
fn the_report_tells_direct_formatting_from_the_styles_own() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Chapter one"}));
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "select.all", json!({}));
    let size = s.doc.styles.resolve_char(Some("Heading1"), &Default::default()).size;
    run(&mut s, "format.size", json!({"size": size}));
    let r = run(&mut s, "styles.markerList", json!({}));
    assert_eq!(r["direct"], json!({"paragraphs": 0, "textRanges": 0}), "the style's own size is no departure");
    assert_eq!(r["styles"].as_array().unwrap().len(), 1);
    assert_eq!(r["styles"][0]["style"], "Heading1");

    run(&mut s, "format.bold", json!({"value": true}));
    run(&mut s, "para.alignCenter", json!({}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 4)}));
    run(&mut s, "format.italic", json!({"value": true}));
    let rev = s.rev();
    let r = run(&mut s, "styles.markerList", json!({}));
    assert_eq!(r["direct"], json!({"paragraphs": 1, "textRanges": 1}), "bold and bold italic side by side are one place");
    assert_eq!(s.rev(), rev);
}

/// An empty paragraph's formatting is on its mark: it counts as in use and as direct formatting.
#[test]
fn an_empty_paragraphs_mark_counts() {
    let mut s = s();
    run(&mut s, "select.all", json!({}));
    run(&mut s, "format.charStyle", json!({"style": "Emphasis"}));
    run(&mut s, "format.size", json!({"size": 20}));
    let r = run(&mut s, "styles.markerList", json!({}));
    assert!(r["styles"].as_array().unwrap().iter().any(|st| st["style"] == "Emphasis"), "{r}");
    assert_eq!(r["direct"], json!({"paragraphs": 0, "textRanges": 1}));
}

/// Over paragraphs of different styles, the formatting shown with the current style is that
/// style's paragraph's, whichever way the selection was made.
#[test]
fn the_current_style_and_its_direct_formatting_are_one_paragraphs() {
    let mut s = s();
    run(&mut s, "text.insert", json!({"text": "Plain"}));
    run(&mut s, "text.newParagraph", json!({}));
    run(&mut s, "text.insert", json!({"text": "Title"}));
    run(&mut s, "para.heading1", json!({}));
    run(&mut s, "select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 5)}));
    run(&mut s, "format.italic", json!({"value": true}));
    run(&mut s, "para.alignCenter", json!({}));
    for (anchor, focus, formatted) in [(Pos::body(0, 0), Pos::body(1, 5), false), (Pos::body(1, 5), Pos::body(0, 0), true)] {
        run(&mut s, "select.range", json!({"anchor": anchor, "focus": focus}));
        let shown = crate::cmd::inspector::inspect_shown_style(&s);
        assert_eq!(shown["paragraph"]["style"], crate::cmd::format::state(&s)["style"]);
        for level in ["paragraph", "character"] {
            assert_eq!(!shown[level]["direct"].as_array().unwrap().is_empty(), formatted, "{level}: {shown}");
        }
    }
}
