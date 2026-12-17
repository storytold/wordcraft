use super::picture::DEFAULT_BORDER_WEIGHT;
use super::*;
use wordcraft_doc::picfx::PicFx;

fn png(w: u32, h: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        if x > 2 && x < w - 3 && y > 2 && y < h - 3 { image::Rgba([200, 30, 30, 255]) } else { image::Rgba([255, 255, 255, 255]) }
    });

    wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap()
}
/// The laid-out area of the only picture or shape (not a text box).
fn object_area(s: &mut Session) -> wordcraft_layout::hit::ObjectHit {
    s.layout().find_object(0, |o| o.text_box.is_none()).unwrap()
}

/// #4250: a shape dragged into the middle of a page that only continues a long paragraph
/// stays there, as in Word: anchored at the line beside it, it's drawn on that page, not
/// thrown back to the page the paragraph starts on. One undo step puts it back.
#[test]
fn a_shape_dropped_on_a_page_a_paragraph_continues_onto_stays_there() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "The quick brown fox jumps over the lazy dog. ".repeat(400)})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 250, "width": 100, "height": 50})).unwrap();
    assert!(s.layout().pages.len() > 2);
    let before = (object_area(&mut s), s.undo_depth());
    s.run("arrange.bounds", &json!({"page": 1, "x": 100, "y": 275})).unwrap();
    let o = object_area(&mut s);
    assert_eq!(o.page, 1, "on the page it was dropped on: {o:?}");
    assert!((o.rect.x - 100.0).abs() < 0.5 && (o.rect.y - 275.0).abs() < 0.5, "where it was dropped: {:?}", o.rect);
    assert_eq!(s.undo_depth(), before.1 + 1);
    s.run("edit.undo", &json!({})).unwrap();
    let back = object_area(&mut s);
    assert_eq!((back.page, back.rect), (before.0.page, before.0.rect));
}

/// #4250: and dragged back onto the page the paragraph starts on, it stays there: its anchor
/// goes back to the paragraph's start rather than staying on the later page's line.
#[test]
fn a_shape_dragged_back_to_the_page_its_paragraph_starts_on_stays_there() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "The quick brown fox jumps over the lazy dog. ".repeat(400)})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.run("arrange.bounds", &json!({"page": 1, "x": 100, "y": 275, "width": 100, "height": 50})).unwrap();
    let before = (object_area(&mut s), s.undo_depth());
    assert!(before.0.page == 1 && before.0.off > 0, "anchored on page 2's line: {:?}", before.0);
    s.run("arrange.bounds", &json!({"page": 0, "x": 120, "y": 300})).unwrap();
    let o = object_area(&mut s);
    assert_eq!((o.page, o.off), (0, 0), "on the page it was dropped on, anchored at the paragraph's start: {o:?}");
    assert!((o.rect.x - 120.0).abs() < 0.5 && (o.rect.y - 300.0).abs() < 0.5, "where it was dropped: {:?}", o.rect);
    assert_eq!(s.undo_depth(), before.1 + 1);
}

/// #4262: dropped beside the first line after a page break inside a paragraph, a shape stays
/// on the page it was dropped on, anchored in that line.
#[test]
fn a_shape_dropped_just_after_a_page_break_in_a_paragraph_stays_there() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let text = "The quick brown fox jumps over the lazy dog. ";
    // A break inside the paragraph, as files have it (Insert › Page Break puts one in a
    // paragraph of its own, #3403).
    let brk = wordcraft_doc::para::PAGE_BREAK;
    s.run("text.insert", &json!({"text": format!("{}{brk}{}", text.repeat(20), text.repeat(40))})).unwrap();
    assert_eq!(s.doc.body.len(), 1, "one paragraph");
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 250, "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 1, "x": 100, "y": 80})).unwrap();
    let o = object_area(&mut s);
    let after_break = text.len() * 20 + wordcraft_doc::para::PAGE_BREAK.len_utf8();
    assert_eq!((o.page, o.off), (1, after_break), "on the page it was dropped on, anchored right after the break: {o:?}");
    assert!((o.rect.x - 100.0).abs() < 0.5 && (o.rect.y - 80.0).abs() < 0.5, "where it was dropped: {:?}", o.rect);
}

/// Leaf #107: wrapping can leave the anchor alone to the left and put the text on the right
/// of the same physical row. A drop after the break must still stay on the destination page.
#[test]
fn a_picture_with_wrap_spacing_dropped_after_a_leading_break_stays_there() {
    for gap in [0.0, 6.0, 12.0] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Source\nDestination"));
        s.run("caret.set", &json!({"pos": Pos::body(1, 0)})).unwrap();
        s.run("layout.break", &json!({"kind": "page"})).unwrap();
        s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
        let data = super::super::insert::base64_encode(&png(20, 10));
        s.run("insert.picture", &json!({"data": data, "width": 120})).unwrap();
        s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
        super::select::with_float(&mut s, |f| {
            f.dist = gap;
            f.dist_top = gap;
            f.dist_bottom = gap;
        })
        .unwrap();
        let before = serde_json::to_value(&s.doc.body).unwrap();
        let depth = s.undo_depth();
        s.run("arrange.bounds", &json!({"page": 1, "x": 100, "y": 110})).unwrap();
        let hit = object_area(&mut s);
        assert_eq!(hit.page, 1, "gap={gap}: {hit:?}");
        assert!((hit.rect.x - 100.0).abs() < 0.5 && (hit.rect.y - 110.0).abs() < 0.5, "gap={gap}: {:?}", hit.rect);
        assert_eq!(s.undo_depth(), depth + 1);
        let after = serde_json::to_value(&s.doc.body).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(serde_json::to_value(&s.doc.body).unwrap(), before);
        s.run("edit.redo", &json!({})).unwrap();
        assert_eq!(serde_json::to_value(&s.doc.body).unwrap(), after);
        let mut copy = Session::new(wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap());
        let saved = object_area(&mut copy);
        assert_eq!(saved.page, 1, "DOCX gap={gap}: {saved:?}");
        assert!((saved.rect.x - hit.rect.x).abs() < 0.5 && (saved.rect.y - hit.rect.y).abs() < 0.5, "saved at the drop position");
    }
}

/// What a click and a handle or body drag do in the editor (#142, #82): hit-test the object,
/// select it, then resize and move it with `arrange.bounds`.
fn click_resize_and_drag(insert: &str, params: Value) {
    use wordcraft_doc::para::Wrap;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "Some text "})).unwrap();
    s.run(insert, &params).unwrap();
    assert!(selected(&s).is_some(), "{insert}: a new object is selected");
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("text.insert", &json!({"text": " more text"})).unwrap();
    assert!(selected(&s).is_none(), "{insert}: typing moved off the object");
    // Click: the hit test finds it, and selecting its character selects the object.
    let o = object_area(&mut s);
    let (cx, cy) = (o.rect.x + o.rect.w / 2.0, o.rect.y + o.rect.h / 2.0);
    let hit = s.layout().object_at(o.page, cx, cy, 4.0).unwrap_or_else(|| panic!("{insert}: click misses it"));
    assert_eq!(hit.pos(), o.pos());
    let end = Pos { off: o.off + wordcraft_doc::para::OBJ.len_utf8(), ..o.pos() };
    s.run("select.range", &json!({"anchor": o.pos(), "focus": end})).unwrap();
    assert!(selected(&s).is_some(), "{insert}: not selected");
    // Resize by a handle: stays inline.
    s.run("arrange.bounds", &json!({"width": 160, "height": 90})).unwrap();
    let o = object_area(&mut s);
    assert_eq!((o.rect.w, o.rect.h, o.wrap), (160.0, 90.0, Wrap::Inline), "{insert}");
    // Drag the body: it floats with Square wrap where it was dropped, still selected.
    let r = s.run("arrange.bounds", &json!({"page": 0, "x": 250, "y": 300})).unwrap();
    assert_eq!(r["object"]["float"]["wrap"], "square", "{insert}");
    let o = object_area(&mut s);
    assert_eq!((o.page, o.rect.x, o.rect.y, o.rect.w, o.rect.h), (0, 250.0, 300.0, 160.0, 90.0), "{insert}");
    assert!(selected(&s).is_some());
    // Arrow keys nudge it once it floats.
    s.run("arrange.nudge", &json!({"dx": 6, "dy": -2})).unwrap();
    let n = object_area(&mut s).rect;
    assert!((n.x - 256.0).abs() < 0.01 && (n.y - 298.0).abs() < 0.01, "{insert}: {n:?}");
    // The text around it is untouched, and each change is one undo step.
    assert_eq!(s.doc.plain_text(StoryRef::Body).replace(wordcraft_doc::para::OBJ, ""), "Some text  more text");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!((object_area(&mut s).rect.x, object_area(&mut s).rect.y), (250.0, 300.0), "{insert}");
}

/// Moving keeps a size it isn't given: a level line (0 high, as Word files store a rule)
/// moved by its body stays level, though a height given to it is still at least the minimum.
#[test]
fn moving_a_level_line_keeps_it_level() {
    let line = InlineObject::Shape {
        kind: wordcraft_doc::para::ShapeKind::Line,
        w: 200.0,
        h: 0.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: wordcraft_doc::para::Float { wrap: Wrap::InFrontOfText, x: 50.0, y: 100.0, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.insert_object(&Pos::body(0, 0), line, &Default::default()).unwrap();
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, wordcraft_doc::para::OBJ.len_utf8())})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 150, "y": 300})).unwrap();
    let o = s.layout().object(&Pos::body(0, 0), 0).unwrap();
    assert_eq!((o.rect.x, o.rect.y, o.rect.w, o.rect.h), (150.0, 300.0, 200.0, 0.0));
    s.run("arrange.bounds", &json!({"height": 0})).unwrap();
    assert_eq!(s.layout().object(&Pos::body(0, 0), 0).unwrap().rect.h, min_size(&selected(&s).unwrap().1));
}

/// Connect Shapes is offered for the lines and connectors it moves: floating ones in the body
/// text, not one In Line with Text or in a header.
#[test]
fn connect_is_offered_only_for_floating_lines_in_the_body() {
    use wordcraft_doc::para::ShapeKind;
    let shape = |kind, wrap| InlineObject::Shape {
        kind,
        w: 200.0,
        h: 0.0,
        fill: None,
        stroke: None,
        stroke_width: 1.0,
        float: wordcraft_doc::para::Float { wrap, x: 50.0, y: 100.0, ..Default::default() },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    for kind in [ShapeKind::Line, ShapeKind::StraightConnector] {
        for (wrap, offered) in [(Wrap::InFrontOfText, true), (Wrap::Inline, false)] {
            let mut s = Session::new(wordcraft_doc::Document::new());
            s.doc.insert_object(&Pos::body(0, 0), shape(kind, wrap), &Default::default()).unwrap();
            s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, wordcraft_doc::para::OBJ.len_utf8())})).unwrap();
            assert_eq!(s.why_disabled("shape.connect").is_none(), offered, "{kind:?} {wrap:?}");
            assert_eq!(s.run("shape.connect", &json!({"end": {"x": 300.0, "y": 150.0}})).is_ok(), offered, "{kind:?} {wrap:?}: runs when offered");
        }
    }
}

/// Moving one end of a slanted, flipped line leaves the other where the page shows it: the ends
/// `shape.connect` reads and writes are the drawn ones (checked on the rendered page).
#[test]
fn moving_an_end_of_a_flipped_slanted_line_keeps_the_other() {
    use wordcraft_doc::para::ShapeKind;
    // Flipped vertically, a line in the frame (300, 600) 100 × 100 runs from its bottom-left
    // (300, 700) to its top-right (400, 600), as in Word.
    let line = InlineObject::Shape {
        kind: ShapeKind::Line,
        w: 100.0,
        h: 100.0,
        fill: None,
        stroke: Some(wordcraft_doc::props::Rgb::BLACK),
        stroke_width: 3.0,
        float: wordcraft_doc::para::Float {
            wrap: Wrap::InFrontOfText,
            h_rel: wordcraft_doc::para::Anchor::Page,
            v_rel: wordcraft_doc::para::Anchor::Page,
            x: 300.0,
            y: 600.0,
            flip_v: true,
            ..Default::default()
        },
        story: None,
        freeform: None,
        effects: Default::default(),
        extra: Default::default(),
    };
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.insert_object(&Pos::body(0, 0), line, &Default::default()).unwrap();
    s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, wordcraft_doc::para::OBJ.len_utf8())})).unwrap();
    let inked = |s: &Session, x: f32, y: f32| {
        let l = s.export_layout();
        let r = wordcraft_render::render_page(&s.doc, &l.pages[0], 1.0, &Default::default());
        let dark = |px: i64, py: i64| {
            let i = ((py * i64::from(r.width) + px) * 4) as usize;
            r.pixels.get(i..i + 3).is_some_and(|p| p.iter().all(|&c| c < 128))
        };
        (-3..=3).any(|dx| (-3..=3).any(|dy| dark(x as i64 + dx, y as i64 + dy)))
    };
    assert!(inked(&s, 302.0, 698.0) && inked(&s, 398.0, 602.0), "drawn from bottom-left to top-right");
    assert!(!inked(&s, 302.0, 602.0), "not from the top-left");
    // Its end goes to (450, 650): the start stays at (300, 700).
    s.run("shape.connect", &json!({"end": {"x": 450.0, "y": 650.0}})).unwrap();
    assert!(inked(&s, 303.0, 699.0), "the start stays where it was drawn");
    assert!(inked(&s, 447.0, 651.0), "the end is where it was dragged");
    assert!(!inked(&s, 398.0, 602.0), "the end left its old place");
}

/// Ctrl+drag: a copy lands where dropped and is selected; the original stays, the clipboard
/// is untouched, and it is one undo step.
#[test]
fn copy_to_drops_a_copy_and_leaves_the_original() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "Some text "})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("arrange.bounds", &json!({"width": 100, "height": 60, "page": 0, "x": 100, "y": 200})).unwrap();
    s.clipboard_text = "keep".into();
    let count = |s: &Session| s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().objects.len();
    assert_eq!(count(&s), 1);
    s.run("arrange.copyTo", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
    assert_eq!(count(&s), 2);
    assert_eq!(s.clipboard_text, "keep");
    let (_, sel) = selected(&s).unwrap();
    assert!(matches!(sel, InlineObject::Shape { .. }));
    let at = s.layout().find_object(0, |o| (o.rect.x - 300.0).abs() < 0.5).expect("the copy is at the drop point");
    assert_eq!(at.pos(), selected(&s).unwrap().0);
    assert!(s.layout().find_object(0, |o| (o.rect.x - 100.0).abs() < 0.5).is_some(), "the original stays");
    assert!(s.run("arrange.copyTo", &json!({"page": 0})).is_err());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(count(&s), 1);
}

/// The body's top-level paragraphs, an object's character shown as ▣.
fn body_text(s: &Session) -> String {
    (0..2)
        .filter_map(|i| s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(i)))
        .map(|p| p.text.replace(wordcraft_doc::para::OBJ, "▣"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Two paragraphs, the second starting with an inline picture (bold, so its formatting can be
/// followed), selected.
fn inline_picture_session() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "First paragraph."})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    s.run("format.bold", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": " second paragraph."})).unwrap();
    let pic = Pos::body(1, 0);
    s.run("select.range", &json!({"anchor": pic, "focus": Pos { off: pic.off + wordcraft_doc::para::OBJ.len_utf8(), ..pic.clone() }})).unwrap();
    assert!(selected(&s).is_some_and(|(_, o)| !o.is_floating()));
    s
}

/// #2234: dragging an In Line with Text picture into the text (`to`) moves it there and it stays
/// inline, with its formatting, selected, in one undo step; it never floats.
#[test]
fn an_inline_picture_dragged_into_the_text_stays_inline() {
    let mut s = inline_picture_session();
    let text = body_text;
    assert_eq!(text(&s), "First paragraph.\n▣ second paragraph.");
    // Into the first paragraph, after "First".
    let r = s.run("arrange.bounds", &json!({"to": Pos::body(0, 5)})).unwrap();
    assert_eq!(text(&s), "First▣ paragraph.\n second paragraph.");
    assert_eq!(r["object"]["float"]["wrap"], "inline", "{r}");
    let (pos, obj) = selected(&s).expect("still selected");
    assert_eq!(pos, Pos::body(0, 5));
    assert!(!obj.is_floating());
    assert!(s.doc.para_at(&pos).unwrap().props_of_char(pos.off).bold == Some(true), "keeps its run's formatting");
    // Later in its own paragraph (after "paragraph", counted with it still there): the offset
    // accounts for its own character leaving.
    s.run("arrange.bounds", &json!({"to": Pos::body(0, 18)})).unwrap();
    assert_eq!(text(&s), "First paragraph▣.\n second paragraph.");
    // Each move is one undo step.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(text(&s), "First▣ paragraph.\n second paragraph.");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(text(&s), "First paragraph.\n▣ second paragraph.");
    // Dropped on itself (either side): nothing changes.
    let here = selected(&s).unwrap().0;
    s.run("arrange.bounds", &json!({"to": here})).unwrap();
    s.run("arrange.bounds", &json!({"to": Pos { off: here.off + wordcraft_doc::para::OBJ.len_utf8(), ..here.clone() }})).unwrap();
    assert_eq!(text(&s), "First paragraph.\n▣ second paragraph.");
    assert_eq!(selected(&s).unwrap().0, here);
}

/// `to` is only for In Line with Text objects, in their own text; bad targets change nothing.
#[test]
fn moving_into_the_text_refuses_bad_targets() {
    let mut s = inline_picture_session();
    let before = body_text(&s);
    for bad in [
        json!({"to": "junk"}),
        json!({"to": {"story": "body", "path": [9], "off": 0}}),
        json!({"to": Pos::body(0, 0), "x": 10, "y": 10}),
        json!({"to": {"story": {"part": 99}, "path": [0], "off": 0}}),
    ] {
        assert!(s.run("arrange.bounds", &bad).is_err(), "{bad}");
        assert!(s.run("arrange.copyTo", &bad).is_err(), "{bad}");
    }
    // A huge offset is clamped to the paragraph's end.
    s.run("arrange.bounds", &json!({"to": {"story": "body", "path": [0], "off": 999_999}})).unwrap();
    assert_eq!(body_text(&s), "First paragraph.▣\n second paragraph.");
    assert_ne!(body_text(&s), before);
    // A floating object is moved by x/y, not into the text.
    s.run("arrange.bounds", &json!({"page": 0, "x": 200, "y": 300})).unwrap();
    assert!(s.run("arrange.bounds", &json!({"to": Pos::body(1, 0)})).is_err());
}

/// Ctrl+drag of an inline picture into the text: a copy lands there, inline and selected; the
/// original stays.
#[test]
fn copying_an_inline_picture_into_the_text() {
    let mut s = inline_picture_session();
    s.clipboard_text = "keep".into();
    s.run("arrange.copyTo", &json!({"to": Pos::body(0, 5)})).unwrap();
    assert_eq!(body_text(&s), "First▣ paragraph.\n▣ second paragraph.");
    let (pos, obj) = selected(&s).expect("the copy is selected");
    assert_eq!(pos, Pos::body(0, 5));
    assert!(!obj.is_floating());
    assert_eq!(s.clipboard_text, "keep");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(body_text(&s), "First paragraph.\n▣ second paragraph.");
}

#[test]
fn shapes_can_be_clicked_resized_and_dragged() {
    for kind in ["rectangle", "ellipse", "star", "arrow"] {
        click_resize_and_drag("insert.shape", json!({"kind": kind}));
    }
}

#[test]
fn pictures_can_be_clicked_resized_and_dragged() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    click_resize_and_drag("insert.picture", json!({"data": data, "width": 100}));
}

/// #965: a picture or icon inserted by a command leaves the caret after it, so a script's next
/// Enter or typing keeps it (and the saved file has it); Picture Format commands still reach it.
#[test]
fn typing_after_an_inserted_picture_keeps_it() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    for (id, params) in [("insert.picture", json!({"data": data, "width": 100})), ("insert.icon", json!({"id": "sun"}))] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "x"})).unwrap();
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run(id, &params).unwrap();
        assert!(s.sel.is_collapsed(), "{id}: caret, not a selection");
        assert!(selected(&s).is_some(), "{id}: still the object Picture Format acts on");
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "cap"})).unwrap();
        assert_eq!(s.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(Vec::len), Some(1), "{id}");
        let paras: Vec<String> = s
            .doc
            .body
            .iter()
            .filter_map(|b| match &**b {
                wordcraft_doc::Block::Para(p) => Some(p.text.replace(wordcraft_doc::para::OBJ, "#")),
                _ => None,
            })
            .collect();
        assert_eq!(paras, ["X", "#", "cap"], "{id}");
        let docx = crate::io::save_bytes("p.docx", &s.doc).unwrap();
        assert!(docx.windows(11).any(|w| w == b"word/media/"), "{id}: the saved file keeps the picture");
    }
}

/// #965: two pictures inserted by commands in a row are both kept; the second doesn't
/// replace the first.
#[test]
fn two_inserted_pictures_in_a_row_are_both_kept() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert_eq!(s.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(Vec::len), Some(2));
}

#[test]
fn picture_border_uses_picked_pictures_even_when_a_shape_is_primary() {
    for (picked, expected) in
        [(&[2, 0][..], [true, false]), (&[2, 0, 1][..], [true, true]), (&[0, 2, 1][..], [true, true]), (&[2][..], [false, false])]
    {
        let mut s = Session::new(wordcraft_doc::Document::new());
        for w in [20, 24] {
            let data = super::super::insert::base64_encode(&png(w, 10));
            s.run("insert.picture", &json!({"data": data})).unwrap();
        }
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
        s.run("caret.docStart", &json!({})).unwrap();
        for index in picked {
            s.run("select.addObject", &json!({"index": index})).unwrap();
        }
        let selection = s.sel.clone();
        let extras = s.also_selected.clone();
        let undo = s.undo_depth();
        let shape = |s: &Session| {
            let (_, object) = all_objects(s).into_iter().find(|(_, o)| matches!(o, InlineObject::Shape { .. })).unwrap();
            serde_json::to_value(object).unwrap()
        };
        let shape_before = shape(&s);
        let borders = |s: &Session| {
            all_objects(s)
                .into_iter()
                .filter_map(|(_, o)| match o {
                    InlineObject::Image { media, .. } => Some(s.picture_looks.get(&media).is_some_and(|l| l.border.is_some())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let result = s.run("picture.border", &json!({"width": 3}));
        if expected == [false, false] {
            assert!(result.is_err(), "a shape alone cannot take a picture border");
            assert_eq!(s.undo_depth(), undo);
        } else {
            result.unwrap();
            assert_eq!(s.undo_depth(), undo + 1);
        }
        assert_eq!(s.sel, selection);
        assert_eq!(s.also_selected, extras);
        assert_eq!(shape(&s), shape_before);
        assert_eq!(borders(&s), expected);
        if expected != [false, false] {
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(borders(&s), [false, false]);
            assert_eq!(shape(&s), shape_before);
        }
    }
}

#[test]
fn picture_border_uses_pictures_in_a_text_range_in_either_order() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    for (order, picture_first) in
        [(&["insert.shape", "insert.picture"][..], false), (&["insert.picture", "insert.shape"][..], true), (&["insert.shape"][..], false)]
    {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Lead "));
        for command in order {
            s.run("caret.docEnd", &json!({})).unwrap();
            let params = if *command == "insert.shape" { json!({"kind": "rectangle"}) } else { json!({"data": data}) };
            s.run(command, &params).unwrap();
        }
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": " tail"})).unwrap();
        let focus = s.doc.end_of(StoryRef::Body);
        s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": focus})).unwrap();
        let selection = s.sel.clone();
        assert!(s.also_selected.is_empty());
        assert!(object_selection(&s).is_none(), "this selects ordinary text as well as the object anchors");
        let shape = |s: &Session| all_objects(s).into_iter().find(|(_, o)| matches!(o, InlineObject::Shape { .. })).map(|(_, o)| o).unwrap();
        let media =
            |s: &Session| all_objects(s).into_iter().find_map(|(_, o)| if let InlineObject::Image { media, .. } = o { Some(media) } else { None });
        let before = (shape(&s), media(&s), s.undo_depth());
        if !picture_first {
            assert!(matches!(s.run("picture.crop", &json!({"left": 0.1})), Err(CmdError::Disabled(_))));
        }
        let result = s.run("picture.border", &json!({"width": 3}));
        assert_eq!(s.sel, selection);
        assert!(s.also_selected.is_empty());
        assert_eq!(shape(&s), before.0);
        if let Some(original) = &before.1 {
            result.unwrap();
            let image = media(&s).unwrap();
            assert!(s.picture_looks.get(&image).is_some_and(|l| l.border.is_some()));
            assert_eq!(s.undo_depth(), before.2 + 1);
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(media(&s).as_ref(), Some(original));
            assert_eq!(shape(&s), before.0);
            assert_eq!(s.sel, selection);
        } else {
            assert!(matches!(result, Err(CmdError::Disabled(_))));
            assert_eq!(s.undo_depth(), before.2);
        }
    }
}

/// #8832: a picture command on several selected pictures changes each, in one undo step.
#[test]
fn picture_border_applies_to_every_selected_picture() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("select.addObject", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();
    let media = |s: &Session| {
        all_objects(s)
            .into_iter()
            .map(|(_, o)| matches!(o, InlineObject::Image { media, .. } if s.picture_looks.get(&media).is_some_and(|l| l.border.is_some())))
            .collect::<Vec<_>>()
    };
    assert_eq!(media(&s), [false, false]);
    s.run("picture.border", &json!({"width": 3})).unwrap();
    assert_eq!(media(&s), [true, true]);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(media(&s), [false, false]);
}

/// The border of the selected picture, as the look has it.
fn picture_border(s: &Session) -> Option<PictureBorder> {
    let (_, o) = selected(s).unwrap();
    let InlineObject::Image { media, .. } = o else { panic!("a picture") };
    s.picture_looks.get(&media).and_then(|l| l.border.clone())
}

/// The bitmap the selected picture shows now.
fn picture_bitmap(s: &Session) -> image::RgbaImage {
    let (_, o) = selected(s).unwrap();
    let InlineObject::Image { media, .. } = o else { panic!("a picture") };
    wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8()
}

/// The band's thickness in the picture's own bitmap, in pixels: on the sides and on the
/// top. The band is the border's own colour, which the picture's pixels are not.
fn band_px(s: &Session) -> (f32, f32) {
    let img = picture_bitmap(s);
    let color = picture_border(s).map(|b| b.color).unwrap_or(Rgb::BLACK);
    let (mid_x, mid_y) = (img.width() / 2, img.height() / 2);
    let band = |p: &image::Rgba<u8>| p.0[0] == color.0 && p.0[1] == color.1 && p.0[2] == color.2;
    let sides = (0..img.width()).take_while(|x| band(img.get_pixel(*x, mid_y))).count() as f32;
    let top = (0..img.height()).take_while(|y| band(img.get_pixel(mid_x, *y))).count() as f32;
    (sides, top)
}

/// The band's thickness on the page, in points: the band's own pixels, scaled to the
/// picture's size on the page.
fn band_on_page(s: &Session) -> (f32, f32) {
    let (_, o) = selected(s).unwrap();
    let InlineObject::Image { w, h, .. } = o else { panic!("a picture") };
    let img = picture_bitmap(s);
    let (sides, top) = band_px(s);
    (sides * w / img.width() as f32, top * h / img.height() as f32)
}

/// #9231: Picture Border takes a colour, which keeps the picture's border weight, and a null
/// colour, which takes the border away.
#[test]
fn picture_border_colour_keeps_the_weight_and_null_removes_the_border() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"width": 6})).unwrap();
    let before = picture_border(&s).expect("a border");
    assert_eq!(before.color, Rgb::BLACK, "a border of the default colour");
    s.run("picture.border", &json!({"color": "FF0000"})).unwrap();
    let after = picture_border(&s).expect("a border");
    assert_eq!(after.color, Rgb(255, 0, 0), "the colour that was picked");
    assert_eq!(after.weight, before.weight, "the colour keeps the weight");
    // The band drawn around the picture is the colour that was picked.
    assert_eq!(picture_bitmap(&s).get_pixel(0, 0).0, [255, 0, 0, 255], "the band's corner is the border colour");
    s.run("picture.border", &json!({"color": null})).unwrap();
    assert!(picture_border(&s).is_none(), "No Outline takes the border away");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(picture_border(&s).map(|b| b.color), Some(Rgb(255, 0, 0)), "one undo step brings the border back");
}

/// #9231: the command invoked without params draws a border: command search and saved macros
/// send it bare, and a picture without a border used to get one. Here that is the default
/// weight in points, which is what this pull request's Weight list offers.
#[test]
fn picture_border_without_params_draws_the_default_border() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert!(picture_border(&s).is_none(), "the picture has no border");
    s.run("picture.border", &json!({})).unwrap();
    let border = picture_border(&s).expect("a bare invocation draws a border");
    assert_eq!(border.color, Rgb::BLACK, "the default colour");
    assert_eq!(border.weight, DEFAULT_BORDER_WEIGHT, "the default weight");
    s.run("picture.border", &json!({"color": null})).unwrap();
    assert!(picture_border(&s).is_none(), "a null colour still takes the border away");
}

/// #9231: a width pick keeps the picture's border colour, and the band is as thick in the
/// picture's own pixels as the width that was asked for.
#[test]
fn picture_border_width_keeps_the_colour() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "00FF00"})).unwrap();
    s.run("picture.border", &json!({"width": 3})).unwrap();
    let after = picture_border(&s).expect("a border");
    assert_eq!(after.color, Rgb(0, 255, 0), "the width keeps the colour");
    assert_eq!(band_px(&s), (3.0, 3.0), "the band is three pixels of the picture's own thick");
    let img = picture_bitmap(&s);
    assert_eq!(img.get_pixel(0, 0).0, [0, 255, 0, 255], "the band's corner is the border colour");
}

/// #9231: a colour that is not a colour is refused, and the picture keeps its border.
#[test]
fn picture_border_refuses_a_colour_it_cannot_read() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"width": 4})).unwrap();
    let before = picture_border(&s).expect("a border");
    let e = s.run("picture.border", &json!({"color": "not a colour"})).unwrap_err().to_string();
    assert!(e.contains("RRGGBB"), "{e}");
    assert_eq!(picture_border(&s), Some(before.clone()), "the border is as it was");
}

/// #9231: the colour drop-down reads the border colour of the selected pictures, and none when
/// they differ or have no border.
#[test]
fn the_selected_pictures_border_colour_is_read_for_the_colour_menu() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert_eq!(selected_border_color(&s), None, "no border, no colour");
    s.run("picture.border", &json!({"color": "123456"})).unwrap();
    assert_eq!(selected_border_color(&s), Some(Rgb(0x12, 0x34, 0x56)), "the border's colour");
    s.run("picture.border", &json!({"color": null})).unwrap();
    assert_eq!(selected_border_color(&s), None, "No Outline: no colour to pick from");
}

/// #9231: a weight in points draws a band that thick on the page, whatever the picture's own
/// resolution: the same weight on a picture twice as wide in pixels is the same on the page.
#[test]
fn picture_border_weight_is_the_same_on_the_page_at_any_resolution() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&png(20, 10))})).unwrap();
    s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&png(40, 20))})).unwrap();
    // Both pictures are the same size on the page; the second one has twice the pixels.
    for index in 0..2 {
        s.run("select.objects", &json!({"index": index})).unwrap();
        s.run("picture.size", &json!({"width": 15.0, "height": 7.5, "lockAspect": false})).unwrap();
        s.run("picture.border", &json!({"weight": 3.0})).unwrap();
    }
    // The band is drawn in the bitmap's pixels and shown at the picture's width on the page.
    let thick = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, w, .. } = o else { panic!("a picture") };
        let img = picture_bitmap(s);
        let base = s.picture_looks.get(&media).expect("a look").base.clone();
        let base_w = wordcraft_render::image_size(s.doc.media.get(&base).unwrap().as_slice()).unwrap().0;
        let band = (img.width() - base_w) as f32 / 2.0;
        band * w / img.width() as f32
    };
    s.run("select.objects", &json!({"index": 0})).unwrap();
    let first = thick(&s);
    s.run("select.objects", &json!({"index": 1})).unwrap();
    let second = thick(&s);
    assert!((first - 3.0).abs() < 0.5, "the band is {first} pt thick on the page");
    assert!((first - second).abs() < 0.5, "the same weight on both pictures: {first} pt and {second} pt");
}

/// #9231: a resize keeps the border's weight in points: the band is drawn again, so it is
/// as thick on the page as it was, and the weight the menu reads is the one that was picked.
#[test]
fn picture_border_keeps_its_weight_on_the_page_after_a_resize() {
    let data = super::super::insert::base64_encode(&png(400, 200));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 100.0})).unwrap();
    s.run("picture.border", &json!({"weight": 3.0})).unwrap();
    let before = band_on_page(&s);
    s.run("picture.size", &json!({"width": 200.0})).unwrap();
    let after = band_on_page(&s);
    assert!((before.0 - 3.0).abs() < 0.5, "the border is {} pt thick on the page", before.0);
    assert!((after.0 - before.0).abs() < 0.5, "the border keeps its thickness: {} pt and {} pt", before.0, after.0);
    let weight = picture_border(&s).expect("a border").weight;
    assert!((weight - 3.0).abs() < 0.01, "the weight is the one that was picked: {weight} pt");
}

/// #9231: two pictures of the same image keep their own border weights: the border of one
/// is not the border of the other, even when they draw the same band.
#[test]
fn picture_border_weights_are_the_pictures_own() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("insert.picture", &json!({"data": data})).unwrap();
    // The second picture is twice as wide on the page, so the same band is a different
    // weight; the two pictures draw the same band of the same image.
    s.run("select.objects", &json!({"index": 1})).unwrap();
    s.run("picture.size", &json!({"width": 30.0})).unwrap();
    s.run("picture.border", &json!({"weight": 6.0})).unwrap();
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("picture.border", &json!({"weight": 3.0})).unwrap();
    assert_eq!(picture_border(&s).expect("a border").weight, 3.0, "the first picture's own weight");
    s.run("select.objects", &json!({"index": 1})).unwrap();
    assert_eq!(picture_border(&s).expect("a border").weight, 6.0, "the second picture's own weight");
}

/// #9231: a border is as thick on the page on every side, even when the picture is squashed
/// on the page.
#[test]
fn picture_border_is_as_thick_on_the_page_on_both_axes() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    // The picture is square on the page, but its image is twice as wide as it is tall.
    s.run("picture.size", &json!({"width": 30.0, "height": 30.0, "lockAspect": false})).unwrap();
    s.run("picture.border", &json!({"weight": 2.0})).unwrap();
    let (sides, top) = band_on_page(&s);
    assert!((sides - top).abs() < 0.2, "the border is {sides} pt on the sides and {top} pt on top");
}

/// #9231: a style that grows the picture's bitmap is measured against: the border is as
/// thick on the page as the weight that was picked.
#[test]
fn picture_border_measures_the_bitmap_a_style_grew() {
    let data = super::super::insert::base64_encode(&png(400, 400));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 200.0})).unwrap();
    s.run("picture.style", &json!({"style": "thickFrame"})).unwrap();
    s.run("picture.border", &json!({"weight": 6.0})).unwrap();
    let (sides, top) = band_on_page(&s);
    assert!((sides - 6.0).abs() < 0.25, "the border is {sides} pt thick on the page");
    assert!((top - 6.0).abs() < 0.25, "the border is {top} pt thick on the top");
}

/// #9231: a round dot is a disc, not a square: the corner of the band is not painted.
#[test]
fn picture_border_round_dot_is_not_square() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "weight": 2.0, "dash": "dot"})).unwrap();
    let img = picture_bitmap(&s);
    let corner = img.get_pixel(0, 0).0[3];
    assert!(corner < 255, "the corner of the band is not square: {corner}");
    let top: Vec<u8> = (0..img.width()).map(|x| img.get_pixel(x, 0).0[3]).collect();
    assert!(top.iter().any(|a| *a > 0), "the dots are painted");
    // The dot's soft edge is laid over the picture, not over its pixels: the picture's own
    // area stays opaque. The band's own thickness is the one a solid border of the same
    // weight draws, so it is measured on a second picture.
    let mut solid = Session::new(wordcraft_doc::Document::new());
    solid.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&png(20, 10))})).unwrap();
    solid.run("picture.border", &json!({"color": "FF0000", "weight": 2.0})).unwrap();
    let (bx, by) = band_px(&solid);
    let mut picture_area = (by as u32..img.height() - by as u32).flat_map(|y| (bx as u32..img.width() - bx as u32).map(move |x| (x, y)));
    assert!(picture_area.all(|(x, y)| img.get_pixel(x, y).0[3] == 255), "the picture's own pixels stay opaque under the dots");
}

/// #9231: a resize that changes the picture's scale by a large factor draws a dotted band
/// again, even when the ratio between the two axes' scale is small.
#[test]
fn picture_border_pixel_dots_are_drawn_again_after_a_large_scale_change() {
    let data = super::super::insert::base64_encode(&png(400, 400));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 4.0, "height": 4000.0, "lockAspect": false})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 4, "dash": "dot"})).unwrap();
    let before = picture_bitmap(&s);
    s.run("picture.size", &json!({"width": 40.0, "height": 4000.0, "lockAspect": false})).unwrap();
    let after = picture_bitmap(&s);
    assert_ne!(before.as_raw(), after.as_raw(), "the dotted band is drawn again for the new scale");
}

/// #9231: a round dot is round on the page, even when the picture is squashed on it: the dot's
/// own pixels are an ellipse then, so that it comes out a circle.
#[test]
fn picture_border_round_dot_is_round_on_a_squashed_picture() {
    let data = super::super::insert::base64_encode(&png(400, 200));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 100.0, "height": 50.0, "lockAspect": false})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "weight": 3.0, "dash": "dot"})).unwrap();
    let img = picture_bitmap(&s);
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { w, h, .. } = o else { panic!("a picture") };
    // The band on the top, in the picture's own pixels: the rows above the picture's own
    // pixels, which the border's colour is not.
    let middle = img.width() / 2;
    let band = (0..img.height())
        .find(|y| {
            let p = img.get_pixel(middle, *y).0;
            p[3] == 255 && !(p[0] == 255 && p[1] == 0 && p[2] == 0)
        })
        .expect("the picture's own pixels");
    let painted = |x: u32, y: u32| img.get_pixel(x, y).0[3] > 0;
    // The first dot on the top edge: the stretch of painted pixels at the left.
    let first = (0..img.width()).find(|x| (0..band).any(|y| painted(*x, y))).expect("a dot");
    let mut last = first;
    while last + 1 < img.width() && (0..band).any(|y| painted(last + 1, y)) {
        last += 1;
    }
    let middle = (first + last) / 2;
    let rows = (0..band).filter(|y| painted(middle, *y)).count() as f32;
    // The dot's own size on the page: it is a circle there.
    let wide = (last - first + 1) as f32 * w / img.width() as f32;
    let tall = rows * h / img.height() as f32;
    let mean = (wide + tall) / 2.0;
    assert!((wide - tall).abs() < 0.2 * mean, "the dot is {wide} pt wide and {tall} pt tall on the page");
    assert_eq!(img.get_pixel(middle, band / 2).0[3], 255, "the middle of the dot is fully opaque: the page does not show through it");
}

/// #9231: a band in the older pixels keeps its own thickness, and the weight it is thick on
/// the page follows the picture's size, an undo included.
#[test]
fn picture_border_pixel_width_follows_the_picture_size() {
    let data = super::super::insert::base64_encode(&png(400, 200));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 100.0})).unwrap();
    s.run("picture.border", &json!({"width": 4})).unwrap();
    let before = super::selected_border(&s).expect("a border").weight;
    s.run("picture.size", &json!({"width": 200.0})).unwrap();
    let after = super::selected_border(&s).expect("a border").weight;
    assert!((after - 2.0 * before).abs() < 0.01, "the band is twice as thick on the page: {before} pt and {after} pt");
    assert_eq!(band_px(&s), (4.0, 4.0), "the band keeps its own pixels");
    s.run("edit.undo", &json!({})).unwrap();
    let undone = super::selected_border(&s).expect("a border").weight;
    assert!((undone - before).abs() < 0.01, "the weight follows the picture back: {undone} pt");
}

/// #9231: a band in the older pixels is drawn again when a resize changes the ratio between the
/// page's scale on the two axes: it keeps its own pixels, and its dots come out round on the
/// page at the new size.
#[test]
fn picture_border_pixel_dots_are_drawn_again_when_the_picture_is_squashed() {
    let data = super::super::insert::base64_encode(&png(400, 200));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 100.0})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 4, "dash": "dot"})).unwrap();
    // The picture is twice as wide on the page and as tall as it was: the scale on the two
    // axes is no longer the same ratio, so the dots drawn for the old one are not round here.
    s.run("picture.size", &json!({"width": 200.0, "height": 50.0, "lockAspect": false})).unwrap();
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { media, w, h, .. } = o else { panic!("a picture") };
    let img = picture_bitmap(&s);
    let base = s.picture_looks.get(&media).expect("a look").base.clone();
    let (base_w, base_h) = wordcraft_render::image_size(s.doc.media.get(&base).unwrap().as_slice()).unwrap();
    assert_eq!((img.width() - base_w, img.height() - base_h), (8, 8), "the band keeps its four pixels on both axes");
    // The band on the top, in the picture's own pixels: the rows above the picture's own
    // pixels, which the border's colour is not.
    let middle = img.width() / 2;
    let band = (0..img.height())
        .find(|y| {
            let p = img.get_pixel(middle, *y).0;
            p[3] == 255 && !(p[0] == 255 && p[1] == 0 && p[2] == 0)
        })
        .expect("the picture's own pixels");
    // The dot as coverage, its soft edge included: a band four pixels thick holds a dot two
    // pixels wide, and counting whole pixels could not tell that one from one three wide.
    let cover = |x: u32, y: u32| img.get_pixel(x, y).0[3] as f32 / 255.0;
    let column = |x: u32| (0..band).map(|y| cover(x, y)).fold(0.0f32, f32::max);
    let first = (0..img.width()).find(|x| column(*x) > 0.0).expect("a dot");
    let mut last = first;
    while last + 1 < img.width() && column(last + 1) > 0.0 {
        last += 1;
    }
    let wide_px: f32 = (first..=last).map(column).sum();
    let tall_px: f32 = (0..band).map(|y| (first..=last).map(|x| cover(x, y)).fold(0.0f32, f32::max)).sum();
    // The dot's own size on the page: it is a circle there, to within the picture's own pixel
    // on the wider axis, which is as wide as the dot's soft edge.
    let wide = wide_px * w / img.width() as f32;
    let tall = tall_px * h / img.height() as f32;
    let pixel = w / img.width() as f32;
    assert!((wide - tall).abs() <= pixel + 0.001, "the dot is {wide} pt wide and {tall} pt tall on the page");
}

/// #9231: a style that grows the bitmap is measured against for a band in the older pixels too:
/// the band keeps its own pixels, and the weight it is thick on the page is its share of the
/// drawn bitmap, the style and both bands included.
#[test]
fn picture_border_pixel_width_follows_the_bitmap_a_style_grew() {
    let data = super::super::insert::base64_encode(&png(400, 200));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 100.0})).unwrap();
    s.run("picture.style", &json!({"style": "thickFrame"})).unwrap();
    s.run("picture.border", &json!({"width": 4})).unwrap();
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { w, .. } = o else { panic!("a picture") };
    let img = picture_bitmap(&s);
    assert_eq!(band_px(&s), (4.0, 4.0), "the band keeps its own pixels");
    let weight = super::selected_border(&s).expect("a border").weight;
    let on_page = 4.0 * w / img.width() as f32;
    assert!((weight - on_page).abs() < 0.01, "the weight is the band's thickness on the page: {weight} pt and {on_page} pt");
}

/// #9231: an edit that starts from the picture's current bitmap (Compress Pictures) draws
/// the border again on its result, so No Outline still takes the border away afterwards.
#[test]
fn picture_border_survives_an_edit_that_derives_a_new_bitmap() {
    let data = super::super::insert::base64_encode(&png(100, 50));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 4})).unwrap();
    let corner = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        let img = wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8();
        img.get_pixel(0, 0).0
    };
    assert_eq!(corner(&s), [255, 0, 0, 255], "the band's corner is the border colour");
    s.run("picture.compress", &json!({"maxPixels": 32})).unwrap();
    assert_eq!(corner(&s), [255, 0, 0, 255], "the compressed picture keeps the border");
    s.run("picture.border", &json!({"color": null})).unwrap();
    assert_ne!(corner(&s), [255, 0, 0, 255], "No Outline takes the border away after the compression");
}

/// #9231: an edit that starts from the picture's original bitmap (Color, Corrections) draws the
/// border again on its result, so No Outline still takes the border away afterwards.
#[test]
fn picture_border_survives_an_edit_that_starts_from_the_original() {
    let data = super::super::insert::base64_encode(&png(100, 50));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 4})).unwrap();
    let corner = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        let img = wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8();
        img.get_pixel(0, 0).0
    };
    assert_eq!(corner(&s), [255, 0, 0, 255], "the band's corner is the border colour");
    s.run("picture.color", &json!({"mode": "grayscale"})).unwrap();
    assert_eq!(corner(&s), [255, 0, 0, 255], "the recoloured picture keeps the border");
    s.run("picture.border", &json!({"color": null})).unwrap();
    assert_ne!(corner(&s), [255, 0, 0, 255], "No Outline takes the border away after the recolour");
}

/// #9231: No Outline after Compress Pictures leaves the picture on the compressed bitmap, and
/// that bitmap still chains onto the original: Reset Picture and the original size find it.
#[test]
fn picture_border_removal_after_compression_keeps_the_original_size() {
    let data = super::super::insert::base64_encode(&png(100, 50));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"width": 6})).unwrap();
    s.run("picture.compress", &json!({"maxPixels": 32})).unwrap();
    s.run("picture.border", &json!({"color": null})).unwrap();
    let original = super::picture::original_media(&s).unwrap();
    let bytes = s.doc.media.get(&original).cloned().expect("the original bitmap is still in the document");
    let img = wordcraft_geom::picture::decode_memory(&bytes).unwrap();
    assert_eq!((img.width(), img.height()), (100, 50), "the original bitmap, not the compressed one");
}

/// #9231: Compress Pictures brings what the picture shows within the limit, border included:
/// the border is drawn again on the result, so it stays a border.
#[test]
fn picture_compress_keeps_the_border_within_the_limit() {
    let data = super::super::insert::base64_encode(&png(100, 50));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 4})).unwrap();
    s.run("picture.compress", &json!({"maxPixels": 32})).unwrap();
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { media, .. } = o else { panic!("a picture") };
    let img = wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8();
    assert!(img.width().max(img.height()) <= 32, "the picture shows {}x{} pixels", img.width(), img.height());
    assert_eq!(img.get_pixel(0, 0).0, [255, 0, 0, 255], "the border is drawn again on the compressed picture");
    assert!(picture_border(&s).is_some(), "and can still be taken away");
}

/// #9231: a limit the border alone does not fit in is refused, and the picture is left as it was,
/// rather than a compression that comes back over the limit.
#[test]
fn picture_compress_refuses_a_limit_the_border_does_not_fit_in() {
    let data = super::super::insert::base64_encode(&png(100, 50));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"width": 20})).unwrap();
    let shown = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        let img = wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap();
        (media, img.width(), img.height())
    };
    let before = shown(&s);
    let e = s.run("picture.compress", &json!({"maxPixels": 32})).unwrap_err().to_string();
    assert!(e.contains("border"), "{e}");
    assert_eq!(shown(&s), before, "the picture is as it was");
}

/// #9231: a width that is not a number is refused, and a width out of range is clamped: the
/// picture keeps its border colour either way.
#[test]
fn picture_border_refuses_a_width_it_cannot_read() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "00FF00"})).unwrap();
    assert!(s.run("picture.border", &json!({"width": "wide"})).is_err(), "a width that is not a number is refused");
    let border = super::selected_border(&s).expect("a border");
    assert_eq!(border.color, Rgb(0, 255, 0), "the border keeps its colour");
    s.run("picture.border", &json!({"width": -1})).unwrap();
    let border = super::selected_border(&s).expect("a border");
    assert_eq!(border.px, Some(1), "a negative width is the narrowest border");
    s.run("picture.border", &json!({"width": 5000})).unwrap();
    let border = super::selected_border(&s).expect("a border");
    assert_eq!(border.px, Some(200), "a width out of range is clamped");
}

/// #9231: a weight that is not a number is refused, and a weight out of range is clamped: the
/// picture keeps its border colour either way.
#[test]
fn picture_border_refuses_a_weight_it_cannot_read() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "00FF00"})).unwrap();
    assert!(s.run("picture.border", &json!({"weight": "thick"})).is_err(), "a weight that is not a number is refused");
    let border = super::selected_border(&s).expect("a border");
    assert_eq!(border.color, Rgb(0, 255, 0), "the border keeps its colour");
    s.run("picture.border", &json!({"weight": 100.0})).unwrap();
    let border = super::selected_border(&s).expect("a border");
    assert_eq!(border.weight, 72.0, "a weight out of range is clamped");
}

/// #9231: a crop that changes the size draws the border again, and the command returns the
/// picture as it is afterwards.
#[test]
fn picture_crop_with_a_size_returns_the_picture_after_the_border_is_drawn() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"weight": 2.0})).unwrap();
    let out = s.run("picture.crop", &json!({"width": 40.0, "height": 20.0})).unwrap();
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { media, .. } = o else { panic!("a picture") };
    let returned = out.get("object").and_then(|o| o.get("media")).and_then(Value::as_str);
    assert_eq!(returned, Some(media.as_str()), "the command returns the picture as it is, in the envelope it returns without a size");
}

/// #9231: a dash pick draws the border in dashes, with the gaps left empty, and keeps the
/// picture's border colour and weight.
#[test]
fn picture_border_dash_leaves_the_gaps_empty() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "weight": 2.0})).unwrap();
    let before = picture_border(&s).expect("a border");
    assert!(before.dash.is_solid(), "a border is solid until a dash is picked");
    s.run("picture.border", &json!({"dash": "dash"})).unwrap();
    let after = picture_border(&s).expect("a border");
    assert_eq!(after.color, before.color, "the dash keeps the colour");
    assert_eq!(after.weight, before.weight, "the dash keeps the weight");
    assert!(!after.dash.is_solid(), "the dash is the one that was picked");
    // The band along the top is painted in stretches, with gaps left empty.
    let img = picture_bitmap(&s);
    let band: Vec<u8> = (0..img.width()).map(|x| img.get_pixel(x, 0).0[3]).collect();
    assert!(band.contains(&255), "the dashes are painted");
    assert!(band.contains(&0), "the gaps are empty");
}

/// #9231: a dash the engine does not know is refused, and the picture keeps its border.
#[test]
fn picture_border_refuses_a_dash_it_cannot_read() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.border", &json!({"weight": 2.0})).unwrap();
    let before = picture_border(&s).expect("a border");
    let e = s.run("picture.border", &json!({"dash": "zigzag"})).unwrap_err().to_string();
    assert!(e.contains("unknown dash"), "{e}");
    assert_eq!(picture_border(&s), Some(before.clone()), "the border is as it was");
}

/// #2019: Insert › Shapes adds each new shape beside the selected one, as Word draws it, so
/// shapes inserted in a row are all kept (the second used to replace the first, which stays
/// selected after its insert). Selected text stays too, and the new shape is selected.
#[test]
fn shapes_inserted_in_a_row_are_all_kept_and_keep_selected_text() {
    let objects = |s: &mut Session| s.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(Vec::len);
    let mut s = Session::new(wordcraft_doc::Document::new());
    for kind in ["rectangle", "ellipse", "star"] {
        s.run("insert.shape", &json!({"kind": kind})).unwrap();
    }
    assert_eq!(objects(&mut s), Some(3));

    let mut s = Session::new(wordcraft_doc::Document::from_text("Kiln room"));
    s.run("select.text", &json!({"text": "Kiln"})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(text.starts_with("Kiln") && text.ends_with(" room"), "{text:?}");
    assert_eq!(objects(&mut s), Some(1));
    let (a, b) = s.sel.ordered();
    let obj = wordcraft_doc::para::OBJ.len_utf8();
    assert_eq!((a.off, b.off), (4, 4 + obj), "the new shape, after the text, is selected");
}

/// Insert › Pictures does replace a selected picture, as Word does (checked in Word for
/// Windows while fixing #2019): only shapes are added beside the selection.
#[test]
fn an_inserted_picture_replaces_a_selected_picture() {
    let data = super::super::insert::base64_encode(&png(20, 10));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, wordcraft_doc::para::OBJ.len_utf8()) };
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert_eq!(s.run("arrange.selectionPane", &json!({})).unwrap().as_array().map(Vec::len), Some(1));
}

/// A PNG whose header (valid CRC) declares `w` × `h` pixels, with one pixel of data.
fn header_only_png(w: u32, h: u32) -> Vec<u8> {
    let mut b = png(8, 8);
    b[16..20].copy_from_slice(&w.to_be_bytes());
    b[20..24].copy_from_slice(&h.to_be_bytes());
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in &b[12..29] {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 { 0xEDB8_8320 ^ (crc >> 1) } else { crc >> 1 };
        }
    }
    b[29..33].copy_from_slice(&(!crc).to_be_bytes());
    b
}

#[test]
fn picture_edits_refuse_an_over_budget_header_before_decoding() {
    // Inserting reads the size only; every edit then refuses it from the header (#3644, #3647).
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&header_only_png(20_000, 20_000))})).unwrap();
    let media = s.doc.media.len();
    for (id, v) in [
        ("picture.corrections", json!({"brightness": 10})),
        ("picture.color", json!({"mode": "sepia"})),
        ("picture.removeBackground", json!({})),
        ("picture.style", json!({"style": "shadow"})),
    ] {
        let e = s.run(id, &v).unwrap_err().to_string();
        assert!(e.contains("too large to edit"), "{id}: {e}");
    }
    assert_eq!(s.doc.media.len(), media, "nothing was added");
}

/// The Shadow style before #3647: the rectangle blurred with `image`'s Gaussian.
fn blurred_shadow(img: &image::DynamicImage) -> image::RgbaImage {
    let (w, h) = (img.width(), img.height());
    let off = (w.max(h) / 40).max(4);
    let mut out = image::RgbaImage::from_pixel(w + off * 2, h + off * 2, image::Rgba([0, 0, 0, 0]));
    let shadow = image::RgbaImage::from_pixel(w, h, image::Rgba([0, 0, 0, 90]));
    let mut padded = image::RgbaImage::from_pixel(w + off * 2, h + off * 2, image::Rgba([0, 0, 0, 0]));
    image::imageops::overlay(&mut padded, &shadow, (off + off / 2) as i64, (off + off / 2) as i64);
    let blurred = image::DynamicImage::ImageRgba8(padded).blur(off as f32 / 2.0).to_rgba8();
    image::imageops::overlay(&mut out, &blurred, 0, 0);
    image::imageops::overlay(&mut out, &img.to_rgba8(), 0, 0);
    out
}

/// #3647: the shadow drawn from two profiles looks like the blur it replaces.
#[test]
fn the_shadow_style_matches_the_blur_it_replaces() {
    for (w, h) in [(80, 40), (400, 220), (37, 300)] {
        let img = image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x * 7) as u8, (y * 5) as u8, 90, if (x + y) % 3 == 0 { 255 } else { 120 }])
        }));
        let new = picture_style(img.clone(), "shadow", None).unwrap().to_rgba8();
        let old = blurred_shadow(&img);
        assert_eq!(new.dimensions(), old.dimensions());
        let worst = new.pixels().zip(old.pixels()).flat_map(|(a, b)| a.0.into_iter().zip(b.0).map(|(a, b)| a.abs_diff(b))).max();
        assert!(worst.is_some_and(|d| d <= 2), "{w} x {h}: {worst:?}");
    }
}

/// #3647: Remove Background fills a span at a time, so its stack stays near the border's seeds
/// instead of growing with the picture, and it clears the same region.
#[test]
fn remove_background_keeps_a_small_stack() {
    let mut uniform = image::RgbaImage::from_pixel(2000, 2000, image::Rgba([250, 250, 250, 255]));
    let most = clear_background(&mut uniform, 30.0);
    assert!(most <= 4 * (2000 + 2000) + 8, "{most}");
    assert!(uniform.pixels().all(|p| p.0[3] == 0));
    // A square ring keeps what it encloses: only background reachable from the border goes.
    let mut ring = image::RgbaImage::from_fn(60, 60, |x, y| {
        let d = (x as i32 - 30).abs().max((y as i32 - 30).abs());
        if (10..14).contains(&d) { image::Rgba([200, 20, 20, 255]) } else { image::Rgba([255, 255, 255, 255]) }
    });
    clear_background(&mut ring, 30.0);
    assert_eq!(ring.get_pixel(0, 0).0, [255, 255, 255, 0], "outside: cleared, colour kept");
    assert_eq!(ring.get_pixel(5, 30).0[3], 0);
    assert_eq!(ring.get_pixel(30, 18).0[3], 255, "the ring");
    assert_eq!(ring.get_pixel(30, 30).0[3], 255, "inside the ring");
    assert_eq!(clear_background(&mut image::RgbaImage::new(0, 0), 30.0), 0);
}

/// #3611: a style or border is drawn only when the picture it makes can still be drawn. On a
/// 1 × 2,000,000 picture Thick Frame asked for about 1.8 TB and aborted the process.
#[test]
fn picture_styles_and_borders_check_the_size_they_draw() {
    let thin =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::GrayImage::new(1, 2_000_000).clone()), image::ImageFormat::Png)
            .unwrap();
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&thin)})).unwrap();
    let media = s.doc.media.len();
    for (id, v) in [
        ("picture.style", json!({"style": "thickFrame"})),
        ("picture.style", json!({"style": "shadow"})),
        ("picture.style", json!({})),
        ("picture.border", json!({"width": 200})),
    ] {
        let e = s.run(id, &v).unwrap_err().to_string();
        assert!(e.contains("too large to edit"), "{id} {v}: {e}");
    }
    assert_eq!(s.doc.media.len(), media, "nothing was drawn");
    assert_eq!(grown(u32::MAX, 1, 1), None);
}

/// #6444: a border or a frame style goes around a picture with a transparent background and does
/// not fill it. The clear pixels stay clear.
#[test]
fn picture_borders_and_frames_keep_a_transparent_background() {
    // A 20 x 10 cutout: an opaque red block in the middle of clear pixels.
    let cutout = image::RgbaImage::from_fn(20, 10, |x, y| {
        if (8..12).contains(&x) && (3..7).contains(&y) { image::Rgba([200, 30, 30, 255]) } else { image::Rgba([0, 0, 0, 0]) }
    });
    let mut data = Vec::new();
    image::DynamicImage::ImageRgba8(cutout).write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png).unwrap();
    let drawn = |id: &str, v: Value| {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&data)})).unwrap();
        s.run(id, &v).unwrap();
        let (_, o) = selected(&s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        image::load_from_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8()
    };
    // The border is black by default, which is what filled the background.
    let out = drawn("picture.border", json!({"width": 4}));
    assert_eq!(out.dimensions(), (28, 18));
    assert_eq!(out.get_pixel(0, 0).0, [0, 0, 0, 255], "the border");
    assert_eq!(out.get_pixel(4, 4).0[3], 0, "the clear corner inside the border");
    assert_eq!(out.get_pixel(13, 8).0, [200, 30, 30, 255], "the picture");
    for style in ["simpleFrame", "thickFrame"] {
        let out = drawn("picture.style", json!({"style": style}));
        let (w, h) = out.dimensions();
        assert_eq!(out.get_pixel(0, 0).0[3], 255, "{style}: the frame");
        // The cutout sits in the middle with the frame around it: its corner is still clear.
        let (bx, by) = ((w - 20) / 2, (h - 10) / 2);
        assert_eq!(out.get_pixel(bx, by).0[3], 0, "{style}: the clear corner inside the frame");
        assert_eq!(out.get_pixel(bx + 9, by + 4).0, [200, 30, 30, 255], "{style}: the picture");
    }
}

/// #6444: a border on a styled picture still fills what the style cut away or added around the
/// picture, so no gap opens between the two. Only the picture's own clear pixels stay as they are.
#[test]
fn a_picture_border_fills_what_the_style_leaves_clear() {
    // A 40 x 30 red picture, whole or with a clear hole in the middle.
    let red = |holed: bool| {
        let img = image::RgbaImage::from_fn(40, 30, |x, y| {
            if holed && (16..24).contains(&x) && (11..19).contains(&y) { image::Rgba([0, 0, 0, 0]) } else { image::Rgba([200, 30, 30, 255]) }
        });
        let mut data = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png).unwrap();
        data
    };
    let drawn = |data: &[u8], style: &str, border: bool| {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(data)})).unwrap();
        s.run("picture.style", &json!({"style": style})).unwrap();
        if border {
            s.run("picture.border", &json!({"color": "2060C0", "width": 4})).unwrap();
        }
        let (_, o) = selected(&s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        image::load_from_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8()
    };
    for style in ["rounded", "softEdge", "shadow"] {
        let out = drawn(&red(false), style, true);
        // An opaque picture is drawn as it was when the border was blended under all of it, give
        // or take rounding.
        let alone = drawn(&red(false), style, false);
        let mut blended = image::RgbaImage::from_pixel(alone.width() + 8, alone.height() + 8, image::Rgba([0x20, 0x60, 0xC0, 255]));
        image::imageops::overlay(&mut blended, &alone, 4, 4);
        assert_eq!(out.dimensions(), blended.dimensions());
        let worst = out.pixels().zip(blended.pixels()).flat_map(|(a, b)| a.0.into_iter().zip(b.0).map(|(a, b)| a.abs_diff(b))).max();
        assert!(worst.is_some_and(|d| d <= 2), "{style}: {worst:?} from the blended border");
        let clear = out.enumerate_pixels().find(|(_, _, p)| p.0[3] != 255).map(|(x, y, p)| (x, y, p.0[3]));
        assert_eq!(clear, None, "{style}: a pixel that isn't opaque, between the border and the picture");
        assert_eq!(out.get_pixel(24, 19).0, [200, 30, 30, 255], "{style}: the picture");
        // The hole is the picture's own: the border leaves it as the style alone draws it.
        let (alone, bordered) = (drawn(&red(true), style, false), drawn(&red(true), style, true));
        assert_eq!(bordered.dimensions(), out.dimensions());
        assert_eq!(bordered.get_pixel(24, 19), alone.get_pixel(20, 15), "{style}: the hole in the picture");
        assert!(alone.get_pixel(20, 15).0[3] < 255, "{style}: the hole is not filled");
    }
    // Rounded cuts the corner away whole, so the border's colour is all there is there.
    assert_eq!(drawn(&red(false), "rounded", true).get_pixel(4, 4).0, [0x20, 0x60, 0xC0, 255]);
    // A picture clear at its edges and corners stays clear there: the style has nothing to remove.
    let cutout = {
        let img = image::RgbaImage::from_fn(40, 30, |x, y| {
            if (10..30).contains(&x) && (8..22).contains(&y) { image::Rgba([200, 30, 30, 255]) } else { image::Rgba([0, 0, 0, 0]) }
        });
        let mut data = Vec::new();
        image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut data), image::ImageFormat::Png).unwrap();
        data
    };
    for style in ["rounded", "softEdge"] {
        let out = drawn(&cutout, style, true);
        let (w, h) = out.dimensions();
        for (x, y) in [(4, 4), (w - 5, 4), (4, h - 5), (w - 5, h - 5), (4 + 2, 4 + 15)] {
            assert_eq!(out.get_pixel(x, y).0[3], 0, "{style}: the clear pixel at {x},{y}");
        }
    }
}

#[test]
fn picture_pipeline() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert!(selected(&s).is_some());
    s.run("picture.size", &json!({"width": 100})).unwrap();
    let (_, o) = selected(&s).unwrap();
    assert_eq!(obj_size(&o), (100.0, 50.0));
    let before = s.doc.media.len();
    s.run("picture.color", &json!({"mode": "grayscale"})).unwrap();
    s.run("picture.removeBackground", &json!({})).unwrap();
    assert!(s.doc.media.len() > before);
    s.run("arrange.rotate", &json!({"direction": "right"})).unwrap();
    // The frame keeps its size; it turns.
    assert_eq!(obj_size(&selected(&s).unwrap().1), (100.0, 50.0));
    s.run("picture.reset", &json!({})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    // Text on one side only (#354), one undo step; an unknown side is refused.
    let side = |s: &Session| selected(s).unwrap().1.frame().unwrap().2.wrap_text;
    s.run("arrange.wrapText", &json!({"side": "largest"})).unwrap();
    assert_eq!(side(&s), WrapText::Largest);
    assert!(s.run("arrange.wrapText", &json!({"side": "middle"})).is_err());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(side(&s), WrapText::BothSides);
    s.run("arrange.position", &json!({"preset": "topRight"})).unwrap();
    let l = s.run("arrange.selectionPane", &json!({})).unwrap();
    assert_eq!(l.as_array().unwrap().len(), 1);
    let _ = s.layout();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("text.insert", &json!({"text": "x"})).unwrap();
    assert!(s.run("picture.crop", &json!({"left": 0.1})).is_err());
}

/// A `sharpen` too small to be a normal blur width must not reach the blur, which asserts on it.
#[test]
fn a_tiny_sharpen_value_does_not_panic() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    for sharpen in [-1e-40_f64, -1e-45, -1e-38, 1e-40, -1e-30, 0.0, -0.5] {
        s.run("picture.corrections", &json!({"sharpen": sharpen})).unwrap_or_else(|e| panic!("sharpen {sharpen}: {e:?}"));
    }
}

/// Transparency is absolute from the original pixels: 80% then 0% is opaque again
/// (it used to stay faded), and repeating a value is idempotent. Corrections and color
/// re-set the same way: brightness 0 and saturation 100 restore the original.
#[test]
fn transparency_is_absolute_from_the_original() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    let rgba = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        let bytes = s.doc.media.get(&media).cloned().unwrap();
        wordcraft_geom::picture::decode_memory(&bytes).unwrap().to_rgba8().pixels().map(|p| p.0).collect::<Vec<_>>()
    };
    let alpha = |s: &Session| rgba(s).iter().map(|p| p[3]).collect::<Vec<_>>();
    let orig = rgba(&s);
    assert!(orig.iter().all(|p| p[3] == 255));
    s.run("picture.transparency", &json!({"percent": 80})).unwrap();
    assert!(alpha(&s).iter().all(|&a| a == 50), "255 * 0.2 truncated");
    s.run("picture.transparency", &json!({"percent": 0})).unwrap();
    assert_eq!(rgba(&s), orig, "back to opaque");
    s.run("picture.transparency", &json!({"percent": 50})).unwrap();
    let once = rgba(&s);
    assert!(once.iter().all(|p| p[3] == 127), "255 * 0.5");
    s.run("picture.transparency", &json!({"percent": 50})).unwrap();
    assert_eq!(rgba(&s), once, "repeating is idempotent");
    s.run("picture.corrections", &json!({"brightness": 20})).unwrap();
    assert_ne!(rgba(&s), orig);
    s.run("picture.corrections", &json!({"brightness": 0})).unwrap();
    assert_eq!(rgba(&s), orig, "brightness 0 restores the original");
    s.run("picture.color", &json!({"mode": "saturation", "saturation": 0})).unwrap();
    assert!(rgba(&s).iter().all(|p| p[0] == p[1] && p[1] == p[2]), "grayscale");
    s.run("picture.color", &json!({"mode": "saturation", "saturation": 100})).unwrap();
    assert!(
        rgba(&s).iter().zip(orig.iter()).all(|(a, b)| a.iter().zip(b.iter()).all(|(x, y)| (*x as i16 - *y as i16).abs() <= 2)),
        "saturation 100 restores within float rounding"
    );
    s.run("picture.reset", &json!({})).unwrap();
    assert_eq!(rgba(&s), orig, "reset still finds the original");
}

/// A picture opened with brightness, contrast and transparency from its file (`fx`, #1711,
/// #1766): Transparency and Corrections are absolute and replace the file's values instead of
/// stacking on them; Color leaves the file's brightness and contrast alone except Washout
/// (itself stored as brightness and contrast); Reset Picture discards every correction, the
/// file's included, as in Word.
#[test]
fn picture_edits_replace_the_file_corrections() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    let imported = PicFx::new(80_000, -80_000, 50_000);
    let set_fx = |s: &mut Session, v: PicFx| {
        with_obj(s, |o| {
            if let InlineObject::Image { fx, .. } = o {
                *fx = v;
            }
        })
        .unwrap()
    };
    set_fx(&mut s, imported);
    let state = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, fx, .. } = o else { panic!("a picture") };
        let bytes = s.doc.media.get(&media).cloned().unwrap();
        (media, fx, wordcraft_geom::picture::decode_memory(&bytes).unwrap().to_rgba8().pixels().map(|p| p.0).collect::<Vec<_>>())
    };
    let (orig_media, _, orig) = state(&s);
    // Transparency 50%: 50% (not 75%), the file's transparency dropped, its lum kept.
    s.run("picture.transparency", &json!({"percent": 50})).unwrap();
    let (_, fx, px) = state(&s);
    assert_eq!(fx, PicFx::new(80_000, -80_000, 0));
    assert!(px.iter().all(|p| p[3] == 127));
    // 0%: opaque, no `a:alphaModFix` left to write.
    s.run("picture.transparency", &json!({"percent": 0})).unwrap();
    let (_, fx, px) = state(&s);
    assert_eq!((fx.transparency, px), (0, orig.clone()));
    // Color other than Washout keeps the file's lum; Washout replaces it.
    s.run("picture.color", &json!({"mode": "grayscale"})).unwrap();
    assert_eq!(state(&s).1, PicFx::new(80_000, -80_000, 0));
    s.run("picture.color", &json!({"mode": "saturation", "saturation": 100})).unwrap();
    assert_eq!(state(&s).1, PicFx::new(80_000, -80_000, 0));
    s.run("picture.color", &json!({"mode": "washout"})).unwrap();
    assert_eq!(state(&s).1, PicFx::default());
    // Corrections bake from the original and replace the file's lum.
    set_fx(&mut s, imported);
    s.run("picture.corrections", &json!({"brightness": 0})).unwrap();
    let (_, fx, px) = state(&s);
    assert_eq!((fx, px), (PicFx::new(0, 0, 50_000), orig.clone()));
    // Reset: the imported bitmap, no corrections at all.
    set_fx(&mut s, imported);
    s.run("picture.reset", &json!({})).unwrap();
    let (media, fx, px) = state(&s);
    assert_eq!((media, fx, px), (orig_media, PicFx::default(), orig));
}

/// Two pictures showing the same media, one with Washout from its file and one without:
/// edits on both bake to the same bytes, and resetting the plain one leaves it without
/// corrections (it used to be able to pick up the other's).
#[test]
fn reset_never_borrows_another_pictures_corrections() {
    let mut d = wordcraft_doc::Document::new();
    let media = d.add_media(png(20, 10), "png");
    let washout = PicFx::new(70_000, -70_000, 0);
    let mut p = wordcraft_doc::Paragraph::new();
    for fx in [PicFx::default(), washout] {
        let pic = InlineObject::Image {
            media: media.clone(),
            w: 40.0,
            h: 20.0,
            alt: String::new(),
            float: Default::default(),
            crop: [0.0; 4],
            fx,
            ole: None,
        };
        p.insert_object(0, pic, &Default::default()).unwrap();
    }
    d.body = vec![wordcraft_doc::para_block(p)];
    let mut s = Session::new(d);
    let pick = |s: &mut Session, at: usize| {
        s.run("select.range", &json!({"anchor": {"block": 0, "off": at}, "focus": {"block": 0, "off": at + 3}})).unwrap();
    };
    let fx_at = |s: &mut Session, at: usize| {
        pick(s, at);
        match selected(s).unwrap().1 {
            InlineObject::Image { fx, media, .. } => (fx, media),
            o => panic!("{o:?}"),
        }
    };
    assert_eq!(fx_at(&mut s, 0).0, washout, "A");
    assert_eq!(fx_at(&mut s, 3).0, PicFx::default(), "B");
    for at in [0, 3] {
        pick(&mut s, at);
        s.run("picture.transparency", &json!({"percent": 30})).unwrap();
    }
    assert_eq!(fx_at(&mut s, 0).1, fx_at(&mut s, 3).1, "the same baked bytes");
    pick(&mut s, 3);
    s.run("picture.reset", &json!({})).unwrap();
    assert_eq!(fx_at(&mut s, 3), (PicFx::default(), media.clone()));
    assert_eq!(fx_at(&mut s, 0).0, washout, "A keeps its own until reset");
}

/// #2052: a picture style picked after another replaces it (Thick Frame then Simple Frame is
/// only the simple frame), a border replaces the border and keeps the style, an artistic
/// effect replaces the effect, and transparency 50% then 10% is 10%, as in Word.
#[test]
fn picture_styles_borders_and_effects_replace_the_last_one() {
    let picture = || {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("insert.picture", &json!({"data": super::super::insert::base64_encode(&png(80, 40))})).unwrap();
        s
    };
    let bitmap = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        let InlineObject::Image { media, .. } = o else { panic!("a picture") };
        wordcraft_geom::picture::decode_memory(&s.doc.media.get(&media).cloned().unwrap()).unwrap().to_rgba8()
    };
    let after = |cmds: &[(&str, Value)]| {
        let mut s = picture();
        for (id, v) in cmds {
            s.run(id, v).unwrap();
        }
        bitmap(&s)
    };
    let (thick, simple) = (json!({"style": "thickFrame"}), json!({"style": "simpleFrame"}));
    assert_eq!(after(&[("picture.style", thick.clone()), ("picture.style", simple.clone())]), after(&[("picture.style", simple.clone())]));
    let (wide, thin) = (json!({"width": 8}), json!({"width": 2}));
    assert_eq!(
        after(&[("picture.style", thick.clone()), ("picture.border", wide.clone()), ("picture.border", thin.clone())]),
        after(&[("picture.style", thick.clone()), ("picture.border", thin.clone())]),
        "a border replaces the border and keeps the style"
    );
    assert_eq!(
        after(&[("picture.border", wide), ("picture.style", simple.clone())]),
        after(&[("picture.style", simple)]),
        "a style replaces the border too"
    );
    assert_eq!(
        after(&[("picture.effects", json!({"effect": "invert"})), ("picture.effects", json!({"effect": "posterize"}))]),
        after(&[("picture.effects", json!({"effect": "posterize"}))])
    );
    assert_eq!(after(&[("picture.effects", json!({"effect": "invert"})), ("picture.effects", json!({"effect": "none"}))]), bitmap(&picture()));
    let fifty_then_ten = after(&[("picture.transparency", json!({"percent": 50})), ("picture.transparency", json!({"percent": 10}))]);
    assert!(fifty_then_ten.pixels().all(|p| p.0[3] == 229), "255 * 0.9");

    // Undo then a new edit reusing the drawn bitmap's media key starts from what is there.
    let mut s = picture();
    s.run("picture.style", &thick).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    s.run("picture.effects", &json!({"effect": "invert"})).unwrap();
    s.run("picture.border", &json!({"width": 2})).unwrap();
    let (w, h) = bitmap(&s).dimensions();
    assert_eq!((w, h), (84, 44), "the effect and a 2 px border, no thick frame from before the undo");
}

/// #513: Wrap Text › Fix Position on Page / Move with Text re-anchor a floating picture
/// vertically without moving it; one undo step each; an inline picture can't.
#[test]
fn move_with_text_and_fix_position_keep_the_picture_in_place() {
    use wordcraft_doc::para::Anchor;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "First paragraph\nSecond"})).unwrap();
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    assert!(s.run("arrange.moveWithText", &json!({"value": false})).is_err(), "inline: no anchoring");
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    let v_rel = |s: &Session| selected(s).unwrap().1.frame().unwrap().2.v_rel;
    let with_text = |s: &Session| moves_with_text(selected(s).unwrap().1.frame().unwrap().2);
    let rect = |s: &mut Session| {
        let pos = selected(s).unwrap().0;
        s.layout().object(&pos, 0).unwrap().rect
    };
    let before = rect(&mut s);
    s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
    assert_eq!(v_rel(&s), Anchor::Page);
    assert!(!with_text(&s));
    assert!((rect(&mut s).y - before.y).abs() < 0.01, "it stays put");
    s.run("arrange.moveWithText", &json!({"value": true})).unwrap();
    assert!(with_text(&s));
    assert!((rect(&mut s).y - before.y).abs() < 0.01, "it stays put");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(v_rel(&s), Anchor::Page);
}

/// #332: Rotate and Flip turn the frame (an angle and mirroring), never the pixels; an exact
/// angle is normalised; each is one undo step; the rotated frame takes its rotated room.
#[test]
fn rotate_and_flip_turn_the_frame_not_the_pixels() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 200})).unwrap();
    let (pos, before) = selected(&s).unwrap();
    let InlineObject::Image { media, .. } = &before else { panic!("a picture") };
    let (media, media_count) = (media.clone(), s.doc.media.len());
    let spin = |s: &Session| selected(s).unwrap().1.frame().unwrap().2.spin();
    s.run("arrange.rotate", &json!({"direction": "right"})).unwrap();
    assert_eq!(spin(&s).deg, 90.0);
    let (_, o) = selected(&s).unwrap();
    assert!(matches!(&o, InlineObject::Image { media: m, w: 200.0, h: 100.0, .. } if *m == media), "{o:?}");
    assert_eq!(s.doc.media.len(), media_count, "no new bitmap");
    // Inline, the line makes room for the turned picture: 100 wide, 200 tall.
    let r = s.layout().object(&pos, 0).unwrap();
    let b = r.bounds();
    assert!((b.w - 100.0).abs() < 0.5 && (b.h - 200.0).abs() < 0.5, "{b:?}");
    s.run("arrange.rotate", &json!({"direction": "left"})).unwrap();
    s.run("arrange.rotate", &json!({"direction": "left"})).unwrap();
    assert_eq!(spin(&s).deg, 270.0);
    // A flip mirrors the page view: the angle reverses.
    s.run("arrange.rotate", &json!({"direction": "flipHorizontal"})).unwrap();
    assert_eq!(spin(&s), wordcraft_geom::Spin::new(90.0, true, false));
    s.run("arrange.rotation", &json!({"degrees": -30.0})).unwrap();
    assert_eq!(spin(&s), wordcraft_geom::Spin::new(330.0, true, false));
    assert!(s.run("arrange.rotation", &json!({"degrees": "NaN"})).is_err());
    assert!(s.run("arrange.rotate", &json!({"direction": "sideways"})).is_err());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(spin(&s), wordcraft_geom::Spin::new(90.0, true, false));
    // Shapes and text boxes turn too.
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "textBox"})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": 45})).unwrap();
    assert_eq!(spin(&s).deg, 45.0);
}

/// The page rectangle of the object at `pos`.
fn rect_of(s: &mut Session, pos: &Pos) -> [f32; 4] {
    let r = s.layout().object(pos, 0).unwrap().rect;
    [r.x, r.y, r.w, r.h]
}

fn near(a: [f32; 4], b: [f32; 4]) -> bool {
    a.iter().zip(b).all(|(x, y)| (x - y).abs() < 0.5)
}

/// Two floating shapes, Shift+clicked together and grouped: one object that moves as one with
/// its members in place; ungrouping puts them back where the group showed them, still
/// selected, so Group regroups them.
#[test]
fn group_moves_as_one_and_ungroups() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one\ntwo\nthree\nfour"})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
    // One shape selected: nothing to group yet.
    assert!(s.run("arrange.group", &json!({})).is_err());
    let r = s.run("select.addObject", &json!({"index": 0})).unwrap();
    assert_eq!(r["selected"].as_array().unwrap().len(), 2);
    let g = s.run("arrange.group", &json!({})).unwrap();
    let pos: Pos = serde_json::from_value(g["pos"].clone()).unwrap();
    let list = s.run("arrange.selectionPane", &json!({})).unwrap();
    assert_eq!(list.as_array().unwrap().len(), 1, "{list}");
    assert_eq!(list[0]["kind"], "group");
    assert!(s.also_selected.is_empty());
    assert!(near(rect_of(&mut s, &pos), [100.0, 150.0, 260.0, 90.0]), "{:?}", rect_of(&mut s, &pos));

    // Moving the group moves its members with it.
    s.run("arrange.nudge", &json!({"dx": 20, "dy": 10})).unwrap();
    let (pos, obj) = selected(&s).unwrap();
    let [x, y, w, h] = rect_of(&mut s, &pos);
    let members: Vec<[f32; 4]> = obj.group_rects(x, y, w, h).into_iter().map(|(r, _)| r).collect();
    assert!(near(members[0], [120.0, 160.0, 100.0, 50.0]) && near(members[1], [320.0, 210.0, 60.0, 40.0]), "{members:?}");
    // Drawn there too: the page shows both shapes inside the group's frame.
    let shapes = s.layout().pages[0].items.iter().filter(|i| matches!(i, wordcraft_layout::Placed::Shape { .. })).count();
    assert_eq!(shapes, 2);

    // Ungroup: two shapes again, where the group showed them, both still selected.
    s.run("arrange.ungroup", &json!({})).unwrap();
    let list = all_objects(&s);
    assert_eq!(list.len(), 2);
    let rects: Vec<[f32; 4]> = list.iter().map(|(p, _)| rect_of(&mut s, p)).collect();
    assert!(rects.iter().any(|r| near(*r, [120.0, 160.0, 100.0, 50.0])), "{rects:?}");
    assert!(rects.iter().any(|r| near(*r, [320.0, 210.0, 60.0, 40.0])), "{rects:?}");
    assert_eq!(picked_objects(&s).len(), 2);
    s.run("arrange.group", &json!({})).unwrap();
    assert_eq!(all_objects(&s).len(), 1);
    // Undo goes back step by step.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(all_objects(&s).len(), 2);
}

/// Select the objects at `at` in the list of all objects (the first as the selection, the rest added).
fn pick_objects(s: &mut Session, at: &[usize]) {
    let list = all_objects(s);
    let first = &list[at[0]].0;
    s.sel = Selection { anchor: first.clone(), focus: Pos { off: first.off + wordcraft_doc::para::OBJ.len_utf8(), ..first.clone() } };
    s.also_selected = at[1..].iter().map(|i| list[*i].0.clone()).collect();
}

#[test]
fn group_refuses_more_than_the_child_cap() {
    let cap = wordcraft_doc::para::MAX_GROUP_CHILDREN;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one"})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    for _ in 0..=cap {
        s.run("insert.shape", &json!({"kind": "rectangle", "width": 10, "height": 10})).unwrap();
        s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 100})).unwrap();
        s.run("select.collapse", &json!({"end": true})).unwrap();
    }
    let n = all_objects(&s).len();
    assert_eq!(n, cap + 1);

    // Flat: every shape picked.
    pick_objects(&mut s, &(0..n).collect::<Vec<_>>());
    assert_eq!(picked_objects(&s).len(), n);
    let before = s.doc.clone();
    assert!(s.run("arrange.group", &json!({})).is_err());
    assert_eq!(s.doc, before);

    // Nested: a group of cap - 1 and a group of 2; grouping those two would hold cap + 1 members.
    pick_objects(&mut s, &(0..cap - 1).collect::<Vec<_>>());
    s.run("arrange.group", &json!({})).unwrap();
    let rest = all_objects(&s).len();
    assert_eq!(rest, 3);
    pick_objects(&mut s, &[1, 2]);
    s.run("arrange.group", &json!({})).unwrap();
    assert_eq!(all_objects(&s).len(), 2);
    pick_objects(&mut s, &[0, 1]);
    assert_eq!(picked_objects(&s).len(), 2);
    let before = s.doc.clone();
    assert!(s.run("arrange.group", &json!({})).is_err());
    assert_eq!(s.doc, before);
}

/// Page 1 as exported (`file.exportPng` at scale 1), its pixels.
fn page_pixels(s: &Session) -> Vec<u8> {
    let l = s.export_layout();
    wordcraft_render::render_page(&s.doc, &l.pages[0], 1.0, &Default::default()).pixels
}

/// How many pixels of two renders clearly differ (not just in antialiasing).
fn pixels_differing(a: &[u8], b: &[u8]) -> usize {
    assert_eq!(a.len(), b.len());
    a.chunks(4).zip(b.chunks(4)).filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 96)).count()
}

/// A rectangle at (100, 100) and an arrow at (250, 100), both 80 × 40, on a blank page; the
/// arrow turned `arrow_deg`.
fn rectangle_and_arrow(arrow_deg: f32) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 80, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"x": 100, "y": 100})).unwrap();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "arrow", "width": 80, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"x": 250, "y": 100})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": arrow_deg})).unwrap();
    s
}

fn select_both(s: &mut Session) {
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();
}

/// #441: grouping keeps a turned member's orientation, through save and reopen too.
#[test]
fn group_keeps_a_rotated_members_orientation() {
    for deg in [90.0, 0.0] {
        let mut s = rectangle_and_arrow(deg);
        let before = page_pixels(&s);
        select_both(&mut s);
        s.run("arrange.group", &json!({})).unwrap();
        let (_, g) = selected(&s).unwrap();
        let InlineObject::Group { children, float, .. } = &g else { panic!("a group: {g:?}") };
        assert_eq!(children.len(), 2, "both members stay shapes");
        assert!(children.iter().all(|c| matches!(c.obj, InlineObject::Shape { .. })));
        let rots: Vec<f32> = children.iter().filter_map(|c| c.obj.frame().map(|(_, _, f)| f.rot)).collect();
        assert_eq!(rots, vec![0.0, deg], "the rectangle unturned, the arrow keeps its turn");
        assert_eq!(float.rot, 0.0, "the group itself is unturned");
        assert!(pixels_differing(&before, &page_pixels(&s)) < 20, "{deg}°: grouping changes nothing on the page");
        // Saved and reopened, it looks the same.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        let reopened = Session::new(back);
        assert!(pixels_differing(&before, &page_pixels(&reopened)) < 20, "{deg}°: reopened");
        // Undo gives back the two objects.
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(all_objects(&s).len(), 2);
        assert!(pixels_differing(&before, &page_pixels(&s)) < 20);
    }
}

/// #442: Size resizes a selected group, its members scaled with it, as Move or Resize does.
#[test]
fn size_resizes_a_group() {
    let grouped = || {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("insert.shape", &json!({"kind": "rectangle", "width": 80, "height": 40})).unwrap();
        s.run("arrange.bounds", &json!({"x": 100, "y": 100})).unwrap();
        s.run("select.collapse", &json!({"end": true})).unwrap();
        s.run("insert.shape", &json!({"kind": "rectangle", "width": 80, "height": 40})).unwrap();
        s.run("arrange.bounds", &json!({"x": 250, "y": 100})).unwrap();
        s.run("select.addObject", &json!({"index": 0})).unwrap();
        s.run("arrange.group", &json!({})).unwrap();
        assert_eq!(s.run("arrange.selectionPane", &json!({})).unwrap()[0]["size"], json!([230.0, 40.0]));
        s
    };
    let mut sized = grouped();
    sized.run("picture.size", &json!({"width": 400, "height": 200})).unwrap();
    let list = sized.run("arrange.selectionPane", &json!({})).unwrap();
    assert_eq!((list.as_array().unwrap().len(), &list[0]["kind"], &list[0]["size"]), (1, &json!("group"), &json!([400.0, 200.0])));
    let mut moved = grouped();
    moved.run("arrange.bounds", &json!({"width": 400, "height": 200})).unwrap();
    let (_, a) = selected(&sized).unwrap();
    let (_, b) = selected(&moved).unwrap();
    assert_eq!(a, b, "the same group, members and all, as Move or Resize makes");
    let InlineObject::Group { children, .. } = &a else { panic!() };
    assert_eq!(children.len(), 2);
    let members: Vec<[f32; 4]> = a.group_rects(0.0, 0.0, 400.0, 200.0).into_iter().map(|(r, _)| r).collect();
    assert!(near(members[1], [400.0 * 150.0 / 230.0, 0.0, 400.0 * 80.0 / 230.0, 200.0]), "scaled with the group: {members:?}");
}

/// #443: ungrouping a turned group keeps its members where, and as turned as, it showed them.
#[test]
fn ungroup_keeps_a_rotated_groups_arrangement() {
    for turn in [true, false] {
        let mut s = rectangle_and_arrow(0.0);
        select_both(&mut s);
        s.run("arrange.group", &json!({})).unwrap();
        if turn {
            s.run("arrange.rotation", &json!({"degrees": 90})).unwrap();
        }
        let before = page_pixels(&s);
        s.run("arrange.ungroup", &json!({})).unwrap();
        let list = all_objects(&s);
        assert_eq!(list.len(), 2, "two separate objects");
        let want = if turn { 90.0 } else { 0.0 };
        assert!(list.iter().all(|(_, o)| o.frame().is_some_and(|(_, _, f)| f.rot == want)));
        assert!(pixels_differing(&before, &page_pixels(&s)) < 20, "turned {turn}: ungrouping changes nothing on the page");
        if turn {
            // The rectangle is above the arrow now, as the turned group showed it.
            let r: Vec<[f32; 4]> = list.iter().map(|(p, _)| rect_of(&mut s, p)).collect();
            assert!((r[0][0] - r[1][0]).abs() < 0.5 && r[0][1] < r[1][1], "{r:?}");
        }
        s.run("edit.undo", &json!({})).unwrap();
        assert!(matches!(all_objects(&s).as_slice(), [(_, InlineObject::Group { .. })]));
        assert_eq!(pixels_differing(&before, &page_pixels(&s)), 0);
    }
}

#[test]
fn picture_alt_and_crop_round_trip() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.altText", &json!({"text": "A red box"})).unwrap();
    s.run("picture.crop", &json!({"left": 0.1, "top": 0.2, "right": 0.05, "bottom": 0.0})).unwrap();
    let (_, o) = selected(&s).unwrap();
    let InlineObject::Image { alt, crop, .. } = o else { panic!("expected image") };
    assert_eq!(alt, "A red box");
    assert_eq!(crop, [0.1, 0.2, 0.05, 0.0]);
}

/// #2573: Size from the original. `original` alone gives the picture back its original size
/// (its pixels at 96 ppi, less what is cropped) and `scale` is a percentage of it; Compress
/// Pictures doesn't change what the original is. Only a picture has one.
#[test]
fn picture_size_counts_from_the_original() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(40, 20));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    let size = |s: &Session| obj_size(&selected(s).unwrap().1);
    assert_eq!(size(&s), (30.0, 15.0), "40×20 px at 96 ppi");
    s.run("picture.size", &json!({"width": 300.0, "height": 100.0, "lockAspect": false})).unwrap();
    s.run("picture.compress", &json!({"maxPixels": 32})).unwrap();
    let Some((_, InlineObject::Image { media, .. })) = selected(&s) else { panic!("a picture") };
    assert_eq!(wordcraft_render::image_size(&s.doc.media[&media]), Some((32, 16)), "compressed");
    assert_eq!(original_size(&s, &media), Some(OriginalSize { w: 30.0, h: 15.0, pixels: Some((40, 20)) }));
    s.run("picture.size", &json!({"original": true})).unwrap();
    assert_eq!(size(&s), (30.0, 15.0));
    s.run("picture.size", &json!({"original": true, "scale": 250})).unwrap();
    assert_eq!(size(&s), (75.0, 37.5));
    // Half the width cropped away: half the original width is left.
    s.run("picture.crop", &json!({"left": 0.25, "right": 0.25})).unwrap();
    s.run("picture.size", &json!({"original": true})).unwrap();
    assert_eq!(size(&s), (15.0, 15.0));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(size(&s), (75.0, 37.5), "one undo step");
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    assert!(s.run("picture.size", &json!({"original": true})).is_err(), "a shape has no original size");
}

/// #2573: a size past 4000 pt (or under 1 pt) that keeps the proportions scales as a whole
/// instead of flattening against the limit; both sides given are clamped each on its own.
#[test]
fn picture_size_past_the_limit_keeps_the_proportions() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(40, 20));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    let size = |s: &Session| obj_size(&selected(s).unwrap().1);
    s.run("picture.size", &json!({"width": 9000.0})).unwrap();
    assert_eq!(size(&s), (4000.0, 2000.0));
    s.run("picture.size", &json!({"scale": 1000})).unwrap();
    assert_eq!(size(&s), (4000.0, 2000.0));
    s.run("picture.size", &json!({"width": 9000.0, "height": 10.0})).unwrap();
    assert_eq!(size(&s), (4000.0, 10.0));
    s.run("picture.size", &json!({"height": 30.0, "lockAspect": false})).unwrap();
    assert_eq!(size(&s), (4000.0, 30.0));
    // Below 1 pt as well: a 1% scale of 50×200 pt is 1×4 pt, not 1×2.
    s.run("picture.size", &json!({"width": 50.0, "height": 200.0})).unwrap();
    s.run("picture.size", &json!({"scale": 1})).unwrap();
    assert_eq!(size(&s), (1.0, 4.0));
    // Too long and thin for one factor: side by side. NaN and infinity stay in range.
    assert_eq!(fit_size(0.5, 5000.0, true), (1.0, 4000.0));
    assert_eq!(fit_size(f32::NAN, 10.0, true), (1.0, 10.0));
    assert_eq!(fit_size(f32::INFINITY, 10.0, true), (4000.0, 10.0));
    // Hostile values never leave the 1–4000 pt range.
    for v in [json!({"scale": -50}), json!({"width": -1.0}), json!({"original": "yes", "scale": 1e30}), json!({"height": 1e30})] {
        s.run("picture.size", &v).unwrap();
        let (w, h) = size(&s);
        assert!((1.0..=4000.0).contains(&w) && (1.0..=4000.0).contains(&h), "{v}: {w}×{h}");
    }
}

/// A side the call leaves as it was keeps its size, even outside 1–4000 pt: a straight line's 0
/// stays 0 when only its length is typed. Sides set in proportion (the original, or a size whose
/// sides both have a length) fit the limits together; any other side the call sets, on its own.
#[test]
fn picture_size_keeps_the_side_it_leaves() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "straightConnector", "width": 100.0, "height": 0.0})).unwrap();
    let size = |s: &Session| obj_size(&selected(s).unwrap().1);
    // A side a scale sets on its own: 0 has no length to scale.
    let scaled = |x: f32, k: f32| if x == 0.0 { 0.0 } else { (x * k).clamp(1.0, 4000.0) };
    // Sizes with both sides follow each other: they fit 1–4000 pt by the one factor nearest 1, worked out by hand
    // for the calls `width` locked, `height` locked, `scale` 50 and `scale` 200 with a width (in that order).
    let states = [
        ((100.0, 0.0), None),
        ((0.0, 100.0), None),
        ((5000.0, 0.0), None),
        ((0.0, 5000.0), None),
        ((100.0, 0.5), Some([(200.0, 1.0), (4000.0, 20.0), (200.0, 1.0), (200.0, 1.0)])),
        ((5000.0, 50.0), Some([(200.0, 2.0), (4000.0, 40.0), (2500.0, 25.0), (200.0, 2.0)])),
        ((100.0, 50.0), Some([(200.0, 100.0), (400.0, 200.0), (50.0, 25.0), (200.0, 100.0)])),
    ];
    for ((w0, h0), together) in states {
        let follow = |i: usize, alone: (f32, f32)| together.map_or(alone, |t: [(f32, f32); 4]| t[i]);
        let cases = [
            (json!({"width": 200.0, "lockAspect": false}), (200.0, h0)),
            (json!({"height": 200.0, "lockAspect": false}), (w0, 200.0)),
            (json!({"width": 200.0}), follow(0, (200.0, h0))),
            (json!({"height": 200.0}), follow(1, (w0, 200.0))),
            (json!({"scale": 50}), follow(2, (scaled(w0, 0.5), scaled(h0, 0.5)))),
            (json!({"scale": 200, "width": 200.0}), follow(3, (200.0, scaled(h0, 2.0)))),
            (json!({"scale": 100}), (w0, h0)),
            (json!({}), (w0, h0)),
            // The Size dialog: both sides sent, the height as it was.
            (json!({"width": 200.0, "height": h0, "lockAspect": false}), (200.0, h0)),
            (json!({"width": 200.0, "height": 300.0}), (200.0, 300.0)),
        ];
        for (v, (ew, eh)) in cases {
            with_obj(&mut s, |o| o.set_size(w0, h0)).unwrap();
            s.run("picture.size", &v).unwrap();
            let (w, h) = size(&s);
            assert!((w - ew).abs() < 1e-3 && (h - eh).abs() < 1e-3, "{w0}×{h0} {v}: {w}×{h}, not {ew}×{eh}");
        }
    }
    // Both sides of a picture's original size fit together, whatever size it had, even when the
    // height comes out as it was: 4050×1012.5 pt is 4000×1000, not 4000×1012.5.
    let data = super::super::insert::base64_encode(&png(400, 100));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    for (w0, h0) in [(3000.0, 1012.5), (4050.0, 0.0), (100.0, 100.0)] {
        with_obj(&mut s, |o| o.set_size(w0, h0)).unwrap();
        s.run("picture.size", &json!({"original": true, "scale": 1350})).unwrap();
        let (w, h) = size(&s);
        assert!((w - 4000.0).abs() < 0.01 && (h - 1000.0).abs() < 0.01, "{w0}×{h0}: {w}×{h}");
    }
    // A height the original sets is set, though it is the one the picture had: 300×75 pt at
    // 5400 % is 16200×4050, so with a width of 200 the height fits to 4000.
    with_obj(&mut s, |o| o.set_size(100.0, 4050.0)).unwrap();
    s.run("picture.size", &json!({"original": true, "scale": 5400, "width": 200.0, "lockAspect": false})).unwrap();
    assert_eq!(size(&s), (200.0, 4000.0));
}

/// A crop handle drop: `picture.crop` with the new size is one edit, one undo step.
#[test]
fn picture_crop_with_size_is_one_undo_step() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 200.0, "height": 100.0, "lockAspect": false})).unwrap();
    let image = |s: &Session| match selected(s) {
        Some((_, InlineObject::Image { w, h, crop, .. })) => (w, h, crop),
        other => panic!("expected image, got {other:?}"),
    };
    s.run("picture.crop", &json!({"left": 0.25, "top": 0.0, "right": 0.0, "bottom": 0.1, "width": 150.0, "height": 90.0})).unwrap();
    assert_eq!(image(&s), (150.0, 90.0, [0.25, 0.0, 0.0, 0.1]));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(image(&s), (200.0, 100.0, [0.0; 4]));
    // Clamps: each side at most 0.95; hostile sizes are ignored or clamped, never applied raw.
    s.run("picture.crop", &json!({"left": 9.0, "right": -3.0, "width": "x", "height": -5.0})).unwrap();
    let (w, h, crop) = image(&s);
    assert_eq!(crop, [0.95, 0.0, 0.0, 0.0]);
    assert_eq!(w, 200.0);
    assert!(h >= 1.0, "{h}");
}

/// #3135: a picture can be cropped to any part of itself, not just its middle. A side goes to
/// 0.95 (5% stays, as the renderer draws), and the two sides of an axis keep their 5%.
#[test]
fn a_picture_can_be_cropped_to_any_part_of_itself() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 200.0, "height": 100.0, "lockAspect": false})).unwrap();
    let crop = |s: &Session| match selected(s) {
        Some((_, InlineObject::Image { crop, .. })) => crop,
        other => panic!("expected image, got {other:?}"),
    };
    let left = |s: &Session| {
        let (_, o) = selected(s).unwrap();
        super::cropped_original_size(s, &o).unwrap().0
    };
    // 90% off the left keeps the rightmost tenth: the side is not held at 45%.
    s.run("picture.crop", &json!({"left": 0.9})).unwrap();
    assert_eq!(crop(&s), [0.9, 0.0, 0.0, 0.0]);
    assert!((left(&s) - 1.5).abs() < 1e-3, "a tenth of the 15 pt original: {}", left(&s));
    // With the left at 0.9 the right can take only 5% more, and what the crop leaves of the
    // original follows the crop down to that 5%.
    s.run("picture.crop", &json!({"left": 0.9, "right": 0.9})).unwrap();
    let c = crop(&s);
    assert!((c[0] - 0.9).abs() < 1e-6 && (c[2] - 0.05).abs() < 1e-5 && c[1] == 0.0 && c[3] == 0.0, "{c:?}");
    assert!((left(&s) - 0.75).abs() < 1e-3, "5% of the 15 pt original: {}", left(&s));
    // A single side past the cap stops at 0.95.
    s.run("picture.crop", &json!({"right": 4.0})).unwrap();
    assert_eq!(crop(&s), [0.0, 0.0, 0.95, 0.0]);
}

/// Cropping a floating picture's left or top with its new size keeps the visible part where
/// it is on the page: the frame moves by the trimmed amount, in the same undo step.
#[test]
fn cropping_a_floating_picture_keeps_the_visible_part_in_place() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 200.0, "height": 100.0, "lockAspect": false})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    let at = |s: &Session| match selected(s) {
        Some((_, InlineObject::Image { float, .. })) => (float.x, float.y),
        other => panic!("expected image, got {other:?}"),
    };
    let (x0, y0) = at(&s);
    s.run("picture.crop", &json!({"left": 0.25, "top": 0.1, "width": 150.0, "height": 90.0})).unwrap();
    let (x1, y1) = at(&s);
    assert!((x1 - (x0 + 50.0)).abs() < 1e-3 && (y1 - (y0 + 10.0)).abs() < 1e-3, "{x0},{y0} -> {x1},{y1}");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(at(&s), (x0, y0));
}

/// Flipped left to right, the source's right edge is on the page's left: cropping it moves
/// the frame; cropping the source's left (now on the right) doesn't.
#[test]
fn cropping_a_flipped_floating_picture_moves_it_by_the_side_on_its_left() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 200.0, "height": 100.0, "lockAspect": false})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": 0.0, "flipH": true, "flipV": true})).unwrap();
    let at = |s: &Session| match selected(s) {
        Some((_, InlineObject::Image { float, .. })) => (float.x, float.y),
        other => panic!("expected image, got {other:?}"),
    };
    let (x0, y0) = at(&s);
    s.run("picture.crop", &json!({"right": 0.25, "bottom": 0.1, "width": 150.0, "height": 90.0})).unwrap();
    let (x1, y1) = at(&s);
    assert!((x1 - (x0 + 50.0)).abs() < 1e-3 && (y1 - (y0 + 10.0)).abs() < 1e-3, "{x0},{y0} -> {x1},{y1}");
    s.run("picture.crop", &json!({"left": 0.25, "right": 0.25, "bottom": 0.1, "width": 100.0, "height": 90.0})).unwrap();
    assert!((at(&s).0 - x1).abs() < 1e-3, "the source's left is on the right: no move");
}

/// A header picture resizes and drags like a body one: the move stays in the header story
/// and lands where dropped; the header hit test finds it.
#[test]
fn header_pictures_can_be_resized_and_dragged() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.editHeader", &json!({})).unwrap();
    let story = s.sel.focus.story;
    assert!(matches!(story, StoryRef::Part(_)), "editing the header, got {story:?}");
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    let (pos, _) = selected(&s).expect("a new header picture is selected");
    assert_eq!(pos.story, story);
    s.run("arrange.bounds", &json!({"width": 160, "height": 90})).unwrap();
    let r = s.run("arrange.bounds", &json!({"page": 0, "x": 200, "y": 60})).unwrap();
    assert_eq!(r["object"]["float"]["wrap"], "square");
    let o = s.layout().object(&selected(&s).unwrap().0, 0).expect("laid out");
    assert_eq!(o.story, story);
    assert!((o.rect.x - 200.0).abs() < 1.0 && (o.rect.y - 60.0).abs() < 1.0, "{:?}", o.rect);
    let hit = s.layout().object_at_in(o.page, o.rect.x + 5.0, o.rect.y + 5.0, 4.0, story).expect("header hit");
    assert_eq!(hit.pos(), o.pos());
    s.run("arrange.nudge", &json!({"dx": 6, "dy": 4})).unwrap();
    let n = s.layout().object(&selected(&s).unwrap().0, 0).expect("laid out");
    assert!((n.rect.x - 206.0).abs() < 1.0 && (n.rect.y - 64.0).abs() < 1.0, "{:?}", n.rect);
    s.run("edit.undo", &json!({})).unwrap();
    let u = s.layout().object(&selected(&s).unwrap().0, 0).expect("laid out");
    assert!((u.rect.x - 200.0).abs() < 1.0 && (u.rect.y - 60.0).abs() < 1.0, "{:?}", u.rect);
    let float = selected(&s).unwrap().1.frame().unwrap().2.clone();
    assert_eq!((float.h_rel, float.v_rel), (wordcraft_doc::para::Anchor::Page, wordcraft_doc::para::Anchor::Page));
    assert_eq!((float.x, float.y), (200.0, 60.0));
}

/// #5812: arrange.bounds on a header picture (or after moveWithText false) keeps page anchoring
/// and exports a page-anchored frame in .odt with coordinates relative to the page.
#[test]
fn arrange_bounds_on_header_picture_writes_page_anchored_odt_frame() {
    use wordcraft_doc::para::Anchor;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.editHeader", &json!({})).unwrap();
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.run("arrange.bounds", &json!({"x": 0.0, "y": 0.0, "page": 0})).unwrap();
    let float = selected(&s).unwrap().1.frame().unwrap().2.clone();
    assert_eq!((float.h_rel, float.v_rel), (Anchor::Page, Anchor::Page));
    assert_eq!((float.x, float.y), (0.0, 0.0));

    let _z_bytes = wordcraft_formats::odt::export(&s.doc).unwrap();
    let mut z = craft_zip::Archive::open(&_z_bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let styles = String::from_utf8(z.read("styles.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(styles.contains(r#"text:anchor-type="page""#), "frame should be page-anchored: {styles}");
    assert!(styles.contains(r#"svg:x="0pt""#) && styles.contains(r#"svg:y="0pt""#), "offsets should be 0pt: {styles}");
    assert!(!styles.contains(r#"text:anchor-type="paragraph""#), "frame should not be paragraph-anchored: {styles}");

    // Also test after arrange.moveWithText false
    s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
    s.run("arrange.bounds", &json!({"x": 10.0, "y": 20.0, "page": 0})).unwrap();
    let float = selected(&s).unwrap().1.frame().unwrap().2.clone();
    assert_eq!((float.h_rel, float.v_rel), (Anchor::Page, Anchor::Page));
    assert_eq!((float.x, float.y), (10.0, 20.0));

    let _z_bytes = wordcraft_formats::odt::export(&s.doc).unwrap();
    let mut z = craft_zip::Archive::open(&_z_bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let styles = String::from_utf8(z.read("styles.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(styles.contains(r#"text:anchor-type="page""#), "{styles}");
    assert!(styles.contains(r#"svg:x="10pt""#) && styles.contains(r#"svg:y="20pt""#), "{styles}");
}

/// A body picture set to stay on the page (`moveWithText` off) is still placed by its paragraph
/// once moved: the move is the placement, and the file keeps no page number to put it back
/// (#5705). Header and footer pictures stay page-anchored (see above).
#[test]
fn a_moved_body_picture_is_placed_by_its_paragraph_even_when_fixed_to_the_page() {
    use wordcraft_doc::para::Anchor;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "First line of paragraph.\n"})).unwrap();
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    // Default body float moves with text
    let (_pos, obj) = selected(&s).unwrap();
    let float = obj.frame().unwrap().2;
    assert_eq!((float.h_rel, float.v_rel), (Anchor::Column, Anchor::Column));

    // Turn off moveWithText: fixed on the page until it is moved.
    s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
    let (_, obj) = selected(&s).unwrap();
    let float = obj.frame().unwrap().2;
    assert_eq!((float.h_rel, float.v_rel), (Anchor::Column, Anchor::Page));

    s.run("arrange.bounds", &json!({"page": 0, "x": 50.0, "y": 80.0})).unwrap();
    let (pos, obj) = selected(&s).unwrap();
    let float = obj.frame().unwrap().2;
    assert_eq!((float.h_rel, float.v_rel), (Anchor::Column, Anchor::Paragraph));
    assert_eq!(float.page, 0);
    let hit = s.layout().object(&pos, 0).expect("laid out");
    assert!((hit.rect.x - 50.0).abs() < 1.0 && (hit.rect.y - 80.0).abs() < 1.0, "dropped: {:?}", hit.rect);

    let _z_bytes = wordcraft_formats::odt::export(&s.doc).unwrap();
    let mut z = craft_zip::Archive::open(&_z_bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let content = String::from_utf8(z.read("content.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(content.contains(r#"text:anchor-type="paragraph""#), "body picture should export with paragraph anchor: {content}");
    assert!(!content.contains("anchor-page-number"), "{content}");
}

/// Changing `moveWithText` on an object with `h_align` set preserves its horizontal
/// anchor relation and layout position without displacement.
#[test]
fn move_with_text_preserves_horizontal_position_when_h_align_set() {
    use wordcraft_doc::para::{Anchor, FloatAlign};
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "First body paragraph with some text.\n"})).unwrap();
    let data = super::super::insert::base64_encode(&png(20, 10));
    s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();

    // Set horizontal alignment to End (right)
    let (pos, _) = selected(&s).unwrap();
    super::select::edit_float(&mut s, &pos, |f| {
        f.h_align = Some(FloatAlign::End);
        f.h_rel = Anchor::Margin;
    })
    .unwrap();
    s.touch();

    let hit_before = s.layout().object(&pos, 0).unwrap();
    let x_before = hit_before.rect.x;

    // Toggle moveWithText false
    s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
    let (pos, obj) = selected(&s).unwrap();
    let float = obj.frame().unwrap().2;
    assert_eq!(float.v_rel, Anchor::Page);
    assert_eq!(float.h_align, Some(FloatAlign::End));
    assert_eq!(float.h_rel, Anchor::Margin);
    s.touch();
    let hit_after = s.layout().object(&pos, 0).unwrap();
    assert!((hit_after.rect.x - x_before).abs() < 0.01, "{:?} vs {:?}", hit_after.rect.x, x_before);

    // Toggle moveWithText true
    s.run("arrange.moveWithText", &json!({"value": true})).unwrap();
    let (pos, obj) = selected(&s).unwrap();
    let float = obj.frame().unwrap().2;
    assert_eq!(float.v_rel, Anchor::Paragraph);
    assert_eq!(float.h_align, Some(FloatAlign::End));
    assert_eq!(float.h_rel, Anchor::Margin);
    s.touch();
    let hit_after2 = s.layout().object(&pos, 0).unwrap();
    assert!((hit_after2.rect.x - x_before).abs() < 0.01, "{:?} vs {:?}", hit_after2.rect.x, x_before);
}

/// Toggling `moveWithText` preserves horizontal anchor relations (`Margin`, `RightMargin`,
/// `Character`, `Column`, `Page`) and offset when the object has no horizontal alignment.
#[test]
fn move_with_text_preserves_horizontal_anchor_relations_without_alignment() {
    use wordcraft_doc::para::Anchor;
    for rel in [Anchor::Margin, Anchor::RightMargin, Anchor::Character, Anchor::Column, Anchor::Page] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "A line of body text.\n"})).unwrap();
        let data = super::super::insert::base64_encode(&png(20, 10));
        s.run("insert.picture", &json!({"data": data, "width": 100})).unwrap();
        s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();

        let (pos, _) = selected(&s).unwrap();
        super::select::edit_float(&mut s, &pos, |f| {
            f.h_align = None;
            f.h_rel = rel;
            f.x = 35.0;
        })
        .unwrap();
        s.touch();

        // Toggle moveWithText false
        s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
        let (_, obj) = selected(&s).unwrap();
        let float = obj.frame().unwrap().2;
        assert_eq!(float.v_rel, Anchor::Page, "expected Page v_rel for {rel:?}");
        assert_eq!(float.h_rel, rel, "expected {rel:?} preserved on moveWithText false");
        assert!((float.x - 35.0).abs() < 0.01, "expected x preserved on moveWithText false");

        // Toggle moveWithText true
        s.run("arrange.moveWithText", &json!({"value": true})).unwrap();
        let (_, obj) = selected(&s).unwrap();
        let float = obj.frame().unwrap().2;
        assert_eq!(float.v_rel, Anchor::Paragraph, "expected Paragraph v_rel for {rel:?}");
        assert_eq!(float.h_rel, rel, "expected {rel:?} preserved on moveWithText true");
        assert!((float.x - 35.0).abs() < 0.01, "expected x preserved on moveWithText true");
    }
}

/// Shape Format › Text (#369): direction and alignment on the box the caret is in, then
/// Create Link to an empty box and Break Link, each one undo step.
#[test]
fn text_direction_alignment_and_links() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.textBox", &json!({"text": "Some text that flows on"})).unwrap();
    let a = text_box_target(&s).unwrap().1;
    s.run("shape.textDirection", &json!({"dir": "vert270"})).unwrap();
    s.run("shape.alignText", &json!({"anchor": "ctr"})).unwrap();
    let body = |s: &Session, id: u32| s.doc.parts.get(&id).unwrap().body;
    assert_eq!((body(&s, a).vert, body(&s, a).anchor), (TextVert::Vert270, VAlign::Center));
    assert!(s.run("shape.textDirection", &json!({"dir": "sideways"})).is_err());
    assert_eq!(body(&s, a).vert, TextVert::Vert270, "a bad value changes nothing");

    // A second, empty box after the first; link the first to it by its pane index.
    s.run("caret.set", &json!({"pos": Pos::body(0, 3)})).unwrap();
    s.run("insert.textBox", &json!({})).unwrap();
    let b = text_box_target(&s).unwrap().1;
    s.run("select.objects", &json!({"index": 0})).unwrap();
    assert_eq!(text_box_target(&s).map(|t| t.1), Some(a));
    s.run("shape.link", &json!({"target": 1})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);
    assert!(can_link(&s).is_some(), "linked once: Break Link first");
    // The second box shows the first one's story.
    let l = s.layout();
    assert_eq!(l.pages[0].items.iter().filter(|it| matches!(it, wordcraft_layout::Placed::Object { text_box: Some(t), .. } if *t == a)).count(), 2);
    // Linking back to the start, or to a box with text, is refused.
    s.run("select.objects", &json!({"index": 1})).unwrap();
    assert!(s.run("shape.link", &json!({"target": 0})).is_err());
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("shape.breakLink", &json!({})).unwrap();
    assert!(s.doc.text_box_chains().is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc.text_box_chains().is_empty());
}

/// #10051: cutting the paragraph holding a linked box's anchor and pasting it elsewhere keeps
/// the link, so the overflow shows in the second box again; a copy pasted stands alone, and
/// undo puts each step back.
#[test]
fn cut_and_pasted_linked_text_box_keeps_its_link() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Para one here.\nPara two here.\nEnd."));
    s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    s.run("insert.textBox", &json!({"text": "Some text that flows on"})).unwrap();
    let a = text_box_target(&s).unwrap().1;
    s.run("caret.set", &json!({"pos": Pos::body(1, 0)})).unwrap();
    s.run("insert.textBox", &json!({})).unwrap();
    let b = text_box_target(&s).unwrap().1;
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("shape.link", &json!({"target": 1})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);
    let shown_in_two = |s: &mut Session, id: u32| {
        let l = s.layout();
        l.pages
            .iter()
            .flat_map(|p| &p.items)
            .filter(|it| matches!(it, wordcraft_layout::Placed::Object { text_box: Some(t), .. } if *t == id))
            .count()
            == 2
    };
    assert!(shown_in_two(&mut s, a));

    // A copy of the paragraph pasted at the end: a second, unlinked box.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
    s.run("edit.copy", &json!({})).unwrap();
    s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);
    assert_eq!(s.doc.parts.values().filter(|p| p.body.next == Some(b)).count(), 1, "the copy stands alone");
    s.run("edit.undo", &json!({})).unwrap();

    // Cut and pasted at the end: the moved box links on to B, and B shows its overflow.
    s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
    s.run("edit.cut", &json!({})).unwrap();
    assert!(s.doc.text_box_chains().is_empty());
    s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    let chains = s.doc.text_box_chains();
    let [chain] = &chains[..] else { panic!("one chain after the paste: {chains:?}") };
    assert_eq!((chain.len(), chain.last()), (2, Some(&b)));
    assert_eq!(s.doc.plain_text(StoryRef::Part(chain[0])), "Some text that flows on");
    assert!(shown_in_two(&mut s, chain[0]), "B shows the moved box's story");

    // Undo the paste, then the cut: the document is as it was, linked.
    s.run("edit.undo", &json!({})).unwrap();
    assert!(s.doc.text_box_chains().is_empty());
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);
}

/// #10051 review: with Track Changes on, the cut leaves the box's anchor in the text as a
/// tracked deletion. The pasted box takes over the link, so accepting all keeps the chain;
/// rejecting all keeps the original's.
#[test]
fn tracked_cut_and_pasted_linked_text_box_keeps_its_link() {
    let setup = || {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Para one here.\nPara two here.\nEnd."));
        s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
        s.run("insert.textBox", &json!({"text": "Some text that flows on"})).unwrap();
        s.run("caret.set", &json!({"pos": Pos::body(1, 0)})).unwrap();
        s.run("insert.textBox", &json!({})).unwrap();
        let b = text_box_target(&s).unwrap().1;
        s.run("select.objects", &json!({"index": 0})).unwrap();
        s.run("shape.link", &json!({"target": 1})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 0, "off": 0}, "focus": {"block": 1, "off": 0}})).unwrap();
        s.run("edit.cut", &json!({})).unwrap();
        s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        (s, b)
    };
    let (mut s, b) = setup();
    s.run("review.acceptAll", &json!({})).unwrap();
    let chains = s.doc.text_box_chains();
    let [chain] = &chains[..] else { panic!("one chain after accepting: {chains:?}") };
    assert_eq!(chain.last(), Some(&b));
    assert_eq!(s.doc.plain_text(StoryRef::Part(chain[0])), "Some text that flows on");

    let (mut s, b) = setup();
    s.run("review.rejectAll", &json!({})).unwrap();
    let chains = s.doc.text_box_chains();
    let [chain] = &chains[..] else { panic!("one chain after rejecting: {chains:?}") };
    assert_eq!(chain.last(), Some(&b));
    assert_eq!(s.doc.parts.values().filter(|p| p.body.next == Some(b)).count(), 1);
}

/// #10051 review: a column selection's cut builds its own fragment from the rows; the box it
/// takes still links on to the unchanged B when pasted back.
#[test]
fn column_cut_linked_text_box_keeps_its_link() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Para one here.\nPara two here.\nEnd."));
    s.run("caret.set", &json!({"pos": Pos::body(0, 0)})).unwrap();
    s.run("insert.textBox", &json!({"text": "Some text that flows on"})).unwrap();
    let a = text_box_target(&s).unwrap().1;
    s.run("caret.set", &json!({"pos": Pos::body(2, 0)})).unwrap();
    s.run("insert.textBox", &json!({})).unwrap();
    let b = text_box_target(&s).unwrap().1;
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("shape.link", &json!({"target": 1})).unwrap();
    assert_eq!(s.doc.text_box_chains(), vec![vec![a, b]]);

    s.run("select.column", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 14)})).unwrap();
    let clip = s.run("edit.cut", &json!({})).unwrap();
    assert!(!s.doc.shown_text_boxes().contains(&a), "the cut took A's anchor");
    s.run("caret.set", &json!({"pos": s.doc.end_of(StoryRef::Body)})).unwrap();
    // Paste what the cut put on the system clipboard, as the app does.
    s.run("edit.paste", &clip).unwrap();
    let chains = s.doc.text_box_chains();
    let [chain] = &chains[..] else { panic!("one chain after the paste: {chains:?}") };
    assert_eq!(chain.last(), Some(&b));
    assert_eq!(s.doc.plain_text(StoryRef::Part(chain[0])), "Some text that flows on");
}

#[test]
fn shape_alt_text_and_decorative_are_one_undo_step_each() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
    s.run("object.altText", &json!({"text": "A green circle", "title": "Logo"})).unwrap();
    let (_, o) = selected(&s).unwrap();
    assert_eq!((o.alt_text(), o.frame().map(|f| f.2.alt.title.as_str()), o.is_decorative()), ("A green circle", Some("Logo"), false));
    s.run("object.altText", &json!({"decorative": true})).unwrap();
    assert!(selected(&s).unwrap().1.is_decorative());
    s.run("edit.undo", &json!({})).unwrap();
    let (_, o) = selected(&s).unwrap();
    assert!(!o.is_decorative() && o.alt_text() == "A green circle");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(selected(&s).unwrap().1.alt_text(), "");
    // Hostile input is capped, and nothing to set is an error.
    s.run("object.altText", &json!({"text": "x".repeat(50_000)})).unwrap();
    assert_eq!(selected(&s).unwrap().1.alt_text().len(), wordcraft_doc::para::MAX_ALT_TEXT);
    assert!(s.run("object.altText", &json!({})).is_err());
    // A picture-only alias stays a picture-only alias.
    assert!(s.run("picture.altText", &json!({"text": "no"})).is_err());
}

#[test]
fn table_alt_text_sets_title_and_description() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
    s.run("table.altText", &json!({"title": "Prices", "text": "Prices by year"})).unwrap();
    let t = s.doc.body.iter().find_map(|b| if let wordcraft_doc::Block::Table(t) = &**b { Some(t.clone()) } else { None }).unwrap();
    assert_eq!((t.props.caption.as_deref(), t.props.description.as_deref()), (Some("Prices"), Some("Prices by year")));
    s.run("table.altText", &json!({"text": ""})).unwrap();
    let t = s.doc.body.iter().find_map(|b| if let wordcraft_doc::Block::Table(t) = &**b { Some(t.clone()) } else { None }).unwrap();
    assert_eq!((t.props.caption.as_deref(), t.props.description.as_deref()), (Some("Prices"), None));
}

/// The lines of `page` beside `r` vertically (top above its bottom, bottom below its top).
fn lines_beside(s: &mut Session, page: usize, r: wordcraft_geom::Rect) -> Vec<(f32, f32, f32)> {
    let layout = s.layout();
    wordcraft_layout::hit::page_lines(&layout.pages[page], StoryRef::Body)
        .iter()
        .filter(|l| l.top < r.bottom() - 0.5 && l.bottom > r.y + 0.5)
        .map(|l| (l.top, l.left, l.right))
        .collect()
}

/// #884: a Square-wrapped shape dragged across a two-column page: the text in whichever
/// column it lands in wraps around it there, and its old place closes up.
#[test]
fn dragged_square_shape_wraps_text_in_its_new_column() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    for i in 0..40 {
        if i > 0 {
            s.run("text.newParagraph", &json!({})).unwrap();
        }
        s.run("text.insert", &json!({"text": format!("Paragraph {i} has words enough to run over two or three lines of a narrow column.")})).unwrap();
    }
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("arrange.bounds", &json!({"width": 80, "height": 60})).unwrap();
    let cols: Vec<(f32, f32)> = {
        let layout = s.layout();
        let mut v: Vec<(f32, f32)> = wordcraft_layout::hit::page_lines(&layout.pages[0], StoryRef::Body).iter().map(|l| (l.left, l.right)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v.dedup_by(|a, b| (a.0 - b.0).abs() < 1.0);
        v
    };
    assert_eq!(cols.len(), 2, "two columns: {cols:?}");
    let mid = |c: (f32, f32)| (c.0 + c.1) / 2.0 - 40.0;
    let wrapped = |s: &mut Session, r: wordcraft_geom::Rect| {
        let beside = lines_beside(s, 0, r);
        assert!(!beside.is_empty(), "text beside {r:?}");
        for (top, left, right) in beside {
            assert!(right <= r.x + 0.5 || left >= r.right() - 0.5, "line at {top} ({left}..{right}) runs into {r:?}");
        }
    };
    let full = |s: &mut Session, r: wordcraft_geom::Rect, c: (f32, f32)| {
        for (top, left, right) in lines_beside(s, 0, r) {
            if left < c.1 && right > c.0 {
                assert!((left - c.0).abs() < 0.5 && (right - c.1).abs() < 0.5, "line at {top} ({left}..{right}) still kept clear in {c:?}");
            }
        }
    };
    // Into the second column, then back into the first, then again to the second, lower.
    for (col, y, from) in [(1, 300.0, None), (0, 200.0, Some(1)), (1, 400.0, Some(0))] {
        let old = object_area(&mut s).rect;
        s.run("arrange.bounds", &json!({"page": 0, "x": mid(cols[col]), "y": y})).unwrap();
        let o = object_area(&mut s);
        assert_eq!((o.page, o.rect.x, o.rect.y), (0, mid(cols[col]), y), "dropped where asked");
        wrapped(&mut s, o.rect);
        if let Some(c) = from {
            full(&mut s, old, cols[c]);
        }
    }
}

/// Two columns of `n` paragraphs.
fn two_column_doc(n: usize) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"count": 2})).unwrap();
    for i in 0..n {
        if i > 0 {
            s.run("text.newParagraph", &json!({})).unwrap();
        }
        let text = format!("Paragraph {i} has words enough to run over several lines of a narrow column, and then some more words. ");
        s.run("text.insert", &json!({"text": text.repeat(3)})).unwrap();
    }
    s
}

/// The page's columns (left, right) from its section's geometry.
fn page_columns(s: &mut Session, page: usize) -> Vec<(f32, f32)> {
    let layout = s.layout();
    let pg = &layout.pages[page];
    let boxes = s.doc.sections()[pg.section].1.column_boxes();
    boxes.iter().map(|(x, w)| (pg.body.x + x, pg.body.x + x + w)).collect()
}

/// #884 review: mirrored indents shift some paragraphs on even pages; that shift isn't taken
/// for a column of its own, so the drop anchors to the paragraph under it, mirrored or not.
#[test]
fn mirrored_indents_make_no_extra_column() {
    let mut s = two_column_doc(40);
    for i in (1..40).step_by(2) {
        let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(i)).unwrap();
        p.props.mirror_indents = Some(true);
        p.props.indent_right = Some(36.0);
        p.touch();
    }
    s.touch();
    assert!(s.layout().pages.len() > 1);
    let cols = page_columns(&mut s, 1);
    // On page 2, a plain paragraph starting in the first column below a mirrored one.
    let layout = s.layout();
    let starts: Vec<(usize, f32, f32)> = layout.pages[1]
        .items
        .iter()
        .filter_map(|it| match it {
            wordcraft_layout::Placed::Lines { path, l0: 0, x, y, .. } if path.depth() == 0 && *x < cols[1].0 - 0.5 => Some((path.last(), *x, *y)),
            _ => None,
        })
        .collect();
    assert!(starts.iter().any(|p| p.1 > cols[0].0 + 1.0), "mirrored paragraphs shift right: {starts:?}");
    let &(plain, _, top) = starts.iter().skip(1).find(|p| p.0 % 2 == 0).unwrap();
    let mid = (cols[0].0 + cols[0].1) / 2.0;
    let got = anchor_paragraph(&s.doc, &layout, 1, (mid, top + 1.0), StoryRef::Body);
    assert_eq!(got, Some(wordcraft_doc::Path::top(plain)));
}

/// A Word file whose only paragraph holds a group of a rectangle and Word's own ink (with its
/// picture fallback).
fn group_with_word_ink() -> Vec<u8> {
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:wp="http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:wpi="http://schemas.microsoft.com/office/word/2010/wordprocessingInk""#;
    let rect = r#"<wps:wsp><wps:cNvPr id="2" name="Box"/><wps:cNvSpPr/><wps:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="914400" cy="914400"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></wps:spPr><wps:bodyPr/></wps:wsp>"#;
    let ink = r#"<mc:AlternateContent><mc:Choice Requires="wpi"><w14:contentPart bwMode="auto" r:id="rInk"><w14:nvContentPartPr><w14:cNvPr id="3" name="Ink 3"/><w14:cNvContentPartPr/></w14:nvContentPartPr><w14:xfrm><a:off x="914400" y="0"/><a:ext cx="914400" cy="457200"/></w14:xfrm></w14:contentPart></mc:Choice><mc:Fallback><pic:pic><pic:nvPicPr><pic:cNvPr id="3" name="Ink 3"/><pic:cNvPicPr/></pic:nvPicPr><pic:blipFill><a:blip r:embed="rPreview"/></pic:blipFill><pic:spPr><a:xfrm><a:off x="914400" y="0"/><a:ext cx="914400" cy="457200"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></pic:spPr></pic:pic></mc:Fallback></mc:AlternateContent>"#;
    let group = format!(
        r#"<w:drawing><wp:anchor behindDoc="0" locked="0" layoutInCell="1" allowOverlap="1" relativeHeight="1" simplePos="0" distT="0" distB="0" distL="0" distR="0"><wp:simplePos x="0" y="0"/><wp:positionH relativeFrom="column"><wp:posOffset>0</wp:posOffset></wp:positionH><wp:positionV relativeFrom="paragraph"><wp:posOffset>0</wp:posOffset></wp:positionV><wp:extent cx="1828800" cy="914400"/><wp:wrapNone/><wp:docPr id="1" name="Group 1"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"><wpg:wgp><wpg:cNvGrpSpPr/><wpg:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="1828800" cy="914400"/><a:chOff x="0" y="0"/><a:chExt cx="1828800" cy="914400"/></a:xfrm></wpg:grpSpPr>{rect}{ink}</wpg:wgp></a:graphicData></a:graphic></wp:anchor></w:drawing>"#
    );
    let rel = |id: &str, ty: &str, target: &str| {
        format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{ty}" Target="{target}"/>"#)
    };
    let parts = [
        ("_rels/.rels", format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}</Relationships>"#, rel("rId1", "officeDocument", "word/document.xml"))),
        ("[Content_Types].xml", r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Override PartName="/word/ink/ink1.xml" ContentType="application/inkml+xml"/><Default Extension="png" ContentType="image/png"/></Types>"#.to_string()),
        ("word/document.xml", format!(r#"<w:document {ns}><w:body><w:p><w:r>{group}</w:r></w:p></w:body></w:document>"#)),
        (
            "word/_rels/document.xml.rels",
            format!(r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{}{}</Relationships>"#, rel("rInk", "customXml", "ink/ink1.xml"), rel("rPreview", "image", "media/preview.png")),
        ),
        ("word/ink/ink1.xml", r#"<ink xmlns="http://www.w3.org/2003/InkML"><trace>0 0, 1 1</trace></ink>"#.to_string()),
    ];
    let mut zw = craft_zip::Writer::new();
    for (name, xml) in parts {
        zw.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zw.add("word/media/preview.png", &png(8, 4), craft_zip::Compression::Deflated).unwrap();
    zw.finish().unwrap()
}

fn ink_members(doc: &wordcraft_doc::Document) -> usize {
    let groups: Vec<_> = doc.body.iter().filter_map(|b| b.as_para()).flat_map(|p| p.objects.iter()).collect();
    let nested = groups
        .iter()
        .filter_map(|o| match o {
            InlineObject::Group { children, .. } => Some(children.iter().filter(|c| matches!(c.obj, InlineObject::Graphic { .. })).count()),
            _ => None,
        })
        .sum::<usize>();
    let alone = groups.iter().filter(|o| matches!(o, InlineObject::Graphic { .. })).count();
    nested + alone
}

/// Gap 2 review: a group holding Word's own ink can't be ungrouped (its ink can't stand alone
/// yet), so open → Ungroup → save → reopen keeps the ink in the group with its part.
#[test]
fn ungroup_refuses_a_group_holding_word_ink_and_the_ink_survives_saving() {
    let mut s = Session::new(wordcraft_docx::read(&group_with_word_ink()).unwrap());
    assert_eq!(ink_members(&s.doc), 1, "the fixture's ink is read into the group");
    let pos = Pos::body(0, 0);
    s.sel = Selection { anchor: pos.clone(), focus: Pos { off: pos.off + wordcraft_doc::para::OBJ.len_utf8(), ..pos } };
    assert!(matches!(selected(&s), Some((_, InlineObject::Group { .. }))));
    let before = wordcraft_docx::write(&s.doc).unwrap();
    assert!(has_group(&s).is_some(), "Ungroup is greyed out");
    let err = s.run("arrange.ungroup", &json!({})).unwrap_err();
    assert!(matches!(err, CmdError::Disabled(_)), "{err:?}");
    let err = ungroup(&mut s, &json!({})).unwrap_err();
    assert!(matches!(err, CmdError::Disabled(_)), "{err:?}");
    let bytes = wordcraft_docx::write(&s.doc).unwrap();
    let mut z = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert_eq!(xml.matches("<w14:contentPart").count(), 1, "{xml}");
    assert!(xml.contains("<mc:Fallback>"), "{xml}");
    assert_eq!(bytes, before, "the refused ungroup leaves the document unchanged");
    let names: Vec<String> = z.names().map(|n| n.into_owned()).collect();
    assert_eq!(names.iter().filter(|n| n.starts_with("word/ink/")).count(), 1, "{names:?}");
    let rels = String::from_utf8(z.read("word/_rels/document.xml.rels", 16 << 20).unwrap().unwrap()).unwrap();
    assert_eq!(rels.matches("/customXml\"").count(), 1, "one ink relationship: {rels}");
    let back = wordcraft_docx::read(&bytes).unwrap();
    assert_eq!(ink_members(&back), 1);
}

/// Review: only Word's ink pins a group; a group of charts or diagrams ungroups as before.
#[test]
fn only_ink_members_pin_a_group() {
    let s = Session::new(wordcraft_docx::read(&group_with_word_ink()).unwrap());
    let pos = Pos::body(0, 0);
    let mut s = s;
    s.sel = Selection { anchor: pos.clone(), focus: Pos { off: pos.off + wordcraft_doc::para::OBJ.len_utf8(), ..pos } };
    let Some((_, mut group)) = selected(&s) else { panic!("no group") };
    assert!(holds_ink(&group));
    let InlineObject::Group { children, .. } = &mut group else { panic!("not a group") };
    for c in children.iter_mut() {
        if let InlineObject::Graphic { graphic, .. } = &mut c.obj {
            std::sync::Arc::make_mut(graphic).kind = GraphicKind::Chart;
        }
    }
    assert!(!holds_ink(&group), "a group of charts is not pinned");
}

/// Issue #5896: shape.outline can remove the frame (color: null), change width without
/// erasing stroke color, set dash and cap, and acts on a text box while typing inside it.
#[test]
fn shape_outline_and_fill_on_text_box() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.textBox", &json!({"text": "A text box with a frame"})).unwrap();
    // While typing inside the text box:
    // 1. shape.outline with {"color": null} removes the frame (stroke is None).
    s.run("shape.outline", &json!({"color": null})).unwrap();
    let (pos, _id) = text_box_target(&s).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let InlineObject::Shape { stroke, .. } = o else { panic!("{o:?}") };
    assert_eq!(*stroke, None, "frame removed");

    // 2. shape.outline can restore the frame with color, width, dash and cap:
    s.run("shape.outline", &json!({"color": "156082", "width": 1.5, "dash": "dash", "cap": "rnd"})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let InlineObject::Shape { stroke, stroke_width, extra, .. } = o else { panic!("{o:?}") };
    assert_eq!(*stroke, Some(Rgb(0x15, 0x60, 0x82)));
    assert_eq!(*stroke_width, 1.5);
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::Dash);
    assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Round);

    // 3. Changing only the width preserves the stroke color:
    s.run("shape.outline", &json!({"width": 3.0})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let InlineObject::Shape { stroke, stroke_width, .. } = o else { panic!("{o:?}") };
    assert_eq!(*stroke, Some(Rgb(0x15, 0x60, 0x82)), "color kept when width changed");
    assert_eq!(*stroke_width, 3.0);

    // 4. Malformed non-null colors are rejected before mutation:
    assert!(matches!(s.run("shape.outline", &json!({"color": 123})), Err(CmdError::Params(_))));
    assert!(matches!(s.run("shape.outline", &json!({"color": "not-a-hex"})), Err(CmdError::Params(_))));
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let InlineObject::Shape { stroke, .. } = o else { panic!("{o:?}") };
    assert_eq!(*stroke, Some(Rgb(0x15, 0x60, 0x82)), "color preserved on error");

    // 5. Unlocked size edits preserve the other dimension:
    s.run("picture.size", &json!({"width": 100.0, "height": 80.0, "lockAspect": false})).unwrap();
    s.run("picture.size", &json!({"width": 250.0, "lockAspect": false})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let (w, h) = obj_size(o);
    assert_eq!((w, h), (250.0, 80.0), "height preserved on width edit");

    s.run("picture.size", &json!({"height": 150.0, "lockAspect": false})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let (w, h) = obj_size(o);
    assert_eq!((w, h), (250.0, 150.0), "width preserved on height edit");

    // 6. shape.effects targets the active text box when typing inside it:
    s.run("shape.effects", &json!({"shadow": "offsetBottomRight"})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let InlineObject::Shape { effects, .. } = o else { panic!("{o:?}") };
    assert!(effects.shadow.is_some(), "shadow applied to text box");

    // 7. arrange.bounds targets the active text box when typing inside it:
    let caret_sel = s.sel.clone();
    s.run("arrange.bounds", &json!({"width": 300.0, "height": 180.0})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let (w, h) = obj_size(o);
    assert_eq!((w, h), (300.0, 180.0), "bounds applied to active text box");

    // Restore typing caret inside text box so selected(&s) is None:
    s.sel = caret_sel.clone();
    assert!(selected(&s).is_none(), "caret is inside text box, no outer object selected");

    // arrange.moveWithText targets the active text box once it is floating:
    assert!(s.run("arrange.moveWithText", &json!({"value": true})).is_err(), "inline text box cannot move with text");
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.sel = caret_sel;
    assert!(selected(&s).is_none(), "caret restored inside text box");
    s.run("arrange.moveWithText", &json!({"value": false})).unwrap();
    let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let (_, _, float) = o.frame().unwrap();
    assert_eq!(float.v_rel, wordcraft_doc::para::Anchor::Page, "moveWithText targets active floating text box");

    // 8. When a picture is selected, shape.fill, shape.effects, and shape.outline do not target the text box:
    let data = super::super::insert::base64_encode(&png(10, 10));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert!(matches!(s.run("shape.fill", &json!({"color": "FF0000"})), Err(CmdError::Disabled(_))));
    assert!(matches!(s.run("shape.effects", &json!({"shadow": "none"})), Err(CmdError::Disabled(_))));
    assert!(matches!(s.run("shape.outline", &json!({"color": "FF0000"})), Err(CmdError::Disabled(_))));

    // 9. fit_size normalizes NaN and clamps below 1 pt to 1 pt:
    assert_eq!(super::picture::fit_size(f32::NAN, 0.0, false), (1.0, 1.0));
    assert_eq!(super::picture::fit_size(-50.0, 0.0, false), (1.0, 1.0));
}

/// Issue #5896: `arrange.align` and `arrange.position` use the active text box's own
/// dimensions when invoked from a typing caret inside it, matching explicit object selection.
#[test]
fn arrange_align_and_position_on_active_text_box() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.textBox", &json!({"text": "Sized text box"})).unwrap();
    let caret_sel = s.sel.clone();
    let (pos, _) = text_box_target(&s).unwrap();
    s.run("picture.size", &json!({"width": 250.0, "height": 140.0, "lockAspect": false})).unwrap();

    let float_xy = |s: &Session| {
        let o = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
        let (_, _, f) = o.frame().unwrap();
        (f.x, f.y)
    };

    for value in ["center", "right"] {
        s.run("select.objects", &json!({"index": 0})).unwrap();
        s.run("arrange.align", &json!({"value": "left"})).unwrap();
        s.run("arrange.align", &json!({"value": value})).unwrap();
        let from_selected = float_xy(&s).0;

        s.sel = caret_sel.clone();
        assert!(selected(&s).is_none(), "caret inside text box for align {value}");
        s.run("arrange.align", &json!({"value": "left"})).unwrap();
        s.run("arrange.align", &json!({"value": value})).unwrap();
        let from_caret = float_xy(&s).0;
        assert_eq!(from_caret, from_selected, "align {value} matches explicit selection");
    }

    for preset in ["middleCenter", "bottomRight"] {
        s.run("select.objects", &json!({"index": 0})).unwrap();
        s.run("arrange.position", &json!({"preset": "topLeft"})).unwrap();
        s.run("arrange.position", &json!({"preset": preset})).unwrap();
        let from_selected = float_xy(&s);

        s.sel = caret_sel.clone();
        assert!(selected(&s).is_none(), "caret inside text box for position {preset}");
        s.run("arrange.position", &json!({"preset": "topLeft"})).unwrap();
        s.run("arrange.position", &json!({"preset": preset})).unwrap();
        let from_caret = float_xy(&s);
        assert_eq!(from_caret, from_selected, "position {preset} matches explicit selection");
    }
}

/// Issue #5896 P2: typing inside a canvas text box routes Fill, Outline, Effects, Size, and
/// Rotation to that text box member (leaving the canvas and siblings untouched), keeps
/// canvas-owned placement commands disabled, and keeps commands disabled inside a regular group.
#[test]
fn typing_in_canvas_text_box_formats_member_not_canvas() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.canvas", &json!({"width": 400, "height": 300, "fill": "FFF2CC", "outline": "1F4E79"})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 40})).unwrap();
    s.run("select.objects", &json!({"index": 0})).unwrap();
    let tb_res = s.run("insert.textBox", &json!({"text": "Canvas note"})).unwrap();
    let tb_id = tb_res["story"].as_u64().unwrap() as u32;
    assert_eq!(s.sel.focus.story, StoryRef::Part(tb_id));
    assert!(selected(&s).is_none());
    assert!(crate::cmd::canvas::selected_member(&s).is_none());

    s.run("shape.fill", &json!({"color": "FF0000"})).unwrap();
    s.run("shape.outline", &json!({"color": null})).unwrap();
    let canvas_mid = all_objects(&s).into_iter().next().unwrap().1;
    let InlineObject::Group { children: mid_children, .. } = &canvas_mid else { panic!("{canvas_mid:?}") };
    assert!(matches!(&mid_children[1].obj, InlineObject::Shape { stroke: None, .. }));
    assert_eq!(canvas_mid.canvas_style().and_then(|st| st.stroke), Rgb::parse("1F4E79"));

    s.run("shape.outline", &json!({"color": "00AA00", "width": 2.0, "dash": "dash", "cap": "rnd"})).unwrap();
    s.run("shape.effects", &json!({"shadow": "offsetBottomRight"})).unwrap();
    s.run("picture.size", &json!({"width": 180.0, "height": 90.0, "lockAspect": false})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": 15.0})).unwrap();

    let canvas = all_objects(&s).into_iter().next().unwrap().1;
    let InlineObject::Group { w: cw, h: ch, float: cf, children, canvas: Some(style), .. } = &canvas else {
        panic!("expected canvas: {canvas:?}");
    };
    assert_eq!((*cw, *ch, cf.spin().deg), (400.0, 300.0, 0.0));
    assert_eq!(style.fill, Rgb::parse("FFF2CC").map(wordcraft_doc::fill::Fill::solid));
    assert_eq!(style.stroke, Rgb::parse("1F4E79"));
    assert_eq!(style.stroke_width, 0.75);

    assert_eq!(obj_size(&children[0].obj), (100.0, 40.0), "sibling shape size untouched");
    let InlineObject::Shape { effects: sib_fx, .. } = &children[0].obj else { panic!() };
    assert!(sib_fx.shadow.is_none(), "sibling shape effects untouched");

    let InlineObject::Shape { w, h, fill, stroke, stroke_width, float, effects, extra, story, .. } = &children[1].obj else {
        panic!("expected text box member");
    };
    assert_eq!(*story, Some(tb_id));
    assert_eq!((*w, *h), (180.0, 90.0));
    assert_eq!(*fill, Rgb::parse("FF0000").map(wordcraft_doc::fill::Fill::solid));
    assert_eq!(*stroke, Rgb::parse("00AA00"));
    assert_eq!(*stroke_width, 2.0);
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::Dash);
    assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Round);
    assert!(effects.shadow.is_some());
    assert_eq!(float.spin().deg, 15.0);

    for (cmd, params) in [
        ("arrange.wrap", json!({"wrap": "square"})),
        ("arrange.align", json!({"value": "center"})),
        ("arrange.position", json!({"preset": "middleCenter"})),
        ("arrange.moveWithText", json!({"value": true})),
        ("arrange.copyTo", json!({"x": 50.0, "y": 50.0})),
    ] {
        assert!(matches!(s.run(cmd, &params), Err(CmdError::Disabled(_))), "{cmd} stays disabled for canvas member");
    }

    // Regular group: typing inside a grouped text box leaves shape commands disabled without modifying the group.
    let mut g = Session::new(wordcraft_doc::Document::new());
    g.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    g.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    g.sel = Selection::caret(g.doc.end_of(StoryRef::Body));
    let grouped_tb_id = g.run("insert.textBox", &json!({"text": "Grouped note"})).unwrap()["story"].as_u64().unwrap() as u32;
    g.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    g.run("select.objects", &json!({"index": 0})).unwrap();
    g.run("select.addObject", &json!({"index": 1})).unwrap();
    g.run("arrange.group", &json!({})).unwrap();
    g.sel = Selection::caret(g.doc.end_of(StoryRef::Part(grouped_tb_id)));
    let before_group = all_objects(&g).into_iter().next().unwrap().1;
    for (cmd, params) in [
        ("shape.fill", json!({"color": "FF0000"})),
        ("shape.outline", json!({"color": null})),
        ("shape.effects", json!({"shadow": "offsetBottomRight"})),
        ("picture.size", json!({"width": 180.0, "lockAspect": false})),
        ("arrange.rotation", json!({"degrees": 15.0})),
    ] {
        assert!(matches!(g.run(cmd, &params), Err(CmdError::Disabled(_))), "{cmd} disabled inside regular group");
    }
    assert_eq!(all_objects(&g).into_iter().next().unwrap().1, before_group);
}

/// Issue #5896: `shape.outline` rejects unknown or non-string `dash` and `cap` parameters
/// instead of silently falling back to Solid / Flat.
#[test]
fn shape_outline_rejects_unknown_dash_and_cap() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("shape.outline", &json!({"color": "156082", "width": 2.0, "dash": "dash", "cap": "rnd"})).unwrap();

    for bad in
        [json!({"cap": "round"}), json!({"dash": "dotted"}), json!({"cap": 42}), json!({"dash": false}), json!({"dash": null}), json!({"cap": null})]
    {
        assert!(matches!(s.run("shape.outline", &bad), Err(CmdError::Params(_))), "expected Params error for {bad}");
    }

    let (_, o) = selected(&s).unwrap();
    let InlineObject::Shape { stroke, stroke_width, extra, .. } = o else { panic!("{o:?}") };
    assert_eq!(stroke, Rgb::parse("156082"));
    assert_eq!(stroke_width, 2.0);
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::Dash);
    assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Round);
}

/// Issue #5896: with multiple shapes selected, Line and Layout commands update every selected target.
#[test]
fn multi_shape_selection_updates_outline_and_layout_on_all() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let id0 = s.run("insert.textBox", &json!({"text": "First", "width": 120.0, "height": 60.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    let id1 = s.run("insert.textBox", &json!({"text": "Second", "width": 200.0, "height": 90.0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("arrange.wrap", &json!({"wrap": "square"})).unwrap();

    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();

    s.run("shape.outline", &json!({"color": "156082", "width": 2.5, "dash": "lgDash", "cap": "sq"})).unwrap();
    s.run("picture.size", &json!({"width": 160.0, "lockAspect": false})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": 30.0})).unwrap();
    s.run("shape.alignText", &json!({"anchor": "ctr"})).unwrap();
    s.run("shape.textDirection", &json!({"dir": "vert"})).unwrap();
    assert_eq!(picked_objects(&s).len(), 2, "multi-selection preserved across formatting and layout");

    let objs = all_objects(&s);
    assert_eq!(objs.len(), 2);
    for (idx, ((_, o), expected_h)) in objs.iter().zip([60.0, 90.0]).enumerate() {
        let InlineObject::Shape { w, h, stroke, stroke_width, float, extra, .. } = o else { panic!("{o:?}") };
        assert_eq!((*w, *h), (160.0, expected_h), "box {idx} kept its own height");
        assert_eq!(*stroke, Rgb::parse("156082"), "box {idx} stroke");
        assert_eq!(*stroke_width, 2.5, "box {idx} stroke width");
        assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::LongDash, "box {idx} dash");
        assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Square, "box {idx} cap");
        assert_eq!(float.spin().deg, 30.0, "box {idx} rotation");
    }
    for id in [id0, id1] {
        let body = s.doc.parts.get(&id).unwrap().body;
        assert_eq!(body.anchor, VAlign::Center);
        assert_eq!(body.vert, TextVert::Vert);
    }

    s.run("shape.outline", &json!({"color": null})).unwrap();
    for (_, o) in all_objects(&s) {
        let InlineObject::Shape { stroke, .. } = o else { panic!("{o:?}") };
        assert_eq!(stroke, None);
    }
}

/// Issue #5896: "No line", dash preset, and line cap set via `shape.outline` survive a DOCX save/open round trip.
#[test]
fn shape_outline_no_line_dash_and_cap_round_trip_docx() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.textBox", &json!({"text": "Borderless"})).unwrap();
    s.run("shape.outline", &json!({"color": null})).unwrap();

    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("shape.outline", &json!({"color": "156082", "width": 2.25, "dash": "dashDot", "cap": "rnd"})).unwrap();

    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "ellipse"})).unwrap();
    s.run("shape.outline", &json!({"color": "C00000", "width": 1.5, "dash": "sysDot", "cap": "sq"})).unwrap();

    let bytes = crate::io::save_bytes("out.docx", &s.doc).unwrap();
    let mut s2 = Session::new(wordcraft_doc::Document::new());
    s2.run("file.open", &json!({"path": "out.docx", "data": crate::cmd::insert::base64_encode(&bytes)})).unwrap();

    let objs = all_objects(&s2);
    assert_eq!(objs.len(), 3);
    let InlineObject::Shape { stroke: tb_stroke, story, .. } = &objs[0].1 else { panic!("{:?}", objs[0]) };
    assert!(story.is_some());
    assert_eq!(*tb_stroke, None, "No line preserved through DOCX round trip");

    let InlineObject::Shape { stroke, stroke_width, extra, .. } = &objs[1].1 else { panic!("{:?}", objs[1]) };
    assert_eq!(*stroke, Rgb::parse("156082"));
    assert!((*stroke_width - 2.25).abs() < 0.05, "width {stroke_width}");
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::DashDot);
    assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Round);

    let InlineObject::Shape { stroke, stroke_width, extra, .. } = &objs[2].1 else { panic!("{:?}", objs[2]) };
    assert_eq!(*stroke, Rgb::parse("C00000"));
    assert!((*stroke_width - 1.5).abs() < 0.05, "width {stroke_width}");
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::SystemDot);
    assert_eq!(extra.cap, wordcraft_doc::connector::LineCap::Square);
}

/// Issue #5896: mixed multi-selections enable `shape.fill`, `shape.outline`, `shape.effects`,
/// `shape.alignText`, and `shape.textDirection` whenever at least one selected target matches.
#[test]
fn mixed_object_multi_selection_enables_shape_and_text_box_commands() {
    // Picture selected first + rectangle added via select.addObject.
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(12, 12));
    s.run("insert.picture", &json!({"data": data, "width": 60})).unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();

    s.run("shape.fill", &json!({"color": "00AA00"})).unwrap();
    s.run("shape.outline", &json!({"color": "FF0000", "dash": "dash"})).unwrap();
    s.run("shape.effects", &json!({"shadow": "offsetBottomRight"})).unwrap();
    assert!(matches!(s.run("shape.alignText", &json!({"anchor": "b"})), Err(CmdError::Disabled(_))));
    assert!(matches!(s.run("shape.textDirection", &json!({"dir": "vert"})), Err(CmdError::Disabled(_))));

    let objs = all_objects(&s);
    assert!(matches!(&objs[0].1, InlineObject::Image { .. }));
    let InlineObject::Shape { fill, stroke, effects, extra, .. } = &objs[1].1 else { panic!("{:?}", objs[1]) };
    assert_eq!(*fill, Rgb::parse("00AA00").map(wordcraft_doc::fill::Fill::solid));
    assert_eq!(*stroke, Rgb::parse("FF0000"));
    assert_eq!(extra.dash, wordcraft_doc::line_dash::LineDash::Dash);
    assert!(effects.shadow.is_some());

    // Plain shape selected first + text box added via select.addObject.
    let mut s2 = Session::new(wordcraft_doc::Document::new());
    s2.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s2.sel = Selection::caret(s2.doc.end_of(StoryRef::Body));
    let tb_id = s2.run("insert.textBox", &json!({"text": "Mixed box"})).unwrap()["story"].as_u64().unwrap() as u32;
    s2.run("select.objects", &json!({"index": 0})).unwrap();
    s2.run("select.addObject", &json!({"index": 1})).unwrap();

    s2.run("shape.alignText", &json!({"anchor": "b"})).unwrap();
    s2.run("shape.textDirection", &json!({"dir": "vert270"})).unwrap();
    let body = s2.doc.parts.get(&tb_id).unwrap().body;
    assert_eq!(body.anchor, VAlign::Bottom);
    assert_eq!(body.vert, TextVert::Vert270);
}

/// Issue #5896: `arrange.align` and `arrange.position` inside an active text box anchored in
/// a later section use that anchor section's margins rather than section 0's.
#[test]
fn arrange_align_and_position_use_text_box_anchor_section() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.margins", &json!({"left": 144.0, "right": 144.0})).unwrap();
    let sect1_tw = crate::cmd::page::sect(&s).text_width();
    let sect0_tw = s.doc.sections()[0].1.text_width();
    assert!(sect1_tw < sect0_tw, "section 1 has narrower text area");

    s.run("insert.textBox", &json!({"text": "Section 1 box", "width": 100.0, "height": 50.0})).unwrap();
    s.run("arrange.align", &json!({"value": "right"})).unwrap();
    let (pos, o) = selected_or_text_box(&s).unwrap();
    let (_, _, f) = o.frame().unwrap();
    assert!((f.x - (sect1_tw - 100.0)).abs() < 0.01, "aligned to section 1 right margin ({} vs {})", f.x, sect1_tw - 100.0);

    s.run("arrange.position", &json!({"preset": "topRight"})).unwrap();
    let o2 = s.doc.para_at(&pos).unwrap().object_at(pos.off).unwrap();
    let (_, _, f2) = o2.frame().unwrap();
    assert!((f2.x - (sect1_tw - 100.0)).abs() < 0.01, "positioned to section 1 right margin ({} vs {})", f2.x, sect1_tw - 100.0);
}

/// Issue #5896: bulk rotation commands stay enabled when a chart is primary selection and a
/// movable shape is added via `select.addObject`.
#[test]
fn chart_primary_with_added_shape_allows_rotation() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.chart", &json!({"type": "column"})).unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle"})).unwrap();
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();

    s.run("arrange.rotation", &json!({"degrees": 45.0})).unwrap();
    s.run("arrange.rotate", &json!({"direction": "right"})).unwrap();
    let objs = all_objects(&s);
    let (_, _, chart_f) = objs[0].1.frame().unwrap();
    let (_, _, shape_f) = objs[1].1.frame().unwrap();
    assert_eq!(chart_f.spin().deg, 0.0);
    assert_eq!(shape_f.spin().deg, 135.0);
}

/// Issue #5896: `shape.size` and `shape.rotation` only change shapes/canvases in a mixed
/// Picture + Chart + Shape selection, while generic `picture.size` keeps resizing all targets.
#[test]
fn shape_size_and_rotation_only_affect_shapes_in_mixed_selection() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = super::super::insert::base64_encode(&png(12, 12));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.run("picture.size", &json!({"width": 60.0, "height": 40.0, "lockAspect": false})).unwrap();
    s.run("arrange.rotation", &json!({"degrees": 10.0})).unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.chart", &json!({"type": "column"})).unwrap();
    let (chart_w0, chart_h0, _) = all_objects(&s)[1].1.frame().unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 150.0, "height": 80.0})).unwrap();

    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();
    s.run("select.addObject", &json!({"index": 2})).unwrap();

    s.run("shape.size", &json!({"width": 210.0, "lockAspect": false})).unwrap();
    s.run("shape.rotation", &json!({"degrees": 45.0})).unwrap();
    assert_eq!(picked_objects(&s).len(), 3, "multi-selection preserved across shape.size and shape.rotation");

    let objs = all_objects(&s);
    let (pw, ph, pf) = objs[0].1.frame().unwrap();
    assert_eq!((pw, ph, pf.spin().deg), (60.0, 40.0, 10.0), "picture untouched by shape.size/rotation");
    let (cw, ch, _) = objs[1].1.frame().unwrap();
    assert_eq!((cw, ch), (chart_w0, chart_h0), "chart untouched by shape.size");
    let (sw, sh, sf) = objs[2].1.frame().unwrap();
    assert_eq!((sw, sh, sf.spin().deg), (210.0, 80.0, 45.0), "shape updated");

    // Generic picture.size continues to resize every sizable object in the selection.
    s.run("picture.size", &json!({"width": 180.0, "lockAspect": false})).unwrap();
    let objs2 = all_objects(&s);
    assert_eq!(objs2[0].1.frame().unwrap().0, 180.0);
    assert_eq!(objs2[1].1.frame().unwrap().0, 180.0);
    assert_eq!(objs2[2].1.frame().unwrap().0, 180.0);
}

#[test]
fn picture_format_commands_stay_enabled_when_shape_is_selected_first() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100.0, "height": 60.0})).unwrap();
    let data = super::super::insert::base64_encode(&png(12, 12));
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.picture", &json!({"data": data})).unwrap();
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.picture", &json!({"data": data})).unwrap();

    // Shape clicked first, then one picture added.
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();
    s.run("picture.border", &json!({"color": "FF0000", "width": 3})).unwrap();
    assert!(matches!(
        &all_objects(&s)[1].1,
        InlineObject::Image { media, .. } if s.picture_looks.get(media).is_some_and(|l| l.border.is_some())
    ));

    // Shape clicked first, then two pictures added.
    s.run("select.addObject", &json!({"index": 2})).unwrap();
    s.run("picture.style", &json!({"style": "rounded"})).unwrap();
    let objs = all_objects(&s);
    for idx in [1, 2] {
        assert!(
            matches!(&objs[idx].1, InlineObject::Image { media, .. } if s.picture_looks.get(media).is_some_and(|l| l.style.as_deref() == Some("rounded"))),
            "picture {idx} should get rounded style"
        );
    }
}

#[test]
fn single_object_picture_commands_need_the_picture_selected_first() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100.0, "height": 60.0})).unwrap();
    let data = super::super::insert::base64_encode(&png(12, 12));
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    s.run("insert.picture", &json!({"data": data})).unwrap();

    // Shape clicked first, then the picture added: Crop, Change Picture and Alt Text would act on the shape.
    s.run("select.objects", &json!({"index": 0})).unwrap();
    s.run("select.addObject", &json!({"index": 1})).unwrap();
    for (cmd, args) in [("picture.crop", json!({"left": 0.1})), ("picture.altText", json!({"text": "x"})), ("picture.change", json!({"data": data}))]
    {
        assert!(matches!(s.run(cmd, &args), Err(CmdError::Disabled(_))), "{cmd}");
    }

    // Picture first: enabled.
    s.run("select.objects", &json!({"index": 1})).unwrap();
    s.run("picture.crop", &json!({"left": 0.1})).unwrap();
}

/// #6770: an object's size as a share of the page or a margin stays its own: a size set by
/// dragging replaces it (even the object's own size, which the share hid), a group made with it
/// first doesn't take it, and ungrouping a group sized so leaves each member the size it showed.
#[test]
fn a_share_of_the_page_stays_with_its_object() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let quarter = Some(RelSize { from: SizeFrom::Page, pct: 25_000 });
    let share_of = |s: &Session| selected(s).and_then(|(_, o)| o.frame().map(|(_, _, f)| (f.rel_w, f.rel_h)));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one\ntwo"})).unwrap();
    let page_w = s.doc.last_section.page_w;
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = quarter;
        }
    })
    .unwrap();
    s.touch();
    let (pos, _) = selected(&s).unwrap();
    assert!((rect_of(&mut s, &pos)[2] - page_w / 4.0).abs() < 0.5);
    // Dragged to 100 pt wide, its own width: that is the width it shows now.
    s.run("arrange.bounds", &json!({"width": 100, "height": 50})).unwrap();
    assert_eq!(share_of(&s), Some((None, None)));
    let (pos, _) = selected(&s).unwrap();
    assert!((rect_of(&mut s, &pos)[2] - 100.0).abs() < 0.5);
    // Grouped first with another: the group's box is the one around them, not a share.
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = quarter;
        }
    })
    .unwrap();
    s.touch();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
    s.run("select.addObject", &json!({"index": 0})).unwrap();
    let g = s.run("arrange.group", &json!({})).unwrap();
    let gpos: Pos = serde_json::from_value(g["pos"].clone()).unwrap();
    assert_eq!(share_of(&s), Some((None, None)));
    assert!(near(rect_of(&mut s, &gpos), [100.0, 150.0, 260.0, 90.0]), "{:?}", rect_of(&mut s, &gpos));
    // A group sized as half the page: ungrouped, its members keep the places and sizes it showed
    // them at, none of them half the page.
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = Some(RelSize { from: SizeFrom::Page, pct: 50_000 });
        }
    })
    .unwrap();
    s.touch();
    let shown = rect_of(&mut s, &gpos);
    assert!((shown[2] - page_w / 2.0).abs() < 0.5, "{shown:?}");
    s.run("arrange.ungroup", &json!({})).unwrap();
    let list = all_objects(&s);
    assert_eq!(list.len(), 2);
    for (_, o) in &list {
        assert_eq!(o.frame().map(|(_, _, f)| (f.rel_w, f.rel_h)), Some((None, None)));
    }
    let rects: Vec<[f32; 4]> = list.iter().map(|(p, _)| rect_of(&mut s, p)).collect();
    let (x0, x1) = rects.iter().fold((f32::MAX, f32::MIN), |(a, b), r| (a.min(r[0]), b.max(r[0] + r[2])));
    assert!((x0 - shown[0]).abs() < 0.5 && (x1 - (shown[0] + shown[2])).abs() < 0.5, "{rects:?} in {shown:?}");
}

/// #6770 review: a group in line with text is drawn at its own size whatever share it holds, so
/// ungrouping it leaves its members the sizes it showed them at, not the share's.
#[test]
fn an_inline_group_with_a_share_ungroups_at_its_own_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom, Wrap};
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one\ntwo"})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
    s.run("select.addObject", &json!({"index": 0})).unwrap();
    s.run("arrange.group", &json!({})).unwrap();
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.wrap = Wrap::Inline;
            f.rel_w = Some(RelSize { from: SizeFrom::Page, pct: 50_000 });
        }
    })
    .unwrap();
    s.touch();
    s.run("arrange.ungroup", &json!({})).unwrap();
    let sizes: Vec<(f32, f32)> = all_objects(&s).iter().filter_map(|(_, o)| o.frame().map(|(w, h, _)| (w, h))).collect();
    let has = |w: f32, h: f32| sizes.iter().any(|&(x, y)| (x - w).abs() < 0.5 && (y - h).abs() < 0.5);
    assert!(sizes.len() == 2 && has(100.0, 50.0) && has(60.0, 40.0), "{sizes:?}");
}

/// #9830 review: ungrouping a group its share of the page draws past 4000 pt leaves a member that
/// tall its size, as its share of what the group's share is of; the 4000 pt an object's own size
/// stops at would shrink it. A share past the longest a share draws (4000 % here, as JSON import
/// accepts) leaves the group drawn at that longest, and its members at their part of it.
#[test]
fn an_ungrouped_member_past_4000_pt_keeps_its_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    for pct in [1_000_000, 4_000_000] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "one\ntwo"})).unwrap();
        let page_h = s.doc.last_section.page_h;
        s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
        s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
        s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
        s.run("select.collapse", &json!({"end": true})).unwrap();
        s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
        s.run("arrange.bounds", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
        s.run("select.addObject", &json!({"index": 0})).unwrap();
        s.run("arrange.group", &json!({})).unwrap();
        super::select::with_obj(&mut s, |o| {
            if let Some(f) = o.float_mut() {
                f.rel_h = Some(RelSize { from: SizeFrom::Page, pct });
            }
        })
        .unwrap();
        s.touch();
        let (gpos, _) = selected(&s).unwrap();
        let group_h = rect_of(&mut s, &gpos)[3];
        let drawn = (page_h * pct as f32 / 100_000.0).min(wordcraft_doc::para::MAX_SHARE_LEN);
        assert!((group_h - drawn).abs() < 0.5, "{pct}: {group_h}");
        s.run("arrange.ungroup", &json!({})).unwrap();
        let mut heights: Vec<f32> = all_objects(&s).iter().map(|(p, _)| rect_of(&mut s, p)[3]).collect();
        heights.sort_by(f32::total_cmp);
        // The group was 90 pt tall: the rectangle 50 of them, the ellipse 40.
        let want = [group_h * 40.0 / 90.0, group_h * 50.0 / 90.0];
        assert!(heights.len() == 2 && heights.iter().zip(want).all(|(h, w)| (h - w).abs() < 1.0), "{pct}: {heights:?}, not {want:?}");
    }
}
/// #9802: `picture.size` / `shape.size` work from the drawn size when a share applies, and clear
/// the share of any side they set even when the new value equals the object's hidden own size.
#[test]
fn size_command_uses_drawn_size_and_clears_share_even_at_own_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let half_page = Some(RelSize { from: SizeFrom::Page, pct: 50_000 });
    let share_of = |s: &Session| selected(s).and_then(|(_, o)| o.frame().map(|(_, _, f)| (f.rel_w, f.rel_h)));

    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one"})).unwrap();
    let (page_w, page_h) = (s.doc.last_section.page_w, s.doc.last_section.page_h);
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = half_page;
            f.rel_h = half_page;
        }
    })
    .unwrap();
    s.touch();
    let (pos, _) = selected(&s).unwrap();
    assert!((rect_of(&mut s, &pos)[2] - page_w / 2.0).abs() < 0.5);
    assert!((rect_of(&mut s, &pos)[3] - page_h / 2.0).abs() < 0.5);

    // Scaling by 50% scales from the drawn half-page size, not the hidden 100x50 own size.
    s.run("shape.size", &json!({"scale": 50})).unwrap();
    assert_eq!(share_of(&s), Some((None, None)));
    let (pos, _) = selected(&s).unwrap();
    let scaled = rect_of(&mut s, &pos);
    assert!((scaled[2] - page_w / 4.0).abs() < 0.5, "{scaled:?}");
    assert!((scaled[3] - page_h / 4.0).abs() < 0.5, "{scaled:?}");

    // Setting width to the hidden own width (100) with lockAspect=false clears rel_w while keeping rel_h.
    s.run("shape.size", &json!({"width": 100, "height": 50, "lockAspect": false})).unwrap();
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = half_page;
            f.rel_h = half_page;
        }
    })
    .unwrap();
    s.touch();
    s.run("shape.size", &json!({"width": 100, "lockAspect": false})).unwrap();
    assert_eq!(share_of(&s), Some((None, half_page)));
    let (pos, _) = selected(&s).unwrap();
    let resized = rect_of(&mut s, &pos);
    assert!((resized[2] - 100.0).abs() < 0.5, "{resized:?}");
    assert!((resized[3] - page_h / 2.0).abs() < 0.5, "{resized:?}");
}

/// #9932: a side a size call leaves keeps its share and its own length, not the length the share
/// draws it at, so removing the share later gives back the size it had.
#[test]
fn size_command_keeps_the_own_length_of_a_side_that_keeps_its_share() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let half_page = Some(RelSize { from: SizeFrom::Page, pct: 50_000 });
    for (params, kept) in [
        (json!({"width": 200, "lockAspect": false}), (false, true)),
        (json!({"height": 80, "lockAspect": false}), (true, false)),
        (json!({"lockAspect": false}), (true, true)),
    ] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("document.setText", &json!({"text": "one"})).unwrap();
        s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
        s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
        s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
        super::select::with_obj(&mut s, |o| {
            if let Some(f) = o.float_mut() {
                f.rel_w = half_page;
                f.rel_h = half_page;
            }
        })
        .unwrap();
        s.touch();
        s.run("shape.size", &params).unwrap();
        let (_, o) = selected(&s).unwrap();
        let (w, h, f) = o.frame().unwrap();
        assert_eq!((f.rel_w.is_some(), f.rel_h.is_some()), kept, "{params}");
        if kept.0 {
            assert_eq!(w, 100.0, "{params}: the width keeps its own length");
        }
        if kept.1 {
            assert_eq!(h, 50.0, "{params}: the height keeps its own length");
        }
    }
}

/// One header drawing can have two sizes. Resize must start from the copy on the selected page.
#[test]
fn size_command_uses_the_hinted_pages_header_frame() {
    use wordcraft_doc::para::{RelSize, SizeFrom, Wrap};

    let mut s = Session::new(wordcraft_doc::Document::from_text("First section\nSecond section"));
    s.doc.last_section.page_w = 500.0;
    s.doc.last_section.page_h = 650.0;
    s.run("insert.editHeader", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100.0, "height": 50.0})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 72.0, "y": 25.0})).unwrap();
    with_obj(&mut s, |o| {
        let f = o.float_mut().unwrap();
        f.wrap = Wrap::InFrontOfText;
        f.rel_w = Some(RelSize { from: SizeFrom::Page, pct: 25_000 });
        f.rel_h = Some(RelSize { from: SizeFrom::Margin, pct: 12_500 });
    })
    .unwrap();
    let (pos, shape) = selected(&s).unwrap();
    let first = s.doc.last_section.clone();
    s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().section = Some(Box::new(first));
    s.doc.last_section.headers = Default::default();
    s.doc.last_section.page_w = 600.0;
    s.doc.last_section.page_h = 800.0;
    s.touch();

    let layout = s.layout();
    let first = layout.object(&pos, 0).unwrap();
    let second = layout.object(&pos, 1).unwrap();
    assert_eq!((first.page, second.page), (0, 1));
    assert!(second.rect.w > first.rect.w && second.rect.h > first.rect.h);
    s.set_page_hint(second.page);
    let frame = shape.frame().unwrap();
    assert_eq!(drawn_frame_size(&mut s, &pos, frame), (second.rect.w, second.rect.h));
    let unplaced = Pos::body(0, 0);
    assert!(layout.object(&unplaced, 1).is_none());
    assert_eq!(drawn_frame_size(&mut s, &unplaced, frame), (frame.0, frame.1));

    s.run("shape.size", &json!({"scale": 50})).unwrap();
    let size = obj_size(&selected(&s).unwrap().1);
    assert!((size.0 - second.rect.w * 0.5).abs() < 0.01, "{size:?}");
    assert!((size.1 - second.rect.h * 0.5).abs() < 0.01, "{size:?}");
}

/// #9830 review: in Web view a share is of the page as wide as the window, so ungrouping a
/// share-sized group there works its members' shares out from that page: they keep their sizes.
#[test]
fn an_ungrouped_member_in_web_view_keeps_its_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("document.setText", &json!({"text": "one\ntwo"})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 100, "y": 150})).unwrap();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"page": 0, "x": 300, "y": 200})).unwrap();
    s.run("select.addObject", &json!({"index": 0})).unwrap();
    s.run("arrange.group", &json!({})).unwrap();
    s.view.mode = wordcraft_layout::ViewMode::Web;
    s.view.web_width = 1000.0;
    super::select::with_obj(&mut s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = Some(RelSize { from: SizeFrom::Page, pct: 2_000_000 });
        }
    })
    .unwrap();
    s.touch();
    let (gpos, _) = selected(&s).unwrap();
    let group_w = rect_of(&mut s, &gpos)[2];
    assert!((group_w - wordcraft_doc::para::MAX_SHARE_LEN).abs() < 0.5, "{group_w}");
    s.run("arrange.ungroup", &json!({})).unwrap();
    let mut widths: Vec<f32> = all_objects(&s).iter().map(|(p, _)| rect_of(&mut s, p)[2]).collect();
    widths.sort_by(f32::total_cmp);
    // The group was 260 pt wide: the rectangle 100 of them, the ellipse 60.
    let want = [group_w * 60.0 / 260.0, group_w * 100.0 / 260.0];
    assert!(widths.len() == 2 && widths.iter().zip(want).all(|(w, x)| (w - x).abs() < 1.0), "{widths:?}, not {want:?}");
}

/// A session whose body is "one" then "two", the second paragraph in its own section (a
/// continuous one with a wider left margin when `continuous`), with a rectangle and an ellipse
/// in it grouped and selected on the page that section starts on: 260 pt wide, 90 pt tall.
fn grouped_in_second_section(continuous: bool) -> Session {
    use wordcraft_doc::section::{SectionProps, SectionStart};
    let mut d = wordcraft_doc::Document::from_text("one\ntwo");
    let first = SectionProps { margin_left: 72.0, margin_right: 72.0, ..d.last_section.clone() };
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().section = Some(Box::new(first));
    if continuous {
        d.last_section.start = SectionStart::Continuous;
        (d.last_section.margin_left, d.last_section.margin_right) = (172.0, 72.0);
    }
    let mut s = Session::new(d);
    s.sel = Selection::caret(Pos::body(1, 0));
    // On the page the section starts on: its own when it starts a new one.
    let page = if continuous { 0 } else { 1 };
    s.run("insert.shape", &json!({"kind": "rectangle", "width": 100, "height": 50})).unwrap();
    s.run("arrange.bounds", &json!({"page": page, "x": 100, "y": 300})).unwrap();
    s.run("select.collapse", &json!({"end": true})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("arrange.bounds", &json!({"page": page, "x": 300, "y": 350})).unwrap();
    s.run("select.addObject", &json!({"index": 0})).unwrap();
    s.run("arrange.group", &json!({})).unwrap();
    s
}

/// Ungroups the selected group after giving it a width share `share`, and checks that it was
/// drawn `group_w` wide and that its members keep the widths they were drawn at.
fn ungroups_keeping_widths(s: &mut Session, share: wordcraft_doc::para::RelSize, group_w: f32) {
    super::select::with_obj(s, |o| {
        if let Some(f) = o.float_mut() {
            f.rel_w = Some(share);
        }
    })
    .unwrap();
    s.touch();
    let (gpos, _) = selected(s).unwrap();
    assert_eq!(gpos.path.0.first(), Some(&1), "the group is anchored in the second section");
    let drawn = rect_of(s, &gpos)[2];
    assert!((drawn - group_w).abs() < 0.5, "{drawn}, not {group_w}");
    s.run("arrange.ungroup", &json!({})).unwrap();
    let mut widths: Vec<f32> = all_objects(s).iter().map(|(p, _)| rect_of(s, p)[2]).collect();
    widths.sort_by(f32::total_cmp);
    // The group was 260 pt wide: the rectangle 100 of them, the ellipse 60.
    let want = [drawn * 60.0 / 260.0, drawn * 100.0 / 260.0];
    assert!(widths.len() == 2 && widths.iter().zip(want).all(|(w, x)| (w - x).abs() < 1.0), "{widths:?}, not {want:?}");
}

/// #9830 review: a group in a continuous section that starts partway down a page is sized from
/// that section's margins, not the page's first section's, and so are its members' shares.
#[test]
fn an_ungrouped_member_in_a_continuous_section_keeps_its_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let mut s = grouped_in_second_section(true);
    let text_w = s.doc.last_section.text_width();
    ungroups_keeping_widths(&mut s, RelSize { from: SizeFrom::Margin, pct: 3_000_000 }, (text_w * 30.0).min(wordcraft_doc::para::MAX_SHARE_LEN));
}

/// #9830 review: in Read Mode a section whose text runs down is laid out on its page turned on
/// its side, not on the reflowed page, and its members' shares are worked out from that page.
#[test]
fn an_ungrouped_member_in_a_turned_section_in_read_mode_keeps_its_size() {
    use wordcraft_doc::para::{RelSize, SizeFrom};
    let mut s = grouped_in_second_section(false);
    s.doc.last_section.text_direction = wordcraft_doc::props::TextDirection::Down;
    s.touch();
    s.view.read_mode = true;
    s.view.read_width = 500.0;
    let page_h = s.doc.last_section.page_h;
    ungroups_keeping_widths(&mut s, RelSize { from: SizeFrom::Page, pct: 2_000_000 }, (page_h * 20.0).min(wordcraft_doc::para::MAX_SHARE_LEN));
}

fn create_link_fixture() -> (Session, u32, u32) {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let source = s
        .run(
            "insert.textBox",
            &json!({"text": "The first box has enough words to continue into the second box. ".repeat(2), "width": 115, "height": 32}),
        )
        .unwrap()["story"]
        .as_u64()
        .unwrap() as u32;
    s.run("caret.set", &json!({"pos": Pos::body(0, wordcraft_doc::para::OBJ.len_utf8())})).unwrap();
    let target = s.run("insert.textBox", &json!({"width": 150, "height": 92})).unwrap()["story"].as_u64().unwrap() as u32;
    (s, source, target)
}

fn assert_create_link_preserves_occupied_destination(mut s: Session, source: u32, target: u32, visible: impl Fn(&mut Session, StoryRef) -> usize) {
    let story = StoryRef::Part(target);
    assert!(s.doc.plain_text(story).trim().is_empty(), "the target contains no plain text");
    let before = visible(&mut s, story);
    assert!(before > 0, "the target's content starts visible");
    let blocks = s.doc.story(story).unwrap().clone();
    let undo = s.undo_depth();
    s.run("select.objects", &json!({"index": 0})).unwrap();
    assert_eq!(text_box_target(&s).map(|(_, id)| id), Some(source));
    let result = s.run("shape.link", &json!({"target": Pos::body(0, wordcraft_doc::para::OBJ.len_utf8())}));
    let after = visible(&mut s, story);
    assert_eq!(s.doc.story(story).unwrap(), &blocks, "the same content is stored before and after Create Link");
    assert_eq!(result, Err(CmdError::Failed("the text box to link to must be empty".into())), "target placements: {before} → {after}");
    assert_eq!(after, before);
    assert!(s.doc.text_box_chains().is_empty());
    assert_eq!(s.undo_depth(), undo);
}

#[test]
fn create_link_refuses_a_picture_only_destination() {
    use wordcraft_layout::display::{Draw, page_display};

    fn pictures(draws: &[Draw]) -> usize {
        draws
            .iter()
            .map(|draw| match draw {
                Draw::Image { .. } => 1,
                Draw::Clip { items, .. } | Draw::Rotated { items, .. } | Draw::Turned { items, .. } => pictures(items),
                Draw::Figure { draws, .. } => pictures(draws),
                _ => 0,
            })
            .sum()
    }

    let (mut s, source, target) = create_link_fixture();
    let data = super::super::insert::base64_encode(&png(19, 13));
    s.run("insert.picture", &json!({"data": data, "width": 38})).unwrap();
    assert_create_link_preserves_occupied_destination(s, source, target, |s, _| {
        s.layout().pages.iter().map(|page| pictures(&page_display(&s.doc, page, &Default::default()))).sum()
    });
}

#[test]
fn create_link_refuses_a_table_with_empty_cells() {
    use wordcraft_layout::Placed;

    let (mut s, source, target) = create_link_fixture();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert_create_link_preserves_occupied_destination(s, source, target, |s, story| {
        s.layout().pages.iter().flat_map(|page| &page.items).filter(|it| matches!(it, Placed::Cell { story: st, .. } if *st == story)).count()
    });
}

#[test]
fn create_link_allows_empty_or_whitespace_destinations() {
    for (text, can_link) in [("", true), ("  \u{a0}\t", true), ("Existing destination text", false)] {
        let (mut s, source, target) = create_link_fixture();
        if !text.is_empty() {
            s.run("text.insert", &json!({"text": text})).unwrap();
        }
        s.run("select.objects", &json!({"index": 0})).unwrap();
        let result = s.run("shape.link", &json!({"target": 1}));
        if can_link {
            assert!(result.is_ok(), "{text:?}: {result:?}");
            assert_eq!(s.doc.text_box_chains(), vec![vec![source, target]]);
        } else {
            assert_eq!(result, Err(CmdError::Failed("the text box to link to must be empty".into())));
            assert!(s.doc.text_box_chains().is_empty());
        }
    }
}

#[test]
fn create_link_refuses_manual_breaks() {
    for br in [wordcraft_doc::para::LINE_BREAK, wordcraft_doc::para::PAGE_BREAK, wordcraft_doc::para::COLUMN_BREAK] {
        let (mut s, _source, target) = create_link_fixture();
        let br_str = br.to_string();
        s.run("text.insert", &json!({"text": br_str})).unwrap();
        s.run("select.objects", &json!({"index": 0})).unwrap();
        let result = s.run("shape.link", &json!({"target": 1}));
        assert_eq!(result, Err(CmdError::Failed("the text box to link to must be empty".into())), "break {br:?}");
        assert!(s.doc.text_box_chains().is_empty());
        assert_eq!(s.doc.plain_text(StoryRef::Part(target)), br_str);
    }
}
