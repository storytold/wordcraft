use super::properties::{new_property_value, text_result};
use super::*;

#[test]
fn tracking_refuses_unrecorded_caption_and_contents_insertions() {
    for protected in [false, true] {
        let mut doc = wordcraft_doc::Document::from_text("before middle after");
        if protected {
            // Imported protection can require tracking independently of the flag.
            doc.settings.protection = Some("trackedChanges".into());
        } else {
            doc.settings.track_changes = true;
        }
        let mut s = Session::new(doc);
        s.run("select.text", &json!({"text":"middle"})).unwrap();
        let before = serde_json::to_value(&s.doc).unwrap();
        let selection = s.sel.clone();
        let depth = s.undo_depth();
        for (command, args) in
            [("references.caption", json!({"text":"New caption"})), ("references.toc", json!({})), ("references.toc", json!({"levels":2}))]
        {
            let error = s.run(command, &args).unwrap_err();
            assert!(matches!(error, CmdError::Disabled(_)) && error.to_string().contains("Track Changes"), "{command}: {error}");
            assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
            assert_eq!(s.sel, selection);
            assert_eq!(s.undo_depth(), depth);
            assert!(!s.dirty);
        }
    }
}

#[test]
fn tracking_allows_refresh_but_refuses_replacing_a_table_of_contents() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Heading\nTail"));
    s.run("styles.apply", &json!({"style":"Heading 1"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    s.run("review.restrict", &json!({"mode":"trackedChanges"})).unwrap();
    s.run("select.text", &json!({"text":"Heading"})).unwrap();
    s.run("text.insert", &json!({"text":"Revised"})).unwrap();
    let before = serde_json::to_value(&s.doc).unwrap();
    assert!(matches!(s.run("references.toc", &json!({"title":"Other"})), Err(CmdError::Disabled(_))));
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
    s.run("references.toc", &json!({})).unwrap();
    assert!(toc1(&s).iter().any(|entry| entry.starts_with("Revised")));
}

#[test]
fn tracking_refreshes_an_imported_range_toc_but_refuses_replacing_it() {
    use wordcraft_doc::props::CharProps;
    let mut d = wordcraft_doc::Document::from_text("Before.\nOld entry\t9\nAlpha\nBeta");
    {
        let p = d.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
        let n = p.len();
        p.insert_object(n, InlineObject::FieldEnd, &CharProps::default()).unwrap();
        p.insert_object(0, InlineObject::FieldStart { instr: r#"TOC \o "1-2" \h"#.into(), locked: false, dirty: false }, &CharProps::default())
            .unwrap();
    }
    d.settings.track_changes = true;
    let mut s = Session::new(d);
    s.run("select.text", &json!({"text": "Alpha"})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    assert_eq!(s.doc.field_ranges(StoryRef::Body).len(), 1, "an imported range field");
    let before = serde_json::to_value(&s.doc).unwrap();
    // Replacing is refused before the range is converted, so nothing changes.
    let error = s.run("references.toc", &json!({"title": "Other"})).unwrap_err();
    assert!(matches!(error, CmdError::Disabled(_)), "{error}");
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), before);
    assert_eq!(s.doc.field_ranges(StoryRef::Body).len(), 1, "the range is not converted");
    // A refresh converts the range and rebuilds the entries as the one table of contents.
    s.run("references.toc", &json!({})).unwrap();
    assert!(s.doc.field_ranges(StoryRef::Body).is_empty(), "now the engine's TOC");
    assert_eq!(toc1(&s).iter().filter(|entry| entry.starts_with("Alpha")).count(), 1);
    assert!(!s.doc.body.iter().filter_map(|b| b.as_para()).any(|p| p.plain_text().contains("Old entry")));
    let refreshed = serde_json::to_value(&s.doc).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    assert_eq!(serde_json::to_value(&s.doc).unwrap(), refreshed, "a second refresh finds the same table");
    assert!(matches!(s.run("references.toc", &json!({"title": "Other"})), Err(CmdError::Disabled(_))));
}

#[test]
fn a_toc_title_is_capped() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    let before = s.doc.body.len();
    let long = "x".repeat(super::toc::MAX_TOC_TITLE + 1);
    let r = s.run("references.toc", &json!({"title": long}));
    assert!(matches!(r, Err(crate::CmdError::Params(_))), "{r:?}");
    assert_eq!(s.doc.body.len(), before, "a rejected title changes nothing");
    let at_cap = "x".repeat(super::toc::MAX_TOC_TITLE);
    s.run("references.toc", &json!({"title": at_cap})).unwrap();
}

fn fields(s: &Session) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for path in s.doc.para_paths(StoryRef::Body) {
        for o in &s.doc.para(StoryRef::Body, &path).unwrap().objects {
            if let InlineObject::Field { instr, result, .. } = o {
                out.push((instr.clone(), result.clone()));
            }
        }
    }
    out
}

fn caption_test_picture() -> String {
    let pixels = image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 60, 90, 255]));
    let bytes = wordcraft_geom::picture::encode_format(&image::DynamicImage::ImageRgba8(pixels), image::ImageFormat::Png).unwrap();
    super::super::insert::base64_encode(&bytes)
}

fn session_with_inline_picture_at_paragraph_start(tail: &str) -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text(tail));
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("insert.picture", &json!({"data": caption_test_picture()})).unwrap();
    let start = Pos::body(0, 0);
    let end = Pos { off: wordcraft_doc::para::OBJ.len_utf8(), ..start.clone() };
    s.sel = Selection { anchor: start, focus: end };
    assert!(crate::cmd::objects::object_selection(&s).is_some(), "the inline picture is selected");
    s
}

fn caption_pagination_filler_leaving(room: f32) -> wordcraft_doc::Document {
    use wordcraft_doc::props::LineSpacing;

    let count = 22;
    let text = (1..=count).map(|i| format!("Filler {i}")).collect::<Vec<_>>().join("\n");
    let mut doc = wordcraft_doc::Document::from_text(&text);
    let styles = std::sync::Arc::make_mut(&mut doc.styles);
    styles.default_chr.font = Some("Source Sans 3".into());
    styles.default_chr.size = Some(12.0);
    for i in 0..count {
        let p = doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        p.props.line_spacing = Some(LineSpacing::Exactly(14.0));
        p.props.space_before = Some(0.0);
        p.props.space_after = Some(8.0);
    }
    let last_after = doc.last_section.text_height() - room - count as f32 * 14.0 - (count - 1) as f32 * 8.0;
    assert!(last_after >= 8.0, "the last gap may add room-taking space, not remove filler content");
    doc.para_mut(StoryRef::Body, &Path::top(count - 1)).unwrap().props.space_after = Some(last_after);

    let mut probe = Session::new(doc.clone());
    let layout = probe.layout();
    assert_eq!(layout.pages.len(), 1, "all filler precedes the picture on page one");
    let (para, y) = layout.pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            wordcraft_layout::Placed::Lines { story: StoryRef::Body, path, para, y, .. } if *path == Path::top(count - 1) => Some((para, *y)),
            _ => None,
        })
        .unwrap();
    let remaining = layout.pages[0].body.bottom() - y - para.height - para.rp.space_after;
    assert!((remaining - room).abs() < 0.02, "measured {remaining}pt of room, expected {room}pt");
    doc
}

fn body_para_layout<'a>(layout: &'a wordcraft_layout::DocLayout, path: &Path) -> Option<(usize, f32, &'a wordcraft_layout::ParaLayout)> {
    layout.pages.iter().enumerate().find_map(|(page, pg)| {
        pg.items.iter().find_map(|item| match item {
            wordcraft_layout::Placed::Lines { story: StoryRef::Body, path: placed, para, y, .. } if placed == path => Some((page, *y, para.as_ref())),
            _ => None,
        })
    })
}

#[test]
fn inline_picture_caption_below_splits_before_following_text_and_round_trips() {
    let mut s = session_with_inline_picture_at_paragraph_start("Text after the picture.");
    let before = s.doc.clone();
    let depth = s.undo_depth();
    let opts = json!({"label": "Figure", "text": "Below", "position": "below"});
    let preview = super::caption_preview(&s, &opts).unwrap();
    s.run("references.caption", &opts).unwrap();

    assert_eq!(s.undo_depth(), depth + 1, "caption placement and paragraph split are one undo step");
    assert_eq!(s.doc.body.len(), 3);
    let picture = s.doc.body[0].as_para().unwrap();
    assert_eq!(picture.objects.len(), 1);
    assert_eq!(picture.text, wordcraft_doc::para::OBJ.to_string());
    assert_eq!(picture.props.keep_next, Some(true), "the picture stays with its caption");
    let caption = s.doc.body[1].as_para().unwrap();
    assert_eq!(caption.props.style.as_deref(), Some("Caption"));
    assert_eq!(caption.plain_text(), "Figure 1: Below");
    assert_eq!(preview, "Figure 1", "preview contains the numbered label, not the caption description");
    let tail = s.doc.body[2].as_para().unwrap();
    assert_eq!(tail.plain_text(), "Text after the picture.");

    let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
    assert_eq!(reopened.body.len(), 3);
    let reopened_picture = reopened.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert_eq!(reopened_picture.text, wordcraft_doc::para::OBJ.to_string());
    assert_eq!(reopened_picture.objects.len(), 1);
    assert_eq!(reopened_picture.props.keep_next, Some(true));
    assert_eq!(reopened.para(StoryRef::Body, &Path::top(1)).unwrap().plain_text(), "Figure 1: Below");
    assert_eq!(reopened.para(StoryRef::Body, &Path::top(2)).unwrap().plain_text(), "Text after the picture.");

    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc, before, "one undo restores the original paragraph, picture and text");
}

#[test]
fn inline_picture_caption_above_keeps_the_original_paragraph_together() {
    let mut s = session_with_inline_picture_at_paragraph_start("Text after the picture.");
    let original = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().clone();
    let opts = json!({"label": "Figure", "text": "Above", "position": "above"});
    let preview = super::caption_preview(&s, &opts).unwrap();
    s.run("references.caption", &opts).unwrap();

    assert_eq!(s.doc.body.len(), 2, "Above does not split the picture paragraph");
    let caption = s.doc.body[0].as_para().unwrap();
    assert_eq!(caption.plain_text(), "Figure 1: Above");
    assert_eq!(preview, "Figure 1", "preview contains the numbered label, not the caption description");
    assert_eq!(caption.props.keep_next, Some(true), "the caption stays with the picture paragraph");
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)), Some(&original));
}

#[test]
fn inline_picture_caption_in_a_table_cell_keeps_existing_cell_placement() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    s.run("insert.picture", &json!({"data": caption_test_picture()})).unwrap();
    let (at, _) = crate::cmd::objects::selected(&s).expect("the inline picture is selected");
    assert_eq!(at.path.depth(), 1, "a cell paragraph is nested below the story block");
    let (table, row, col) = at.path.cell().expect("the inline picture is in a table cell");
    let end = Pos { off: at.off + wordcraft_doc::para::OBJ.len_utf8(), ..at.clone() };
    s.sel = Selection { anchor: at.clone(), focus: end };
    assert!(crate::cmd::objects::object_selection(&s).is_some());

    s.run("references.caption", &json!({"label": "Figure", "text": "Cell", "position": "below"})).unwrap();

    let blocks = &s.doc.table(StoryRef::Body, &table).unwrap().rows[row].cells[col].blocks;
    assert_eq!(blocks.len(), 2);
    let picture = blocks[0].as_para().unwrap();
    assert_eq!(picture.text, wordcraft_doc::para::OBJ.to_string());
    assert_eq!(picture.objects.len(), 1);
    assert_eq!(blocks[1].as_para().unwrap().plain_text(), "Figure 1: Cell");
}

#[test]
fn inline_picture_caption_below_keeps_picture_and_caption_together_near_page_bottom() {
    let filler = 22;
    let room = 38.0;
    let mut doc = caption_pagination_filler_leaving(room);
    let mut following = wordcraft_doc::Paragraph::with_text("Text after the picture.", Default::default());
    following.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(14.0));
    following.props.space_before = Some(0.0);
    following.props.space_after = Some(8.0);
    doc.insert_block(StoryRef::Body, &Path::top(filler), wordcraft_doc::Block::Para(following)).unwrap();

    let mut s = Session::new(doc);
    s.sel = Selection::caret(Pos::body(filler, 0));
    s.run("insert.picture", &json!({"data": caption_test_picture(), "width": 30.0})).unwrap();
    let picture = s.doc.para_mut(StoryRef::Body, &Path::top(filler)).unwrap();
    picture.props.line_spacing = None;
    picture.touch();
    let start = Pos::body(filler, 0);
    let end = Pos { off: wordcraft_doc::para::OBJ.len_utf8(), ..start.clone() };
    s.sel = Selection { anchor: start, focus: end };
    assert!(crate::cmd::objects::object_selection(&s).is_some(), "the inline picture is selected at paragraph start");
    s.run("references.caption", &json!({"label": "Figure", "text": "Below", "position": "below"})).unwrap();

    let page_of = |layout: &wordcraft_layout::DocLayout, path: &Path| {
        layout.pages.iter().position(|page| {
            page.items.iter().any(|it| matches!(it, wordcraft_layout::Placed::Lines { story: StoryRef::Body, path: placed, .. } if placed == path))
        })
    };
    let picture_path = Path::top(filler);
    let caption_path = Path::top(filler + 1);
    let layout = s.layout();
    assert_eq!(page_of(&layout, &picture_path), Some(1), "the kept pair moves off the near-boundary page");
    assert_eq!(page_of(&layout, &caption_path), Some(1), "the picture and caption are physically on the same page");

    let mut control_doc = s.doc.clone();
    let picture = control_doc.para_mut(StoryRef::Body, &picture_path).unwrap();
    picture.props.keep_next = Some(false);
    picture.touch();
    let mut control = Session::new(control_doc);
    let control_layout = control.layout();
    assert_eq!(page_of(&control_layout, &picture_path), Some(0), "the picture alone fits in the measured room");
    assert_eq!(page_of(&control_layout, &caption_path), Some(1), "without keep-next, the caption follows on page two");

    let (_, last_y, last_filler) = body_para_layout(&control_layout, &Path::top(filler - 1)).unwrap();
    let available = control_layout.pages[0].body.bottom() - last_y - last_filler.height - last_filler.rp.space_after;
    let (_, _, picture) = body_para_layout(&control_layout, &picture_path).unwrap();
    let (_, _, caption) = body_para_layout(&control_layout, &caption_path).unwrap();
    assert!(picture.height >= 29.9, "the 30pt inline image contributes its natural line height: {}pt", picture.height);
    // Whether a paragraph fits is judged by its lines; the space after it is not part of that.
    let picture_cost = picture.rp.space_before + picture.height;
    let caption_cost = caption.rp.space_before + caption.height;
    let kept_pair_cost = picture_cost + caption.height;
    assert!((available - room).abs() < 0.02, "measured {available}pt of room, expected {room}pt");
    assert!(picture_cost + 4.0 <= available, "picture alone fits with margin: {picture_cost}pt in {available}pt");
    assert!(caption_cost + 4.0 <= available, "caption alone fits with margin: {caption_cost}pt in {available}pt");
    assert!(kept_pair_cost >= available + 4.0, "kept pair cannot fit with margin: {kept_pair_cost}pt in {available}pt");
}

#[test]
fn below_caption_split_keeps_page_break_before_only_on_the_picture() {
    let page_of = |layout: &wordcraft_layout::DocLayout, path: &Path| {
        layout.pages.iter().position(|page| {
            page.items.iter().any(|it| matches!(it, wordcraft_layout::Placed::Lines { story: StoryRef::Body, path: placed, .. } if placed == path))
        })
    };

    for inherited in [false, true] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Before\nText after the picture.\nExisting page break"));
        s.sel = Selection::caret(Pos::body(1, 0));
        s.run("insert.picture", &json!({"data": caption_test_picture(), "width": 30.0})).unwrap();
        let start = Pos::body(1, 0);
        let end = Pos { off: wordcraft_doc::para::OBJ.len_utf8(), ..start.clone() };
        s.sel = Selection { anchor: start, focus: end };
        assert!(crate::cmd::objects::object_selection(&s).is_some());

        if inherited {
            std::sync::Arc::make_mut(&mut s.doc.styles).styles.push(wordcraft_doc::Style {
                id: "PageBreakBefore".into(),
                name: "Page Break Before".into(),
                based_on: Some("Normal".into()),
                para: wordcraft_doc::props::ParaProps { page_break_before: Some(true), ..Default::default() },
                ..Default::default()
            });
            let picture = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            picture.props.style = Some("PageBreakBefore".into());
            picture.touch();
        } else {
            let picture = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
            picture.props.page_break_before = Some(true);
            picture.touch();
        }
        let following = s.doc.para_mut(StoryRef::Body, &Path::top(2)).unwrap();
        following.props.page_break_before = Some(true);
        following.touch();
        s.run("references.caption", &json!({"label": "Figure", "text": "Below", "position": "below"})).unwrap();

        let layout = s.layout();
        assert_eq!(page_of(&layout, &Path::top(0)), Some(0), "the preceding paragraph stays before the intentional break");
        assert_eq!(page_of(&layout, &Path::top(1)), Some(1), "the picture retains the direct or inherited break");
        assert_eq!(page_of(&layout, &Path::top(2)), Some(1), "the caption remains with the picture");
        assert_eq!(page_of(&layout, &Path::top(3)), Some(1), "the split tail does not repeat the break");
        assert_eq!(page_of(&layout, &Path::top(4)), Some(2), "a separate existing page break is preserved");
    }
}

#[test]
fn below_caption_split_does_not_renumber_a_numbered_picture_paragraph() {
    use std::sync::Arc;
    use wordcraft_doc::props::NumRef;

    let mut s = Session::new(wordcraft_doc::Document::from_text("Item one text\nItem two"));
    let num = Arc::make_mut(&mut s.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    for i in 0..2 {
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        p.props.numbering = Some(NumRef { num, level: 0 });
        p.touch();
    }
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("insert.picture", &json!({"data": caption_test_picture(), "width": 30.0})).unwrap();
    let start = Pos::body(0, 0);
    let end = Pos { off: wordcraft_doc::para::OBJ.len_utf8(), ..start.clone() };
    s.sel = Selection { anchor: start, focus: end };
    assert!(crate::cmd::objects::object_selection(&s).is_some());
    s.run("references.caption", &json!({"label": "Figure", "text": "Below", "position": "below"})).unwrap();

    let numbers = super::numbers::para_numbers(&s.doc);
    let mut numbered: Vec<_> = numbers.keys().cloned().collect();
    numbered.sort_by_key(|p| p.last());
    // The picture paragraph and the item after it are the only list items; the caption and the
    // continuation text are not, so the second item stays number 2.
    assert_eq!(numbered, [Path::top(0), Path::top(3)]);
    assert!(format!("{:?}", numbers[&Path::top(3)]).contains("values: [2]"), "{:?}", numbers[&Path::top(3)]);
}

/// #775: body STYLEREF fields show the nearest paragraph of the style before them.
#[test]
fn body_styleref_finds_the_heading_before_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nChapter One\ntext here\nChapter Two\nend"));
    for t in ["Chapter One", "Chapter Two"] {
        s.run("select.text", &json!({"text": t})).unwrap();
        s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    }
    s.run("select.text", &json!({"text": "text here"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": r#"STYLEREF "Heading 1" \* MERGEFORMAT"#})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "STYLEREF 1 \\p"})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "STYLEREF \"Heading 1\" \\p"})).unwrap();
    s.run("insert.field", &json!({"instr": "STYLEREF \"No Such Style\""})).unwrap();
    let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
    assert_eq!(results, ["below", wordcraft_layout::styleref::NO_TEXT, "Chapter One", "above"]);
}

/// #775: a template's running header `STYLEREF "heading 1"` (a complex field, opened from
/// DOCX) shows each page's chapter, and keeps its code through a save.
#[test]
fn docx_styleref_header_shows_each_page_s_chapter() {
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let heading = |t: &str, brk: bool| {
        let b = if brk { "<w:pageBreakBefore/>" } else { "" };
        format!(r#"<w:p><w:pPr><w:pStyle w:val="Heading1"/>{b}</w:pPr><w:r><w:t>{t}</w:t></w:r></w:p><w:p><w:r><w:t>Body of {t}.</w:t></w:r></w:p>"#)
    };
    let body = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {ns}><w:body>{}{}{}<w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr></w:body></w:document>"#,
        heading("Rivers", false),
        heading("Mountains", true),
        heading("Deserts", true)
    );
    let header = format!(
        r#"<w:hdr {ns}><w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> STYLEREF  "heading 1" \* MERGEFORMAT </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>Cached</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:hdr>"#
    );
    let styles = format!(
        r#"<w:styles {ns}><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/></w:style></w:styles>"#
    );
    let root = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rIdS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let mut zw = craft_zip::Writer::new();
    for (name, text) in [
        ("_rels/.rels", root),
        ("word/document.xml", body.as_str()),
        ("word/_rels/document.xml.rels", rels),
        ("word/header1.xml", header.as_str()),
        ("word/styles.xml", styles.as_str()),
    ] {
        zw.add(name, text.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    let bytes = zw.finish().unwrap();
    let headers = |s: &mut Session| -> Vec<String> {
        s.layout()
            .pages
            .iter()
            .map(|p| {
                p.header
                    .iter()
                    .filter_map(|it| {
                        if let wordcraft_layout::Placed::Lines { para, .. } = it {
                            Some(para.shown.iter().map(|x| x.1.clone()).collect::<String>())
                        } else {
                            None
                        }
                    })
                    .collect::<String>()
            })
            .collect()
    };
    let mut s = Session::new(crate::io::open_bytes("chapters.docx", &bytes).unwrap());
    assert_eq!(headers(&mut s), ["Rivers", "Mountains", "Deserts"]);
    let saved = crate::io::save_bytes("chapters.docx", &s.doc).unwrap();
    let mut again = Session::new(crate::io::open_bytes("chapters.docx", &saved).unwrap());
    assert_eq!(headers(&mut again), ["Rivers", "Mountains", "Deserts"]);
    let hid = again.doc.last_section.headers.default.unwrap();
    let instr = again.doc.para_paths(StoryRef::Part(hid)).iter().find_map(|p| {
        again.doc.para(StoryRef::Part(hid), p).unwrap().objects.iter().find_map(|o| match o {
            InlineObject::Field { instr, .. } => Some(instr.clone()),
            _ => None,
        })
    });
    assert!(instr.is_some_and(|i| i.contains(r#"STYLEREF  "heading 1""#)));
}

/// The text of each TOC1 entry.
fn toc1(s: &Session) -> Vec<String> {
    s.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.props.style.as_deref() == Some("TOC1")).map(|p| p.plain_text()).collect()
}

/// Applies Heading 1 to the paragraphs with these texts and numbers every Heading 1 in a new list.
fn numbered_headings(s: &mut Session, texts: &[&str]) -> u32 {
    for t in texts {
        s.run("select.text", &json!({"text": t})).unwrap();
        s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    }
    let num = std::sync::Arc::make_mut(&mut s.doc.numbering).add_list(wordcraft_doc::ListKind::Numbered);
    for b in s.doc.body.iter_mut() {
        if let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(b)
            && p.props.style.as_deref() == Some("Heading1")
        {
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        }
    }
    num
}

/// The text of each paragraph in list `num`.
fn numbered(s: &Session, num: u32) -> Vec<String> {
    s.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.props.numbering.is_some_and(|n| n.num == num)).map(|p| p.plain_text()).collect()
}

/// #4535: a heading edited under Track Changes gets the entry it reads with the change accepted,
/// not its deleted text as well ("Defined terms and interpretationDefined terms").
#[test]
fn toc_entries_leave_out_tracked_deletions() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nDefined terms\nBody"));
    s.run("select.text", &json!({"text": "Defined terms"})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    // The heading comes before the TOC, so it is the first match.
    s.run("select.text", &json!({"text": "Defined terms"})).unwrap();
    s.run("text.insert", &json!({"text": "Defined terms and interpretation"})).unwrap();
    s.run("references.updateToc", &json!({})).unwrap();
    let entries = toc1(&s);
    assert_eq!(entries.len(), 1, "{entries:?}");
    assert!(entries[0].starts_with("Defined terms and interpretation\t") && !entries[0].contains("interpretationDefined"), "{entries:?}");
}

/// #4535: a numbered heading deleted as a whole (text and paragraph mark) under Track Changes gets
/// no entry and takes no number, so the next heading's entry is numbered as it is once accepted.
/// That holds too when the deletion starts after the bookmark the TOC put at the heading's start.
#[test]
fn toc_skips_a_heading_deleted_as_a_whole() {
    for start in [0, wordcraft_doc::para::OBJ.len_utf8()] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nGone\nNext\nBody"));
        let num = numbered_headings(&mut s, &["Gone", "Next"]);
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("references.toc", &json!({})).unwrap();
        assert!(matches!(s.doc.body[1].as_para().unwrap().object_at(0), Some(InlineObject::BookmarkStart { .. })), "the TOC bookmarked the heading");
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": {"block": 1, "off": start}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        let gone = s.doc.body[1].as_para().unwrap();
        assert!(gone.mark.del.is_some() && gone.final_text().is_empty(), "the heading is tracked-deleted as a whole");
        s.run("references.updateToc", &json!({})).unwrap();
        let entries = toc1(&s);
        assert_eq!(entries.len(), 1, "start {start}: {entries:?}");
        assert!(entries[0].starts_with("1.\tNext\t"), "start {start}: {entries:?}");
        // Accepted, one numbered heading is left, and it reads "Next".
        s.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(numbered(&s, num), ["Next"], "start {start}");
    }
}

/// #4535: a numbered heading whose text and paragraph mark are deleted but whose picture, or only
/// the TOC's bookmark, is left takes the next paragraph in, as Accept All joins it into what is
/// left: that one gets the heading's number and entry, and the next heading is second.
#[test]
fn a_deleted_heading_with_something_left_takes_the_next_paragraph_in() {
    let obj = wordcraft_doc::para::OBJ.len_utf8();
    for picture in [false, true] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nGone\nBody\nLast\nEnd"));
        let num = numbered_headings(&mut s, &["Gone", "Last"]);
        if picture {
            s.sel = Selection::caret(Pos::body(1, 0));
            s.run("insert.picture", &json!({"data": caption_test_picture()})).unwrap();
        }
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("references.toc", &json!({})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        // From after the TOC's bookmark (and the picture) to the start of "Body".
        let start = if picture { 2 * obj } else { obj };
        s.run("select.range", &json!({"anchor": {"block": 1, "off": start}, "focus": {"block": 2, "off": 0}})).unwrap();
        s.run("text.delete", &json!({})).unwrap();
        let gone = s.doc.body[1].as_para().unwrap();
        assert!(gone.mark.del.is_some() && gone.final_text().is_empty(), "text and mark are tracked-deleted");
        assert_eq!(gone.live_objects().iter().any(|o| matches!(o, InlineObject::Image { .. })), picture);
        s.run("references.updateToc", &json!({})).unwrap();
        let entries = toc1(&s);
        assert_eq!(entries.len(), 2, "picture {picture}: {entries:?}");
        assert!(entries[0].starts_with("1.\tBody\t") && entries[1].starts_with("2.\tLast\t"), "picture {picture}: {entries:?}");
        // Accepted, "Body" joins what is left and takes its number, and "Last" is second.
        s.run("review.acceptAll", &json!({})).unwrap();
        assert_eq!(numbered(&s, num), ["Body", "Last"], "picture {picture}");
    }
}

/// #4535: the TOC's own paragraph takes nothing in when its mark is tracked-deleted: the update
/// replaces its entries, so the first heading after it keeps its entry and number.
#[test]
fn a_deleted_mark_on_the_tocs_own_paragraph_takes_no_heading_in() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("One\nTwo\nEnd"));
    numbered_headings(&mut s, &["One", "Two"]);
    s.sel = Selection::caret(Pos::body(0, 0));
    s.run("references.toc", &json!({})).unwrap();
    let (start, _) = super::toc::toc_range(&s).unwrap();
    let len = s.doc.body[start].as_para().unwrap().len();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": start, "off": len}, "focus": {"block": start + 1, "off": 0}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    assert!(s.doc.body[start].as_para().unwrap().mark.del.is_some(), "the TOC paragraph's mark is tracked-deleted");
    s.run("references.updateToc", &json!({})).unwrap();
    let entries = toc1(&s);
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries[0].starts_with("1.\tOne\t") && entries[1].starts_with("2.\tTwo\t"), "{entries:?}");
}

/// #4535: a heading deleted as a whole that ends a section takes its section break with it once
/// accepted, so a list that starts over after section breaks doesn't start over there.
#[test]
fn toc_numbers_past_a_deleted_heading_that_ends_a_section() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("One\nGone\nNext\nBody"));
    numbered_headings(&mut s, &["One", "Gone", "Next"]);
    for a in &mut std::sync::Arc::make_mut(&mut s.doc.numbering).abstracts {
        a.restart_after_section_break = true;
    }
    if let Some(wordcraft_doc::Block::Para(p)) = s.doc.body.get_mut(1).map(std::sync::Arc::make_mut) {
        p.section = Some(Box::default());
    }
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    let gone = s.doc.body[1].as_para().unwrap();
    assert!(gone.mark.del.is_some() && gone.section.is_some(), "the heading ending the section is tracked-deleted");
    s.run("references.updateToc", &json!({})).unwrap();
    let entries = toc1(&s);
    assert_eq!(entries.len(), 2, "{entries:?}");
    assert!(entries[1].starts_with("2.\tNext\t"), "{entries:?}");
}

/// #4535: a numbered heading deleted as a whole that is the last paragraph of a table cell holding
/// another paragraph is removed by Accept All, so it takes no number: the next heading's entry
/// carries the number it has once accepted. Alone in its cell it stays (emptied), and counts.
#[test]
fn toc_numbers_past_a_deleted_heading_at_the_end_of_a_cell() {
    for others in [1, 0] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("One\nNext\nEnd"));
        let num = numbered_headings(&mut s, &["One", "Next"]);
        let mut gone = wordcraft_doc::Paragraph::with_text("Gone", wordcraft_doc::CharProps { del: Some(0), ..Default::default() });
        gone.mark.del = Some(0);
        gone.props.style = Some("Heading1".into());
        gone.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
        let mut cell = wordcraft_doc::table::Cell::empty();
        let mut blocks: Vec<wordcraft_doc::Block> = (0..others).map(|_| wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::new())).collect();
        blocks.push(wordcraft_doc::Block::Para(gone));
        cell.blocks = blocks.into_iter().map(std::sync::Arc::new).collect();
        let table = wordcraft_doc::table::Table {
            grid: vec![200.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        s.doc.body.insert(1, std::sync::Arc::new(wordcraft_doc::Block::Table(table)));
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("references.toc", &json!({})).unwrap();
        s.run("references.updateToc", &json!({})).unwrap();
        let entries = toc1(&s);
        let want = if others == 1 { "2.\tNext\t" } else { "3.\tNext\t" };
        assert_eq!(entries.len(), 2, "others {others}: {entries:?}");
        assert!(entries.last().is_some_and(|e| e.starts_with(want)), "others {others}: {entries:?}");
    }
}

/// #4535: in a cell where every paragraph is a numbered heading deleted as a whole, Accept All
/// removes them from the end but keeps the first, emptied, so it keeps its number and the next
/// heading's entry counts it. With a paragraph that is not deleted in front, none is left.
#[test]
fn toc_counts_the_one_heading_left_in_a_cell_of_deleted_headings() {
    for front in [false, true] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("One\nNext\nEnd"));
        let num = numbered_headings(&mut s, &["One", "Next"]);
        let gone = || {
            let mut p = wordcraft_doc::Paragraph::with_text("Gone", wordcraft_doc::CharProps { del: Some(0), ..Default::default() });
            p.mark.del = Some(0);
            p.props.style = Some("Heading1".into());
            p.props.numbering = Some(wordcraft_doc::props::NumRef { num, level: 0 });
            wordcraft_doc::Block::Para(p)
        };
        let mut blocks = Vec::new();
        if front {
            blocks.push(wordcraft_doc::Block::Para(wordcraft_doc::Paragraph::new()));
        }
        blocks.push(gone());
        blocks.push(gone());
        let mut cell = wordcraft_doc::table::Cell::empty();
        cell.blocks = blocks.into_iter().map(std::sync::Arc::new).collect();
        let table = wordcraft_doc::table::Table {
            grid: vec![200.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![cell], ..Default::default() }],
            ..Default::default()
        };
        s.doc.body.insert(1, std::sync::Arc::new(wordcraft_doc::Block::Table(table)));
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("references.toc", &json!({})).unwrap();
        s.run("references.updateToc", &json!({})).unwrap();
        let entries = toc1(&s);
        let want = if front { "2.\tNext\t" } else { "3.\tNext\t" };
        assert_eq!(entries.len(), 2, "front {front}: {entries:?}");
        assert!(entries.last().is_some_and(|e| e.starts_with(want)), "front {front}: {entries:?}");
    }
}

/// #4535: a TC field in tracked-deleted text adds no entry (`\f`), whether its heading is deleted
/// as a whole or only the field's run is.
#[test]
fn toc_skips_tc_fields_in_tracked_deletions() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nGone\nKept\nLive words\nBody"));
    s.run("select.text", &json!({"text": "Gone"})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    for (t, entry) in [("Gone", "Alpha mark"), ("Kept", "Beta mark"), ("Live words", "Gamma mark")] {
        s.run("select.text", &json!({"text": t})).unwrap();
        s.run("caret.end", &json!({})).unwrap();
        s.run("insert.field", &json!({"instr": format!("TC \"{entry}\" \\l 1")})).unwrap();
    }
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.toc", &json!({"tcFields": true})).unwrap();
    let before = toc1(&s);
    assert!(before.iter().any(|e| e.contains("Alpha mark")) && before.iter().any(|e| e.contains("Beta mark")), "{before:?}");
    s.run("review.trackChanges", &json!({"value": true})).unwrap();
    // The heading with its TC field and paragraph mark, then only the field in "Kept".
    s.run("select.range", &json!({"anchor": {"block": 1, "off": 0}, "focus": {"block": 2, "off": 0}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    // The TOC bookmarked the paragraph, so the TC field is not its first object.
    let field = s.doc.body[2].as_para().unwrap().objects_with_offsets().find(|(_, o)| matches!(o, InlineObject::Field { .. })).unwrap().0;
    let end = field + wordcraft_doc::para::OBJ.len_utf8();
    s.run("select.range", &json!({"anchor": {"block": 2, "off": field}, "focus": {"block": 2, "off": end}})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    assert!(s.doc.body[2].as_para().unwrap().deleted_ranges().iter().any(|r| r.contains(&field)), "the field's run is tracked-deleted");
    // A word beside a TC field: the field stays live and keeps its entry.
    s.run("select.text", &json!({"text": "words"})).unwrap();
    s.run("text.delete", &json!({})).unwrap();
    assert!(!s.doc.body[3].as_para().unwrap().deleted_ranges().is_empty(), "the word is tracked-deleted");
    s.run("references.updateToc", &json!({})).unwrap();
    let after = toc1(&s);
    assert!(!after.iter().any(|e| e.contains("Alpha mark") || e.contains("Beta mark")), "{after:?}");
    assert!(after.iter().any(|e| e.contains("Gamma mark")), "{after:?}");
}

/// #402: Custom Table of Contents settings become TOC switches, and updating honours them:
/// levels (`\o`), a style with a level (`\t`), no hyperlinks, page numbers after a space
/// (`\p`), or none at all (`\n`).
#[test]
fn toc_switches_shape_the_entries() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nPart\nDeep\nNote"));
    for (text, style) in [("Intro", "Heading 1"), ("Part", "Heading 2"), ("Deep", "Heading 3"), ("Note", "Quote")] {
        s.run("select.text", &json!({"text": text})).unwrap();
        s.run("styles.apply", &json!({"style": style})).unwrap();
    }
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("references.toc", &json!({"levels": 2, "hyperlinks": false, "rightAlign": false, "styleLevels": {"Quote": 2}})).unwrap();
    assert_eq!(fields(&s)[0].0, "TOC \\o \"1-2\" \\z \\u \\p \" \" \\t \"Quote,2\"");
    let entries: Vec<(String, String)> = s
        .doc
        .body
        .iter()
        .filter_map(|b| b.as_para())
        .filter(|p| p.props.style.as_deref().is_some_and(|st| st.starts_with("TOC") && st != "TOCHeading"))
        .map(|p| (p.props.style.clone().unwrap(), p.plain_text()))
        .collect();
    assert_eq!(entries, [("TOC1", "Intro 1"), ("TOC2", "Part 1"), ("TOC2", "Note 1")].map(|(a, b)| (a.to_string(), b.to_string())));
    assert!(s.doc.bookmarks().is_empty(), "no hyperlinks, no _Toc bookmarks");
    // Settings again replace the table in place; hyperlinks bookmark the headings.
    s.run("references.toc", &json!({"levels": 3, "pageNumbers": false})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body).matches("Contents").count(), 1);
    let toc: Vec<String> =
        s.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.props.style.as_deref() == Some("TOC3")).map(|p| p.plain_text()).collect();
    assert_eq!(toc, ["Deep"]);
    let first = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.props.style.as_deref() == Some("TOC1")).unwrap();
    let link = first.runs[0].props.link.clone().unwrap();
    assert!(s.doc.bookmarks().iter().any(|(n, _)| format!("#{n}") == link), "{link}");
}

/// #402: Caption numbering — a custom label above the paragraph, letters, and chapter
/// numbers that restart after each Heading 1 (`STYLEREF 1 \s`, `SEQ … \s 1`).
#[test]
fn caption_numbering_with_chapters() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("One\nPic\nPic two\nTwo\nPic three"));
    for t in ["One", "Two"] {
        s.run("select.text", &json!({"text": t})).unwrap();
        s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    }
    let opts = json!({"label": "Photo Plate", "format": "upperLetter", "chapter": 1, "separator": "."});
    for t in ["Pic three", "Pic two", "Pic"] {
        s.run("select.text", &json!({"text": t})).unwrap();
        let mut v = opts.clone();
        v["position"] = json!("above");
        v["text"] = json!(t);
        s.run("references.caption", &v).unwrap();
    }
    let caps: Vec<String> =
        s.doc.body.iter().filter_map(|b| b.as_para()).filter(|p| p.props.style.as_deref() == Some("Caption")).map(|p| p.plain_text()).collect();
    assert_eq!(caps, ["Photo Plate 1.A: Pic", "Photo Plate 1.B: Pic two", "Photo Plate 2.A: Pic three"]);
    assert!(fields(&s).contains(&("SEQ Photo_Plate \\* ALPHABETIC \\s 1".to_string(), "A".to_string())), "{:?}", fields(&s));
    // The caption sits above its paragraph; excluding the label leaves the number.
    let i = s.doc.body.iter().position(|b| b.as_para().is_some_and(|p| p.plain_text() == "Pic")).unwrap();
    assert_eq!(s.doc.body[i - 1].as_para().unwrap().plain_text(), "Photo Plate 1.A: Pic");
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("references.caption", &json!({"label": "Table", "excludeLabel": true, "format": "ROMAN"})).unwrap();
    assert_eq!(s.doc.body.last().unwrap().as_para().unwrap().plain_text(), "I");
}

#[test]
fn update_fields_ref_and_pageref() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Bookmark target text here.\nSecond paragraph."));
    s.run("select.text", &json!({"text": "Bookmark target text"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "TargetMark"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "REF \"TargetMark\" \\h", "result": "old"})).unwrap();
    s.run("insert.field", &json!({"instr": "REF TargetMark\\h", "result": "old"})).unwrap();
    s.run("insert.field", &json!({"instr": "PAGEREF \"TargetMark\" \\* Roman", "result": "0"})).unwrap();
    s.run("insert.field", &json!({"instr": "PAGEREF TargetMark \\p", "result": "above"})).unwrap();
    s.run("insert.field", &json!({"instr": "REF TargetMark \\p", "result": "above"})).unwrap();

    update_fields(&mut s).unwrap();

    let res: Vec<(String, String)> = fields(&s);
    assert_eq!(res[0], ("REF \"TargetMark\" \\h".into(), "Bookmark target text".into()));
    assert_eq!(res[1], ("REF TargetMark\\h".into(), "Bookmark target text".into()));
    assert_eq!(res[2], ("PAGEREF \"TargetMark\" \\* Roman".into(), "I".into()));
    assert_eq!(res[3], ("PAGEREF TargetMark \\p".into(), "above".into()));
    assert_eq!(res[4], ("REF TargetMark \\p".into(), "above".into()));
}

/// A document with a body AUTHOR field and a header holding AUTHOR, NUMWORDS and a locked TITLE,
/// all stale; the author is "Ada".
fn doc_with_header_fields() -> (wordcraft_doc::Document, u32) {
    use wordcraft_doc::{CharProps, Paragraph, PartKind};
    let field = |instr: &str, locked: bool| InlineObject::Field {
        instr: instr.into(),
        result: "stale".into(),
        locked,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.creator = "Ada".into();
    let mut p = Paragraph::new();
    for (instr, locked) in [("AUTHOR", false), ("NUMWORDS", false), ("TITLE", true)] {
        let off = p.len();
        p.insert_object(off, field(instr, locked), &CharProps::default()).unwrap();
    }
    let body_path = doc.para_paths(StoryRef::Body).remove(0);
    doc.para_mut(StoryRef::Body, &body_path).unwrap().insert_object(0, field("AUTHOR", false), &CharProps::default()).unwrap();
    let hdr = doc.add_part(PartKind::Header, vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))]);
    (doc, hdr)
}

fn story_fields(s: &Session, story: StoryRef) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for path in s.doc.para_paths(story) {
        for o in &s.doc.para(story, &path).unwrap().objects {
            if let InlineObject::Field { instr, result, .. } = o {
                out.push((instr.clone(), result.clone()));
            }
        }
    }
    out
}

#[test]
fn update_fields_filename() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.path = Some(std::path::PathBuf::from("/docs/my_thesis.docx"));
    s.run("insert.field", &serde_json::json!({"instr": "FILENAME"})).unwrap();
    let fields = story_fields(&s, StoryRef::Body);
    assert_eq!(fields[0], ("FILENAME".into(), "my_thesis.docx".into()));

    s.run("insert.field", &serde_json::json!({"instr": r"FILENAME \p"})).unwrap();
    let fields = story_fields(&s, StoryRef::Body);
    assert_eq!(fields[1], (r"FILENAME \p".into(), "/docs/my_thesis.docx".into()));
}

#[test]
fn update_fields_filename_titled_unsaved() {
    let mut doc = wordcraft_doc::Document::new();
    doc.core.title = "Important Document".into();
    let mut s = Session::new(doc);
    s.run("insert.field", &serde_json::json!({"instr": "FILENAME"})).unwrap();
    let fields = story_fields(&s, StoryRef::Body);
    assert_eq!(fields[0], ("FILENAME".into(), "Document1".into()));

    let l = s.layout();
    let text: String = l.pages[0]
        .items
        .iter()
        .filter_map(|it| {
            if let wordcraft_layout::Placed::Lines { para, .. } = it {
                Some(para.shown.iter().map(|x| x.1.clone()).collect::<String>())
            } else {
                None
            }
        })
        .collect();
    assert!(text.contains("Document1"), "live layout renders Document1: {text}");
    assert!(!text.contains("Important Document"), "live layout must not render title: {text}");

    s.run("references.updateFields", &serde_json::json!({})).unwrap();
    let fields_after = story_fields(&s, StoryRef::Body);
    assert_eq!(fields_after[0], ("FILENAME".into(), "Document1".into()));
}

/// #1706 (Word check): Update Field with the caret in the body leaves a header's fields alone.
#[test]
fn update_fields_in_the_body_leaves_headers_alone() {
    let (doc, hdr) = doc_with_header_fields();
    let mut s = Session::new(doc);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(story_fields(&s, StoryRef::Body)[0], ("AUTHOR".to_string(), "Ada".to_string()));
    assert!(story_fields(&s, StoryRef::Part(hdr)).iter().all(|(_, r)| r == "stale"), "{:?}", story_fields(&s, StoryRef::Part(hdr)));
}

/// #1706: with the caret in a header (or other part), Update Field refreshes that part's
/// fields, but not locked ones and not the body's.
#[test]
fn update_fields_in_a_header_updates_that_header() {
    let (doc, hdr) = doc_with_header_fields();
    let mut s = Session::new(doc);
    let path = s.doc.para_paths(StoryRef::Part(hdr)).remove(0);
    s.sel = crate::session::Selection::caret(Pos::new(StoryRef::Part(hdr), path, 0));
    s.run("references.updateFields", &json!({})).unwrap();
    let got = story_fields(&s, StoryRef::Part(hdr));
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!(got[0].1, "Ada");
    assert_eq!(got[1].1, s.doc.word_count().to_string());
    assert_eq!(got[2].1, "stale", "a locked field stays as it was");
    assert!(story_fields(&s, StoryRef::Body).iter().all(|(_, r)| r == "stale"), "the body is not touched");
}

/// A session whose body reads "one two three" and whose header holds stale fields with
/// these codes, the caret in the header.
fn header_fields_session(doc: wordcraft_doc::Document, instrs: &[&str]) -> (Session, u32) {
    use wordcraft_doc::{CharProps, Paragraph, PartKind};
    let mut p = Paragraph::new();
    for instr in instrs {
        let off = p.len();
        let field =
            InlineObject::Field { instr: (*instr).into(), result: "stale".into(), locked: false, dirty: false, code: false, form: String::new() };
        p.insert_object(off, field, &CharProps::default()).unwrap();
    }
    let mut doc = doc;
    let hdr = doc.add_part(PartKind::Header, vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))]);
    let mut s = Session::new(doc);
    let path = s.doc.para_paths(StoryRef::Part(hdr)).remove(0);
    s.sel = crate::session::Selection::caret(Pos::new(StoryRef::Part(hdr), path, 0));
    (s, hdr)
}

/// SUBJECT, KEYWORDS, COMMENTS, LASTSAVEDBY and REVNUM show the document properties, and
/// NUMCHARS counts the body's characters without spaces; the counts take a `\*` format.
#[test]
fn document_information_fields_show_the_properties() {
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.subject = "Budget".into();
    doc.core.keywords = "plan; costs".into();
    doc.core.description = "Draft for review".into();
    doc.core.last_modified_by = "Grace".into();
    doc.core.revision = 7;
    let codes = ["SUBJECT", "KEYWORDS", "COMMENTS", "LASTSAVEDBY", "REVNUM", r"REVNUM \* ROMAN", "NUMCHARS", r"NUMWORDS \* roman"];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(got, ["Budget", "plan; costs", "Draft for review", "Grace", "7", "VII", "11", "iii"]);
}

/// SET gives a name a value (and is drawn as nothing); REF shows it, a REF before the SET the value it
/// ends up with (an ODT's variables open as SET and REF).
#[test]
fn set_gives_a_value_that_ref_shows() {
    let doc = wordcraft_doc::Document::from_text("one");
    let codes = [
        r#"SET who "Ada Lovelace""#,
        "REF who",
        r"REF WHO \* Upper",
        "REF later",
        "SET later Bob",
        r#"SET who "Grace""#,
        "REF who",
        "SET",
        "REF nothing",
    ];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!([&got[1], &got[2], &got[3], &got[6]], ["Ada Lovelace", "ADA LOVELACE", "Bob", "Grace"]);
}

/// USERNAME and USERINITIALS show the user's name and initials from File › Options (an ODT's
/// `text:author-name` opens as USERNAME); a quoted text after the name is shown instead.
#[test]
fn user_name_fields_show_the_users_name() {
    let doc = wordcraft_doc::Document::from_text("one");
    let codes = ["USERNAME", "USERINITIALS", r"USERNAME \* Upper", r#"USERNAME "Someone Else""#];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.author = "Ada Lovelace".into();
    s.initials = String::new();
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(got, ["Ada Lovelace", "AL", "ADA LOVELACE", "Someone Else"]);
}

/// A quoted text after TITLE, SUBJECT, AUTHOR, KEYWORDS or COMMENTS replaces the property
/// (at most 255 characters); the field and later ones, DOCPROPERTY too, show the new value.
#[test]
fn summary_fields_with_a_new_value_replace_the_property() {
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.subject = "Old".into();
    let long = "x".repeat(300);
    let long_code = format!("COMMENTS \"{long}\"");
    let codes = [
        r#"SUBJECT "Quarterly report""#,
        "SUBJECT",
        r#"TITLE "Plan" \* MERGEFORMAT"#,
        r#"AUTHOR "Ada""#,
        r#"KEYWORDS "a, b""#,
        &long_code,
        "DOCPROPERTY Subject",
    ];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(got[..5], ["Quarterly report", "Quarterly report", "Plan", "Ada", "a, b"]);
    assert_eq!(got[5].chars().count(), 255);
    assert_eq!(got[6], "Quarterly report", "DOCPROPERTY reads the subject the paragraph set");
    let c = &s.doc.core;
    assert_eq!((c.subject.as_str(), c.title.as_str(), c.creator.as_str(), c.keywords.as_str()), ("Quarterly report", "Plan", "Ada", "a, b"));
    assert_eq!(c.description, got[5]);
}

/// One word after the name sets the property without quotes; a switch alone sets nothing.
#[test]
fn summary_fields_take_one_word_without_quotes() {
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.subject = "Old".into();
    doc.core.creator = "Grace".into();
    doc.core.title = "Plan".into();
    let (mut s, hdr) = header_fields_session(doc, &["SUBJECT Draft", "AUTHOR Ada", r"TITLE \* Upper"]);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(got, ["Draft", "Ada", "PLAN"]);
    let c = &s.doc.core;
    assert_eq!((c.subject.as_str(), c.creator.as_str(), c.title.as_str()), ("Draft", "Ada", "Plan"));
}

/// `\* Upper`, `\* Lower`, `\* Caps` and `\* FirstCap` apply to the text Update Field computes,
/// and `\* CardText` and `\* OrdText` are lowercase unless one of them follows.
#[test]
fn update_fields_apply_the_capitalization_switches() {
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.subject = "budget".into();
    doc.core.creator = "Ada LOVELACE".into();
    doc.core.title = "weekly report on sales".into();
    doc.core.description = "weekly report on sales".into();
    doc.core.last_modified_by = "grace".into();
    doc.core.revision = 7;
    let codes = [
        r"SUBJECT \* Upper",
        r"AUTHOR \* Lower",
        r"TITLE \* Caps \* MERGEFORMAT",
        r"COMMENTS \*FirstCap",
        r"LASTSAVEDBY \* upper",
        r"NUMWORDS \* CardText",
        r"NUMWORDS \* CardText \* Caps",
        r"REVNUM \* OrdText",
        r"REVNUM \* OrdText \* FirstCap",
        r"DOCPROPERTY Subject \* Upper",
        r#"SUBJECT "new \* Upper""#,
    ];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(
        got,
        [
            "BUDGET",
            "ada lovelace",
            "Weekly Report On Sales",
            "Weekly report on sales",
            "GRACE",
            "three",
            "Three",
            "seventh",
            "Seventh",
            "BUDGET",
            "new * Upper"
        ]
    );
}

/// The capitalization switches also apply to REF, PAGEREF, SEQ and FILENAME results in the body.
#[test]
fn body_fields_apply_the_capitalization_switches() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Bookmark target text here.\nSecond paragraph."));
    s.run("select.text", &json!({"text": "Bookmark target text"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "TargetMark"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    for instr in [r"REF TargetMark \* Upper", r"PAGEREF TargetMark \* CardText", r"SEQ Figure \* OrdText \* Caps", r"FILENAME \* Lower"] {
        s.run("insert.field", &json!({"instr": instr, "result": "old"})).unwrap();
    }
    update_fields(&mut s).unwrap();
    let got: Vec<String> = fields(&s).into_iter().map(|(_, r)| r).collect();
    let name = s.resolved_filenames().0.to_lowercase();
    assert_eq!(got, ["BOOKMARK TARGET TEXT".to_string(), "one".into(), "First".into(), name]);
}

/// A count the field's number format does not cover keeps its digits.
#[test]
fn counts_past_the_number_format_keep_their_digits() {
    let mut doc = wordcraft_doc::Document::from_text("one two three");
    doc.core.revision = 1_000_000;
    let codes = [r"REVNUM \* ROMAN", r"REVNUM \* CardText", r"REVNUM \* alphabetic", r"NUMWORDS \* ROMAN"];
    let (mut s, hdr) = header_fields_session(doc, &codes);
    s.run("references.updateFields", &json!({})).unwrap();
    let got: Vec<String> = story_fields(&s, StoryRef::Part(hdr)).into_iter().map(|(_, r)| r).collect();
    assert_eq!(got, ["1000000", "1000000", "1000000", "III"]);
}

/// #1706: `all: true` (printing) updates the whole document even with the caret in a header.
#[test]
fn update_fields_all_covers_every_story() {
    let (doc, hdr) = doc_with_header_fields();
    let mut s = Session::new(doc);
    let path = s.doc.para_paths(StoryRef::Part(hdr)).remove(0);
    s.sel = crate::session::Selection::caret(Pos::new(StoryRef::Part(hdr), path, 0));
    s.run("references.updateFields", &json!({"all": true})).unwrap();
    let got = story_fields(&s, StoryRef::Part(hdr));
    assert_eq!((got[0].1.as_str(), got[2].1.as_str()), ("Ada", "stale"), "{got:?}");
    assert_eq!(story_fields(&s, StoryRef::Body)[0].1, "Ada");
    // Junk values fall back to the caret's story.
    s.run("references.updateFields", &json!({"all": "yes"})).unwrap();
}

/// CREATEDATE shows when the document was created (ECMA-376 §17.16.5.11), not today's date.
#[test]
fn createdate_keeps_the_creation_date_on_update() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.core.created = "2019-05-05T12:00:00Z".into();
    s.run("insert.field", &json!({"instr": r#"CREATEDATE \@ "yyyy-MM""#, "result": "2019-05"})).unwrap();
    s.run("insert.field", &json!({"instr": "CREATEDATE"})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
    // 12:00 UTC is 5 May from UTC-12 to UTC+11:59, the next day east of that.
    let unix = 1_557_057_600;
    let offset = crate::cmd::local_offset_secs(unix);
    let (_, _, day, _, _) = crate::cmd::local_civil(unix, offset);
    let expected = crate::cmd::insert::format_date_at("M/d/yy h:mm:ss am/pm", unix, offset);
    assert_eq!(results, ["2019-05", expected.as_str()]);
    assert!(day == 5 || day == 6, "{day}");
    // W3CDTF may leave out the seconds; that is the same instant.
    for minutes in ["2019-05-05T12:00Z", "2019-05-05T14:00+02:00", "2019-05-05T07:00-05:00"] {
        // From another date first, so an unread stamp, which keeps the result, shows.
        s.doc.core.created = "2001-02-03".into();
        s.run("references.updateFields", &json!({})).unwrap();
        assert_eq!(fields(&s)[1].1, "2/3/01 12:00:00 AM");
        s.doc.core.created = minutes.into();
        s.run("references.updateFields", &json!({})).unwrap();
        let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
        assert_eq!(results, ["2019-05", expected.as_str()], "{minutes}");
    }
    // A date without a time is that calendar day in every time zone.
    s.doc.core.created = "2019-06-07".into();
    s.run("references.updateFields", &json!({})).unwrap();
    let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
    assert_eq!(results, ["2019-06", "6/7/19 12:00:00 AM"]);
}

/// A creation date that can't be read leaves the field's result as it was; a document that has
/// never been saved is created now (saving stamps that time as its creation date).
#[test]
fn createdate_without_a_readable_creation_date() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.doc.core.created = "sometime in May".into();
    s.run("insert.field", &json!({"instr": r#"CREATEDATE \@ "yyyy-MM""#, "result": "2019-05"})).unwrap();
    assert_eq!(fields(&s)[0].1, "2019-05");
    // A file opened without a creation date keeps the result too.
    s.doc.core.created.clear();
    s.path = Some(std::env::temp_dir().join("opened.docx"));
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(fields(&s)[0].1, "2019-05");
    s.path = None;
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(fields(&s)[0].1, crate::cmd::insert::format_date("yyyy-MM"));
}

/// Inserting CREATEDATE into an opened file that has no creation date (plain text, Markdown, or a
/// DOCX without `dcterms:created`) shows today's date rather than an empty result, while an
/// existing field with a cached result keeps it.
#[test]
fn createdate_inserted_into_opened_file_without_creation_date() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Notes"));
    s.path = Some(std::env::temp_dir().join("notes.txt"));
    s.doc.core.created.clear();
    s.run("insert.field", &json!({"instr": r#"CREATEDATE \@ "yyyy-MM""#, "result": "2019-05"})).unwrap();
    s.run("insert.field", &json!({"instr": r#"CREATEDATE \@ "yyyy-MM""#})).unwrap();
    let expected = crate::cmd::insert::format_date("yyyy-MM");
    let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
    assert_eq!(results, ["2019-05".to_string(), expected.clone()]);
    // An unreadable creation date behaves the same way: cached results stay, empty ones fill in.
    s.doc.core.created = "sometime in May".into();
    s.run("insert.field", &json!({"instr": r#"CREATEDATE \@ "yyyy-MM""#})).unwrap();
    let results: Vec<String> = fields(&s).into_iter().map(|f| f.1).collect();
    assert_eq!(results, ["2019-05".to_string(), expected.clone(), expected]);
}

#[test]
fn toc_tabs_ignore_nonentries() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Before\nContents\nOld\t9\nAfter"));
    let stop = |pos| TabStop { pos, align: TabAlign::Left, leader: TabLeader::None };
    for (i, pos) in [(0, 96.0), (1, 84.0), (2, 24.0)] {
        let p = s.doc.para_mut(StoryRef::Body, &Path::top(i)).unwrap();
        p.props.style = Some("TOC2".into());
        p.props.tabs = Some(vec![stop(pos)]);
    }
    s.doc
        .para_mut(StoryRef::Body, &Path::top(1))
        .unwrap()
        .insert_object(
            0,
            InlineObject::Field { instr: "TOC".into(), result: String::new(), locked: false, dirty: false, code: false, form: String::new() },
            &CharProps::default(),
        )
        .unwrap();
    assert_eq!(cached_toc_tabs(&s), vec![("TOC2".into(), vec![stop(24.0)])]);
}

/// #1230: a selected picture or shape in a table cell gets its caption in the cell, under
/// (or over) the paragraph that holds it, not after the whole table; the number counts on.
#[test]
fn caption_for_an_object_in_a_cell_stays_in_the_cell() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    let (at, _) = crate::cmd::objects::selected(&s).expect("the shape is selected");
    let (table, r, c) = at.path.cell().expect("the shape is in a cell");
    s.run("references.caption", &json!({"label": "Figure", "text": "Kiln"})).unwrap();
    let cell = |s: &Session| s.doc.table(StoryRef::Body, &table).unwrap().rows[r].cells[c].blocks.clone();
    let texts: Vec<String> = cell(&s).iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
    assert_eq!(texts.len(), 2, "{texts:?}");
    assert_eq!(texts[1], "Figure 1: Kiln", "the caption is under the shape, in the cell");
    assert_eq!(s.doc.body.iter().filter(|b| b.as_para().is_some_and(|p| p.props.style.as_deref() == Some("Caption"))).count(), 0);
    // Above: over the shape's paragraph, and it is Figure 1 (the one below becomes 2).
    let end = Pos { off: at.off + wordcraft_doc::para::OBJ.len_utf8(), ..at.clone() };
    s.sel = Selection { anchor: at.clone(), focus: end };
    assert!(crate::cmd::objects::object_selection(&s).is_some());
    s.run("references.caption", &json!({"label": "Figure", "text": "Lid", "position": "above"})).unwrap();
    let texts: Vec<String> = cell(&s).iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
    assert_eq!(texts.len(), 3, "{texts:?}");
    assert_eq!((texts[0].as_str(), texts[2].as_str()), ("Figure 1: Lid", "Figure 2: Kiln"));
    // A picture outside a table: the caption goes right after its paragraph.
    let mut s = Session::new(wordcraft_doc::Document::from_text("Before\nAfter"));
    s.run("select.text", &json!({"text": "Before"})).unwrap();
    s.run("caret.end", &json!({})).unwrap();
    s.run("insert.shape", &json!({"kind": "ellipse", "width": 60, "height": 40})).unwrap();
    s.run("references.caption", &json!({})).unwrap();
    let texts: Vec<String> = s.doc.body.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
    assert_eq!(texts.get(1).map(String::as_str), Some("Figure 1"), "{texts:?}");
}

/// A TOC inserted before a heading leaves the caret at the heading's first character, past the
/// `_Toc` bookmark its entry links to: Delete then deletes that character, and the entry still
/// finds its heading (Delete at offset zero took the bookmark).
#[test]
fn the_caret_after_a_toc_sits_past_the_headings_bookmark() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Kilns\nBody text."));
    s.run("para.style", &json!({"style": "Heading 1"})).unwrap();
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(0), off: 0 });
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    let heading = s.doc.para_at(&s.sel.focus).cloned().unwrap();
    assert_eq!(heading.plain_text(), "Kilns");
    let marks = |p: &Paragraph| p.objects.iter().filter(|o| matches!(o, InlineObject::BookmarkStart { .. })).count();
    assert_eq!(marks(&heading), 1, "the heading has its bookmark");
    s.run("text.delete", &json!({})).unwrap();
    let heading = s.doc.para_at(&s.sel.focus).cloned().unwrap();
    assert_eq!(heading.plain_text(), "ilns", "Delete took the first character");
    assert_eq!(marks(&heading), 1, "the bookmark stays");
}

/// Inserting a table of contents (Word itself warns when there's no heading yet, but still
/// creates an empty one) must leave the caret in a fresh paragraph just after it, like Word
/// does — not inside the table's own title, where typing the rest of the document (and later
/// updating the table) would splice stray text into unrelated paragraphs and blank the title.
#[test]
fn a_toc_inserted_before_any_headings_exist_leaves_the_caret_after_it() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    assert_eq!(s.sel.focus.path, Path::top(1), "the caret must land right after the table, not inside it");
    s.run("text.insert", &json!({"text": "\r"})).unwrap();
    s.run("para.style", &json!({"style": "Heading 1"})).unwrap();
    s.run("text.insert", &json!({"text": "Kilns\r"})).unwrap();
    s.run("para.style", &json!({"style": "Normal"})).unwrap();
    s.run("text.insert", &json!({"text": "Body text."})).unwrap();
    s.run("references.updateToc", &json!({})).unwrap();
    assert_eq!(
        s.doc.plain_text(StoryRef::Body).matches("Contents").count(),
        1,
        "the title stays where it was, it doesn't vanish and reappear elsewhere"
    );
    assert!(s.doc.plain_text(StoryRef::Body).contains("Body text."), "typed body content survives untouched");
    let heading = s.doc.body.iter().filter_map(|b| b.as_para()).find(|p| p.props.style.as_deref() == Some("Heading1"));
    assert_eq!(heading.map(|p| p.plain_text()), Some("Kilns".to_string()));
}

/// A settings-based replacement of a table whose last entry is directly followed by a table
/// (nothing paragraph-shaped in between) must still land the caret in a real paragraph: the
/// block "after" the table isn't always a paragraph just because it exists.
#[test]
fn a_toc_replaced_right_before_a_table_still_lands_the_caret_in_a_paragraph() {
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    let (_, end) = toc_range(&s).unwrap();
    while s.doc.body.get(end + 1).is_some_and(|b| b.as_para().is_some_and(|p| p.is_empty())) {
        s.doc.remove_block(StoryRef::Body, &Path::top(end + 1)).unwrap();
    }
    assert!(matches!(&*s.doc.body[end + 1], Block::Table(_)), "test setup: a table must directly follow the table's entries");
    // Replacing the table's settings must still land the caret in a fresh paragraph right
    // after the table, not snap back into the table's own entries (a bogus position pointing
    // at the table gets silently corrected by `clamp_selection` to the nearest *preceding*
    // paragraph, so a weaker "is this some paragraph" check wouldn't catch the regression).
    s.run("references.toc", &json!({"levels": 3})).unwrap();
    let (_, new_end) = toc_range(&s).unwrap();
    assert_eq!(s.sel.focus.path, Path::top(new_end + 1), "the caret must land right after the table, not snap back into the table");
    assert!(matches!(&*s.doc.body[new_end + 1], Block::Para(_)));
}

/// #8301: a TOC whose next block is another generated list's title/field paragraph must put a
/// fresh paragraph between them, not put the caret at the start of that list's title.
#[test]
fn a_toc_before_another_generated_list_leaves_the_caret_in_a_fresh_paragraph() {
    for (command, params) in [
        ("references.bibliography", json!({})),
        ("references.index", json!({})),
        ("references.tableOfAuthorities", json!({})),
        ("references.tableOfFigures", json!({})),
    ] {
        let mut s = Session::new(wordcraft_doc::Document::new());
        s.run(command, &params).unwrap_or_else(|e| panic!("{command}: {e:?}"));
        // Put the TOC at the very start of the list's title paragraph.
        s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(0), off: 0 });
        s.run("references.toc", &json!({"levels": 2})).unwrap();

        let (_, end) = toc_range(&s).unwrap();
        let after = s.doc.body.get(end + 1).and_then(|b| b.as_para()).expect("a fresh paragraph right after the TOC");
        assert!(after.is_empty(), "{command}: the caret's paragraph is fresh, got {:?}", after.plain_text());
        assert_eq!(s.sel.focus.path, Path::top(end + 1), "{command}: the caret is after the TOC, not in the list title");

        let title = s.doc.body.get(end + 2).and_then(|b| b.as_para()).expect("the generated list's title paragraph");
        let before = title.plain_text();
        s.run("text.insert", &json!({"text": "Intro"})).unwrap();
        let after = s.doc.body.get(end + 1).and_then(|b| b.as_para()).expect("the fresh paragraph");
        assert_eq!(after.plain_text(), "Intro", "{command}: the typed text is in the fresh paragraph");
        let title = s.doc.body.get(end + 2).and_then(|b| b.as_para()).unwrap();
        assert_eq!(title.plain_text(), before, "{command}: typing after the TOC does not enter the list's title");

        // Two undos: the typed text, then the whole TOC command (table + inserted paragraph).
        s.run("edit.undo", &json!({})).unwrap();
        s.run("edit.undo", &json!({})).unwrap();
        assert!(toc_range(&s).is_none(), "{command}: one undo removes the table and the paragraph it added");
    }
}

#[test]
fn a_toc_before_a_wrapped_bibliography_leaves_room_for_body_text() {
    let first_entry = "Cached first entry";
    let last_entry = "Cached last entry";
    let mut doc = wordcraft_doc::Document::from_text(&format!("{first_entry}\n{last_entry}\nBody after the list."));
    let props = CharProps::default();
    doc.para_mut(StoryRef::Body, &Path::top(0))
        .unwrap()
        .insert_object(0, InlineObject::FieldStart { instr: "BIBLIOGRAPHY".into(), locked: false, dirty: false }, &props)
        .unwrap();
    doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap().insert_object(last_entry.len(), InlineObject::FieldEnd, &props).unwrap();

    let mut s = Session::new(doc);
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(0), off: 0 });
    s.run("references.toc", &json!({ "levels": 2 })).unwrap();

    let (_, end) = toc_range(&s).unwrap();
    assert_eq!(s.sel.focus, Pos { story: StoryRef::Body, path: Path::top(end + 1), off: 0 });
    assert!(s.doc.para_at(&s.sel.focus).unwrap().is_empty());
    let ranges = s.doc.field_ranges(StoryRef::Body);
    let [bibliography] = ranges.as_slice() else { panic!("expected one balanced bibliography field, got {ranges:?}") };
    assert_eq!(bibliography.instr, "BIBLIOGRAPHY");
    assert_eq!(bibliography.start, Pos { story: StoryRef::Body, path: Path::top(end + 2), off: 0 });
    assert_eq!(bibliography.end, Pos { story: StoryRef::Body, path: Path::top(end + 3), off: last_entry.len() });
    assert_eq!(s.doc.para_at(&bibliography.start).unwrap().plain_text(), first_entry);
    assert_eq!(s.doc.para_at(&bibliography.end).unwrap().plain_text(), last_entry);

    let body_text = "A new paragraph after the contents.";
    s.run("text.insert", &json!({ "text": body_text })).unwrap();
    s.run("references.updateFields", &json!({ "all": true })).unwrap();

    let (_, end) = toc_range(&s).unwrap();
    assert_eq!(s.doc.body[end + 1].as_para().unwrap().plain_text(), body_text);
    let text = s.doc.plain_text(StoryRef::Body);
    assert!(!text.contains(first_entry) && !text.contains(last_entry), "the bibliography must have been refreshed: {text:?}");
    assert!(text.contains("Body after the list."));
}

/// Inserting a table of contents in the middle of a document places the caret in the paragraph
/// right after the table and leaves the text above and below it unchanged.
#[test]
fn a_toc_inserted_in_the_middle_of_a_document_leaves_the_caret_after_it() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Intro\nAfter TOC\nChapter One\nBody below."));
    s.run("select.text", &json!({"text": "Chapter One"})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    s.sel = Selection::caret(Pos { story: StoryRef::Body, path: Path::top(1), off: 0 });
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    let (start, end) = toc_range(&s).unwrap();
    assert_eq!(start, 1, "the TOC must immediately follow Intro without an extra blank paragraph");
    assert_eq!(s.doc.body[0].as_para().map(|p| p.plain_text()).as_deref(), Some("Intro"));
    assert_eq!(
        s.sel.focus,
        Pos { story: StoryRef::Body, path: Path::top(end + 1), off: 0 },
        "the caret must land in the paragraph right after the TOC"
    );
    let below: Vec<String> = s.doc.body[end + 1..].iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect();
    assert_eq!(below, ["After TOC", "Chapter One", "Body below."]);
}

/// One undo removes both the table of contents and the empty paragraph `caret_after_toc` adds
/// when the table ends the document or comes right before a table, leaving no stray blank
/// paragraph behind.
#[test]
fn undoing_a_toc_removes_both_the_table_and_the_added_paragraph() {
    let toc_instr = |s: &Session, i: usize| {
        s.doc.body[i].as_para().and_then(|p| {
            p.objects.iter().find_map(|o| match o {
                InlineObject::Field { instr, .. } => Some(instr.clone()),
                _ => None,
            })
        })
    };

    // Fresh insert on an empty document undoes in one step.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    assert!(toc_range(&s).is_some());
    assert_eq!(s.undo_depth(), 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.undo_depth(), 0);
    assert!(toc_range(&s).is_none());
    assert_eq!(s.doc.body.len(), 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "");

    // Table ending the document: `caret_after_toc` appends an empty paragraph, and one undo
    // removes both the replaced table and that added paragraph.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    let (start, end) = toc_range(&s).unwrap();
    while s.doc.body.len() > end + 1 {
        s.doc.remove_block(StoryRef::Body, &Path::top(end + 1)).unwrap();
    }
    let before_blocks = s.doc.body.len();
    let depth = s.undo_depth();
    s.run("references.toc", &json!({"levels": 3})).unwrap();
    let (_, new_end) = toc_range(&s).unwrap();
    assert!(s.doc.body.get(new_end + 1).is_some_and(|b| b.as_para().is_some_and(|p| p.is_empty())));
    assert_eq!(s.doc.body.len(), before_blocks + 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.undo_depth(), depth);
    assert_eq!(s.doc.body.len(), before_blocks, "undo must remove the added trailing paragraph");
    assert_eq!(toc_range(&s), Some((start, end)));
    assert!(toc_instr(&s, start).as_deref().is_some_and(|i| i.contains(r#"\o "1-2""#)));

    // Table right before another table: `caret_after_toc` inserts an empty paragraph before the
    // table, and one undo removes both the replaced TOC and that added paragraph.
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.run("references.toc", &json!({"levels": 2})).unwrap();
    s.run("insert.table", &json!({"rows": 1, "cols": 1})).unwrap();
    let (start, end) = toc_range(&s).unwrap();
    while s.doc.body.get(end + 1).is_some_and(|b| b.as_para().is_some_and(|p| p.is_empty())) {
        s.doc.remove_block(StoryRef::Body, &Path::top(end + 1)).unwrap();
    }
    assert!(matches!(&*s.doc.body[end + 1], Block::Table(_)));
    let before_blocks = s.doc.body.len();
    let depth = s.undo_depth();
    s.run("references.toc", &json!({"levels": 3})).unwrap();
    let (_, new_end) = toc_range(&s).unwrap();
    assert!(s.doc.body.get(new_end + 1).is_some_and(|b| b.as_para().is_some_and(|p| p.is_empty())));
    assert_eq!(s.doc.body.len(), before_blocks + 1);
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.undo_depth(), depth);
    assert_eq!(s.doc.body.len(), before_blocks, "undo must remove the added paragraph before the table");
    assert_eq!(toc_range(&s), Some((start, end)));
    assert!(matches!(&*s.doc.body[end + 1], Block::Table(_)));
    assert!(toc_instr(&s, start).as_deref().is_some_and(|i| i.contains(r#"\o "1-2""#)));
}

/// A fresh scratch directory for the file-name tests below.
#[cfg(not(target_arch = "wasm32"))]
fn filename_scratch_dir(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("wordcraft-filename-field-{tag}-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// #3796: after Save As to a new name, Update Field with the caret in a header shows the new
/// name for FILENAME and the new full path for FILENAME \p.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filename_fields_in_a_header_follow_save_as() {
    let dir = filename_scratch_dir("save-as");
    let (mut s, hdr) = header_fields_session(wordcraft_doc::Document::from_text("body"), &["FILENAME", r"FILENAME \p"]);
    let first = dir.join("report_v1.docx");
    let second = dir.join("report_v2.docx");
    s.run("file.save", &json!({"path": first.to_string_lossy()})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let got = story_fields(&s, StoryRef::Part(hdr));
    assert_eq!(got[0].1, "report_v1.docx");
    assert_eq!(got[1].1, first.to_string_lossy());

    s.run("file.saveAs", &json!({"path": second.to_string_lossy()})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let got = story_fields(&s, StoryRef::Part(hdr));
    assert_eq!(got[0].1, "report_v2.docx");
    assert_eq!(got[1].1, second.to_string_lossy());
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3796: a Word-style `FILENAME \* MERGEFORMAT` field whose cached text names the old file
/// shows the new name after Save As and Update Field.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filename_mergeformat_field_replaces_its_cached_name_after_save_as() {
    let dir = filename_scratch_dir("mergeformat");
    let (mut s, hdr) = header_fields_session(wordcraft_doc::Document::from_text("body"), &[r"FILENAME \* MERGEFORMAT"]);
    let first = dir.join("report_v1.docx");
    s.run("file.save", &json!({"path": first.to_string_lossy()})).unwrap();
    // The cached text a file written earlier would carry.
    let path = s.doc.para_paths(StoryRef::Part(hdr)).remove(0);
    if let Some(InlineObject::Field { result, .. }) = s.doc.para_mut(StoryRef::Part(hdr), &path).unwrap().objects.first_mut() {
        *result = "report_v1.docx".into();
    }
    s.run("file.saveAs", &json!({"path": dir.join("report_v2.docx").to_string_lossy()})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(story_fields(&s, StoryRef::Part(hdr))[0].1, "report_v2.docx");
    let _ = std::fs::remove_dir_all(&dir);
}

/// #3796: renaming the document (File > Info) changes what FILENAME shows on the next Update
/// Field; the extension stays.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn filename_field_in_a_header_follows_rename() {
    let dir = filename_scratch_dir("rename");
    let (mut s, hdr) = header_fields_session(wordcraft_doc::Document::from_text("body"), &["FILENAME"]);
    s.run("file.save", &json!({"path": dir.join("report_v1.docx").to_string_lossy()})).unwrap();
    s.run("file.rename", &json!({"name": "report_v3"})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(story_fields(&s, StoryRef::Part(hdr))[0].1, "report_v3.docx");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A backslash in a quoted field argument makes the next character literal, so `\*` there is an
/// asterisk and not the `\* Upper` switch (Word shows `x * Upper` for `TITLE "x \* Upper"`).
#[test]
fn quoted_field_argument_backslash_escapes() {
    for (instr, shown) in [(r#"TITLE "x \* Upper""#, "x * Upper"), (r#"TITLE "x \\* Upper""#, r"x \* Upper"), (r#"TITLE "a \"b\" c""#, r#"a "b" c"#)]
    {
        let value = new_property_value(instr).unwrap();
        assert_eq!(value, shown, "{instr}");
        assert_eq!(text_result(instr, value), shown, "{instr}");
    }
    assert_eq!(text_result(r#"TITLE "ab" \* Upper"#, new_property_value(r#"TITLE "ab" \* Upper"#).unwrap()), "AB");
}

/// Output (PDF, print, page images) shows the body's unlocked SEQ, STYLEREF and REF fields with
/// their fresh results, as Word fills them in when it prints or exports even with "Update fields
/// before printing" off; NUMWORDS and a locked field keep their stored results there, and the
/// editor and the document keep every stored result.
#[test]
fn output_shows_fresh_seq_styleref_and_ref_results() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Refs\nChapter One\nTarget words"));
    s.run("select.text", &json!({"text": "Chapter One"})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    s.run("select.text", &json!({"text": "Target words"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Mark"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    for (instr, result) in [
        (r#"SEQ Figure \* ARABIC"#, "7"),
        (r#"STYLEREF "Heading 1""#, "stale style"),
        ("REF Mark \\h", "stale text"),
        ("NUMWORDS", "999"),
        (r#"SEQ Table \* ARABIC"#, "9"),
    ] {
        s.run("insert.field", &json!({"instr": instr, "result": result})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    // Stale stored results (inserting a field computes its result), the last field locked.
    let stored = ["7", "stale style", "stale text", "999", "9"];
    let last = s.doc.para_paths(StoryRef::Body).pop().unwrap();
    let para = s.doc.para_mut(StoryRef::Body, &last).unwrap();
    let mut stale = stored.iter();
    for o in &mut para.objects {
        if let InlineObject::Field { result, locked, .. } = o {
            *result = stale.next().unwrap().to_string();
            *locked = stale.len() == 0;
        }
    }
    para.touch();
    let shown = |l: &wordcraft_layout::DocLayout| -> Vec<String> {
        l.pages
            .iter()
            .flat_map(|pg| &pg.items)
            .flat_map(|it| match it {
                wordcraft_layout::Placed::Lines { para, .. } => para.shown.iter().map(|s| s.1.clone()).collect(),
                _ => vec![],
            })
            .collect()
    };
    assert_eq!(shown(&s.export_layout()), ["1", "Chapter One", "Target words", "999", "9"]);
    assert_eq!(shown(&s.layout()), stored, "the editor shows the stored results");
    assert_eq!(fields(&s).iter().map(|f| f.1.as_str()).collect::<Vec<_>>(), stored, "the document keeps them");
    let pdf = s.print_pdf(&json!({})).unwrap().0;
    assert!(pdf.len() > 1000);
    // Once the fields are current, output copies nothing.
    update_seq(&mut s).unwrap();
    update_fields(&mut s).unwrap();
    assert!(output_fields(&s.doc).is_none());
}

#[test]
fn output_numbers_text_box_captions_where_their_boxes_are_anchored() {
    // Measured in Word for Windows, every SEQ result stored as a stale 9: output numbers a text
    // box's SEQ field where the box is anchored (box B before C in its paragraph, box F after E),
    // and a REF to a bookmark in a box shows the box's text as stored.
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml""#;
    let run = |t: &str| format!(r#"<w:r><w:t xml:space="preserve">{t}</w:t></w:r>"#);
    let field = |instr: &str, stored: &str| {
        format!(
            r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> {instr} </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{}<w:r><w:fldChar w:fldCharType="end"/></w:r>"#,
            run(stored)
        )
    };
    let seq = |label: &str| format!("{}{}", run(&format!("{label} Fig ")), field("SEQ Fig \\* ARABIC", "9"));
    let text_box = |inner: String| {
        format!(
            r##"<w:r><w:pict><v:shape type="#_x0000_t202" style="position:absolute;margin-left:300pt;width:150pt;height:30pt"><v:textbox><w:txbxContent><w:p>{inner}</w:p></w:txbxContent></v:textbox></v:shape></w:pict></w:r>"##
        )
    };
    let marked = format!(r#"<w:bookmarkStart w:id="1" w:name="boxmark"/>{}<w:bookmarkEnd w:id="1"/>"#, seq("B"));
    let paras = [
        seq("A"),
        format!("{}{}{}", run("anchor first: "), text_box(marked), seq("C")),
        seq("D"),
        format!("{}{}", seq("E"), text_box(seq("F"))),
        seq("G"),
        format!("{}{}", run("ref: "), field("REF boxmark \\h", "stored")),
    ];
    let body: String = paras.iter().map(|p| format!("<w:p>{p}</w:p>")).collect();
    let document = format!("<w:document {ns}><w:body>{body}<w:sectPr/></w:body></w:document>");
    let root = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let mut zw = craft_zip::Writer::new();
    for (name, text) in [("_rels/.rels", root), ("word/document.xml", document.as_str())] {
        zw.add(name, text.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    let s = Session::new(crate::io::open_bytes("boxes.docx", &zw.finish().unwrap()).unwrap());
    let out = crate::cmd::references::output_fields(&s.doc).expect("fresh numbers");
    // The SEQ and REF results in reading order, text boxes where they are anchored.
    let mut results = Vec::new();
    out.objects_in_reading_order(&mut |o| {
        if let InlineObject::Field { instr, result, .. } = o {
            results.push((instr.split_whitespace().next().unwrap_or("").to_string(), result.clone()));
        }
    });
    let seqs: Vec<&str> = results.iter().filter(|(n, _)| n == "SEQ").map(|(_, r)| r.as_str()).collect();
    assert_eq!(seqs, ["1", "2", "3", "4", "5", "6", "7"], "{results:?}");
    let refs: Vec<&str> = results.iter().filter(|(n, _)| n == "REF").map(|(_, r)| r.as_str()).collect();
    assert_eq!(refs, ["B Fig 9"], "{results:?}");
}

/// Printed or exported, a body REF to a bookmark in a header, footer, footnote, endnote or
/// comment shows the bookmarked text, as Word's output does (measured in Word for Windows, each
/// REF stored as "stale"), rather than Word's missing-bookmark error.
#[test]
fn output_shows_references_to_bookmarks_outside_the_body() {
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;
    let mark = |name: &str, id: u32| {
        format!(r#"<w:bookmarkStart w:id="{id}" w:name="{name}"/><w:r><w:t>Target {name}</w:t></w:r><w:bookmarkEnd w:id="{id}"/>"#)
    };
    let field = |name: &str| {
        format!(
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> REF {name} \h </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r><w:r><w:t>stale</w:t></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
        )
    };
    let names = ["HDR", "FTR", "FN", "EN", "CMT"];
    let refs: String = names.iter().map(|n| field(n)).collect();
    let document = format!(
        r#"<w:document {ns}><w:body>{refs}<w:p><w:r><w:t>Body </w:t></w:r><w:r><w:footnoteReference w:id="1"/></w:r><w:r><w:endnoteReference w:id="1"/></w:r><w:commentRangeStart w:id="0"/><w:r><w:t>commented</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:commentReference w:id="0"/></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/><w:footerReference w:type="default" r:id="rIdF"/></w:sectPr></w:body></w:document>"#
    );
    let header = format!(r#"<w:hdr {ns}><w:p>{}</w:p></w:hdr>"#, mark("HDR", 1));
    let footer = format!(r#"<w:ftr {ns}><w:p>{}</w:p></w:ftr>"#, mark("FTR", 2));
    let footnotes =
        format!(r#"<w:footnotes {ns}><w:footnote w:id="1"><w:p><w:r><w:footnoteRef/></w:r>{}</w:p></w:footnote></w:footnotes>"#, mark("FN", 3));
    let endnotes = format!(r#"<w:endnotes {ns}><w:endnote w:id="1"><w:p><w:r><w:endnoteRef/></w:r>{}</w:p></w:endnote></w:endnotes>"#, mark("EN", 4));
    let comments = format!(r#"<w:comments {ns}><w:comment w:id="0" w:author="probe"><w:p>{}</w:p></w:comment></w:comments>"#, mark("CMT", 5));
    let rel = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH" Type="{rel}/header" Target="header1.xml"/><Relationship Id="rIdF" Type="{rel}/footer" Target="footer1.xml"/><Relationship Id="rIdN" Type="{rel}/footnotes" Target="footnotes.xml"/><Relationship Id="rIdE" Type="{rel}/endnotes" Target="endnotes.xml"/><Relationship Id="rIdC" Type="{rel}/comments" Target="comments.xml"/></Relationships>"#
    );
    let root = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let files = [
        ("_rels/.rels", root.to_string()),
        ("word/_rels/document.xml.rels", rels),
        ("word/document.xml", document),
        ("word/header1.xml", header),
        ("word/footer1.xml", footer),
        ("word/footnotes.xml", footnotes),
        ("word/endnotes.xml", endnotes),
        ("word/comments.xml", comments),
    ];
    let mut zw = craft_zip::Writer::new();
    for (name, text) in &files {
        zw.add(name, text.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    let s = Session::new(crate::io::open_bytes("stories.docx", &zw.finish().unwrap()).unwrap());
    let out = crate::cmd::references::output_fields(&s.doc).expect("fresh references");
    let mut results = Vec::new();
    for path in out.para_paths(StoryRef::Body) {
        for o in &out.para(StoryRef::Body, &path).unwrap().objects {
            if let InlineObject::Field { result, .. } = o {
                results.push(result.clone());
            }
        }
    }
    let expected: Vec<String> = names.iter().map(|n| format!("Target {n}")).collect();
    assert_eq!(results, expected);
}

/// Printed or exported, a locked SEQ keeps its result but still counts, its `\r` too, and a SEQ
/// in a tracked deletion keeps its result and doesn't count (measured in Word for Windows,
/// exporting with markup shown and hidden: Del 1, 9, 2; Lock 1, 7, 3; R 7, 6).
#[test]
fn output_counts_locked_seq_fields_and_not_deleted_ones() {
    let mut s = Session::new(wordcraft_doc::Document::from_text(""));
    let fields_in = ["SEQ Del", "SEQ Del", "SEQ Del", "SEQ Lock", "SEQ Lock", "SEQ Lock", "SEQ R \\r 5", "SEQ R"];
    for instr in fields_in {
        s.run("insert.field", &json!({"instr": instr, "result": "9"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let top = wordcraft_doc::Path::top(0);
    let para = s.doc.para_mut(StoryRef::Body, &top).unwrap();
    for (k, o) in para.objects.iter_mut().enumerate() {
        if let InlineObject::Field { result, locked, .. } = o {
            *locked = matches!(k, 4 | 6);
            *result = if *locked { "7" } else { "9" }.into();
        }
    }
    para.touch();
    // The second Del field is a tracked deletion.
    let off = s.doc.para(StoryRef::Body, &top).unwrap().object_offsets()[1];
    let at = |off| Pos { story: StoryRef::Body, path: top.clone(), off };
    s.doc.format_range(&at(off), &at(off + '\u{FFFC}'.len_utf8()), &|c| c.del = Some(1)).unwrap();
    let out = output_fields(&s.doc).expect("the stale results change");
    let shown: Vec<String> = out
        .para(StoryRef::Body, &top)
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, ["1", "9", "2", "1", "7", "3", "7", "6"]);
    assert!(fields(&s).iter().all(|f| f.1 == "9" || f.1 == "7"), "the document keeps its results");
}

/// Printed or exported, a REF to a bookmark the document doesn't have shows Word's error
/// (measured in Word for Windows: "Error! Reference source not found."); the editor and the
/// document keep the stored result, and a REF showing "above" or "below" (`\p`) keeps it too.
#[test]
fn output_shows_words_error_for_a_reference_to_a_missing_bookmark() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("See "));
    s.run("caret.docEnd", &json!({})).unwrap();
    for instr in ["REF NoSuchMark \\h", "REF NoSuchMark \\p"] {
        s.run("insert.field", &json!({"instr": instr, "result": "x"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let para = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    for o in &mut para.objects {
        if let InlineObject::Field { result, .. } = o {
            *result = "stale".into();
        }
    }
    para.touch();
    let shown = |l: &wordcraft_layout::DocLayout| -> Vec<String> {
        l.pages[0]
            .items
            .iter()
            .flat_map(|it| match it {
                wordcraft_layout::Placed::Lines { para, .. } => para.shown.iter().map(|s| s.1.clone()).collect(),
                _ => vec![],
            })
            .collect()
    };
    assert_eq!(shown(&s.export_layout()), [REFERENCE_NOT_FOUND, "stale"]);
    assert_eq!(shown(&s.layout()), ["stale", "stale"], "the editor shows the stored result");
    assert_eq!(fields(&s).iter().map(|f| f.1.as_str()).collect::<Vec<_>>(), ["stale", "stale"], "the document keeps it");
}

/// Word prints a REF's missing-bookmark error in its interface language: output takes the text
/// the shell sets ([`crate::set_reference_error`]), and a REF to a bookmark the document has
/// still shows the bookmark's text.
#[test]
fn a_missing_references_error_is_in_the_interface_language() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Target"));
    s.run("select.text", &json!({"text": "Target"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Here"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    for instr in ["REF NoSuchMark \\h", "REF Here \\h"] {
        s.run("text.insert", &json!({"text": " "})).unwrap();
        s.run("insert.field", &json!({"instr": instr, "result": "stale"})).unwrap();
    }
    let french = "Erreur ! Source du renvoi introuvable.";
    let out = output_fields_with(&s.doc, french).expect("both results change");
    let shown: Vec<String> = out
        .para(StoryRef::Body, &wordcraft_doc::Path::top(0))
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(shown, [french, "Target"]);
}

#[test]
fn full_context_ref_keeps_an_ancestor_when_the_label_contains_literal_percent_zero() {
    use std::sync::Arc;
    use wordcraft_doc::numbering::Level;
    use wordcraft_doc::props::NumRef;
    use wordcraft_doc::{Document, ListKind};

    for (template, own, full) in [("%0-%2.", "%0-1", "1%0-1"), ("%1-%2.", "1-1", "1-1"), ("(%2).", "(1)", "1(1)")] {
        let mut doc = Document::from_text("Parent\nTarget\nRefs ");
        let numbering = Arc::make_mut(&mut doc.numbering);
        let num = numbering.add_list(ListKind::Numbered);
        numbering.nums[0].level_overrides = vec![(1, Level { text: template.into(), ..Default::default() })];
        for level in 0..=1u8 {
            doc.para_mut(StoryRef::Body, &Path::top(usize::from(level))).unwrap().props.numbering = Some(NumRef { num, level });
        }

        let mut s = Session::new(doc);
        s.run("select.text", &json!({"text": "Target"})).unwrap();
        s.run("insert.bookmark", &json!({"name": "Mark"})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        for instr in [r"REF Mark \n", r"REF Mark \w"] {
            s.run("insert.field", &json!({"instr": instr})).unwrap();
            s.run("text.insert", &json!({"text": " "})).unwrap();
        }
        let refs = stale_last_paragraph(&mut s, "stale");
        update_fields(&mut s).unwrap();
        assert_eq!(results_in(&s.doc, &refs), [own, full], "{template}");
    }
}

/// A REF showing the bookmarked paragraph's number (`\r`, `\n`, `\w`), which output doesn't
/// compute, keeps its stored number when printed or exported rather than show the paragraph's
/// text; a plain REF to the same bookmark is filled in.
#[test]
fn output_keeps_paragraph_number_references_as_stored() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Target heading\nRefs "));
    s.run("select.text", &json!({"text": "Target heading"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Mark"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    let instrs = ["REF Mark \\r \\h", "REF Mark \\n", "REF Mark \\w \\h", "REF Mark \\h"];
    for instr in instrs {
        s.run("insert.field", &json!({"instr": instr, "result": "x"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let last = s.doc.para_paths(StoryRef::Body).pop().unwrap();
    let para = s.doc.para_mut(StoryRef::Body, &last).unwrap();
    for o in &mut para.objects {
        if let InlineObject::Field { result, .. } = o {
            *result = "2.1".into();
        }
    }
    para.touch();
    let out = output_fields(&s.doc).expect("the plain REF changes");
    let results: Vec<String> = out
        .para(StoryRef::Body, &last)
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results, ["2.1", "2.1", "2.1", "Target heading"]);
}

/// The results of the fields in the paragraph at `path` of `d`.
fn results_in(d: &wordcraft_doc::Document, path: &wordcraft_doc::Path) -> Vec<String> {
    d.para(StoryRef::Body, path)
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect()
}

/// Set every field result in the last body paragraph of `s` to `stale`; that paragraph's path.
fn stale_last_paragraph(s: &mut Session, stale: &str) -> wordcraft_doc::Path {
    let last = s.doc.para_paths(StoryRef::Body).pop().unwrap();
    let para = s.doc.para_mut(StoryRef::Body, &last).unwrap();
    for o in &mut para.objects {
        if let InlineObject::Field { result, .. } = o {
            *result = stale.into();
        }
    }
    para.touch();
    last
}

/// Word shows a REF to a bookmark that ends in a later paragraph as paragraphs of the result
/// (measured in Word for Windows: "one" and "Beta" on two lines for a bookmark from "one" to
/// "Beta"), which a field's one-paragraph result can't hold: output keeps the stored result
/// rather than show the first paragraph's part alone.
#[test]
fn output_keeps_a_reference_to_a_bookmark_over_paragraphs_as_stored() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Alpha one\nBeta two\nShort mark\nRefs "));
    let at = |block: usize, off: usize| wordcraft_doc::Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(block), off };
    s.sel = crate::Selection { anchor: at(0, 6), focus: at(1, 4) };
    s.run("insert.bookmark", &json!({"name": "Span"})).unwrap();
    s.run("select.text", &json!({"text": "Short mark"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Short"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    for instr in ["REF Span \\h", "REF Short \\h"] {
        s.run("insert.field", &json!({"instr": instr, "result": "x"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let last = stale_last_paragraph(&mut s, "stored");
    let out = output_fields(&s.doc).expect("the short bookmark's REF changes");
    assert_eq!(results_in(&out, &last), ["stored", "Short mark"]);
}

/// A REF to a bookmark around a numbered equation keeps its stored result, in output and after F9:
/// the equation's text is its linear source, which the field would show as raw code. A REF to a
/// bookmark beside the equation still shows that bookmark's new text.
#[test]
fn a_reference_to_a_bookmark_holding_an_equation_keeps_its_result() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Sum  (1) end\nRefs "));
    let at = |off: usize| wordcraft_doc::Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off };
    let eq = InlineObject::Equation { linear: "a/b".into(), display: false, math: Default::default() };
    s.doc.insert_object(&at(4), eq, &Default::default()).unwrap();
    let len = s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().len();
    s.sel = crate::Selection { anchor: at(0), focus: at(len - 4) };
    s.run("insert.bookmark", &json!({"name": "Whole"})).unwrap();
    s.run("select.text", &json!({"text": "end"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "Beside"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    for instr in ["REF Whole \\h", "REF Beside \\h"] {
        s.run("insert.field", &json!({"instr": instr, "result": "x"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let last = stale_last_paragraph(&mut s, "Eq. 1");
    let out = output_fields(&s.doc).expect("the REF beside the equation changes");
    assert_eq!(results_in(&out, &last), ["Eq. 1", "end"]);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(results_in(&s.doc, &last), ["Eq. 1", "end"]);
}

/// A STYLEREF to a heading holding a SEQ field shows the heading with the SEQ field's new number,
/// in output and after F9: the numbers are filled in before the style references read them.
#[test]
fn a_style_reference_reads_the_headings_new_sequence_number() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Chapter \nBody\nRefs "));
    s.run("select.text", &json!({"text": "Chapter "})).unwrap();
    s.run("styles.apply", &json!({"style": "Heading 1"})).unwrap();
    s.sel = crate::Selection::caret(wordcraft_doc::Pos { story: StoryRef::Body, path: wordcraft_doc::Path::top(0), off: 8 });
    s.run("insert.field", &json!({"instr": "SEQ Chapter \\* ARABIC", "result": "x"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("insert.field", &json!({"instr": "STYLEREF \"Heading 1\"", "result": "x"})).unwrap();
    // Stale stored results: the heading's number 9, the reference "stale".
    let heading = wordcraft_doc::Path::top(0);
    let para = s.doc.para_mut(StoryRef::Body, &heading).unwrap();
    for o in &mut para.objects {
        if let InlineObject::Field { result, .. } = o {
            *result = "9".into();
        }
    }
    para.touch();
    let last = stale_last_paragraph(&mut s, "stale");
    let out = output_fields(&s.doc).expect("the fields change");
    assert_eq!(results_in(&out, &heading), ["1"]);
    assert_eq!(results_in(&out, &last), ["Chapter 1"]);
    update_seq(&mut s).unwrap();
    assert_eq!(results_in(&s.doc, &last), ["Chapter 1"], "F9's renumbering too");
}

/// Output looks the bookmarks up once for all of a document's REF fields: several fields to one
/// bookmark, fields to others, and one to a bookmark the document lacks each show what
/// `bookmark_text` (F9's lookup) gives, or Word's error.
#[test]
fn output_gives_every_reference_its_bookmarks_text() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("First target\nSecond target\nRefs "));
    for (text, name) in [("First target", "A"), ("Second target", "B")] {
        s.run("select.text", &json!({"text": text})).unwrap();
        s.run("insert.bookmark", &json!({"name": name})).unwrap();
    }
    s.run("caret.docEnd", &json!({})).unwrap();
    let targets = ["A", "B", "A", "Missing", "A"];
    for t in targets {
        s.run("insert.field", &json!({"instr": format!("REF {t} \\h"), "result": "x"})).unwrap();
        s.run("text.insert", &json!({"text": " "})).unwrap();
    }
    let last = s.doc.para_paths(StoryRef::Body).pop().unwrap();
    let para = s.doc.para_mut(StoryRef::Body, &last).unwrap();
    for o in &mut para.objects {
        if let InlineObject::Field { result, .. } = o {
            *result = "stale".into();
        }
    }
    para.touch();
    let out = output_fields(&s.doc).expect("the stale results change");
    let results: Vec<String> = out
        .para(StoryRef::Body, &last)
        .unwrap()
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::Field { result, .. } => Some(result.clone()),
            _ => None,
        })
        .collect();
    let expected: Vec<String> = targets.iter().map(|t| super::bookmark_text(&s.doc, t).unwrap_or_else(|| REFERENCE_NOT_FOUND.to_string())).collect();
    assert_eq!(results, expected);
    assert_eq!(results, ["First target", "Second target", "First target", REFERENCE_NOT_FOUND, "First target"]);
}

/// #9927: a file from elsewhere may not define the contents and caption styles. The commands that
/// put paragraphs in them bring them in, so no paragraph names a style the document lacks.
#[test]
fn a_contents_table_and_a_caption_bring_the_styles_they_use() {
    let mut doc = wordcraft_doc::Document::new();
    let gone: Vec<String> =
        doc.styles.styles.iter().map(|st| st.id.clone()).filter(|id| id.starts_with("TOC") || id == "Caption" || id == "Heading1").collect();
    for id in &gone {
        std::sync::Arc::make_mut(&mut doc.styles).remove(id);
    }
    let mut s = Session::new(doc);
    for (text, style) in [("One", "Heading 2"), ("Two", "Heading 3"), ("Body", "Normal")] {
        s.run("text.insert", &json!({"text": text})).unwrap();
        s.run("para.style", &json!({"style": style})).unwrap();
        s.run("text.newParagraph", &json!({})).unwrap();
    }
    s.run("references.caption", &json!({"label": "Table", "text": "A caption"})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    let used: std::collections::BTreeSet<String> =
        s.doc.para_paths(StoryRef::Body).iter().filter_map(|p| s.doc.para(StoryRef::Body, p)?.props.style.clone()).collect();
    for id in ["TOCHeading", "TOC2", "TOC3", "Caption"] {
        assert!(used.contains(id), "{id} is used: {used:?}");
    }
    let undefined: Vec<&String> = used.iter().filter(|id| s.doc.styles.get(id).is_none()).collect();
    assert!(undefined.is_empty(), "styles used without a definition: {undefined:?}");
    // The contents heading's style is based on Heading 1, which comes with it; a level with no
    // entry stays out.
    assert!(s.doc.styles.get("Heading1").is_some());
    assert!(s.doc.styles.get("TOC1").is_none() && s.doc.styles.get("TOC4").is_none());
    let indent = |id: &str| s.doc.styles.get(id).and_then(|st| st.para.indent_left).unwrap_or(0.0);
    assert!(indent("TOC3") > indent("TOC2"), "a deeper level is indented further");
}

/// Caption numbers stored long enough to fill more than a page, then a bookmarked paragraph and a
/// page reference to it, which may be edited when the document is protected.
fn stale_numbers_before_a_bookmark() -> Session {
    let mut s = Session::new(wordcraft_doc::Document::from_text("Figure \nTarget\nSee page "));
    s.run("select.text", &json!({"text": "Target"})).unwrap();
    s.run("insert.bookmark", &json!({"name": "T"})).unwrap();
    s.run("select.text", &json!({"text": "See page"})).unwrap();
    s.run("review.restrict", &json!({"exception": "add"})).unwrap();
    let mut add = |block, off, instr: &str, result: String| {
        let field = InlineObject::Field { instr: instr.into(), result, locked: false, dirty: false, code: false, form: String::new() };
        s.doc.insert_object(&Pos::body(block, off), field, &wordcraft_doc::CharProps::default()).unwrap();
    };
    add(2, "See page ".len(), "PAGEREF T", "9".into());
    for _ in 0..100 {
        add(0, "Figure ".len(), "SEQ Figure", "0".repeat(50));
    }
    s.touch();
    s
}

#[test]
fn update_fields_reads_pages_laid_out_with_the_new_numbers() {
    let mut s = stale_numbers_before_a_bookmark();
    assert!(s.layout().pages.len() > 1, "the stored numbers fill more than a page");
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.layout().pages.len(), 1, "the new numbers fit on the first page");
    assert_eq!(fields(&s).last().unwrap().1, "1", "where the reference finds its target");
}

#[test]
fn a_refused_update_leaves_no_layout_of_its_results() {
    let mut s = stale_numbers_before_a_bookmark();
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    let e = s.run("references.updateFields", &json!({})).unwrap_err();
    assert!(e.to_string().contains("only the editable regions"), "{e}");
    assert!(s.layout().pages.len() > 1, "the pages still show the stored numbers");
}

#[test]
fn a_field_refused_in_a_header_leaves_no_layout_with_it() {
    let mut s = stale_numbers_before_a_bookmark();
    s.run("insert.header", &json!({"text": "Head"})).unwrap();
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    s.run("insert.editHeader", &json!({})).unwrap();
    s.touch();
    let e = s.run("insert.field", &json!({"instr": "QUOTE", "result": "Refused"})).unwrap_err();
    assert!(e.to_string().contains("only the editable regions"), "{e}");
    let page = format!("{:?}", s.layout().pages[0]);
    assert!(page.contains("Head") && !page.contains("Refused"), "{page}");
}

#[test]
fn one_update_gives_a_list_below_a_growing_contents_table_its_final_pages() {
    let text = (1..=40).map(|i| format!("Part {i}")).collect::<Vec<_>>().join("\n");
    let mut s = Session::new(wordcraft_doc::Document::from_text(&format!("{text}\nKiln")));
    s.run("select.text", &json!({"text": "Kiln"})).unwrap();
    s.run("references.caption", &json!({"label": "Figure", "text": "Kiln"})).unwrap();
    s.run("caret.docEnd", &json!({})).unwrap();
    s.run("text.newParagraph", &json!({})).unwrap();
    s.run("references.tableOfFigures", &json!({})).unwrap();
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    // New headings: the next update makes the contents table much longer.
    for path in s.doc.para_paths(StoryRef::Body) {
        if s.doc.para(StoryRef::Body, &path).is_some_and(|p| p.plain_text().starts_with("Part ")) {
            s.doc.para_mut(StoryRef::Body, &path).unwrap().props.style = Some("Heading1".into());
        }
    }
    s.touch();
    s.run("references.updateFields", &json!({})).unwrap();

    let paths = s.doc.para_paths(StoryRef::Body);
    let text = |s: &Session, path: &Path| s.doc.para(StoryRef::Body, path).unwrap().plain_text();
    let caption = paths.iter().find(|p| text(&s, p) == "Figure 1: Kiln").unwrap().clone();
    let entry = paths.iter().map(|p| text(&s, p)).find(|t| t.starts_with("Figure 1: Kiln\t")).unwrap();
    let page = page_label(&mut s, &Pos { story: StoryRef::Body, path: caption, off: 0 });
    assert_eq!(entry, format!("Figure 1: Kiln\t{page}"));
}

#[test]
fn rejecting_a_new_note_leaves_its_story_and_restores_the_body() {
    for command in ["references.footnote", "references.endnote"] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("before after"));
        let at = Pos::body(0, "before".len());
        s.set_selection(Selection::caret(at.clone()));
        s.run("review.trackChanges", &json!({"value":true})).unwrap();
        s.run(command, &json!({"text":"new note"})).unwrap();
        let note = s.sel.focus.story;
        assert_ne!(note, StoryRef::Body);
        let changes = s.run("review.changes", &json!({})).unwrap();
        assert!(
            changes
                .as_array()
                .unwrap()
                .iter()
                .any(|change| { change["kind"] == "insert" && change["start"]["off"] == at.off && change["end"]["off"] == at.off + OBJ.len_utf8() }),
            "{command}: {changes}"
        );
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(s.sel.focus, at);
        assert_eq!(s.doc.plain_text(StoryRef::Body), "before after");
        assert!(!s.doc.shown_stories().contains(&note));
        let saved = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
        assert!(!saved.parts.values().any(|p| matches!(p.kind, PartKind::Footnote | PartKind::Endnote)));
    }
}

#[test]
fn a_protected_note_replacing_text_can_be_reviewed_after_reopening() {
    for command in ["references.footnote", "references.endnote"] {
        let mut s = Session::new(wordcraft_doc::Document::from_text("before word after"));
        s.run("review.restrict", &json!({"mode":"trackedChanges"})).unwrap();
        s.run("select.text", &json!({"text":"word"})).unwrap();
        s.run(command, &json!({"text":"new note", "mark":"*"})).unwrap();
        let bytes = wordcraft_docx::write(&s.doc).unwrap();
        for accept in [false, true] {
            let mut reopened = Session::new(wordcraft_docx::read(&bytes).unwrap());
            reopened.run("review.restrict", &json!({"stop":true})).unwrap();
            reopened.run(if accept { "review.acceptAll" } else { "review.rejectAll" }, &json!({})).unwrap();
            let para = reopened.doc.para_at(&Pos::body(0, 0)).unwrap();
            if accept {
                let [InlineObject::NoteRef { id, .. }] = para.objects.as_slice() else { panic!("missing {command}") };
                assert!(reopened.doc.plain_text(StoryRef::Part(*id)).contains("new note"));
                assert!(!para.text.contains("word"));
            } else {
                assert!(para.objects.is_empty(), "{command}");
                assert_eq!(reopened.doc.plain_text(StoryRef::Body), "before word after");
            }
        }
    }
}

#[test]
fn rejecting_a_note_inserted_inside_a_new_note_returns_the_caret_to_the_body() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("before after"));
    let at = Pos::body(0, "before".len());
    s.set_selection(Selection::caret(at.clone()));
    s.run("review.trackChanges", &json!({"value":true})).unwrap();
    s.run("references.footnote", &json!({"text":"outer"})).unwrap();
    s.run("references.footnote", &json!({"text":"inner"})).unwrap();
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.sel.focus, at);
    assert!(s.doc.shown_stories().contains(&s.sel.focus.story));
    s.run("review.trackChanges", &json!({"value":false})).unwrap();
    s.run("text.insert", &json!({"text":"X"})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "beforeX after");
}

#[test]
fn rejecting_one_reference_keeps_the_caret_in_a_still_referenced_note() {
    let mut s = Session::new(wordcraft_doc::Document::from_text("before after"));
    s.run("review.trackChanges", &json!({"value":true})).unwrap();
    s.run("references.footnote", &json!({"text":"shared note"})).unwrap();
    let caret = s.sel.focus.clone();
    // Model a second reference from the same paragraph that predates tracking.
    let reference = s.doc.para_at(&Pos::body(0, 0)).unwrap().objects[0].clone();
    s.doc.insert_object(&s.doc.end_of(StoryRef::Body), reference, &CharProps::default()).unwrap();
    s.run("review.rejectAll", &json!({})).unwrap();
    assert!(s.doc.shown_stories().contains(&caret.story));
    assert_eq!(s.sel.focus, caret);
}

fn append_tracked_page_range(para: &mut Paragraph, instr: &str, locked: bool, del_rev: u32, ins_rev: u32) {
    let plain = CharProps::default();
    let del = CharProps { del: Some(del_rev), ..Default::default() };
    let ins = CharProps { ins: Some(ins_rev), ..Default::default() };
    para.insert_object(para.len(), InlineObject::FieldStart { instr: instr.into(), locked, dirty: false }, &plain).unwrap();
    para.insert_text(para.len(), "8", &del).unwrap();
    para.insert_text(para.len(), "9", &ins).unwrap();
    para.insert_object(para.len(), InlineObject::FieldEnd, &plain).unwrap();
}

fn synthetic_tracked_page_ranges_doc() -> wordcraft_doc::Document {
    let mut doc = wordcraft_doc::Document::new();
    doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Delete, "Reviewer", "2026-12-13T10:00:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(wordcraft_doc::RevisionKind::Insert, "Reviewer", "2026-12-13T10:00:00Z"));
    let plain = CharProps::default();

    let page_one = Paragraph::with_text("Page one untouched.", plain.clone());
    let mut page_two_fields = Paragraph::new();
    page_two_fields.props.page_break_before = Some(true);
    page_two_fields.insert_text(0, "Open page: ", &plain).unwrap();
    append_tracked_page_range(&mut page_two_fields, "PAGE", false, 0, 1);
    page_two_fields.insert_text(page_two_fields.len(), " of ", &plain).unwrap();
    append_tracked_page_range(&mut page_two_fields, "NUMPAGES", false, 0, 1);
    page_two_fields.insert_text(page_two_fields.len(), "; locked page: ", &plain).unwrap();
    append_tracked_page_range(&mut page_two_fields, "PAGE", true, 0, 1);
    page_two_fields.insert_text(page_two_fields.len(), " of ", &plain).unwrap();
    append_tracked_page_range(&mut page_two_fields, "NUMPAGES", true, 0, 1);
    page_two_fields.insert_text(page_two_fields.len(), ".", &plain).unwrap();
    let page_two_tail = Paragraph::with_text("Page two untouched.", plain);

    doc.body = vec![para_block(page_one), para_block(page_two_fields), para_block(page_two_tail)];
    doc
}

fn assert_two_page_body_layout(s: &mut Session) {
    let layout = s.layout();
    assert_eq!(layout.pages.len(), 2, "expected a two-page synthetic document");
    assert_eq!(layout.pages[0].number, 1);
    assert_eq!(layout.pages[1].number, 2);
    assert_eq!(body_para_layout(&layout, &Path::top(0)).map(|(page, _, _)| page), Some(0), "first paragraph on page 1");
    assert_eq!(body_para_layout(&layout, &Path::top(1)).map(|(page, _, _)| page), Some(1), "fields paragraph on page 2");
    assert_eq!(body_para_layout(&layout, &Path::top(2)).map(|(page, _, _)| page), Some(1), "trailing paragraph on page 2");
}

/// #9878: updating a tracked result replaces both old revisions. The same
/// field with a lock must retain them across a save.
#[test]
fn update_fields_refreshes_unlocked_tracked_page_and_numpages_ranges() {
    let seed = synthetic_tracked_page_ranges_doc();
    let reopen = |doc: &wordcraft_doc::Document| {
        let bytes = crate::io::save_bytes("tracked-page-ranges.docx", doc).unwrap();
        Session::new(crate::io::open_bytes("tracked-page-ranges.docx", &bytes).unwrap())
    };
    let check = |s: &mut Session, updated: bool| {
        assert_two_page_body_layout(s);
        assert_eq!(s.doc.body.len(), 3);
        for (i, text) in [(0, "Page one untouched."), (2, "Page two untouched.")] {
            let outer = s.doc.para(StoryRef::Body, &Path::top(i)).unwrap();
            assert_eq!(outer.text, text);
            assert!(outer.objects.is_empty() && outer.run_ranges().all(|(_, props)| props.del.is_none() && props.ins.is_none()));
        }
        assert!(!s.doc.has_unbalanced_field_ranges());
        let fields = crate::cmd::fields::story_fields(s, StoryRef::Body);
        let cases = [("Open page: ", "PAGE", false), (" of ", "NUMPAGES", false), ("; locked page: ", "PAGE", true), (" of ", "NUMPAGES", true)];
        assert_eq!(fields.len(), cases.len());
        let path = Path::top(1);
        let p = s.doc.para(StoryRef::Body, &path).unwrap();
        let mut cursor = 0;
        for (field, (prefix, instr, locked)) in fields.iter().zip(cases) {
            assert_eq!(field.at.path, path);
            assert_eq!((field.instr.trim(), field.locked), (instr, locked));
            assert_eq!(&p.text[cursor..field.at.off], prefix);
            let start = field.at.off + OBJ.len_utf8();
            let tracked = locked || !updated;
            if let Some(end) = &field.end {
                assert_eq!(end.path, path);
                assert_eq!(&p.text[start..end.off], if tracked { "89" } else { "2" }, "{instr}, locked={locked}");
                cursor = end.off + OBJ.len_utf8();
            } else {
                // A clean result can reopen as a single field object.
                assert!(!tracked);
                assert!(matches!(p.object_at(field.at.off), Some(InlineObject::Field { result, .. }) if result == "2"));
                cursor = start;
            }
        }
        assert_eq!(&p.text[cursor..], ".");
        // Only the two stale digits in each retained result may carry revisions.
        for (off, ch) in p.text.char_indices() {
            let props = p.props_of_char(off);
            let revision = |id: u32| &s.doc.revisions[id as usize];
            assert_eq!(props.del.map(revision), (ch == '8').then_some(&seed.revisions[0]));
            assert_eq!(props.ins.map(revision), (ch == '9').then_some(&seed.revisions[1]));
        }
        assert_eq!(p.final_text(), if updated { "Open page: 2 of 2; locked page: 9 of 9." } else { "Open page: 9 of 9; locked page: 9 of 9." });
        assert_eq!(p.plain_text(), if updated { "Open page: 2 of 2; locked page: 89 of 89." } else { "Open page: 89 of 89; locked page: 89 of 89." });
    };

    let mut s = reopen(&seed);
    check(&mut s, false);
    s.run("references.updateFields", &json!({"all": true})).unwrap();
    check(&mut s, true);
    check(&mut reopen(&s.doc), true);
    assert!(s.undo());
    check(&mut s, false);
}

#[test]
fn inserting_an_unrelated_field_preserves_tracked_page_results() {
    let mut s = Session::new(synthetic_tracked_page_ranges_doc());
    let before = s.doc.para_at(&Pos::body(1, 0)).unwrap().clone();
    s.run("insert.field", &json!({"instr": "TITLE"})).unwrap();
    let after = s.doc.para_at(&Pos::body(1, 0)).unwrap();
    assert_eq!(after.plain_text(), before.plain_text());
    assert_eq!(after, &before);
}

#[test]
fn update_fields_uses_the_print_page_and_preserves_the_surrounding_selection() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let mut first = Paragraph::new();
    append_tracked_page_range(&mut first, r"PAGE \* ROMAN", false, 0, 1);
    first.format(OBJ.len_utf8() + 1, OBJ.len_utf8() + 2, &|props| props.bold = Some(true)).unwrap();
    first.insert_text(first.len(), " / ", &CharProps::default()).unwrap();
    append_tracked_page_range(&mut first, r"NUMPAGES \* CHINESENUM1", false, 0, 1);
    first.insert_text(first.len(), " end", &CharProps::default()).unwrap();
    doc.body[0] = para_block(first);
    let mut s = Session::new(doc);
    s.run("select.text", &json!({"text":" / "})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let p = s.doc.para_at(&Pos::body(0, 0)).unwrap();
    assert_eq!(p.plain_text(), "I / 二 end");
    assert_eq!(p.props_of_char(OBJ.len_utf8()).bold, Some(true));
    assert_eq!(&p.text[s.sel.anchor.off..s.sel.focus.off], " / ");
}

#[test]
fn update_fields_leaves_moves_and_embedded_objects_in_page_results_alone() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    doc.revisions[1].move_name = Some("moved".into());
    let mut first = Paragraph::new();
    append_tracked_page_range(&mut first, "PAGE", false, 0, 1);
    doc.body[0] = para_block(first);
    let mut s = Session::new(doc);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap().plain_text(), "89");
    s.doc.revisions[1].move_name = None;
    let p = s.doc.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_object(OBJ.len_utf8(), InlineObject::FieldStart { instr: "PAGE".into(), locked: false, dirty: false }, &CharProps::default()).unwrap();
    p.insert_object(p.len() - OBJ.len_utf8(), InlineObject::FieldEnd, &CharProps::default()).unwrap();
    let before = p.clone();
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap(), &before);
}

fn table_page_range() -> wordcraft_doc::Table {
    let mut table = wordcraft_doc::Table::new(1, 1, 180.0);
    let mut p = Paragraph::new();
    append_tracked_page_range(&mut p, "PAGE", false, 0, 1);
    table.rows[0].cells[0].blocks = vec![para_block(p)];
    table
}

#[test]
fn page_ranges_inside_an_outer_field_stay_unchanged_across_a_table() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let mut first = Paragraph::new();
    first.insert_object(0, InlineObject::FieldStart { instr: "QUOTE".into(), locked: true, dirty: false }, &CharProps::default()).unwrap();
    let mut last = Paragraph::new();
    last.insert_object(0, InlineObject::FieldEnd, &CharProps::default()).unwrap();
    doc.body = vec![para_block(first), Block::Table(table_page_range()).into(), para_block(last)];
    assert!(!doc.has_unbalanced_field_ranges());
    let table = doc.body[1].clone();
    let mut s = Session::new(doc);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.body[1], table);
}

#[test]
fn page_ranges_respect_table_row_and_cell_content_locks() {
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock};
    for level in ["editable", "table", "row", "cell"] {
        let mut doc = synthetic_tracked_page_ranges_doc();
        let mut t = table_page_range();
        let wrap = match level {
            "row" => &mut t.rows[0].controls,
            "cell" => &mut t.rows[0].cells[0].controls,
            _ => &mut t.controls,
        };
        let mut control = ContentControl::new(ControlKind::RichText);
        if level != "editable" {
            control.lock = ControlLock::ContentLocked;
        }
        wrap.open.push(control);
        wrap.close = 1;
        doc.body[1] = Block::Table(t).into();
        let mut s = Session::new(doc);
        s.run("references.updateFields", &json!({})).unwrap();
        let p = s.doc.para(StoryRef::Body, &Path(vec![1, 0, 0, 0])).unwrap();
        assert_eq!(p.plain_text(), if level == "editable" { "1" } else { "89" }, "{level}");
    }
}

#[test]
fn page_ranges_use_the_paragraphs_continuous_section_format() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let mut first = Paragraph::new();
    first.section = Some(Box::default());
    let mut second = Paragraph::new();
    append_tracked_page_range(&mut second, "PAGE", false, 0, 1);
    doc.body = vec![para_block(first), para_block(second)];
    doc.last_section.start = wordcraft_doc::section::SectionStart::Continuous;
    doc.last_section.page_num_format = NumFormat::LowerRoman;
    let mut s = Session::new(doc);
    assert_eq!(s.page_layout().pages.len(), 1);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.para_at(&Pos::body(1, 0)).unwrap().plain_text(), "i");
}

#[test]
fn page_ranges_leave_formulas_named_like_page_fields_alone() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let mut p = Paragraph::new();
    append_tracked_page_range(&mut p, " =PAGE", false, 0, 1);
    append_tracked_page_range(&mut p, "=NUMPAGES", false, 0, 1);
    doc.body[0] = para_block(p.clone());
    let mut s = Session::new(doc);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.para_at(&Pos::body(0, 0)).unwrap(), &p);
}

#[test]
fn page_ranges_follow_repagination_when_a_long_stale_result_shrinks() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let mut first = Paragraph::new();
    append_tracked_page_range(&mut first, "NUMPAGES", false, 0, 1);
    first.insert_text(OBJ.len_utf8() + 1, &"9 ".repeat(4000), &CharProps { ins: Some(1), ..Default::default() }).unwrap();
    let mut second = Paragraph::new();
    append_tracked_page_range(&mut second, "PAGE", false, 0, 1);
    doc.body = vec![para_block(first), para_block(second)];
    let mut s = Session::new(doc);
    assert!(s.page_layout().pages.len() > 1);
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.page_layout().pages.len(), 1);
    for block in [0, 1] {
        assert_eq!(s.doc.para_at(&Pos::body(block, 0)).unwrap().plain_text(), "1");
    }
}

#[test]
fn page_range_after_display_equation_across_page_break_uses_visible_result_page() {
    for show_markup in [true, false] {
        let mut doc = synthetic_tracked_page_ranges_doc();
        let lead = Paragraph::with_text("Lead", CharProps::default());
        let mut p = Paragraph::new();
        p.props.widow_control = Some(false);
        p.insert_object(
            0,
            InlineObject::Equation {
                linear: "x+y".into(),
                display: true,
                math: wordcraft_doc::math::Math { nodes: wordcraft_doc::math::parse_linear("x+y"), ..Default::default() },
            },
            &CharProps::default(),
        )
        .unwrap();
        append_tracked_page_range(&mut p, "PAGE", false, 0, 1);
        doc.body = vec![para_block(lead), para_block(p)];

        let mut s = Session::new(doc);
        s.view.show_markup = show_markup;
        let initial = s.page_layout();
        let (page, y, para) = body_para_layout(&initial, &Path::top(1)).unwrap();
        assert_eq!(page, 0);
        assert!(para.lines.len() >= 2, "display equation and tracked PAGE result sit on separate lines");
        let eq_bottom = y + para.lines[0].top + para.lines[0].height;
        s.doc.last_section.page_h = eq_bottom + s.doc.last_section.margin_bottom + 1.0;
        s.touch();

        let field_start = Pos::body(1, OBJ.len_utf8());
        let deleted_char = Pos::body(1, OBJ.len_utf8() * 2);
        let visible_char = Pos::body(1, OBJ.len_utf8() * 2 + 1);
        let before = s.page_layout();
        assert_eq!(before.pages.len(), 2, "show_markup={show_markup}");
        assert_eq!(before.caret(&field_start).unwrap().page, 0, "FieldStart stays on page 1 (show_markup={show_markup})");
        if !show_markup {
            assert_eq!(before.caret(&deleted_char).unwrap().page, 0, "hidden deletion stays on page 1");
        }
        assert_eq!(before.caret(&visible_char).unwrap().page, 1, "visible result lands on page 2 (show_markup={show_markup})");

        s.run("references.updateFields", &json!({})).unwrap();
        let ranges = s.doc.field_ranges(StoryRef::Body);
        let [field] = ranges.as_slice() else { panic!("expected one PAGE field range") };
        let updated = s.doc.para_at(&field.start).unwrap();
        assert_eq!(&updated.text[field.start.off + OBJ.len_utf8()..field.end.off], "2", "one F9 writes page 2 (show_markup={show_markup})");
        // A second F9 must keep page 2 instead of reverting to the equation's page.
        s.run("references.updateFields", &json!({})).unwrap();
        let ranges = s.doc.field_ranges(StoryRef::Body);
        let [field] = ranges.as_slice() else { panic!("expected one PAGE field range") };
        let updated = s.doc.para_at(&field.start).unwrap();
        assert_eq!(&updated.text[field.start.off + OBJ.len_utf8()..field.end.off], "2", "second F9 keeps page 2");
    }
}

#[test]
fn update_fields_refreshes_pageref_and_toc_after_tracked_page_range_repaginates() {
    let mut doc = synthetic_tracked_page_ranges_doc();
    let plain = CharProps::default();

    let mut filler = Paragraph::new();
    append_tracked_page_range(&mut filler, "NUMPAGES", false, 0, 1);
    filler.insert_text(OBJ.len_utf8() + 1, &"9 ".repeat(4000), &CharProps { ins: Some(1), ..Default::default() }).unwrap();

    let mut heading = Paragraph::with_text("Settled heading", plain.clone()).styled("Heading1");
    heading.insert_object(0, InlineObject::BookmarkStart { name: "SettledTarget".into() }, &plain).unwrap();
    heading.insert_object(heading.len(), InlineObject::BookmarkEnd { name: "SettledTarget".into() }, &plain).unwrap();

    let pageref = |result: &str, locked| InlineObject::Field {
        instr: "PAGEREF SettledTarget".into(),
        result: result.into(),
        locked,
        dirty: false,
        code: false,
        form: String::new(),
    };
    let mut refs = Paragraph::with_text("Open ", plain.clone());
    refs.insert_object(refs.len(), pageref("99", false), &plain).unwrap();
    refs.insert_text(refs.len(), "; locked ", &plain).unwrap();
    refs.insert_object(refs.len(), pageref("77", true), &plain).unwrap();

    doc.body = vec![para_block(filler), para_block(heading), para_block(refs)];

    let mut s = Session::new(doc);
    s.run("caret.docStart", &json!({})).unwrap();
    s.run("references.toc", &json!({})).unwrap();
    let pages_before = s.page_layout().pages.len();
    assert!(pages_before > 1, "stale tracked NUMPAGES pushes the heading past page 1");
    let before_doc = s.doc.clone();
    let undo_before = s.undo_depth();

    s.run("references.updateFields", &json!({})).unwrap();

    assert_eq!(s.undo_depth(), undo_before + 1, "one F9 is a single undo step");
    assert_eq!(s.page_layout().pages.len(), 1, "shrunk tracked NUMPAGES fits on page 1");
    let ranges = s.doc.field_ranges(StoryRef::Body);
    let [numpages] = ranges.as_slice() else { panic!("expected one NUMPAGES range") };
    assert_eq!(s.doc.para_at(&numpages.start).unwrap().plain_text(), "1");

    let toc_entry = s
        .doc
        .para_paths(StoryRef::Body)
        .into_iter()
        .filter_map(|path| s.doc.para(StoryRef::Body, &path).map(Paragraph::plain_text))
        .find(|t| t.starts_with("Settled heading\t"))
        .expect("TOC entry for Settled heading");
    assert_eq!(toc_entry, "Settled heading\t1", "one F9 updates the TOC entry to the settled page");

    let ref_para = s.doc.body.last().and_then(|b| b.as_para()).unwrap();
    assert_eq!(ref_para.plain_text(), "Open 1; locked 77", "one F9 updates unlocked PAGEREF and keeps locked PAGEREF");

    assert!(s.undo());
    assert_eq!(s.doc, before_doc, "single undo restores tracked range, PAGEREF and TOC together");

    // Tracked-changes protection must still keep the tracked NUMPAGES range intact.
    s.run("review.restrict", &json!({"mode": "trackedChanges"})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.page_layout().pages.len(), pages_before, "trackedChanges protection leaves tracked NUMPAGES unshrunk");
}

/// #9878 review (5122108008): under restricted editing (`readOnly` with an editable exception, or
/// `forms` with a fillable control), F9 must still succeed and refresh unlocked fields inside the
/// editable area while leaving tracked PAGE/NUMPAGES ranges outside it untouched.
#[test]
fn update_fields_under_restricted_editing_leaves_protected_tracked_page_ranges_alone() {
    use wordcraft_doc::{ContentControl, ControlKind};

    let stale_title =
        || InlineObject::Field { instr: "TITLE".into(), result: "Stale title".into(), locked: false, dirty: false, code: false, form: String::new() };
    let title_result = |s: &Session| {
        s.doc
            .para(StoryRef::Body, &Path::top(0))
            .unwrap()
            .objects
            .iter()
            .find_map(|o| match o {
                InlineObject::Field { instr, result, .. } if instr == "TITLE" => Some(result.clone()),
                _ => None,
            })
            .expect("TITLE field in paragraph 0")
    };

    // Case 1: readOnly with a permStart/permEnd exception around paragraph 0.
    let mut doc = synthetic_tracked_page_ranges_doc();
    doc.core.title = "Fresh title".into();
    let mut p0 = Paragraph::new();
    p0.insert_object(0, stale_title(), &CharProps::default()).unwrap();
    let p0_len = p0.len();
    doc.body[0] = para_block(p0);
    let mut s = Session::new(doc);
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, p0_len) };
    s.run("review.restrict", &json!({"exception": "add"})).unwrap();
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    let before_page_two = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().clone();

    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(title_result(&s), "Fresh title", "readOnly: field inside editable region updates");
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap(), &before_page_two, "readOnly: tracked PAGE/NUMPAGES outside stay untouched");

    // Case 2: forms mode with a fillable rich-text content control around the TITLE field.
    let mut doc = synthetic_tracked_page_ranges_doc();
    doc.core.title = "Fresh form title".into();
    let mut p0 = Paragraph::new();
    p0.insert_object(0, InlineObject::ControlStart { control: Box::new(ContentControl::new(ControlKind::RichText)) }, &CharProps::default()).unwrap();
    p0.insert_object(p0.len(), stale_title(), &CharProps::default()).unwrap();
    p0.insert_object(p0.len(), InlineObject::ControlEnd, &CharProps::default()).unwrap();
    doc.body[0] = para_block(p0);
    let mut s = Session::new(doc);
    s.run("review.restrict", &json!({"mode": "forms"})).unwrap();
    let before_page_two = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().clone();

    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(title_result(&s), "Fresh form title", "forms: field inside fillable control updates");
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap(), &before_page_two, "forms: tracked PAGE/NUMPAGES outside stay untouched");
}

/// #9878 review (5122679903): under `readOnly` or `forms` protection, tracked PAGE/NUMPAGES
/// ranges wholly inside an editable region or fillable control refresh on F9, while ranges
/// outside (or inside a locked inner control) stay untouched and `trackedChanges` still skips all.
#[test]
fn update_fields_refreshes_tracked_page_ranges_inside_editable_regions() {
    use wordcraft_doc::{ContentControl, ControlKind, ControlLock};

    let range_span = |s: &Session, idx: usize| {
        let f = &s.doc.field_ranges(StoryRef::Body)[idx];
        (f.start.clone(), Pos { off: f.end.off + OBJ.len_utf8(), ..f.end.clone() })
    };

    // Case 1: readOnly with a permStart/permEnd exception tightly wrapping the first PAGE range on page 2.
    let mut s = Session::new(synthetic_tracked_page_ranges_doc());
    let (a, b) = range_span(&s, 0);
    s.sel = Selection { anchor: a, focus: b };
    s.run("review.restrict", &json!({"exception": "add"})).unwrap();
    s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert_eq!(p.plain_text(), "Open page: 2 of 89; locked page: 89 of 89.", "readOnly: PAGE inside exception refreshes, others stay stale");
    let ranges = s.doc.field_ranges(StoryRef::Body);
    let page_off = ranges[0].start.off + OBJ.len_utf8();
    assert_eq!((p.props_of_char(page_off).del, p.props_of_char(page_off).ins), (None, None), "readOnly: refreshed PAGE drops old revisions");
    let numpages_off = ranges[1].start.off + OBJ.len_utf8();
    assert_eq!(
        (p.props_of_char(numpages_off).del, p.props_of_char(numpages_off + 1).ins),
        (Some(0), Some(1)),
        "readOnly: outside NUMPAGES keeps revisions"
    );

    // Case 2: forms mode with a fillable control wrapping PAGE and a locked inner control inside a
    // fillable control wrapping NUMPAGES.
    let mut s = Session::new(synthetic_tracked_page_ranges_doc());
    let (f0_start, f0_end) = range_span(&s, 0);
    let (f1_start, f1_end) = range_span(&s, 1);
    let mut locked = ContentControl::new(ControlKind::RichText);
    locked.lock = ControlLock::ContentLocked;
    let plain = CharProps::default();
    let p_mut = s.doc.para_mut(StoryRef::Body, &Path::top(1)).unwrap();
    // Insert back-to-front so earlier offsets remain valid.
    p_mut.insert_object(f1_end.off, InlineObject::ControlEnd, &plain).unwrap();
    p_mut.insert_object(f1_end.off, InlineObject::ControlEnd, &plain).unwrap();
    p_mut.insert_object(f1_start.off, InlineObject::ControlStart { control: Box::new(locked) }, &plain).unwrap();
    p_mut.insert_object(f1_start.off, InlineObject::ControlStart { control: Box::new(ContentControl::new(ControlKind::RichText)) }, &plain).unwrap();
    p_mut.insert_object(f0_end.off, InlineObject::ControlEnd, &plain).unwrap();
    p_mut.insert_object(f0_start.off, InlineObject::ControlStart { control: Box::new(ContentControl::new(ControlKind::RichText)) }, &plain).unwrap();
    s.run("review.restrict", &json!({"mode": "forms"})).unwrap();
    s.run("references.updateFields", &json!({})).unwrap();
    let p = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap();
    assert_eq!(
        p.plain_text(),
        "Open page: 2 of 89; locked page: 89 of 89.",
        "forms: PAGE in fillable control refreshes; locked inner control and outside ranges stay untouched"
    );

    // Case 3: trackedChanges skips all tracked PAGE/NUMPAGES ranges even with an exception, without error.
    let mut s = Session::new(synthetic_tracked_page_ranges_doc());
    let (a, b) = range_span(&s, 0);
    s.sel = Selection { anchor: a, focus: b };
    s.run("review.restrict", &json!({"exception": "add"})).unwrap();
    s.run("review.restrict", &json!({"mode": "trackedChanges"})).unwrap();
    let before = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().clone();
    s.run("references.updateFields", &json!({})).unwrap();
    assert_eq!(s.doc.para(StoryRef::Body, &Path::top(1)).unwrap(), &before, "trackedChanges: all tracked ranges stay untouched");
}
