use super::*;

#[test]
fn rejecting_tracked_inline_fields_restores_the_original_text_after_reopening() {
    for (command, params) in
        [("insert.field", json!({"instr":"PAGE"})), ("insert.pageNumber", json!({"position":"current"})), ("insert.dateTime", json!({"update":true}))]
    {
        for protected in [false, true] {
            let mut s = Session::new(wordcraft_doc::Document::from_text("Before text after"));
            if protected {
                s.run("review.restrict", &json!({"mode":"trackedChanges"})).unwrap();
            } else {
                s.run("review.trackChanges", &json!({"value":true})).unwrap();
            }
            s.run("select.text", &json!({"text":"text"})).unwrap();
            s.run(command, &params).unwrap();
            let p = s.doc.para_at(&s.sel.focus).unwrap();
            let (off, _) = p.objects_with_offsets().find(|(_, obj)| matches!(obj, InlineObject::Field { .. })).expect("inserted field");
            let changes = s.run("review.changes", &json!({})).unwrap();
            assert!(
                changes.as_array().unwrap().iter().any(|change| {
                    change["kind"] == "insert" && change["start"]["off"] == off && change["end"]["off"] == off + wordcraft_doc::para::OBJ.len_utf8()
                }),
                "{command}: {changes}"
            );
            let bytes = wordcraft_docx::write(&s.doc).unwrap();
            let mut reopened = Session::new(wordcraft_docx::read(&bytes).unwrap());
            if protected {
                reopened.run("review.restrict", &json!({"stop":true})).unwrap();
            }
            reopened.run("review.rejectAll", &json!({})).unwrap();
            assert_eq!(reopened.doc.plain_text(StoryRef::Body), "Before text after", "{command}");
            assert!(reopened.doc.para_at(&Pos::body(0, 0)).unwrap().objects.is_empty());
        }
    }
}

/// #3619: a huge finite width can't make a tall picture's height infinite, which a `.json` save
/// writes as `null` and can't read back.
#[test]
fn a_huge_picture_width_keeps_the_size_finite() {
    let img = image::RgbaImage::from_pixel(2, 400, image::Rgba([10, 20, 30, 255]));
    let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(img).clone(), image::ImageFormat::Png).unwrap();
    let mut s = Session::new(wordcraft_doc::Document::new());
    let r = s.run("insert.picture", &json!({"data": base64_encode(&png), "width": 3e38})).unwrap();
    let (w, h) = (r["width"].as_f64().unwrap(), r["height"].as_f64().unwrap());
    assert!(w.is_finite() && h.is_finite() && (h / w - 200.0).abs() < 0.01, "{w} x {h}");
    let saved = crate::io::save_bytes("a.json", &s.doc).unwrap();
    assert!(crate::io::open_bytes("a.json", &saved).is_ok());
}

/// A 4 × 4 RGB TIFF that says its strips are JPEG (they aren't): its header still reads.
fn jpeg_strip_tiff() -> Vec<u8> {
    let mut t =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(4, 4).clone()), image::ImageFormat::Tiff).unwrap();
    assert_eq!(&t[..4], b"II*\0");
    let ifd = u32::from_le_bytes(t[4..8].try_into().unwrap()) as usize;
    let n = usize::from(u16::from_le_bytes([t[ifd], t[ifd + 1]]));
    let e = (0..n).map(|i| ifd + 2 + 12 * i).find(|&e| t[e..e + 2] == 259u16.to_le_bytes()).unwrap();
    t[e + 8..e + 10].copy_from_slice(&7u16.to_le_bytes());
    t
}

/// #3645: a TIFF with JPEG strips is never decoded, so it is neither inserted nor swapped in;
/// before, its readable header was all insertion looked at.
#[test]
fn tiffs_with_jpeg_strips_are_refused() {
    let tiff = jpeg_strip_tiff();
    assert_eq!(wordcraft_render::image_size(&tiff), Some((4, 4)), "its header reads");
    let mut s = Session::new(wordcraft_doc::Document::new());
    let e = s.run("insert.picture", &json!({"data": base64_encode(&tiff)})).unwrap_err().to_string();
    assert!(e.contains("TIFF"), "{e}");
    assert!(s.doc.media.is_empty());
    let plain =
        wordcraft_geom::picture::encode_format(&image::DynamicImage::from(image::RgbImage::new(4, 4).clone()), image::ImageFormat::Tiff).unwrap();
    s.run("insert.picture", &json!({"data": base64_encode(&plain)})).unwrap();
    let e = s.run("picture.change", &json!({"data": base64_encode(&tiff)})).unwrap_err().to_string();
    assert!(e.contains("TIFF"), "{e}");
    assert_eq!(s.doc.media.len(), 1);
}

/// Closing the header or footer (Esc, the ribbon) puts the caret back where it was in the
/// body, not on page 1 (#3331).
#[test]
fn close_header_returns_to_the_body_selection() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "One"})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Two words here"})).unwrap();
    s.run("select.text", &json!({"text": "words"})).unwrap();
    let before = s.sel.clone();
    // A header written to stays.
    s.run("insert.editHeader", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Head"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, before);
    // An empty one made by a double-click on page 2 is taken away again.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, before);
    assert_eq!(s.doc.last_section.footers, Default::default());
}

/// #960: editing the header of a page that has none creates the one that page shows (first
/// page, even page or default); typing goes into it, and closing an unwritten one takes it
/// away again so the saved file stays as it was.
#[test]
fn edit_header_on_a_page_creates_its_slot() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "One"})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Two"})).unwrap();
    assert_eq!(s.layout().pages.len(), 2);
    // Plain document: the default header, then closing it unwritten leaves no header.
    let r = s.run("insert.editHeader", &json!({"page": 1})).unwrap();
    let id = r["story"].as_u64().unwrap() as u32;
    assert_eq!(s.sel.focus.story, StoryRef::Part(id));
    assert_eq!(s.doc.last_section.headers.default, Some(id));
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.doc.last_section.headers, Default::default());
    assert!(!s.doc.parts.contains_key(&id));
    let back = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert!(back.parts.values().all(|p| !matches!(p.kind, PartKind::Header | PartKind::Footer)), "no empty header saved");
    // Written footer stays.
    let r = s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    let foot = r["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Foot"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.doc.last_section.footers.default, Some(foot));
    assert_eq!(s.layout().pages[1].footer_story, Some(foot));
    // Different first page: page 0's header is the first-page one, page 1's the default.
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    let first = s.run("insert.editHeader", &json!({"page": 0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Cover"})).unwrap();
    assert_eq!(s.doc.last_section.headers.first, Some(first));
    assert_eq!(s.doc.last_section.headers.default, None);
    // Odd & even: page 1 (page number 2) gets the even header.
    s.run("layout.differentOddEven", &json!({"value": true})).unwrap();
    let even = s.run("insert.editHeader", &json!({"page": 1})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Even"})).unwrap();
    assert_eq!(s.doc.last_section.headers.even, Some(even));
    // A page that shows a header edits that one; a junk page is an error, not a panic.
    assert_eq!(s.run("insert.editHeader", &json!({"page": 0})).unwrap()["story"].as_u64(), Some(first as u64));
    assert!(s.run("insert.editHeader", &json!({"page": 99})).is_err());
    assert!(s.run("insert.editHeader", &json!({"page": u64::MAX})).is_err());
}

/// #2826: with Different First Page on, Insert › Header and Edit Header with the caret on
/// page 1 give page 1 its own header; page 2 keeps the default one.
#[test]
fn different_first_page_header_is_reachable_from_page_one() {
    let mut s = two_pages();
    s.run("insert.header", &json!({"text": "Head"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    let head = s.doc.last_section.headers.default.unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    assert_eq!(s.layout().pages[0].header_story, None, "page 1 shows the empty first-page header");
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    let first = s.run("insert.header", &json!({"preset": "title"})).unwrap()["story"].as_u64().unwrap() as u32;
    assert_ne!(first, head);
    assert_eq!(s.doc.last_section.headers.first, Some(first));
    let pages = s.layout().pages.clone();
    assert_eq!((pages[0].header_story, pages[1].header_story), (Some(first), Some(head)));
    // Edit Footer from page 1 (no page given): page 1's own footer, not the default.
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    let foot = s.run("insert.editFooter", &json!({})).unwrap()["story"].as_u64().unwrap() as u32;
    assert_eq!((s.doc.last_section.footers.first, s.doc.last_section.footers.default), (Some(foot), None));
}

#[test]
fn removing_a_first_page_header_or_footer_keeps_the_default() {
    let mut s = two_pages();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    for (cmd, page, text) in [
        ("insert.editHeader", 0, "Cover header"),
        ("insert.editHeader", 1, "Default header"),
        ("insert.editFooter", 0, "Cover footer"),
        ("insert.editFooter", 1, "Default footer"),
    ] {
        s.run(cmd, &json!({"page": page})).unwrap();
        s.run("text.insert", &json!({"text": text})).unwrap();
        s.run("insert.closeHeader", &json!({})).unwrap();
    }
    let page_stories = |s: &mut Session| {
        let pages = &s.layout().pages;
        assert_eq!(pages.len(), 2);
        [(pages[0].header_story, pages[0].footer_story), (pages[1].header_story, pages[1].footer_story)]
    };
    let [first, default] = page_stories(&mut s);
    assert!(first.0.is_some() && first.1.is_some());
    assert!(default.0.is_some() && default.1.is_some());
    assert_ne!(first, default);

    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("insert.removeHeader", &json!({})).unwrap();
    assert_eq!(page_stories(&mut s), [(None, first.1), default]);
    assert_eq!(s.sel.focus.story, StoryRef::Body);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(page_stories(&mut s), [first, default]);
    s.run("insert.closeHeader", &json!({})).unwrap();

    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("insert.removeFooter", &json!({})).unwrap();
    assert_eq!(page_stories(&mut s), [(first.0, None), default]);
    assert_eq!(s.sel.focus.story, StoryRef::Body);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(page_stories(&mut s), [first, default]);
}

#[test]
fn refused_first_page_removal_keeps_the_selection_for_close_header_and_footer() {
    let mut s = two_pages();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    for (edit, text) in [("insert.editHeader", "Cover header"), ("insert.editFooter", "Cover footer")] {
        s.run(edit, &json!({"page": 0})).unwrap();
        s.run("text.insert", &json!({"text": text})).unwrap();
        s.run("insert.closeHeader", &json!({})).unwrap();
    }
    s.run("select.text", &json!({"text": "Two"})).unwrap();
    s.run("review.restrict", &json!({"exception": "add"})).unwrap();
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    let body_selection = s.sel.clone();
    assert_eq!(s.selected_text(), "Two");
    let before = s.doc.clone();

    for (edit, remove) in [("insert.editHeader", "insert.removeHeader"), ("insert.editFooter", "insert.removeFooter")] {
        s.run(edit, &json!({"page": 0})).unwrap();
        let editing = s.sel.clone();
        assert!(s.in_header_footer());
        let error = s.run(remove, &json!({})).unwrap_err().to_string();
        assert!(error.contains("only the editable regions"), "{error}");
        assert_eq!(s.doc, before);
        assert_eq!(s.sel, editing, "the refusal leaves the editor in the first-page story");

        s.run("insert.closeHeader", &json!({})).unwrap();
        assert_eq!(s.sel, body_selection, "explicit Close returns to the saved selection after {remove}");
    }
}

#[test]
fn removing_an_inherited_first_page_header_keeps_the_previous_section() {
    let mut s = two_pages();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    let first = s.run("insert.editHeader", &json!({"page": 0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Cover header"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Section two"})).unwrap();
    s.run("layout.differentFirstPage", &json!({"value": true})).unwrap();
    // Start with a linked first-page slot in the later section.
    s.doc.last_section.headers.first = None;
    s.touch();
    let page = s.layout().pages.iter().position(|page| page.section == 1).unwrap();
    assert_eq!(s.layout().pages[page].header_story, Some(first));
    s.run("insert.editHeader", &json!({"page": page})).unwrap();
    s.run("insert.removeHeader", &json!({})).unwrap();
    let blank = s.doc.last_section.headers.first.unwrap();
    assert_ne!(blank, first);
    assert_eq!(s.layout().pages[0].header_story, Some(first));
    assert_eq!(s.layout().pages[page].header_story, Some(blank));
    assert!(s.doc.para(StoryRef::Part(blank), &Path(vec![0])).unwrap().text.is_empty());

    let saved = wordcraft_docx::write(&s.doc).unwrap();
    let mut reopened = Session::new(wordcraft_docx::read(&saved).unwrap());
    let reopened_layout = reopened.layout();
    let cover = reopened_layout.pages[0].header_story.unwrap();
    let blank = reopened_layout.pages.iter().find(|page| page.section == 1).unwrap().header_story.unwrap();
    assert_eq!(reopened.doc.para(StoryRef::Part(cover), &Path(vec![0])).unwrap().text.as_str(), "Cover header");
    assert!(reopened.doc.para(StoryRef::Part(blank), &Path(vec![0])).unwrap().text.is_empty());
}

fn two_pages() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "One"})).unwrap();
    s.run("insert.pageBreak", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Two"})).unwrap();
    s
}

fn headers(s: &Session) -> usize {
    s.doc.parts.values().filter(|p| matches!(p.kind, PartKind::Header | PartKind::Footer)).count()
}

/// #960 review: making a header is an edit — a read-only document refuses it (an existing
/// header can still be gone into), and Undo takes a made one away again.
#[test]
fn creating_a_header_is_an_undoable_protected_edit() {
    let mut s = two_pages();
    s.doc.settings.protection = Some("readOnly".into());
    assert!(s.run("insert.editHeader", &json!({"page": 0})).is_err(), "read only: no new header");
    assert!(s.run("insert.editFooter", &json!({})).is_err(), "read only: no new footer");
    assert_eq!(headers(&s), 0);
    s.doc.settings.protection = None;
    let id = s.run("insert.editHeader", &json!({"page": 1})).unwrap()["story"].as_u64().unwrap() as u32;
    assert!(s.doc.parts.contains_key(&id));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(headers(&s), 0, "undo takes the new header away");
    assert_eq!(s.doc.last_section.headers, Default::default());
    // Going into one that is there is no edit: allowed read-only, and no undo step.
    let id = s.run("insert.editHeader", &json!({"page": 0})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Head"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    let steps = s.undo_labels().len();
    s.doc.settings.protection = Some("readOnly".into());
    assert_eq!(s.run("insert.editHeader", &json!({"page": 1})).unwrap()["story"].as_u64(), Some(id as u64));
    assert_eq!(s.undo_labels().len(), steps);
}

/// Going into a header or footer that is there and out again leaves a saved document saved, so
/// closing it asks nothing.
#[test]
fn a_visit_to_an_existing_header_or_footer_leaves_no_unsaved_changes() {
    let mut s = two_pages();
    for (insert, edit) in [("insert.header", "insert.editHeader"), ("insert.footer", "insert.editFooter")] {
        let made = s.run(insert, &json!({"text": "Draft"})).unwrap()["story"].as_u64().unwrap();
        s.run("insert.closeHeader", &json!({})).unwrap();
        s.dirty = false; // as a save leaves it
        let entered = s.run(edit, &json!({"page": 1})).unwrap()["story"].as_u64().unwrap();
        assert_eq!(entered, made, "{edit} enters the story that {insert} made");
        assert!(s.in_header_footer(), "{edit} goes into the one that is there");
        s.run("insert.closeHeader", &json!({})).unwrap();
        assert!(!s.dirty, "{edit} marked the document as edited");
    }
}

/// #960 review: a new header still empty isn't saved, even while it is open; and one an Undo
/// brings back after closing is taken away on the next close.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_empty_new_header_is_never_saved() {
    let dir = std::env::temp_dir().join(format!("wordcraft-hf960-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("x.docx");
    let mut s = two_pages();
    s.run("insert.editHeader", &json!({"page": 0})).unwrap();
    s.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap();
    let back = wordcraft_docx::read(&std::fs::read(&path).unwrap()).unwrap();
    assert!(back.parts.values().all(|p| p.kind != PartKind::Header), "no empty header saved");
    assert_eq!(headers(&s), 1, "still open for typing");
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(headers(&s), 0);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(headers(&s), 1, "undo brings it back");
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(headers(&s), 0, "and the next close takes it away again");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #960 review: with no header anywhere, one made on a later section's page goes in the first
/// section, linked through to the later ones (Word's "Link to Previous" default); with Odd &
/// Even on and only a default header, an even page edits the one it shows.
#[test]
fn new_header_links_to_previous_and_even_pages_edit_what_they_show() {
    let mut s = two_pages();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Three"})).unwrap();
    let pages = s.layout().pages.len();
    assert!(pages >= 3 && s.layout().pages[pages - 1].section == 1, "a second section");
    let id = s.run("insert.editHeader", &json!({"page": pages - 1})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "All"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert!(s.layout().pages.iter().all(|p| p.header_story == Some(id)), "every page shows it");
    assert_eq!(s.doc.sections()[0].1.headers.default, Some(id));
    s.run("layout.differentOddEven", &json!({"value": true})).unwrap();
    assert_eq!(s.layout().pages[1].header_story, Some(id));
    assert_eq!(s.run("insert.editHeader", &json!({"page": 1})).unwrap()["story"].as_u64(), Some(id as u64));
    assert_eq!(s.doc.sections()[0].1.headers.even, None, "nothing made");
}

/// Edit Header from the body on a later section's page makes the header in the first section,
/// linked through to every page, as on main: the caret's page selects the page, not the section.
#[test]
fn edit_header_from_the_body_links_to_previous_sections() {
    let mut s = two_pages();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("text.insert", &json!({"text": "Three"})).unwrap();
    let pages = s.layout().pages.len();
    assert!(pages >= 3 && s.layout().pages[pages - 1].section == 1, "a second section");
    s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
    let id = s.run("insert.editHeader", &json!({})).unwrap()["story"].as_u64().unwrap() as u32;
    s.run("text.insert", &json!({"text": "Draft"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert!(s.layout().pages.iter().all(|p| p.header_story == Some(id)), "every page shows it");
    assert_eq!(s.doc.sections()[0].1.headers.default, Some(id), "made in the first section");
    assert_eq!(s.doc.sections()[1].1.headers.default, None, "the later section inherits it");
}

#[test]
fn base64_round_trip() {
    let data = b"hello world!?";
    assert_eq!(base64_decode(&base64_encode(data)).unwrap(), data);
    assert!(base64_decode("!!!").is_none());
}

/// Every bookmark mark in the body, in order: (paragraph, start or end, name).
fn bookmark_marks(s: &Session) -> Vec<(usize, bool, String)> {
    let mut out = Vec::new();
    for (i, path) in s.doc.para_paths(StoryRef::Body).iter().enumerate() {
        let p = s.doc.para(StoryRef::Body, path).unwrap();
        for off in p.object_offsets() {
            match p.object_at(off) {
                Some(InlineObject::BookmarkStart { name }) => out.push((i, true, name.clone())),
                Some(InlineObject::BookmarkEnd { name }) => out.push((i, false, name.clone())),
                _ => {}
            }
        }
    }
    out
}

/// Insert › Bookmark › Delete (#1236): a bookmark across two paragraphs loses both its marks,
/// the text and the selection stay where they were, and one undo brings it back. Go To
/// selects the bookmark's text, as in Word.
#[test]
fn deleting_a_bookmark_removes_its_start_and_end() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha beta\ngamma delta"));
    s.sel = Selection { anchor: Pos::body(0, 6), focus: Pos::body(1, 5) };
    s.run("insert.bookmark", &json!({"name": "Across"})).unwrap();
    assert_eq!(bookmark_marks(&s), vec![(0, true, "Across".into()), (1, false, "Across".into())]);
    s.run("edit.goto", &json!({"bookmark": "Across"})).unwrap();
    let picked = s.selected_text();
    assert!(picked.starts_with("beta") && picked.ends_with("gamma"), "{picked:?}");
    s.run("select.text", &json!({"text": "delta"})).unwrap();
    s.run("insert.deleteBookmark", &json!({"name": "Across"})).unwrap();
    assert!(bookmark_marks(&s).is_empty(), "{:?}", bookmark_marks(&s));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha beta\ngamma delta");
    assert_eq!(s.selected_text(), "delta", "the selection stays on its text");
    assert!(s.run("insert.deleteBookmark", &json!({"name": "Across"})).is_err(), "gone");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(bookmark_marks(&s).len(), 2, "one undo step");
}

/// Adding a bookmark under a name in use moves it, and the old end goes too — it was only
/// looked for in the start's paragraph, so a bookmark across paragraphs left a stray end.
#[test]
fn adding_a_bookmark_again_moves_all_of_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha beta\ngamma delta"));
    s.sel = Selection { anchor: Pos::body(0, 6), focus: Pos::body(1, 5) };
    s.run("insert.bookmark", &json!({"name": "Spot"})).unwrap();
    s.run("select.text", &json!({"text": "delta"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Spot"})).unwrap();
    assert_eq!(bookmark_marks(&s), vec![(1, true, "Spot".into()), (1, false, "Spot".into())]);
    assert_eq!(crate::cmd::references::bookmark_text(&s.doc, "Spot").as_deref(), Some("delta"));
}

/// #3491: Bookmark names are validated by Unicode character count and character classes.
#[test]
fn bookmark_name_validation_rules() {
    // Valid names:
    assert!(bookmark_name_ok("Mark1"));
    assert!(bookmark_name_ok("A"));
    assert!(bookmark_name_ok("Alpha_Beta_123"));
    // Valid leading underscore (Word hidden bookmarks, e.g. _Toc, _Ref, _Hidden):
    assert!(bookmark_name_ok("_Hidden"));
    assert!(bookmark_name_ok("_foo"));
    // Valid 27-character Unicode Cyrillic name (51 UTF-8 bytes):
    assert!(bookmark_name_ok("быстрый_доступ_к_документам"));
    // Valid 40-character name:
    let exactly_40 = "a".repeat(40);
    assert!(bookmark_name_ok(&exactly_40));
    let exactly_40_unicode = "я".repeat(40);
    assert!(bookmark_name_ok(&exactly_40_unicode));

    // Invalid: empty
    assert!(!bookmark_name_ok(""));
    // Invalid: leading digit
    assert!(!bookmark_name_ok("1mark"));
    // Invalid: symbols / punctuation
    assert!(!bookmark_name_ok("a&b"));
    assert!(!bookmark_name_ok("a!b"));
    assert!(!bookmark_name_ok("a-b"));
    assert!(!bookmark_name_ok("a.b"));
    assert!(!bookmark_name_ok("foo bar"));
    // Invalid: more than 40 characters
    assert!(!bookmark_name_ok(&"a".repeat(41)));
    assert!(!bookmark_name_ok(&"я".repeat(41)));

    // Verification through `insert.bookmark` command
    let mut s = Session::new(wordcraft_doc::Document::from_text("Test content"));
    assert!(s.run("insert.bookmark", &json!({"name": "быстрый_доступ_к_документам"})).is_ok());
    assert!(s.run("insert.bookmark", &json!({"name": "_Hidden"})).is_ok());
    assert!(s.run("insert.bookmark", &json!({"name": "1mark"})).is_err());
    assert!(s.run("insert.bookmark", &json!({"name": "a&b"})).is_err());
    assert!(s.run("insert.bookmark", &json!({"name": "a!b"})).is_err());
}

/// Insert › Symbol with a font: only the symbol takes it, the caret's font carries on after.
#[test]
fn a_mixed_symbol_string_keeps_symbols_and_text_apart() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("a"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.symbol", &json!({"char": "\u{F041}A", "font": "My Custom Font"})).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props_of_char(1).sym_font.as_deref(), Some("My Custom Font"), "the private-use glyph");
    assert_eq!(p.props_of_char(4).sym_font, None, "the plain letter");
    assert_eq!(p.props_of_char(4).font.as_deref(), Some("My Custom Font"));
}

#[test]
fn an_astral_symbol_stays_text_in_its_font() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("a"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.symbol", &json!({"char": "\u{1F600}", "font": "Wingdings"})).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.props_of_char(1).sym_font, None, "w:sym can't hold it");
    assert_eq!(p.props_of_char(1).font.as_deref(), Some("Wingdings"));
}

#[test]
fn symbol_takes_its_own_font() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("ab"));
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.symbol", &json!({"char": "\u{2665}", "font": "DejaVu Sans"})).unwrap();
    s.run("text.insert", &json!({"text": "c"})).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(p.text, "ab\u{2665}c");
    assert_eq!(p.props_of_char(2).font.as_deref(), Some("DejaVu Sans"), "the symbol");
    assert_eq!(p.props_of_char(5).font, None, "typing after it (byte offsets)");
    assert!(s.run("insert.symbol", &json!({"char": ""})).is_err());
}

#[test]
fn date_pictures_keep_quoted_text() {
    // Text in single quotes is shown as it is (Word's date-time picture); two quotes are one.
    assert_eq!(format_date_parts("H' o''clock'", 2026, 10, 21, (8, 0, 0), 0), "8 o'clock");
    assert_eq!(format_date_parts("'Day' d 'at' h", 2026, 10, 21, (17, 0, 0), 0), "Day 21 at 5");
    // An unclosed quote runs to the end.
    assert_eq!(format_date_parts("yyyy 'and so", 2026, 10, 21, (0, 0, 0), 0), "2026 and so");
    // Two quotes outside quoted text are one too (an apostrophe), not an empty quoted text.
    assert_eq!(format_date_parts("yyyy '' MM", 2026, 10, 21, (0, 0, 0), 0), "2026 ' 10");
    assert_eq!(format_date_parts("d''MM", 2026, 10, 21, (0, 0, 0), 0), "21'10");
    // Bare `a` is literal, not AM/PM (#3488).
    assert_eq!(format_date_parts("yyyy a", 2026, 10, 21, (14, 30, 0), 0), "2026 a");
}

#[test]
fn date_pictures() {
    // Word accepts either case for the day and year instructions.
    assert_eq!(format_date_parts("MM/DD/YYYY", 2026, 10, 21, (17, 27, 3), 0), "10/21/2026");
    assert_eq!(format_date_parts("D MMMM YYYY", 2026, 10, 21, (17, 27, 3), 0), "21 October 2026");
    // Both 12-hour instructions pad a single-digit hour; only the 12-hour one wraps at noon.
    assert_eq!(format_date_parts("hh:mm", 2026, 10, 21, (17, 27, 3), 0), "05:27");
    assert_eq!(format_date_parts("h:mm", 2026, 10, 21, (17, 27, 3), 0), "5:27");
    assert_eq!(format_date_parts("HH:mm", 2026, 10, 21, (5, 7, 3), 0), "05:07");
    let d = format_date("yyyy-MM-dd");
    assert_eq!(d.len(), 10);
    assert!(format_date("MMMM d, yyyy").contains(", "));
    let t = format_date("h:mm:ss am/pm");
    assert!(t.ends_with(" AM") || t.ends_with(" PM"), "{t}");
    assert_eq!(t.matches(':').count(), 2, "{t}");
    use super::super::references::date_picture;
    assert_eq!(date_picture(r#"DATE \@ "MMMM d, yyyy" \* MERGEFORMAT"#).as_deref(), Some("MMMM d, yyyy"));
    assert_eq!(date_picture(r#"TIME \@ HH:mm"#).as_deref(), Some("HH:mm"));
    assert_eq!(date_picture("DATE"), None);
}

/// #8384: Word accepts `A/P` and `a/p` as day-period tokens and displays the same `AM`/`PM` as
/// `am/pm` (Word's date-field reference). The token must not print as literal text.
#[test]
fn date_pictures_take_the_day_period_token() {
    let at = |h: u32, m: u32, pic: &str| format_date_parts(pic, 2026, 10, 21, (h, m, 0), 0);

    // Afternoon and morning, with the 12-hour clock's no-leading-zero hour.
    assert_eq!(at(17, 27, "h:mm A/P"), "5:27 PM");
    assert_eq!(at(5, 7, "h:mm A/P"), "5:07 AM");
    // Noon is PM, midnight is AM, and both show 12.
    assert_eq!(at(12, 0, "h:mm A/P"), "12:00 PM");
    assert_eq!(at(0, 0, "h:mm A/P"), "12:00 AM");

    // Lowercase and mixed-case tokens are accepted and print the same day period.
    assert_eq!(at(17, 27, "h:mm a/p"), "5:27 PM");
    assert_eq!(at(5, 7, "h:mm a/p"), "5:07 AM");
    assert_eq!(at(17, 27, "h:mm A/p"), "5:27 PM");
    assert_eq!(at(5, 7, "h:mm a/P"), "5:07 AM");

    // Quoted text stays literal.
    assert_eq!(at(17, 27, "h:mm 'A/P'"), "5:27 A/P");

    // The token is exactly three characters; the next one is not consumed.
    assert_eq!(at(17, 27, "h:mm A/Px"), "5:27 PMx");
    // A picture may begin with the token.
    assert_eq!(at(17, 27, "A/P h:mm"), "PM 5:27");

    // The existing `am/pm` token is unchanged, including noon and midnight.
    assert_eq!(at(17, 27, "h:mm am/pm"), "5:27 PM");
    assert_eq!(at(5, 7, "h:mm am/pm"), "5:07 AM");
    assert_eq!(at(12, 0, "h:mm am/pm"), "12:00 PM");
    assert_eq!(at(0, 0, "h:mm am/pm"), "12:00 AM");
}

/// #1707: Insert ▸ Date & Time and DATE/TIME fields use the local civil date, time and
/// weekday, not UTC's.
#[test]
fn format_date_uses_the_local_offset() {
    // Noon on Saturday 31 October in New Zealand (UTC+13) is 2026-10-30T23:00:00Z.
    assert_eq!(format_date_at("dddd, MMMM d, yyyy h:mm am/pm", 1_793_401_200, 13 * 3600), "Saturday, October 31, 2026 12:00 PM");
    assert_eq!(format_date_at("M/d/yyyy H:mm", 1_793_498_400, -5 * 3600), "10/31/2026 21:00");
    assert_eq!(format_date_at("M/d/yyyy H:mm", 1_793_401_200, 0), "10/30/2026 23:00");
}

#[test]
fn local_civil_date_follows_the_utc_offset() {
    let pic = "dddd d MMMM yyyy HH:mm";
    let show = |unix: u64, off: i64| {
        let (y, m, d, hms, days) = crate::cmd::local_civil(unix, off);
        format_date_parts(pic, y, m as usize, d, hms, days)
    };
    // 2026-10-30T23:00:00Z in New Zealand (UTC+13) is Saturday 31 October, noon.
    assert_eq!(show(1_793_401_200, 13 * 3600), "Saturday 31 October 2026 12:00");
    // 2026-11-01T02:00:00Z at UTC-5 is still Saturday 31 October, 21:00.
    assert_eq!(show(1_793_498_400, -5 * 3600), "Saturday 31 October 2026 21:00");
    // Offset 0 is UTC.
    assert_eq!(show(1_793_401_200, 0), "Friday 30 October 2026 23:00");
    // Near the epoch with a negative offset: the day before 1970, no overflow.
    assert_eq!(show(0, -3600), "Wednesday 31 December 1969 23:00");
    // Hostile values never panic.
    let _ = crate::cmd::local_civil(u64::MAX, i64::MAX);
    let _ = crate::cmd::local_civil(u64::MAX, i64::MIN);
    let _ = crate::cmd::local_civil(0, i64::MIN);
    // The machine's zone is a real offset (within ±26 h) and asking never panics.
    for unix in [0, 1_793_401_200, u64::MAX] {
        assert!(crate::cmd::local_offset_secs(unix).abs() <= 26 * 3600);
    }
}

/// The width of the first table's columns together.
fn new_table_width(s: &Session) -> f32 {
    s.doc.body.iter().find_map(|b| b.as_table()).map_or(0.0, |t| t.grid.iter().sum())
}

/// #6303: as in Word, Insert Table splits the text width of the section the caret is in among
/// the columns, not the first section's; in a section set in columns, the caret's column's.
#[test]
fn a_new_table_takes_the_width_of_the_caret_s_section_and_column() {
    let close = |a: f32, b: f32| (a - b).abs() < 0.5;
    // A landscape second section: 9" of text, not the first section's 6.5".
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "Portrait"})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
    let first = s.doc.sections().first().map(|(_, x)| x.text_width()).unwrap();
    let here = crate::cmd::page::sect(&s).text_width();
    assert!(close(first, 468.0) && close(here, 648.0), "{first} {here}");
    s.run("insert.table", &json!({"rows": 2, "cols": 3})).unwrap();
    assert!(close(new_table_width(&s), here), "{} in a section {here} wide", new_table_width(&s));

    // Narrow margins first, wide ones where the caret is: the table stays within them.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.margins", &json!({"preset": "narrow"})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.margins", &json!({"preset": "wide"})).unwrap();
    let here = crate::cmd::page::sect(&s).text_width();
    assert!(here < s.doc.sections().first().map(|(_, x)| x.text_width()).unwrap() - 100.0);
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(close(new_table_width(&s), here), "{} in a section {here} wide", new_table_width(&s));

    // Two equal columns: one column's width.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"count": 2, "space": 36.0})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(close(new_table_width(&s), 216.0), "{}", new_table_width(&s));

    // Unequal columns: the width of the column the caret is in.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"widths": [[144.0, 36.0], [288.0, 0.0]]})).unwrap();
    s.run("text.insert", &json!({"text": "Left"})).unwrap();
    s.run("layout.break", &json!({"kind": "column"})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(close(new_table_width(&s), 288.0), "{}", new_table_width(&s));
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"widths": [[144.0, 36.0], [288.0, 0.0]]})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(close(new_table_width(&s), 144.0), "{}", new_table_width(&s));

    // A single-section document is as before.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.table", &json!({"rows": 1, "cols": 4})).unwrap();
    assert!(close(new_table_width(&s), 468.0), "{}", new_table_width(&s));
}

/// #6303 review: Draft, Web and Outline views lay the text out in one column, but the table
/// still takes the width of the column the caret is in on the printed page, in a left-to-right
/// and in a right-to-left section.
#[test]
fn a_new_table_takes_the_caret_s_column_in_every_view() {
    use wordcraft_layout::ViewMode;
    let close = |a: f32, b: f32| (a - b).abs() < 0.5;
    for mode in [ViewMode::Print, ViewMode::Draft, ViewMode::Web, ViewMode::Outline] {
        for rtl in [false, true] {
            // The first column is 144 pt wide, the second 288, at either side.
            let (first, second) = (144.0, 288.0);
            for in_second in [false, true] {
                let mut s = Session::new(wordcraft_doc::Document::new());
                s.run("layout.columns", &json!({"widths": [[144.0, 36.0], [288.0, 0.0]]})).unwrap();
                if rtl {
                    s.run("layout.sectionRtl", &json!({"value": true})).unwrap();
                }
                if in_second {
                    s.run("text.insert", &json!({"text": "First"})).unwrap();
                    s.run("layout.break", &json!({"kind": "column"})).unwrap();
                }
                s.view.mode = mode;
                s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
                let want = if in_second { second } else { first };
                assert!(close(new_table_width(&s), want), "{mode:?} rtl={rtl} second={in_second}: {}", new_table_width(&s));
            }
        }
    }
}

/// #6303 review: unequal columns with no space between them share an edge, where the caret
/// stands at the start of the second column. The table takes the second column's width.
#[test]
fn a_new_table_at_the_start_of_a_touching_column_takes_that_column_s_width() {
    let close = |a: f32, b: f32| (a - b).abs() < 0.5;
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"widths": [[144.0, 0.0], [324.0, 0.0]]})).unwrap();
    s.run("text.insert", &json!({"text": "Left"})).unwrap();
    s.run("layout.break", &json!({"kind": "column"})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(close(new_table_width(&s), 324.0), "{}", new_table_width(&s));
}

/// #6303 review: with a selection across a section break, Insert Table first deletes the
/// selection; the table takes the width of the section it ends up in, whichever way the
/// selection was made.
#[test]
fn a_new_table_replacing_a_selection_across_sections_takes_its_own_section_s_width() {
    for backward in [false, true] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "Portrait"})).unwrap();
        s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
        s.run("layout.orientation", &json!({"value": "landscape"})).unwrap();
        s.run("text.insert", &json!({"text": "Landscape"})).unwrap();
        let widths: Vec<f32> = s.doc.sections().iter().map(|(_, x)| x.text_width()).collect();
        assert_eq!(widths.len(), 2, "{widths:?}");
        let last = s.doc.body.len() as u32 - 1;
        let (a, b) = (Pos { story: StoryRef::Body, path: Path(vec![0]), off: 4 }, Pos { story: StoryRef::Body, path: Path(vec![last]), off: 4 });
        s.sel = if backward { Selection { anchor: b, focus: a } } else { Selection { anchor: a, focus: b } };
        let before = s.doc.plain_text(StoryRef::Body);
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        let at = s.doc.body.iter().position(|b| b.as_table().is_some()).unwrap();
        let own = s.doc.sections().get(s.doc.section_index_of(at)).map(|(_, x)| x.text_width()).unwrap();
        assert!((new_table_width(&s) - own).abs() < 0.5, "backward={backward}: {} in a section {own} wide ({widths:?})", new_table_width(&s));
        // Deleting the selection and inserting the table are one step to undo.
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(s.doc.plain_text(StoryRef::Body), before, "backward={backward}");
    }
}

/// #6303 review: in a right-to-left section the columns run leftwards, the first at the right.
/// The table takes the width of the column the caret is in, read by its left edge.
#[test]
fn a_new_table_in_a_right_to_left_section_takes_its_column_s_width() {
    let close = |a: f32, b: f32| (a - b).abs() < 0.5;
    for (widths, first, second) in [(json!([[144.0, 36.0], [288.0, 0.0]]), 144.0, 288.0), (json!([[144.0, 0.0], [324.0, 0.0]]), 144.0, 324.0)] {
        // The first column, at the right.
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("layout.columns", &json!({"widths": widths})).unwrap();
        s.run("layout.sectionRtl", &json!({"value": true})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        assert!(close(new_table_width(&s), first), "{widths}: first column, {}", new_table_width(&s));
        // The second, at the left.
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("layout.columns", &json!({"widths": widths})).unwrap();
        s.run("layout.sectionRtl", &json!({"value": true})).unwrap();
        s.run("text.insert", &json!({"text": "First"})).unwrap();
        s.run("layout.break", &json!({"kind": "column"})).unwrap();
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        assert!(close(new_table_width(&s), second), "{widths}: second column, {}", new_table_width(&s));
    }
}

/// #6303 review: the caret's column is read from the pages as they are once the selection is
/// deleted, not as they were laid out before. A selection from a right-to-left section into a
/// left-to-right one leaves the caret's paragraph in the left-to-right section's first column.
#[test]
fn a_new_table_replacing_a_selection_reads_the_caret_s_column_after_the_deletion() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("layout.columns", &json!({"widths": [[144.0, 36.0], [288.0, 0.0]]})).unwrap();
    s.run("layout.sectionRtl", &json!({"value": true})).unwrap();
    s.run("text.insert", &json!({"text": "Right"})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("layout.sectionRtl", &json!({"value": false})).unwrap();
    s.run("text.insert", &json!({"text": "Left"})).unwrap();
    let last = s.doc.body.len() as u32 - 1;
    s.sel = Selection {
        anchor: Pos { story: StoryRef::Body, path: Path(vec![0]), off: 2 },
        focus: Pos { story: StoryRef::Body, path: Path(vec![last]), off: 2 },
    };
    // The pages as the window last drew them.
    let _ = s.layout();
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    assert!(!crate::cmd::page::sect(&s).rtl, "the left-to-right section's properties are left");
    assert!((new_table_width(&s) - 144.0).abs() < 0.5, "{}", new_table_width(&s));
}

/// Close Header and Footer restores the body selection, with or without a page argument.
#[test]
fn close_header_preserves_original_body_selection() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("First paragraph.\nSecond paragraph with more text."));
    // Place caret at offset 7 in the second paragraph.
    s.sel = Selection::caret(Pos::new(StoryRef::Body, Path::top(1), 7));
    let original = s.sel.clone();

    // Edit footer from ribbon without a page argument.
    s.run("insert.editFooter", &json!({})).unwrap();
    assert!(s.in_header_footer());

    // Close header and footer.
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, original, "original body selection was preserved without page argument");

    // Edit footer explicitly specifying the page of the current section.
    s.sel = original.clone();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    assert!(s.in_header_footer());

    // Close header and footer.
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, original, "original body selection was preserved with same-section page argument");
}

/// Entering a header or footer on another section's page leaves the body caret that Close Header
/// and Footer returns to where it was (#3331); the page only picks the section commands act on.
#[test]
fn closing_a_header_on_another_sections_page_returns_to_the_body_caret() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("front\nbody"));
    s.run("select.text", &json!({"text": "front"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("layout.break", &json!({"kind": "nextPage"})).unwrap();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    s.run("text.insert", &json!({"text": "Footer on sec 0"})).unwrap();
    s.run("insert.closeHeader", &json!({})).unwrap();
    // The body caret stays in the first section, page 1 belongs to the second.
    let before = Selection::caret(Pos::new(StoryRef::Body, Path::top(0), 2));
    s.sel = before.clone();
    s.run("insert.editFooter", &json!({"page": 0})).unwrap();
    // A click into the footer on page 1's page, while the footer is open.
    s.run("insert.editFooter", &json!({"page": 1})).unwrap();
    assert!(s.in_header_footer());
    s.run("insert.closeHeader", &json!({})).unwrap();
    assert_eq!(s.sel, before);
}

#[test]
fn shared_base64_preserves_command_payload_bytes() {
    for (plain, encoded) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
        assert_eq!(super::objects::base64_encode(plain.as_bytes()), encoded);
    }
    let bytes: Vec<u8> = (0..513).map(|i| (i % 256) as u8).collect();
    for len in 0..=bytes.len() {
        let encoded = super::objects::base64_encode(&bytes[..len]);
        assert_eq!(encoded.len(), len.div_ceil(3) * 4);
        assert!(!encoded.contains(['\r', '\n']));
        assert_eq!(super::objects::base64_decode(&encoded), Some(bytes[..len].to_vec()));
    }
    assert_eq!(super::objects::base64_encode(&[251, 255, 255]), "+///");
    // The existing decoder intentionally accepts URL-safe symbols, whitespace and optional padding.
    assert_eq!(super::objects::base64_decode("-___"), Some(vec![251, 255, 255]));
    assert_eq!(super::objects::base64_decode("Z g\n"), Some(b"f".to_vec()));
    assert_eq!(super::objects::base64_decode("!!!!"), None);
}

/// Each paragraph of `lines` bookmarked whole, as Word keys them (`K0`, `K1`...).
fn keyed(lines: &[&str]) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text(&lines.join("\n")));
    for (i, line) in lines.iter().enumerate() {
        s.run("select.text", &json!({"text": line})).unwrap();
        s.run("insert.bookmark", &json!({"name": format!("K{i}")})).unwrap();
    }
    s
}

/// The words of the paragraph each bookmark starts in, in order.
fn bookmark_starts(s: &Session) -> Vec<(String, String)> {
    let paths = s.doc.para_paths(StoryRef::Body);
    bookmark_marks(s)
        .into_iter()
        .filter(|m| m.1)
        .map(|(i, _, name)| {
            let p = s.doc.para(StoryRef::Body, &paths[i]).unwrap();
            (name, p.text.replace(wordcraft_doc::para::OBJ, ""))
        })
        .collect()
}

/// Paragraphs copied or cut and pasted in front of a bookmarked paragraph: its bookmark stays
/// with its text, as in Word. The caret sits after the bookmark's start, and the paste split
/// the paragraph there, so the start went onto the pasted paragraph.
#[test]
fn pasting_in_front_of_a_bookmarked_paragraph_leaves_its_bookmark() {
    let lines = ["Upon termination return it", "Upon renewal bring it", "All personnel will keep it", "It is the duty to hold it", "Keep this copy"];
    let mut s = keyed(&lines);
    for (cmd, from, before) in [("edit.copy", "Upon termination", "Upon renewal"), ("edit.cut", "It is the duty", "All personnel")] {
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("select.text", &json!({"text": from})).unwrap();
        s.run("select.paragraph", &json!({})).unwrap();
        s.run(cmd, &json!({})).unwrap();
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("select.text", &json!({"text": before})).unwrap();
        s.run("caret.left", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
    }
    let starts = bookmark_starts(&s);
    for (i, line) in lines.iter().enumerate() {
        let on: Vec<&str> = starts.iter().filter(|(n, _)| *n == format!("K{i}")).map(|(_, t)| t.as_str()).collect();
        // The copy of the copied paragraph carries its bookmark too; every other stays alone.
        assert!(!on.is_empty() && on.iter().all(|t| t == line), "K{i}: {starts:?}");
        assert!(i == 0 || on.len() == 1, "K{i}: {starts:?}");
    }
    let order: Vec<String> = s.doc.plain_text(StoryRef::Body).lines().map(str::to_owned).collect();
    assert_eq!(order, [lines[0], lines[0], lines[1], lines[3], lines[2], lines[4]], "the paste lands in front of the paragraph");
}

/// Whole paragraphs pasted in front of a heading, or inside it: the words after the paste keep the heading's style.
/// They took the formatting of the paragraph that came after the copied ones, or of the last one pasted.
#[test]
fn a_heading_keeps_its_style_when_paragraphs_are_pasted_in_front_of_it() {
    let look = |s: &Session| -> Vec<(String, Option<String>, Option<Align>)> {
        let of = |path: &Path| s.doc.para(StoryRef::Body, path).unwrap();
        s.doc
            .para_paths(StoryRef::Body)
            .iter()
            .map(|p| (of(p).text.replace(wordcraft_doc::para::OBJ, ""), of(p).props.style.clone(), of(p).props.align))
            .collect()
    };
    let heading = || Some("Heading1".to_owned());
    for bookmarked in [false, true] {
        for (from, lead, want) in [
            // A whole paragraph; the one after it is right-aligned and isn't copied.
            (0, 0, vec![("Alpha", None, None), ("Title", heading(), None)]),
            (0, 2, vec![("TiAlpha", None, None), ("tle", heading(), None)]),
            // Two paragraphs, the last without its mark: its words join the heading.
            (1, 0, vec![("Alpha", None, None), ("BeTitle", heading(), None)]),
        ] {
            let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha\nBeta\nTitle\nEnd"));
            s.run("select.text", &json!({"text": "Beta"})).unwrap();
            s.run("para.alignRight", &json!({})).unwrap();
            s.run("select.text", &json!({"text": "Title"})).unwrap();
            s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
            if bookmarked {
                s.run("insert.bookmark", &json!({"name": "_Toc1"})).unwrap();
            }
            s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 2 * from) };
            s.run("edit.copy", &json!({})).unwrap();
            s.sel = Selection::caret(Pos::body(2, if bookmarked { wordcraft_doc::para::OBJ.len_utf8() } else { 0 } + lead));
            s.run("edit.paste", &json!({})).unwrap();
            let want: Vec<_> = want.into_iter().map(|(t, style, align)| (t.to_owned(), style, align)).collect();
            assert_eq!(look(&s)[2..4], want, "bookmarked: {bookmarked}, {lead} letters in");
            let on = usize::from(lead == 0);
            if bookmarked {
                assert_eq!(bookmark_starts(&s), [("_Toc1".to_owned(), want[on].0.clone())]);
            }
            s.run("edit.undo", &json!({})).unwrap();
            assert_eq!(look(&s)[2], ("Title".to_owned(), heading(), None));
            // Tracked and rejected, also a list in front of the bookmarked heading: all as it was.
            let before = s.doc.body.clone();
            s.doc.settings.track_changes = true;
            let list = json!({"html": "<ul><li>a</li><li>b</li></ul>"});
            for args in [Some(json!({})), bookmarked.then_some(list)].into_iter().flatten() {
                s.sel = Selection::caret(Pos::body(2, if bookmarked { wordcraft_doc::para::OBJ.len_utf8() } else { 0 } + lead));
                s.run("edit.paste", &args).unwrap();
                s.run("review.rejectAll", &json!({})).unwrap();
                assert!(s.doc.body == before, "bookmarked: {bookmarked}, {lead} letters in: {:?}", look(&s));
            }
        }
    }

    // Pasted right behind tracked typing: the paragraph's end is not part of that insertion.
    for tracked in [true, false] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("AB\nNext"));
        s.doc.settings.track_changes = true;
        s.sel = Selection::caret(Pos::body(0, 1));
        s.run("text.insert", &json!({"text": "x"})).unwrap();
        s.doc.settings.track_changes = tracked;
        s.run("edit.paste", &json!({"html": "<p>p</p><p>q</p>"})).unwrap();
        s.run("review.rejectAll", &json!({})).unwrap();
        let want: &[&str] = if tracked { &["AB", "Next"] } else { &["Ap", "qB", "Next"] };
        assert_eq!(look(&s).iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), want);
    }

    // A list from a web page: its last item joins the heading and keeps its bullet. The list item
    // after a copied one is not copied, so its bullet doesn't come along.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Title"));
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    s.run("edit.paste", &json!({"html": "<ul><li>a</li><li>b</li></ul>"})).unwrap();
    let bullets = |s: &Session| -> Vec<bool> {
        s.doc.para_paths(StoryRef::Body).iter().map(|p| s.doc.para(StoryRef::Body, p).unwrap().props.numbering.is_some()).collect()
    };
    assert_eq!((look(&s)[1].0.as_str(), bullets(&s)), ("bTitle", vec![true, true]));
    let mut s = Session::new(wordcraft_doc::Document::from_text("a\nb\nTitle"));
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 1) };
    s.run("para.bullets", &json!({})).unwrap();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(1, 0) };
    s.run("edit.copy", &json!({})).unwrap();
    s.sel = Selection::caret(Pos::body(2, 0));
    s.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bullets(&s), [true, true, true, false]);
}

fn bookmark_marker_counts(doc: &wordcraft_doc::Document, name: &str) -> (usize, usize) {
    let mut starts = 0;
    let mut ends = 0;
    for story in doc.shown_stories() {
        for path in doc.para_paths(story) {
            if let Some(p) = doc.para(story, &path) {
                for obj in &p.objects {
                    match obj {
                        InlineObject::BookmarkStart { name: n } if n == name => starts += 1,
                        InlineObject::BookmarkEnd { name: n } if n == name => ends += 1,
                        _ => {}
                    }
                }
            }
        }
    }
    (starts, ends)
}

#[test]
fn copy_and_paste_bookmark_keeps_single_target_through_docx_round_trip() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "Alpha Beta Gamma"})).unwrap();
    s.run("select.text", &json!({"text": "Beta"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "intro"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "REF intro"})).unwrap();

    // Copy the bookmarked paragraph and paste it before the original.
    let len0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len0) };
    s.run("edit.copy", &json!({})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();

    // Single-step undo restores the pre-paste paragraph and single bookmark; redo puts the paste back.
    assert_eq!(s.doc.body.len(), 3);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().plain_text(), "");
    assert_eq!(bookmark_marker_counts(&s.doc, "intro"), (1, 1));
    s.run("edit.redo", &json!({})).unwrap();

    // Edit the pasted first paragraph so we can tell which paragraph Go To and REF target.
    s.run("select.text", &json!({"text": "Beta"})).unwrap();
    s.run("text.insert", &json!({"text": "Copy"})).unwrap();
    assert_eq!(bookmark_marker_counts(&s.doc, "intro"), (1, 1));
    assert_eq!(s.doc.bookmarks().iter().filter(|(n, _)| n == "intro").count(), 1);

    s.run("edit.goto", &json!({"bookmark": "intro"})).unwrap();
    assert_eq!(s.selected_text(), "Beta");
    s.run("references.updateFields", &json!({})).unwrap();
    let ref_result = s.doc.para(StoryRef::Body, &Path::top(2)).unwrap().objects.iter().find_map(|o| match o {
        InlineObject::Field { result, .. } => Some(result.as_str()),
        _ => None,
    });
    assert_eq!(ref_result, Some("Beta"));

    // DOCX round-trip writes one bookmarkStart / bookmarkEnd and reopens with one `intro`.
    let bytes = crate::io::save_bytes("bookmarks.docx", &s.doc).unwrap();
    let mut zr = craft_zip::Archive::open(&bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let doc_xml = String::from_utf8(zr.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert_eq!(doc_xml.matches(r#"w:name="intro""#).count(), 1, "doc_xml={doc_xml}");
    assert_eq!(doc_xml.matches("<w:bookmarkEnd ").count(), 1, "doc_xml={doc_xml}");
    let mut reopened = Session::new(crate::io::open_bytes("bookmarks.docx", &bytes).unwrap());
    assert_eq!(bookmark_marker_counts(&reopened.doc, "intro"), (1, 1));
    reopened.run("edit.goto", &json!({"bookmark": "intro"})).unwrap();
    assert_eq!(reopened.selected_text(), "Beta");
}

#[test]
fn cut_paste_partial_and_cross_doc_bookmark_rules() {
    // 1) Cut + Paste once moves the bookmark; a second Paste does not duplicate it; pasting over it keeps it.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("text.insert", &json!({"text": "Alpha Beta Gamma"})).unwrap();
    s.run("select.text", &json!({"text": "Beta"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "moved"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("text.insert", &json!({"text": "Second"})).unwrap();

    let len0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len0) };
    s.run("edit.cut", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&s.doc, "moved"), (0, 0));

    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&s.doc, "moved"), (1, 1));
    s.run("edit.goto", &json!({"bookmark": "moved"})).unwrap();
    assert_eq!(s.selected_text(), "Beta");

    s.run("caret.docStart", &json!({})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&s.doc, "moved"), (1, 1));

    s.run("select.all", &json!({})).unwrap();
    s.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&s.doc, "moved"), (1, 1));

    // 2) Partial copy leaves (1, 1); partial cut + paste back in place restores (1, 1) and Go To hits "Beta".
    let mut p = Session::new(wordcraft_doc::Document::new());
    p.run("text.insert", &json!({"text": "Alpha Beta Gamma"})).unwrap();
    p.run("select.text", &json!({"text": "Beta"})).unwrap();
    p.run("insert.bookmark", &json!({"name": "half"})).unwrap();
    let mid = p.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text.find("ta").unwrap();
    p.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, mid) };
    p.run("edit.copy", &json!({})).unwrap();
    p.run("caret.docEnd", &json!({})).unwrap();
    p.run("text.newParagraph", &json!({})).unwrap();
    p.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&p.doc, "half"), (1, 1));

    // Cut "Alpha Be" and paste it right back at (0, 0): bookmark is restored whole.
    let mid = p.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text.find("ta").unwrap();
    p.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, mid) };
    p.run("edit.cut", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&p.doc, "half"), (0, 1));
    p.run("edit.paste", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&p.doc, "half"), (1, 1));
    p.run("edit.goto", &json!({"bookmark": "half"})).unwrap();
    assert_eq!(p.selected_text(), "Beta");

    // 3) Cross-document `insert.textFromFile` strips colliding bookmark and keeps distinct ones; Undo is one step.
    let mut src = Session::new(wordcraft_doc::Document::new());
    src.run("text.insert", &json!({"text": "FromFile"})).unwrap();
    src.run("select.all", &json!({})).unwrap();
    src.run("insert.bookmark", &json!({"name": "shared"})).unwrap();
    src.run("caret.docEnd", &json!({})).unwrap();
    src.run("text.newParagraph", &json!({})).unwrap();
    src.run("text.insert", &json!({"text": "Unique"})).unwrap();
    src.run("select.text", &json!({"text": "Unique"})).unwrap();
    src.run("insert.bookmark", &json!({"name": "extra"})).unwrap();
    let dir = std::env::temp_dir().join(format!("wc-bm-paste-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("src.docx");
    std::fs::write(&file, crate::io::save_bytes("src.docx", &src.doc).unwrap()).unwrap();

    let mut dst = Session::new(wordcraft_doc::Document::new());
    dst.run("text.insert", &json!({"text": "KeepMe"})).unwrap();
    dst.run("select.all", &json!({})).unwrap();
    dst.run("insert.bookmark", &json!({"name": "shared"})).unwrap();
    dst.run("caret.docStart", &json!({})).unwrap();
    dst.run("insert.textFromFile", &json!({"path": file.to_string_lossy()})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(bookmark_marker_counts(&dst.doc, "shared"), (1, 1));
    assert_eq!(bookmark_marker_counts(&dst.doc, "extra"), (1, 1));
    dst.run("edit.goto", &json!({"bookmark": "shared"})).unwrap();
    assert_eq!(dst.selected_text(), "KeepMe");
    dst.run("edit.undo", &json!({})).unwrap();
    assert_eq!(bookmark_marker_counts(&dst.doc, "shared"), (1, 1));
    assert_eq!(bookmark_marker_counts(&dst.doc, "extra"), (0, 0));
}

#[test]
fn tracked_cut_and_paste_preserves_single_bookmark_on_accept_and_reject() {
    // Both a short tracked cut (plain tracked deletion, not a move) and a full-sentence tracked cut
    // (`moves.rs` tracked move) must keep exactly one bookmark after Accept All and after Reject All,
    // and a second paste must not duplicate it.
    for (text, target, expect_move) in [("Alpha Beta Gamma", "Beta", false), ("Alpha Beta Gamma.", "Beta", true)] {
        let setup = || {
            let mut s = Session::new(wordcraft_doc::Document::new());
            s.run("text.insert", &json!({"text": text})).unwrap();
            s.run("select.text", &json!({"text": target})).unwrap();
            s.run("insert.bookmark", &json!({"name": "bm"})).unwrap();
            s.run("caret.docEnd", &json!({})).unwrap();
            s.run("text.newParagraph", &json!({})).unwrap();
            s.run("text.insert", &json!({"text": "Dest"})).unwrap();
            s.run("file.setAuthor", &json!({"name": "Reviewer"})).unwrap();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();

            let len0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
            s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len0) };
            s.run("edit.cut", &json!({})).unwrap();
            s.run("caret.docEnd", &json!({})).unwrap();
            s.run("edit.paste", &json!({})).unwrap();
            assert_eq!(crate::cmd::moves::has_moves(&s.doc), expect_move, "case {text:?}");
            // Second paste must not introduce a second live bookmark.
            s.run("caret.docEnd", &json!({})).unwrap();
            s.run("edit.paste", &json!({})).unwrap();
            s
        };

        let mut acc = setup();
        acc.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(bookmark_marker_counts(&acc.doc, "bm"), (1, 1), "Accept All ({text:?})");
        acc.run("edit.goto", &json!({"bookmark": "bm"})).unwrap();
        assert_eq!(acc.selected_text(), target, "Accept All goto ({text:?})");

        let mut rej = setup();
        rej.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(bookmark_marker_counts(&rej.doc, "bm"), (1, 1), "Reject All ({text:?})");
        rej.run("edit.goto", &json!({"bookmark": "bm"})).unwrap();
        assert_eq!(rej.selected_text(), target, "Reject All goto ({text:?})");
    }
}

#[test]
fn tracked_cut_and_paste_of_text_box_with_bookmark_survives_accept_and_reject() {
    let setup = || {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run("text.insert", &json!({"text": "Lead "})).unwrap();
        let res = s.run("insert.textBox", &json!({"text": "Boxed"})).unwrap();
        let box_id = res["story"].as_u64().unwrap() as u32;
        s.sel = Selection { anchor: Pos::new(StoryRef::Part(box_id), Path::top(0), 0), focus: Pos::new(StoryRef::Part(box_id), Path::top(0), 5) };
        s.run("insert.bookmark", &json!({"name": "box_bm"})).unwrap();
        s.sel = Selection::caret(s.doc.end_of(StoryRef::Body));
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "Dest"})).unwrap();
        s.run("file.setAuthor", &json!({"name": "Reviewer"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();

        let len0 = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
        s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len0) };
        s.run("edit.cut", &json!({})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        s
    };

    let check_single_box_bookmark = |s: &Session, label: &str| {
        assert_eq!(bookmark_marker_counts(&s.doc, "box_bm"), (1, 1), "{label}: expected one box_bm");
        let mut starts = Vec::new();
        for st in s.doc.shown_stories() {
            for path in s.doc.para_paths(st) {
                if let Some(p) = s.doc.para(st, &path) {
                    for (off, o) in p.objects_with_offsets() {
                        if let InlineObject::BookmarkStart { name } = o {
                            starts.push((name.clone(), Pos::new(st, path.clone(), off)));
                        }
                    }
                }
            }
        }
        assert_eq!(starts.len(), 1, "{label}: no duplicate bookmark names allowed: {starts:?}");
        let (from, to) = super::bookmark_span(&s.doc, "box_bm", &starts[0].1);
        let p = s.doc.para(from.story, &from.path).unwrap();
        assert_eq!(&p.text[from.off..to.off], "Boxed", "{label}: bookmark span text");
    };

    let mut acc = setup();
    acc.run("review.acceptAll", &json!({})).unwrap();
    check_single_box_bookmark(&acc, "Accept All");

    let mut rej = setup();
    rej.run("review.rejectAll", &json!({})).unwrap();
    check_single_box_bookmark(&rej, "Reject All");
}

#[test]
fn insert_text_from_file_with_unresolved_tracked_move_preserves_bookmark_on_accept_and_reject() {
    // Source document with an unresolved tracked move of a bookmarked sentence (deleted pair first, inserted pair second).
    let mut src = Session::new(wordcraft_doc::Document::new());
    src.run("text.insert", &json!({"text": "Alpha Beta Gamma."})).unwrap();
    src.run("select.text", &json!({"text": "Beta"})).unwrap();
    src.run("insert.bookmark", &json!({"name": "mv"})).unwrap();
    src.run("caret.docEnd", &json!({})).unwrap();
    src.run("text.newParagraph", &json!({})).unwrap();
    src.run("text.insert", &json!({"text": "After."})).unwrap();
    src.run("file.setAuthor", &json!({"name": "Reviewer"})).unwrap();
    src.run("review.trackChanges", &json!({"value": true})).unwrap();
    let len0 = src.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    src.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, len0) };
    src.run("edit.cut", &json!({})).unwrap();
    src.run("caret.docEnd", &json!({})).unwrap();
    src.run("edit.paste", &json!({})).unwrap();
    assert!(crate::cmd::moves::has_moves(&src.doc));

    let dir = std::env::temp_dir().join(format!("wc-bm-move-file-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // Save in native JSON so the bookmark markers' `del`/`ins` revision flags survive serialization
    // (craft-docx's writer currently emits `w:bookmarkStart`/`w:bookmarkEnd` outside revision tags).
    let file = dir.join("moved.json");
    std::fs::write(&file, crate::io::save_bytes("moved.json", &src.doc).unwrap()).unwrap();
    let path_str = file.to_string_lossy().into_owned();

    // 1) Destination without `mv`: both Accept All and Reject All keep one `mv` bookmark targeting "Beta".
    for accept in [true, false] {
        let mut dst = Session::new(wordcraft_doc::Document::new());
        dst.run("text.insert", &json!({"text": "Dest"})).unwrap();
        dst.run("caret.docEnd", &json!({})).unwrap();
        dst.run("insert.textFromFile", &json!({"path": path_str})).unwrap();
        dst.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
        assert_eq!(bookmark_marker_counts(&dst.doc, "mv"), (1, 1), "empty dst accept={accept}");
        dst.run("edit.goto", &json!({"bookmark": "mv"})).unwrap();
        assert_eq!(dst.selected_text(), "Beta", "empty dst goto accept={accept}");
    }

    // 2) Counter-probe: destination already has `mv` on "KeepMe"; both Accept All and Reject All keep only "KeepMe".
    for accept in [true, false] {
        let mut dst = Session::new(wordcraft_doc::Document::new());
        dst.run("text.insert", &json!({"text": "KeepMe"})).unwrap();
        dst.run("select.all", &json!({})).unwrap();
        dst.run("insert.bookmark", &json!({"name": "mv"})).unwrap();
        dst.run("caret.docStart", &json!({})).unwrap();
        dst.run("insert.textFromFile", &json!({"path": path_str})).unwrap();
        dst.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
        assert_eq!(bookmark_marker_counts(&dst.doc, "mv"), (1, 1), "taken dst accept={accept}");
        dst.run("edit.goto", &json!({"bookmark": "mv"})).unwrap();
        assert_eq!(dst.selected_text(), "KeepMe", "taken dst goto accept={accept}");
    }

    let _ = std::fs::remove_dir_all(&dir);
}
