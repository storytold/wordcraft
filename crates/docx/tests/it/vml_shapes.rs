//! Legacy VML drawings in a `w:pict`: every shape in one, and `v:group` members in the space
//! `coordsize`/`coordorigin` give them. Fixtures are hand-written from ECMA-376 Part 4
//! (VML, §14.1 `v:group`, `coordsize`, `coordorigin`; §14.2 shapes).

use wordcraft_doc::para::ShapeKind;
use wordcraft_doc::{Document, InlineObject, Paragraph};

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in entries {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

/// A document whose body is `body`.
fn read_body(body: &str) -> Document {
    let root = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word"><w:body>{body}</w:body></w:document>"#
    );
    wordcraft_docx::read(&zip(&[("_rels/.rels", root.as_bytes()), ("word/document.xml", doc.as_bytes())])).unwrap()
}

fn paras(d: &Document) -> Vec<&Paragraph> {
    d.body.iter().filter_map(|b| b.as_para()).collect()
}

/// The objects of the body's first paragraph.
fn objects(d: &Document) -> &[InlineObject] {
    &paras(d).first().expect("a paragraph").objects
}

fn pict(inner: &str) -> String {
    format!(r#"<w:p><w:r><w:pict>{inner}</w:pict></w:r></w:p>"#)
}

fn kinds(objs: &[InlineObject]) -> Vec<ShapeKind> {
    objs.iter()
        .map(|o| match o {
            InlineObject::Shape { kind, .. } => *kind,
            o => panic!("{o:?}"),
        })
        .collect()
}

#[test]
fn every_shape_in_a_pict_is_read() {
    // A `w:pict` may hold any number of shapes; each one is its own object. A `v:shapetype` is
    // a definition, not a shape, and is not one of them.
    let d = read_body(&pict(concat!(
        r#"<v:shapetype id="t1" o:spt="202"/>"#,
        r#"<v:rect style="width:10pt;height:20pt"/>"#,
        r#"<v:oval style="width:30pt;height:40pt"/>"#,
        r#"<v:roundrect style="width:50pt;height:60pt"/>"#,
    )));
    let objs = objects(&d);
    assert_eq!(kinds(objs), [ShapeKind::Rectangle, ShapeKind::Ellipse, ShapeKind::RoundedRectangle], "all three, in document order");
    let size = |o: &InlineObject| match o {
        InlineObject::Shape { w, h, .. } => (*w, *h),
        o => panic!("{o:?}"),
    };
    assert_eq!(objs.iter().map(size).collect::<Vec<_>>(), [(10.0, 20.0), (30.0, 40.0), (50.0, 60.0)], "each keeps its own size");
}

#[test]
fn a_vml_group_keeps_its_members() {
    // `coordsize` is the members' space, mapped onto the group's own box; `left`/`top` place a
    // member in that space.
    let d = read_body(&pict(concat!(
        r#"<v:group style="width:100pt;height:50pt" coordsize="1000,500">"#,
        r#"<v:rect style="left:0;top:0;width:400;height:500"/>"#,
        r#"<v:oval style="left:600;top:100;width:400;height:300"/>"#,
        r#"</v:group>"#,
    )));
    let InlineObject::Group { w, h, ch_w, ch_h, children, canvas, .. } = &objects(&d)[0] else { panic!("{:?}", objects(&d)) };
    assert_eq!((*w, *h, *ch_w, *ch_h), (100.0, 50.0, 1000.0, 500.0), "its own box, and its members' space");
    assert_eq!(*canvas, None, "a group is not a Drawing Canvas");
    assert_eq!(children.len(), 2, "both members");
    assert_eq!((children[0].x, children[0].y), (0.0, 0.0));
    assert_eq!((children[1].x, children[1].y), (600.0, 100.0), "placed in the members' space, not scaled");
    assert_eq!(kinds(&children.iter().map(|c| c.obj.clone()).collect::<Vec<_>>()), [ShapeKind::Rectangle, ShapeKind::Ellipse]);
}

#[test]
fn a_vml_group_shifts_its_members_by_its_coordorigin() {
    // `coordorigin` is the top-left of the members' space, so a member's offset is from there.
    let d = read_body(&pict(concat!(
        r#"<v:group style="width:100pt;height:100pt" coordsize="1000,1000" coordorigin="200,300">"#,
        r#"<v:rect style="left:200;top:300;width:100;height:100"/>"#,
        r#"<v:rect style="left:700;top:800;width:100;height:100"/>"#,
        r#"</v:group>"#,
    )));
    let InlineObject::Group { ch_w, children, .. } = &objects(&d)[0] else { panic!() };
    assert_eq!(*ch_w, 1000.0);
    assert_eq!((children[0].x, children[0].y), (0.0, 0.0), "a member at the origin sits at the group's corner");
    assert_eq!((children[1].x, children[1].y), (500.0, 500.0));
}

#[test]
fn nested_vml_groups_are_flattened_into_the_outer_one() {
    // An inner group's members' space maps onto the inner group's own box, which is itself in
    // the outer group's space: 500 wide in a 1000-wide space inside a 1000-wide box halves it.
    let d = read_body(&pict(concat!(
        r#"<v:group style="width:100pt;height:100pt" coordsize="1000,1000">"#,
        r#"<v:rect style="left:100;top:100;width:50;height:50"/>"#,
        r#"<v:group style="left:400;top:400;width:500;height:500" coordsize="1000,1000">"#,
        r#"<v:oval style="left:200;top:600;width:100;height:100"/>"#,
        r#"</v:group>"#,
        r#"</v:group>"#,
    )));
    let InlineObject::Group { children, .. } = &objects(&d)[0] else { panic!() };
    assert_eq!(children.len(), 2, "the inner group's member comes into the outer group");
    assert_eq!((children[0].x, children[0].y), (100.0, 100.0));
    // 400 + 200 × (500/1000) = 500; 400 + 600 × 0.5 = 700.
    assert_eq!((children[1].x, children[1].y), (500.0, 700.0), "mapped through the inner group");
    let InlineObject::Shape { w, h, .. } = children[1].obj else { panic!() };
    assert_eq!((w, h), (50.0, 50.0), "and scaled by it");
}

#[test]
fn a_vml_group_with_no_member_we_can_show_is_left_out() {
    // Only a shape definition, and a shape we draw nothing for (no stroke, no fill).
    let d = read_body(&pict(concat!(
        r#"<v:group style="width:100pt;height:50pt" coordsize="1000,500">"#,
        r#"<v:shapetype id="t1" o:spt="202"/>"#,
        r#"<v:rect style="left:0;top:0;width:10;height:10" stroked="f" filled="f"/>"#,
        r#"</v:group>"#,
    )));
    assert!(objects(&d).is_empty(), "nothing to show: {:?}", objects(&d));
}

#[test]
fn deeply_nested_vml_groups_stop_at_the_depth_bound() {
    // A hostile file nests groups without end; reading one must not run away.
    let depth = 64;
    let mut inner = r#"<v:rect style="left:0;top:0;width:10;height:10"/>"#.to_string();
    for _ in 0..depth {
        inner = format!(r#"<v:group style="left:0;top:0;width:100;height:100" coordsize="100,100">{inner}</v:group>"#);
    }
    let d = read_body(&pict(&format!(r#"<v:group style="width:100pt;height:100pt" coordsize="100,100">{inner}</v:group>"#)));
    // Past the bound nothing is read, so the outermost group has no member and is left out.
    assert!(objects(&d).is_empty(), "{:?}", objects(&d));
}

#[test]
fn a_vml_group_survives_being_saved() {
    let body = pict(concat!(
        r#"<v:group style="width:100pt;height:50pt" coordsize="1000,500">"#,
        r#"<v:rect style="left:0;top:0;width:400;height:500"/>"#,
        r#"<v:oval style="left:600;top:100;width:400;height:300"/>"#,
        r#"</v:group>"#,
    ));
    let d = read_body(&body);
    let InlineObject::Group { children, .. } = &objects(&d)[0] else { panic!("{:?}", objects(&d)) };
    assert_eq!(children.len(), 2, "read with both its members to begin with");
    let back = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
    assert_eq!(objects(&back), objects(&d), "saved as DrawingML and read again, it is the same group");
}

#[test]
fn a_pict_of_a_rect_a_text_box_and_a_group_all_come_through() {
    // The three shapes of issue #1643, which a round trip dropped the last of. The group's
    // member gives its size in points, not in the group's own coordinates, as Word writes it.
    let d = read_body(&format!(
        "{}{}{}",
        pict(r##"<v:rect style="position:absolute;width:100pt;height:50pt" fillcolor="#ff0000"/>"##),
        pict(
            r#"<v:shape style="width:100pt;height:50pt"><v:textbox><w:txbxContent><w:p><w:r><w:t>boxed</w:t></w:r></w:p></w:txbxContent></v:textbox></v:shape>"#
        ),
        pict(concat!(
            r#"<v:group style="width:100pt;height:50pt" coordsize="100,50">"#,
            r##"<v:rect style="width:50pt;height:20pt" fillcolor="#00ff00"/>"##,
            r#"</v:group>"#,
        )),
    ));
    let ps = paras(&d);
    assert_eq!(ps.len(), 3, "a paragraph each");
    assert_eq!(kinds(&ps[0].objects), [ShapeKind::Rectangle]);
    assert_eq!(kinds(&ps[1].objects), [ShapeKind::TextBox]);
    let InlineObject::Group { children, .. } = &ps[2].objects[0] else { panic!("{:?}", ps[2].objects) };
    assert_eq!(kinds(&children.iter().map(|c| c.obj.clone()).collect::<Vec<_>>()), [ShapeKind::Rectangle], "the green rectangle is read");
    let InlineObject::Shape { fill, .. } = children[0].obj.clone() else { panic!() };
    assert_eq!(fill, Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::Rgb(0x00, 0xff, 0x00))), "with its colour");
    // And it is still there after a save, which is what the round trip lost.
    let back = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
    assert_eq!(paras(&back).iter().map(|p| p.objects.len()).collect::<Vec<_>>(), [1, 1, 1]);
    let InlineObject::Group { children, .. } = &paras(&back)[2].objects[0] else { panic!() };
    assert_eq!(children.len(), 1, "the group keeps its member");
}

/// The text of text box story `id`, its paragraphs joined by newlines.
fn part_text(d: &Document, id: u32) -> String {
    d.parts.get(&id).map(|p| p.blocks.iter().filter_map(|b| b.as_para()).map(|p| p.plain_text()).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

#[test]
fn a_group_of_several_text_boxes_keeps_every_one() {
    // Reported on #1643 by @KNUFFIXX, whose fixture is a `_x0000_t202` pair side by side in one
    // inline `v:group`: only box A came through a convert. `vml_textbox` recurses to the first
    // box with content, so before this every later box in a group was dropped -- and a text box
    // is the one member a group used to keep, which is why this case looked half-working.
    let shape = |left: u32, height: u32, label: &str| {
        let paras: String = (1..=3).map(|n| format!(r#"<w:p><w:r><w:t xml:space="preserve">{label} line {n}</w:t></w:r></w:p>"#)).collect();
        format!(
            r##"<v:shape style="position:absolute;left:{left};top:100;width:3500;height:{height}" type="#_x0000_t202" filled="false" stroked="true"><v:textbox inset="0,0,0,0"><w:txbxContent>{paras}</w:txbxContent></v:textbox></v:shape>"##
        )
    };
    // The control fixture, and the overflow one where box B is too short for its text; the
    // height of a box must not decide whether it is read.
    for (height_b, label_b) in [(1600, "Box B (tall)"), (400, "Box B (short)")] {
        let d = read_body(&pict(&format!(
            concat!(
                r##"<v:shapetype id="_x0000_t202" coordsize="21600,21600" o:spt="202" path="m,l,21600r21600,l21600,xe"/>"##,
                r##"<v:group style="width:400pt;height:100pt" coordorigin="0,0" coordsize="8000,2000">{}{}</v:group>"##,
            ),
            shape(100, 1600, "Box A (tall)"),
            shape(4200, height_b, label_b),
        )));
        let InlineObject::Group { ch_w, ch_h, children, .. } = &objects(&d)[0] else { panic!("{:?}", objects(&d)) };
        assert_eq!((*ch_w, *ch_h), (8000.0, 2000.0), "the group's member space");
        assert_eq!(children.len(), 2, "both boxes, with box B {height_b} high");
        assert_eq!((children[0].x, children[1].x), (100.0, 4200.0), "side by side");

        let stories: Vec<u32> = children.iter().filter_map(|c| c.obj.text_box()).collect();
        assert_eq!(stories.len(), 2, "each box has its own story");
        assert_ne!(stories[0], stories[1]);
        assert_eq!(part_text(&d, stories[0]), "Box A (tall) line 1\nBox A (tall) line 2\nBox A (tall) line 3");
        assert_eq!(part_text(&d, stories[1]), format!("{label_b} line 1\n{label_b} line 2\n{label_b} line 3"));

        // Saved and read again -- the step the report loses the text at.
        let back = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
        let InlineObject::Group { children: again, .. } = &objects(&back)[0] else { panic!() };
        let back_stories: Vec<u32> = again.iter().filter_map(|c| c.obj.text_box()).collect();
        assert_eq!(back_stories.len(), 2, "both boxes survive the save");
        assert_eq!(part_text(&back, back_stories[0]), part_text(&d, stories[0]));
        assert_eq!(part_text(&back, back_stories[1]), part_text(&d, stories[1]));
    }
}

#[test]
fn a_group_member_finds_its_shapetype_beside_the_group() {
    // Word writes each `v:shapetype` once, at its first use, as a child of the `w:pict` -- so a
    // group's member refers to one that is its *parent's* sibling, not its own. The member here
    // carries no geometry and no colours of its own: its diamond shape comes from the
    // shapetype's `o:spt` (4) and its fill from the shapetype's `fillcolor`.
    let d = read_body(&pict(concat!(
        r##"<v:shapetype id="_x0000_t4" o:spt="4" fillcolor="#0000ff"/>"##,
        r#"<v:group style="width:100pt;height:50pt" coordsize="1000,500">"#,
        r##"<v:shape style="left:0;top:0;width:400;height:500" type="#_x0000_t4"/>"##,
        r#"</v:group>"#,
    )));
    let InlineObject::Group { children, .. } = &objects(&d)[0] else { panic!("{:?}", objects(&d)) };
    assert_eq!(children.len(), 1, "the member is read");
    let InlineObject::Shape { kind, fill, .. } = children[0].obj.clone() else { panic!("{:?}", children[0].obj) };
    assert_eq!(kind, ShapeKind::Diamond, "the preset comes from the shapetype's o:spt");
    assert_eq!(fill, Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::Rgb(0x00, 0x00, 0xff))), "and the fill from its fillcolor");
}

#[test]
fn a_top_level_shape_still_finds_its_shapetype() {
    // The same lookup for a shape that is not in a group, which is what it was written for.
    let d = read_body(&pict(concat!(
        r##"<v:shapetype id="_x0000_t4" o:spt="4" fillcolor="#00ff00"/>"##,
        r##"<v:shape style="width:40pt;height:40pt" type="#_x0000_t4"/>"##,
    )));
    let InlineObject::Shape { kind, fill, .. } = objects(&d)[0].clone() else { panic!("{:?}", objects(&d)) };
    assert_eq!((kind, fill), (ShapeKind::Diamond, Some(wordcraft_doc::fill::Fill::solid(wordcraft_doc::Rgb(0x00, 0xff, 0x00)))));
}

#[test]
fn a_preset_takes_its_gradient_from_the_shapetype() {
    // #1500: the shape states nothing but its shapetype; the shapetype's `v:fill` (a gradient to
    // `color2`, its opacity in 65536ths) is the shape's fill, and it survives saving.
    use std::sync::Arc;
    use wordcraft_doc::fill::{Fill, Gradient, GradientFlip, GradientKind};
    use wordcraft_doc::wordart::GradStop;
    let d = read_body(&pict(concat!(
        r##"<v:shapetype id="_x0000_t4" o:spt="4" fillcolor="#ff0000"><v:fill type="gradient" color2="#0000ff" opacity="32768f"/></v:shapetype>"##,
        r##"<v:shape style="width:40pt;height:40pt" type="#_x0000_t4"/>"##,
    )));
    let stop = |pos: f32, color, transparency: f32| GradStop { pos, color, transparency };
    let want = Fill::Gradient(Arc::new(Gradient {
        stops: vec![stop(0.0, wordcraft_doc::Rgb(0xff, 0, 0), 50.0), stop(100.0, wordcraft_doc::Rgb(0, 0, 0xff), 0.0)],
        kind: GradientKind::Linear { angle: 90.0, scaled: false },
        tile: None,
        rot_with_shape: true,
        flip: GradientFlip::None,
    }));
    let saved = wordcraft_docx::read(&wordcraft_docx::write(&d).unwrap()).unwrap();
    for doc in [&d, &saved] {
        let InlineObject::Shape { kind, fill, .. } = objects(doc)[0].clone() else { panic!("{:?}", objects(doc)) };
        assert_eq!((kind, fill), (ShapeKind::Diamond, Some(want.clone())));
    }
}

#[test]
fn text_only_edit_in_vml_shape_keeps_vml_without_spurious_fill() {
    // #6257: editing the textbox text (including tracked revisions) of a VML shape must keep the
    // shape as `<w:pict>` without converting it to DrawingML (`wps:wsp`) or adding fill/stroke
    // attributes absent from the input.
    let body = pict(concat!(
        r#"<v:rect id="Rect1" o:spid="_x0000_s1026" style="width:200pt;height:40pt" filled="f" stroked="t">"#,
        r#"<v:textbox><w:txbxContent><w:p><w:r><w:t xml:space="preserve">Status pending</w:t></w:r></w:p></w:txbxContent></v:textbox>"#,
        r#"</v:rect>"#,
    ));
    let mut d = read_body(&body);
    let story_id = objects(&d)[0].text_box().expect("vml textbox story");
    d.revisions.push(wordcraft_doc::Revision {
        kind: wordcraft_doc::RevisionKind::Delete,
        author: "Reviewer".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: None,
    });
    d.revisions.push(wordcraft_doc::Revision {
        kind: wordcraft_doc::RevisionKind::Insert,
        author: "Reviewer".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: None,
    });
    let mut p = Paragraph::new();
    let _ = p.insert_text(0, "Status ", &wordcraft_doc::CharProps::default());
    let at = p.len();
    let _ = p.insert_text(at, "pending", &wordcraft_doc::CharProps { del: Some(0), ..Default::default() });
    let at = p.len();
    let _ = p.insert_text(at, "approved", &wordcraft_doc::CharProps { ins: Some(1), ..Default::default() });
    d.parts.get_mut(&story_id).unwrap().blocks = vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))];

    let saved = wordcraft_docx::write(&d).unwrap();
    let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(xml.contains("<w:pict>"), "must stay VML: {xml}");
    assert!(!xml.contains("wps:wsp") && !xml.contains("<w:drawing"), "must not convert to DrawingML: {xml}");
    assert!(!xml.contains("000000") && !xml.contains("a:solidFill"), "must not gain spurious fill/color: {xml}");
    assert!(xml.contains(r#"id="Rect1""#) && xml.contains(r#"filled="f""#) && xml.contains(r#"stroked="t""#), "{xml}");
    assert!(xml.contains("<w:delText") && xml.contains("pending") && xml.contains("<w:ins") && xml.contains("approved"), "{xml}");

    let again = wordcraft_docx::read(&saved).unwrap();
    let again_id = objects(&again)[0].text_box().expect("round-tripped textbox story");
    let again_p = again.parts.get(&again_id).unwrap().blocks[0].as_para().unwrap();
    assert_eq!(again_p.final_text(), "Status approved");
    assert!(again_p.run_ranges().any(|(r, c)| &again_p.text[r] == "pending" && c.del.is_some()));
    assert!(again_p.run_ranges().any(|(r, c)| &again_p.text[r] == "approved" && c.ins.is_some()));
}

#[test]
fn header_and_footer_vml_shapes_preserve_vml_on_save() {
    // #6257: VML preservation extends to header and footer stories (including when the main body
    // has no VML shapes of its own).
    let rect = r#"<w:p><w:r><w:pict><v:rect style="width:80pt;height:30pt" filled="f"><v:textbox><w:txbxContent><w:p><w:r><w:t>Status pending</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#;
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml""#;
    let hdr = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:hdr {ns}>{rect}</w:hdr>"#);
    let ftr = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:ftr {ns}>{rect}</w:ftr>"#);
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="hdr" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="ftr" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footer1.xml"/></Relationships>"#;
    let sect = r#"<w:sectPr><w:headerReference w:type="default" r:id="hdr"/><w:footerReference w:type="default" r:id="ftr"/></w:sectPr>"#;

    for (label, body_content, expect_body_pict) in [("all-stories", rect, true), ("hf-only", "<w:p><w:r><w:t>Body text</w:t></w:r></w:p>", false)] {
        let doc_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document {ns}><w:body>{body_content}{sect}</w:body></w:document>"#);
        let bytes = zip(&[
            ("_rels/.rels", root_rels.as_bytes()),
            ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
            ("word/document.xml", doc_xml.as_bytes()),
            ("word/header1.xml", hdr.as_bytes()),
            ("word/footer1.xml", ftr.as_bytes()),
        ]);
        let d = wordcraft_docx::read(&bytes).unwrap();
        let saved = wordcraft_docx::write(&d).unwrap();
        let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
        let saved_doc = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
        if expect_body_pict {
            assert!(saved_doc.contains("<w:pict>") && !saved_doc.contains("<w:drawing"), "{label} body: {saved_doc}");
        }
        for part_name in ["word/header1.xml", "word/footer1.xml"] {
            let xml = String::from_utf8(z.read(part_name, 16 << 20).unwrap().unwrap()).unwrap();
            assert!(xml.contains("<w:pict>"), "{label} {part_name} must stay VML: {xml}");
            assert!(!xml.contains("<w:drawing") && !xml.contains("wps:wsp"), "{label} {part_name} must not convert to DrawingML: {xml}");
            assert!(!xml.contains("000000") && !xml.contains("strokeweight"), "{label} {part_name} must not gain fallback stroke: {xml}");
        }
    }
}

#[test]
fn relationship_carrying_vml_shell_falls_back_without_template_or_dangling_rels() {
    // #6257: a VML shell carrying a relationship attribute (`v:fill r:id="..."`) is outside the
    // relationship-free preservation scope; it does not attach a template and falls back cleanly
    // to `craft-docx` while keeping textbox hyperlinks valid.
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml""#;
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document {ns}><w:body><w:p><w:r><w:pict><v:rect style="width:80pt;height:30pt" filled="t"><v:fill type="frame" r:id="img"/><v:textbox><w:txbxContent><w:p><w:r><w:t>Old</w:t></w:r><w:hyperlink r:id="url"><w:r><w:t>Link</w:t></w:r></w:hyperlink></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p></w:body></w:document>"#
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="img" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/probe.png"/><Relationship Id="url" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/></Relationships>"#;
    let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0bIDATx\xdac\xfc\xff\x1f\x00\x03\x03\x02\x00\xee\x8d\x19\x99\x00\x00\x00\x00IEND\xaeB`\x82";
    let bytes = zip(&[
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/media/probe.png", png),
    ]);

    let d = wordcraft_docx::read(&bytes).unwrap();
    let InlineObject::Shape { extra, .. } = &objects(&d)[0] else { panic!("{:?}", objects(&d)) };
    assert!(extra.vml.is_none(), "relationship-carrying VML shell must not attach a splicing template");

    let saved = wordcraft_docx::write(&d).unwrap();
    let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let saved_rels = String::from_utf8(z.read("word/_rels/document.xml.rels", 16 << 20).unwrap().unwrap()).unwrap();
    let saved_doc = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(saved_rels.contains("https://example.org/"), "textbox hyperlink target preserved: {saved_rels}");
    assert!(!saved_doc.contains(r#"r:id="img""#), "must not leave dangling VML image rel ref: {saved_doc}");
}

#[test]
fn canonical_vml_shell_matches_equivalent_spellings_and_distinguishes_real_edits() {
    let shell_of = |rect_xml: &str| -> String {
        let d = read_body(&pict(&format!(
            "{rect_xml}<v:textbox><w:txbxContent><w:p><w:r><w:t>Hello</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect>"
        )));
        let InlineObject::Shape { extra, .. } = &objects(&d)[0] else { panic!() };
        let vml = extra.vml.as_ref().expect("vml template");
        assert!(!vml.canonical_shell.is_empty());
        vml.canonical_shell.clone()
    };

    let base = shell_of(r#"<v:rect style="width:80pt;height:30pt" filled="f">"#);
    let reordered = shell_of(r#"<v:rect filled="f" style="height:30pt; width:80pt;">"#);
    let numeric = shell_of(r#"<v:rect style="width:80.0pt;height:30.00pt" filled="false">"#);
    let stroked_off = shell_of(r#"<v:rect style="width:80.0pt; height:30pt" filled="f" stroked="f">"#);
    let with_title = shell_of(r#"<v:rect style="width:80pt;height:30pt" filled="f" title="Live title">"#);
    let wider = shell_of(r#"<v:rect style="width:96pt;height:30pt" filled="f">"#);

    assert_eq!(base, reordered, "attribute and CSS property order must canonicalize identically");
    assert_eq!(base, numeric, "numeric and boolean spellings must canonicalize identically");
    assert_ne!(base, stroked_off, "real stroke switch change must remain distinct");
    assert_ne!(base, with_title, "real attribute addition (title) must remain distinct");
    assert_ne!(base, wider, "real width change must remain distinct");
}

#[test]
fn duplicate_vml_shape_ids_are_uniquified_on_save() {
    let body = pict(concat!(
        r#"<v:rect id="Rect1" o:spid="_x0000_s1026" style="width:80pt;height:30pt" filled="f">"#,
        r#"<v:textbox><w:txbxContent><w:p><w:r><w:t>First</w:t></w:r></w:p></w:txbxContent></v:textbox>"#,
        r#"</v:rect>"#,
    ));
    let mut d = read_body(&body);
    d.revisions.push(wordcraft_doc::Revision {
        kind: wordcraft_doc::RevisionKind::Delete,
        author: "Reviewer".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: None,
    });
    d.revisions.push(wordcraft_doc::Revision {
        kind: wordcraft_doc::RevisionKind::Insert,
        author: "Reviewer".into(),
        date: "2026-11-29T00:00:00Z".into(),
        move_name: None,
    });
    // Duplicate the shape with one copy deleted and one copy inserted, sharing the same VML id/spid.
    let orig = objects(&d)[0].clone();
    let mut copy = orig.clone();
    let second_story = d.add_part(
        wordcraft_doc::PartKind::TextBox,
        vec![std::sync::Arc::new(wordcraft_doc::Block::Para(Paragraph::with_text("Second", Default::default())))],
    );
    if let InlineObject::Shape { story, .. } = &mut copy {
        *story = Some(second_story);
    }
    let mut p = Paragraph::new();
    let _ = p.insert_object(0, orig, &wordcraft_doc::CharProps { del: Some(0), ..Default::default() });
    let at = p.len();
    let _ = p.insert_object(at, copy, &wordcraft_doc::CharProps { ins: Some(1), ..Default::default() });
    d.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))];

    let saved = wordcraft_docx::write(&d).unwrap();
    let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    let root = craft_xml::Options::default().parse(xml.as_bytes()).unwrap();
    let mut ids = Vec::new();
    let mut spids = Vec::new();
    fn collect(el: &craft_xml::El, ids: &mut Vec<String>, spids: &mut Vec<String>) {
        if el.name == "v:rect" {
            if let Some(id) = el.attr("id") {
                ids.push(id.to_string());
            }
            if let Some(spid) = el.attr("o:spid") {
                spids.push(spid.to_string());
            }
        }
        for c in el.elements() {
            collect(c, ids, spids);
        }
    }
    collect(&root, &mut ids, &mut spids);
    assert_eq!(ids.len(), 2, "two rects expected: {xml}");
    assert_ne!(ids[0], ids[1], "saved document must not carry duplicate shape IDs: {ids:?}");
    assert_eq!(ids[1], "Rect1", "live/inserted copy should retain original id: {ids:?}");
    assert_eq!(spids.len(), 2, "two spids expected: {xml}");
    assert_ne!(spids[0], spids[1], "saved document must not carry duplicate o:spid: {spids:?}");
    assert_eq!(spids[1], "_x0000_s1026", "live/inserted copy should retain original o:spid: {spids:?}");
}

#[test]
fn duplicate_u64_max_vml_spid_terminates_with_fallback_id() {
    // Two shapes sharing the maximum numeric VML SPID (`_x0000_s18446744073709551615`) must not
    // loop infinitely during deduplication; the colliding copy must fall back to a unique suffix.
    let max_spid = format!("_x0000_s{}", u64::MAX);
    let body = pict(&format!(
        r#"<v:rect id="MaxRect" o:spid="{max_spid}" style="width:80pt;height:30pt" filled="f"><v:textbox><w:txbxContent><w:p><w:r><w:t>First</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect>"#
    ));
    let mut d = read_body(&body);
    let orig = objects(&d)[0].clone();
    let mut copy = orig.clone();
    let second_story = d.add_part(
        wordcraft_doc::PartKind::TextBox,
        vec![std::sync::Arc::new(wordcraft_doc::Block::Para(Paragraph::with_text("Second", Default::default())))],
    );
    if let InlineObject::Shape { story, .. } = &mut copy {
        *story = Some(second_story);
    }
    let mut p = Paragraph::new();
    let _ = p.insert_object(0, orig, &Default::default());
    let at = p.len();
    let _ = p.insert_object(at, copy, &Default::default());
    d.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))];

    let saved = wordcraft_docx::write(&d).unwrap();
    let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    let root = craft_xml::Options::default().parse(xml.as_bytes()).unwrap();
    let mut spids = Vec::new();
    fn collect_spids(el: &craft_xml::El, spids: &mut Vec<String>) {
        if el.name == "v:rect"
            && let Some(spid) = el.attr("o:spid")
        {
            spids.push(spid.to_string());
        }
        for c in el.elements() {
            collect_spids(c, spids);
        }
    }
    collect_spids(&root, &mut spids);
    assert_eq!(spids.len(), 2, "two rects expected: {xml}");
    assert_eq!(spids[0], max_spid);
    assert_ne!(spids[0], spids[1], "colliding u64::MAX SPID must receive a distinct fallback: {spids:?}");
    assert!(spids[1].starts_with(&max_spid), "fallback SPID should derive from base: {spids:?}");
}

#[test]
fn vml_shape_with_nested_imagedata_keeps_sibling_vml_aligned() {
    // `craft-docx` reads any `<v:rect>`/`<v:shape>` with a descendant `<v:imagedata>` (even inside
    // `<w:txbxContent>`) as `InlineObject::Image`, not `InlineObject::Shape`. `collect_pict_shapes`
    // must therefore keep skipping it with `contains_el` so a sibling VML shape in the same
    // paragraph stays aligned and preserves its VML template.
    let ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml""#;
    let doc_xml = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document {ns}><w:body><w:p>"#,
            r#"<w:r><w:pict><v:rect id="ImgBox" style="width:120pt;height:60pt" filled="f">"#,
            r#"<v:textbox><w:txbxContent><w:p><w:r><w:pict><v:shape style="width:16pt;height:16pt"><v:imagedata r:id="img"/></v:shape></w:pict></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r>"#,
            r#"<w:r><w:pict><v:rect id="SiblingBox" style="width:80pt;height:30pt" filled="f">"#,
            r#"<v:textbox><w:txbxContent><w:p><w:r><w:t>Sibling</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r>"#,
            r#"</w:p></w:body></w:document>"#
        ),
        ns = ns
    );
    let root_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="img" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/probe.png"/></Relationships>"#;
    let png = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x04\x00\x00\x00\xb5\x1c\x0c\x02\x00\x00\x00\x0bIDATx\xdac\xfc\xff\x1f\x00\x03\x03\x02\x00\xee\x8d\x19\x99\x00\x00\x00\x00IEND\xaeB`\x82";
    let bytes = zip(&[
        ("_rels/.rels", root_rels.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/media/probe.png", png),
    ]);

    let d = wordcraft_docx::read(&bytes).unwrap();
    let objs = objects(&d);
    assert!(matches!(objs[0], InlineObject::Image { .. }), "craft-docx reads descendant v:imagedata shape as Image: {objs:?}");
    let InlineObject::Shape { extra, .. } = &objs[1] else { panic!("sibling must be Shape: {objs:?}") };
    assert!(extra.vml.is_some(), "sibling VML shape must stay aligned and preserve its VML template");
}

#[test]
fn deeply_nested_vml_textboxes_rewrite_without_leaking_sentinels() {
    // Chain nested VML textboxes in memory:
    // 1) Up to `MAX_TEXT_BOX_DEPTH` (4) levels, every level carries `<w:txbxContent>` and must be
    //    restored from its VML template with zero leaked sentinels.
    // 2) Past `MAX_TEXT_BOX_DEPTH` (6 levels), `craft-docx` stops emitting `<w:txbxContent>` for
    //    the deepest shape; the surviving-sentinel check must catch it and fall back cleanly to
    //    ordinary writer output with zero leaked sentinels and original alt text preserved.
    let template_doc = read_body(&pict(
        r#"<v:rect id="NestSeed" style="width:80pt;height:30pt" filled="f"><v:textbox><w:txbxContent><w:p><w:r><w:t>Seed</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect>"#,
    ));
    let seed_shape = objects(&template_doc)[0].clone();
    let build_nested = |levels: usize| -> Document {
        let make_level_shape = |lvl: usize, child_story: u32| -> InlineObject {
            let mut obj = seed_shape.clone();
            if let InlineObject::Shape { story, extra, .. } = &mut obj {
                *story = Some(child_story);
                if let Some(vml) = extra.vml.as_mut() {
                    let mut cloned = (**vml).clone();
                    cloned.before_txbx = cloned.before_txbx.replace("NestSeed", &format!("Nest{lvl}"));
                    *vml = std::sync::Arc::new(cloned);
                }
            }
            obj
        };
        let mut d = Document::new();
        let mut child_story = d.add_part(
            wordcraft_doc::PartKind::TextBox,
            vec![std::sync::Arc::new(wordcraft_doc::Block::Para(Paragraph::with_text("Leaf", Default::default())))],
        );
        for lvl in (1..levels).rev() {
            let mut p = Paragraph::new();
            let _ = p.insert_object(0, make_level_shape(lvl, child_story), &Default::default());
            child_story = d.add_part(wordcraft_doc::PartKind::TextBox, vec![std::sync::Arc::new(wordcraft_doc::Block::Para(p))]);
        }
        let mut root_p = Paragraph::new();
        let _ = root_p.insert_object(0, make_level_shape(0, child_story), &Default::default());
        d.body = vec![std::sync::Arc::new(wordcraft_doc::Block::Para(root_p))];
        d
    };

    let within_cap = build_nested(wordcraft_doc::MAX_TEXT_BOX_DEPTH);
    let saved = wordcraft_docx::write(&within_cap).unwrap();
    let mut z = craft_zip::Archive::open(&saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let xml = String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(!xml.contains("__wc_vml_slot_"), "no internal VML sentinel may leak into saved XML: {xml}");
    assert!(xml.contains("Leaf"), "leaf text must be preserved: {xml}");
    for lvl in 0..wordcraft_doc::MAX_TEXT_BOX_DEPTH {
        assert!(xml.contains(&format!(r#"id="Nest{lvl}""#)), "nested VML level {lvl} must be restored from template: {xml}");
    }

    let past_cap = build_nested(wordcraft_doc::MAX_TEXT_BOX_DEPTH + 2);
    let past_saved = wordcraft_docx::write(&past_cap).unwrap();
    let mut pz = craft_zip::Archive::open(&past_saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let pxml = String::from_utf8(pz.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(!pxml.contains("__wc_vml_slot_"), "over-depth textbox save must never leak internal sentinel: {pxml}");

    // If a preserved template cannot be parsed during rewrite, write must fall back cleanly to
    // ordinary writer output with zero leaked sentinels.
    let mut broken = read_body(&pict(
        r#"<v:rect id="Bad" style="width:80pt;height:30pt" filled="f"><v:textbox><w:txbxContent><w:p><w:r><w:t>Text</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect>"#,
    ));
    for block in &mut broken.body {
        if let wordcraft_doc::Block::Para(p) = std::sync::Arc::make_mut(block) {
            for obj in &mut p.objects {
                if let InlineObject::Shape { extra, .. } = obj
                    && let Some(vml) = extra.vml.as_mut()
                {
                    let mut bad = (**vml).clone();
                    bad.before_txbx = "<w:pict><unclosed".to_string();
                    *vml = std::sync::Arc::new(bad);
                }
            }
        }
    }
    let fallback_saved = wordcraft_docx::write(&broken).unwrap();
    let mut fz = craft_zip::Archive::open(&fallback_saved, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    let fxml = String::from_utf8(fz.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap();
    assert!(!fxml.contains("__wc_vml_slot_"), "fallback save must never leak internal sentinel: {fxml}");
}
