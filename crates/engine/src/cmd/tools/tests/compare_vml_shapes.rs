//! Regression tests for #6257: comparing documents with legacy VML (`w:pict`) shapes.

use super::*;

fn build_vml_docx(body: &str) -> Vec<u8> {
    let rels = r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office" xmlns:w10="urn:schemas-microsoft-com:office:word"><w:body>{body}</w:body></w:document>"#
    );
    let mut zw = craft_zip::Writer::new();
    zw.add("_rels/.rels", rels.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    zw.add("word/document.xml", doc.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    zw.finish().unwrap()
}

fn read_doc_xml(docx: &[u8]) -> String {
    let mut z = craft_zip::Archive::open(docx, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();
    String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap()
}

fn vml_textbox_rect(id: &str, spid: &str, style: &str, text: &str) -> String {
    format!(
        r#"<w:r><w:pict><v:rect id="{id}" o:spid="{spid}" style="{style}" filled="f" stroked="t"><v:textbox><w:txbxContent><w:p><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r>"#
    )
}

fn shape_story_runs(doc: &Document, story_id: u32) -> Vec<(String, bool, bool)> {
    let p = doc.parts.get(&story_id).expect("textbox part").blocks[0].as_para().expect("textbox para");
    p.run_ranges().map(|(r, c)| (p.text[r].to_string(), c.ins.is_some(), c.del.is_some())).collect()
}

fn body_shapes(doc: &Document) -> Vec<(bool, bool, Option<u32>, f32)> {
    let mut out = Vec::new();
    for path in doc.para_paths(StoryRef::Body) {
        let p = doc.para(StoryRef::Body, &path).unwrap();
        for (off, o) in p.objects_with_offsets() {
            if let InlineObject::Shape { story, w, .. } = o {
                let c = p.props_of_char(off);
                out.push((c.del.is_some(), c.ins.is_some(), *story, *w));
            }
        }
    }
    out
}

fn compare_baseline(base_bytes: &[u8], rev_bytes: &[u8], tag: &str) -> (Session, Vec<u8>, String) {
    let tmp = TempTestDir::new(tag);
    let base_path = tmp.path("base.docx");
    let rev_path = tmp.path("revised.docx");
    std::fs::write(&base_path, base_bytes).unwrap();
    std::fs::write(&rev_path, rev_bytes).unwrap();

    let base_doc = crate::io::open_path(&base_path).unwrap();
    let mut s = Session::new(base_doc);
    let r = s
        .run(
            "review.compare",
            &json!({
                "path": rev_path.to_string_lossy(),
                "caseChanges": true,
                "whiteSpace": true,
                "formatting": true,
                "level": "word",
                "showIn": "new",
            }),
        )
        .unwrap();
    assert!(r["changes"].as_u64().unwrap() > 0, "expected changes: {r}");
    let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
    let out_xml = read_doc_xml(&out_bytes);
    (s, out_bytes, out_xml)
}

#[test]
fn single_vml_shape_text_only_edit_is_marked_in_place_and_stays_vml() {
    let base = build_vml_docx(&format!(
        r#"<w:p><w:r><w:t>The label is shown below.</w:t></w:r></w:p><w:p>{}</w:p><w:p><w:r><w:t>End of document.</w:t></w:r></w:p>"#,
        vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Status pending"),
    ));
    let rev = build_vml_docx(&format!(
        r#"<w:p><w:r><w:t>The label is shown below.</w:t></w:r></w:p><w:p>{}</w:p><w:p><w:r><w:t>End of document.</w:t></w:r></w:p>"#,
        vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Status approved"),
    ));

    let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, "wc-6257-single");

    // In-memory: one unmarked VML shape with word-level revisions inside its textbox.
    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 1, "shape must be edited in place, not replaced: {shapes:?}");
    assert!(!shapes[0].0 && !shapes[0].1, "shape anchor must not be deleted or inserted: {shapes:?}");
    let story_id = shapes[0].2.expect("textbox story");
    assert_eq!(
        shape_story_runs(&s.doc, story_id),
        vec![("Status ".into(), false, false), ("pending".into(), false, true), ("approved".into(), true, false)],
    );

    // Saved DOCX: stays VML, no DrawingML conversion, no spurious fill/color, revisions inside txbxContent.
    assert_eq!(out_xml.matches("<w:pict>").count(), 1, "{out_xml}");
    assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("<w:drawing"), "must stay VML: {out_xml}");
    assert!(!out_xml.contains("000000") && !out_xml.contains("a:solidFill"), "must not gain spurious fill: {out_xml}");
    assert!(out_xml.contains(r#"id="Rect1""#) && out_xml.contains(r#"filled="f""#) && out_xml.contains(r#"stroked="t""#), "{out_xml}");
    assert!(out_xml.contains("<w:delText") && out_xml.contains("pending") && out_xml.contains("approved"), "{out_xml}");

    // Round-trip Accept All == revised, Reject All == original, both still VML with no spurious fill.
    for (cmd, expected_text) in [("review.acceptAll", "Status approved"), ("review.rejectAll", "Status pending")] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let resolved_shapes = body_shapes(&reopened.doc);
        assert_eq!(resolved_shapes.len(), 1, "{cmd}: {resolved_shapes:?}");
        let sid = resolved_shapes[0].2.unwrap();
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(sid)), expected_text, "{cmd}");
        assert_eq!(reopened.doc.plain_text(StoryRef::Body), "The label is shown below.\n\nEnd of document.", "{cmd}");
        let resolved_xml = read_doc_xml(&wordcraft_docx::write(&reopened.doc).unwrap());
        assert_eq!(resolved_xml.matches("<w:pict>").count(), 1, "{cmd}: {resolved_xml}");
        assert!(!resolved_xml.contains("wps:wsp") && !resolved_xml.contains("000000"), "{cmd}: {resolved_xml}");
        assert!(!resolved_xml.contains("<w:del") && !resolved_xml.contains("<w:ins"), "{cmd}: {resolved_xml}");
    }
}

#[test]
fn two_vml_shapes_second_edited_marks_in_place_and_reject_restores_original() {
    let s1 = vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "First box");
    let s2_base = vml_textbox_rect("Rect2", "_x0000_s1027", "width:200pt;height:40pt", "Status pending");
    let s2_rev = vml_textbox_rect("Rect2", "_x0000_s1027", "width:200pt;height:40pt", "Status approved");

    // Check both two shapes in separate paragraphs and two shapes in the same paragraph.
    let layouts = [
        ("separate-paras", format!("<w:p>{s1}</w:p><w:p>{s2_base}</w:p>"), format!("<w:p>{s1}</w:p><w:p>{s2_rev}</w:p>")),
        ("same-para", format!("<w:p>{s1}{s2_base}</w:p>"), format!("<w:p>{s1}{s2_rev}</w:p>")),
    ];

    for (label, base_body, rev_body) in layouts {
        let base = build_vml_docx(&base_body);
        let rev = build_vml_docx(&rev_body);
        let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, &format!("wc-6257-two-{label}"));

        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 2, "{label}: must keep both shapes in place: {shapes:?}");
        assert!(shapes.iter().all(|(del, ins, _, _)| !*del && !*ins), "{label}: neither anchor marked del/ins: {shapes:?}");

        let sid1 = shapes[0].2.unwrap();
        let sid2 = shapes[1].2.unwrap();
        assert_eq!(shape_story_runs(&s.doc, sid1), vec![("First box".into(), false, false)], "{label}: first shape untouched");
        assert_eq!(
            shape_story_runs(&s.doc, sid2),
            vec![("Status ".into(), false, false), ("pending".into(), false, true), ("approved".into(), true, false)],
            "{label}: second shape marked in place",
        );

        assert_eq!(out_xml.matches("<w:pict>").count(), 2, "{label}: {out_xml}");
        assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("<w:drawing"), "{label}: {out_xml}");
        assert!(!out_xml.contains("000000") && !out_xml.contains("a:solidFill"), "{label}: {out_xml}");

        for (cmd, want2) in [("review.acceptAll", "Status approved"), ("review.rejectAll", "Status pending")] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let resolved = body_shapes(&reopened.doc);
            assert_eq!(resolved.len(), 2, "{label} {cmd}: {resolved:?}");
            assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), "First box", "{label} {cmd}");
            assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[1].2.unwrap())), want2, "{label} {cmd}");
            let resolved_xml = read_doc_xml(&wordcraft_docx::write(&reopened.doc).unwrap());
            assert_eq!(resolved_xml.matches("<w:pict>").count(), 2, "{label} {cmd}: {resolved_xml}");
            assert!(!resolved_xml.contains("wps:wsp") && !resolved_xml.contains("000000"), "{label} {cmd}: {resolved_xml}");
        }
    }
}

#[test]
fn vml_shape_with_non_text_property_change_replaces_whole_shape_preserving_vml() {
    let base = build_vml_docx(&format!("<w:p>{}</w:p>", vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Status pending")));
    let rev = build_vml_docx(&format!("<w:p>{}</w:p>", vml_textbox_rect("Rect1", "_x0000_s1026", "width:300pt;height:40pt", "Status approved")));

    let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, "wc-6257-prop-change");

    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 2, "non-text change uses whole-shape delete + insert: {shapes:?}");
    assert!(shapes[0].0 && !shapes[0].1 && (shapes[0].3 - 200.0).abs() < 0.01, "{shapes:?}");
    assert!(!shapes[1].0 && shapes[1].1 && (shapes[1].3 - 300.0).abs() < 0.01, "{shapes:?}");

    assert_eq!(out_xml.matches("<w:pict>").count(), 2, "{out_xml}");
    assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("000000"), "no DrawingML or spurious fill: {out_xml}");
    // #6257 finding 5: wholesale replacement must not duplicate shape IDs or o:spid in the marked file.
    let (ids, spids) = vml_rect_ids(&out_xml);
    assert_eq!(ids.len(), 2, "{ids:?}: {out_xml}");
    assert_ne!(ids[0], ids[1], "duplicate VML shape id in marked document: {ids:?}");
    assert_eq!(ids[1], "Rect1", "live/inserted copy should keep original id: {ids:?}");
    assert_eq!(spids.len(), 2, "{spids:?}: {out_xml}");
    assert_ne!(spids[0], spids[1], "duplicate VML o:spid in marked document: {spids:?}");
    assert_eq!(spids[1], "_x0000_s1026", "live/inserted copy should keep original o:spid: {spids:?}");

    for (cmd, want_text, want_w) in [("review.acceptAll", "Status approved", 300.0), ("review.rejectAll", "Status pending", 200.0)] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let resolved = body_shapes(&reopened.doc);
        assert_eq!(resolved.len(), 1, "{cmd}: {resolved:?}");
        assert!((resolved[0].3 - want_w).abs() < 0.01, "{cmd}: {resolved:?}");
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), want_text, "{cmd}");
        let resolved_xml = read_doc_xml(&wordcraft_docx::write(&reopened.doc).unwrap());
        assert_eq!(resolved_xml.matches("<w:pict>").count(), 1, "{cmd}: {resolved_xml}");
        assert!(!resolved_xml.contains("wps:wsp") && !resolved_xml.contains("000000"), "{cmd}: {resolved_xml}");
    }
}

#[test]
fn unchanged_vml_shapes_pass_through_untouched_in_changed_document() {
    let tb = vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Keep me");
    let plain = r#"<w:r><w:pict><v:rect id="Rect2" o:spid="_x0000_s1027" style="width:80pt;height:20pt" filled="f" stroked="t"/></w:pict></w:r>"#;
    let base = build_vml_docx(&format!("<w:p><w:r><w:t>Old intro.</w:t></w:r></w:p><w:p>{tb}</w:p><w:p>{plain}</w:p>"));
    let rev = build_vml_docx(&format!("<w:p><w:r><w:t>New intro.</w:t></w:r></w:p><w:p>{tb}</w:p><w:p>{plain}</w:p>"));

    let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, "wc-6257-unchanged");

    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 2, "{shapes:?}");
    assert!(shapes.iter().all(|(del, ins, _, _)| !*del && !*ins), "{shapes:?}");
    assert_eq!(shape_story_runs(&s.doc, shapes[0].2.unwrap()), vec![("Keep me".into(), false, false)]);
    assert!(shapes[1].2.is_none());

    assert_eq!(out_xml.matches("<w:pict>").count(), 2, "{out_xml}");
    assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("<w:drawing"), "{out_xml}");
    assert!(!out_xml.contains("000000") && !out_xml.contains("a:solidFill"), "{out_xml}");

    for (cmd, want_intro) in [("review.acceptAll", "New intro."), ("review.rejectAll", "Old intro.")] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        assert_eq!(reopened.doc.body[0].as_para().unwrap().plain_text(), want_intro, "{cmd}");
        let resolved = body_shapes(&reopened.doc);
        assert_eq!(resolved.len(), 2, "{cmd}: {resolved:?}");
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), "Keep me", "{cmd}");
    }
}

#[test]
fn vml_shape_edited_alongside_surrounding_paragraph_text_stays_in_place() {
    let base = build_vml_docx(&format!(
        r#"<w:p><w:r><w:t xml:space="preserve">Old </w:t></w:r>{}<w:r><w:t xml:space="preserve"> tail</w:t></w:r></w:p>"#,
        vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Status pending"),
    ));
    let rev = build_vml_docx(&format!(
        r#"<w:p><w:r><w:t xml:space="preserve">New </w:t></w:r>{}<w:r><w:t xml:space="preserve"> end</w:t></w:r></w:p>"#,
        vml_textbox_rect("Rect1", "_x0000_s1026", "width:200pt;height:40pt", "Status approved"),
    ));

    let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, "wc-6257-surrounding");
    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 1, "{shapes:?}");
    assert!(!shapes[0].0 && !shapes[0].1, "{shapes:?}");
    assert_eq!(
        shape_story_runs(&s.doc, shapes[0].2.unwrap()),
        vec![("Status ".into(), false, false), ("pending".into(), false, true), ("approved".into(), true, false)],
    );
    assert_eq!(out_xml.matches("<w:pict>").count(), 1, "{out_xml}");
    assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("000000"), "{out_xml}");

    for (cmd, want_body, want_box) in [("review.acceptAll", "New  end", "Status approved"), ("review.rejectAll", "Old  tail", "Status pending")] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        assert_eq!(reopened.doc.plain_text(StoryRef::Body), want_body, "{cmd}");
        let resolved = body_shapes(&reopened.doc);
        assert_eq!(resolved.len(), 1, "{cmd}: {resolved:?}");
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), want_box, "{cmd}");
    }
}

fn vml_rect_ids(xml: &str) -> (Vec<String>, Vec<String>) {
    fn attr_val<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
        let needle = format!(r#" {name}=""#);
        let rest = tag.split_once(&needle)?.1;
        Some(rest.split_once('"')?.0)
    }
    let mut ids = Vec::new();
    let mut spids = Vec::new();
    for chunk in xml.split("<v:rect").skip(1) {
        let tag = chunk.split_once('>').map_or(chunk, |(head, _)| head);
        if let Some(id) = attr_val(tag, "id") {
            ids.push(id.to_string());
        }
        if let Some(spid) = attr_val(tag, "o:spid") {
            spids.push(spid.to_string());
        }
    }
    (ids, spids)
}

#[test]
fn nested_vml_textbox_edit_is_diffed_in_place_and_reject_restores_original() {
    // #6257 finding 1: editing text inside a VML shape nested inside another VML shape's textbox
    // must not be bypassed by the outer object equality check; Reject All must restore original.
    let nested = |inner_text: &str| {
        format!(
            concat!(
                r#"<w:p><w:r><w:pict><v:rect style="width:200pt;height:80pt" filled="f">"#,
                r#"<v:textbox><w:txbxContent><w:p><w:r><w:t>Status pending</w:t></w:r>"#,
                r#"<w:r><w:pict><v:rect style="width:80pt;height:30pt" filled="f">"#,
                r#"<v:textbox><w:txbxContent><w:p><w:r><w:t>{inner_text}</w:t></w:r></w:p></w:txbxContent></v:textbox>"#,
                r#"</v:rect></w:pict></w:r>"#,
                r#"</w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#,
            ),
            inner_text = inner_text,
        )
    };
    let base = build_vml_docx(&nested("Else"));
    let rev = build_vml_docx(&nested("Status approved"));

    let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, "wc-6257-nested");

    // Outer shape stays in place; inner shape stays in place with tracked text revisions.
    let outer = body_shapes(&s.doc);
    assert_eq!(outer.len(), 1, "outer shape stays in place: {outer:?}");
    assert!(!outer[0].0 && !outer[0].1, "outer shape anchor unmarked: {outer:?}");
    let outer_sid = outer[0].2.unwrap();
    let outer_para = s.doc.parts.get(&outer_sid).unwrap().blocks[0].as_para().unwrap();
    assert_eq!(outer_para.objects.len(), 1, "inner shape stays in place: {:?}", outer_para.objects);
    let InlineObject::Shape { story: Some(inner_sid), .. } = &outer_para.objects[0] else {
        panic!("expected inner shape: {:?}", outer_para.objects);
    };
    let inner_runs = shape_story_runs(&s.doc, *inner_sid);
    assert!(inner_runs.iter().any(|(t, _, del)| t == "Else" && *del), "inner del missing: {inner_runs:?}");
    assert!(inner_runs.iter().any(|(t, ins, _)| t.contains("Status") && *ins), "inner ins missing: {inner_runs:?}");
    assert_eq!(out_xml.matches("<w:pict>").count(), 2, "1 outer + 1 inner pict: {out_xml}");
    assert!(!out_xml.contains("wps:wsp") && !out_xml.contains("<w:drawing"), "{out_xml}");

    for (cmd, want_inner) in [("review.acceptAll", "Status approved"), ("review.rejectAll", "Else")] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let resolved_outer = body_shapes(&reopened.doc);
        assert_eq!(resolved_outer.len(), 1, "{cmd}: {resolved_outer:?}");
        let osid = resolved_outer[0].2.unwrap();
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(osid)), "Status pending", "{cmd}");
        let op = reopened.doc.parts.get(&osid).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(op.objects.len(), 1, "{cmd}: {:?}", op.objects);
        let InlineObject::Shape { story: Some(isid), .. } = &op.objects[0] else { panic!() };
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(*isid)), want_inner, "{cmd}");
    }
}

#[test]
fn semantically_equivalent_vml_shells_pair_in_place_while_real_edits_replace_whole() {
    // #6257 finding 4: reordered attributes and equivalent numeric/boolean spellings must pair in
    // place on text-only edits, while real attribute additions (stroked="f", title="...") must
    // trigger whole-shape replacement so Accept/Reject recover each side's attributes.
    let base_rect = r#"<w:p><w:r><w:pict><v:rect style="width:80pt;height:30pt" filled="f"><v:textbox><w:txbxContent><w:p><w:r><w:t>Status pending</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#;
    let base = build_vml_docx(base_rect);

    for (label, rev_open) in [
        ("attr-order", r#"<v:rect filled="f" style="width:80pt;height:30pt">"#),
        ("numeric-and-bool", r#"<v:rect style="height:30.00pt; width:80.0pt;" filled="false">"#),
    ] {
        let rev = build_vml_docx(&format!(
            "<w:p><w:r><w:pict>{rev_open}<v:textbox><w:txbxContent><w:p><w:r><w:t>Status approved</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"
        ));
        let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, &format!("wc-6257-{label}"));
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{label}: must pair in place: {shapes:?}");
        assert!(!shapes[0].0 && !shapes[0].1, "{label}: anchor must be unmarked: {shapes:?}");
        assert_eq!(
            shape_story_runs(&s.doc, shapes[0].2.unwrap()),
            vec![("Status ".into(), false, false), ("pending".into(), false, true), ("approved".into(), true, false)],
            "{label}",
        );
        assert_eq!(out_xml.matches("<w:pict>").count(), 1, "{label}: {out_xml}");
        for (cmd, want) in [("review.acceptAll", "Status approved"), ("review.rejectAll", "Status pending")] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let resolved = body_shapes(&reopened.doc);
            assert_eq!(resolved.len(), 1, "{label} {cmd}");
            assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), want, "{label} {cmd}");
        }
    }

    for (label, rev_open, marker) in [
        ("stroked-off", r#"<v:rect style="width:80.0pt; height:30pt" filled="f" stroked="f">"#, r#"stroked="f""#),
        ("title-added", r#"<v:rect style="width:80pt;height:30pt" filled="f" title="Live title">"#, r#"title="Live title""#),
    ] {
        let rev = build_vml_docx(&format!(
            "<w:p><w:r><w:pict>{rev_open}<v:textbox><w:txbxContent><w:p><w:r><w:t>Status pending</w:t></w:r></w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"
        ));
        let (s, out_bytes, out_xml) = compare_baseline(&base, &rev, &format!("wc-6257-{label}"));
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 2, "{label}: real attribute change must replace whole shape: {shapes:?}");
        assert_eq!(out_xml.matches("<w:pict>").count(), 2, "{label}: {out_xml}");

        let mut acc = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        acc.run("review.acceptAll", &json!({})).unwrap();
        let acc_xml = read_doc_xml(&wordcraft_docx::write(&acc.doc).unwrap());
        assert!(acc_xml.contains(marker), "{label} accept must retain {marker}: {acc_xml}");

        let mut rej = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        rej.run("review.rejectAll", &json!({})).unwrap();
        let rej_xml = read_doc_xml(&wordcraft_docx::write(&rej.doc).unwrap());
        assert!(!rej_xml.contains(marker), "{label} reject must restore original without {marker}: {rej_xml}");
    }
}
