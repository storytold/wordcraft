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

    for (cmd, want_text, want_w, want_id, want_spid) in [
        ("review.acceptAll", "Status approved", 300.0, ids[1].as_str(), spids[1].as_str()),
        ("review.rejectAll", "Status pending", 200.0, ids[0].as_str(), spids[0].as_str()),
    ] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let resolved = body_shapes(&reopened.doc);
        assert_eq!(resolved.len(), 1, "{cmd}: {resolved:?}");
        assert!((resolved[0].3 - want_w).abs() < 0.01, "{cmd}: {resolved:?}");
        assert_eq!(reopened.doc.plain_text(StoryRef::Part(resolved[0].2.unwrap())), want_text, "{cmd}");
        let resolved_xml = read_doc_xml(&wordcraft_docx::write(&reopened.doc).unwrap());
        assert_eq!(resolved_xml.matches("<w:pict>").count(), 1, "{cmd}: {resolved_xml}");
        assert!(!resolved_xml.contains("wps:wsp") && !resolved_xml.contains("000000"), "{cmd}: {resolved_xml}");
        let (resolved_ids, resolved_spids) = vml_rect_ids(&resolved_xml);
        assert_eq!(resolved_ids, vec![want_id.to_string()], "{cmd}: surviving id mismatch: {resolved_xml}");
        assert_eq!(resolved_spids, vec![want_spid.to_string()], "{cmd}: surviving o:spid mismatch: {resolved_xml}");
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

fn vml_shape_template() -> InlineObject {
    let sample = build_vml_docx(&format!("<w:p>{}</w:p>", vml_textbox_rect("Rect1", "_x0000_s1026", "width:120pt;height:40pt", "tpl")));
    let doc = wordcraft_docx::read(&sample).unwrap();
    doc.body[0].as_para().unwrap().objects[0].clone()
}

fn shape_with_story(template: &InlineObject, story_id: u32) -> InlineObject {
    let mut o = template.clone();
    if let InlineObject::Shape { story, .. } = &mut o {
        *story = Some(story_id);
    }
    o
}

fn build_deep_vml_doc(template: &InlineObject, depth: u32, leaf_text: &str) -> Document {
    let mut doc = Document::new();
    let mut top = Paragraph::new();
    top.insert_object(0, shape_with_story(template, 1), &CharProps::default()).unwrap();
    doc.body = vec![para_block(top)];
    for level in 1..depth {
        let mut p = Paragraph::with_text(&format!("Level {level}"), CharProps::default());
        p.insert_object(p.len(), shape_with_story(template, level + 1), &CharProps::default()).unwrap();
        doc.parts
            .insert(level, wordcraft_doc::Part { kind: wordcraft_doc::PartKind::TextBox, blocks: vec![para_block(p)], body: Default::default() });
    }
    doc.parts.insert(
        depth,
        wordcraft_doc::Part {
            kind: wordcraft_doc::PartKind::TextBox,
            blocks: vec![para_block(Paragraph::with_text(leaf_text, CharProps::default()))],
            body: Default::default(),
        },
    );
    doc
}

fn collect_linear_chain_texts(doc: &Document, max_steps: usize) -> Vec<String> {
    let mut texts = Vec::new();
    let mut cur = doc.body[0].as_para().unwrap().objects.first().and_then(InlineObject::text_box);
    while let Some(id) = cur {
        assert!(texts.len() < max_steps, "unexpectedly long or cyclic chain");
        let p = doc.parts.get(&id).expect("missing nested textbox part").blocks[0].as_para().unwrap();
        texts.push(p.plain_text());
        cur = p.objects.first().and_then(InlineObject::text_box);
    }
    texts
}

#[test]
fn deep_nested_vml_textbox_follows_shared_story_depth_policy_with_exact_endpoints() {
    // #6257 closeout: a single shared `MAX_STORY_DEPTH` constant governs adoption, keying, and
    // pairing with no stray depth-8 split or depth-32 key fallback inside the limit.
    // - At or below `MAX_STORY_DEPTH` (including > 8 and exact `MAX_STORY_DEPTH`): diffed in place
    //   all the way to the leaf, and identical deep shapes report 0 changes.
    // - Beyond `MAX_STORY_DEPTH`: decided up front at the root shape as atomic whole-shape
    //   delete+insert (zero mid-tree splitting, zero extra merged parts), with exact Accept/Reject
    //   endpoints.
    let template = vml_shape_template();
    let max_depth = wordcraft_doc::MAX_STORY_DEPTH as u32;

    // Identical shape at exact `MAX_STORY_DEPTH` must expand cleanly and report 0 changes.
    {
        let same_base = build_deep_vml_doc(&template, max_depth, "Unchanged leaf");
        let same_rev = build_deep_vml_doc(&template, max_depth, "Unchanged leaf");
        let tmp = TempTestDir::new("wc-6257-deep-same-max");
        let rev_path = tmp.path("revised.json");
        std::fs::write(&rev_path, serde_json::to_vec(&same_rev).unwrap()).unwrap();
        let mut s = Session::new(same_base);
        let r = s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "showIn": "new" })).unwrap();
        assert_eq!(r["changes"].as_u64().unwrap(), 0, "identical shape at MAX_STORY_DEPTH must have 0 changes: {r}");
    }

    // Within limit (12 > old cap 8, and exact MAX_STORY_DEPTH): in-place all the way to the leaf.
    for depth in [12u32, max_depth] {
        let base_doc = build_deep_vml_doc(&template, depth, "Deep status pending");
        let rev_doc = build_deep_vml_doc(&template, depth, "Deep status approved");

        let tmp = TempTestDir::new(&format!("wc-6257-deep-within-{depth}"));
        let rev_path = tmp.path("revised.json");
        std::fs::write(&rev_path, serde_json::to_vec(&rev_doc).unwrap()).unwrap();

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
        assert!(r["changes"].as_u64().unwrap() > 0, "depth {depth}: expected deep edit to be detected: {r}");

        // Every level 1..depth has a single unmarked in-place shape (no mid-tree split at depth 8).
        let top_shapes = body_shapes(&s.doc);
        assert_eq!(top_shapes.len(), 1, "depth {depth}: root must stay in place: {top_shapes:?}");
        assert!(!top_shapes[0].0 && !top_shapes[0].1, "depth {depth}: root anchor unmarked");
        let mut cur_id = top_shapes[0].2.expect("root story");
        for level in 1..depth {
            let p = s.doc.parts[&cur_id].blocks[0].as_para().unwrap();
            assert_eq!(p.objects.len(), 1, "depth {depth} level {level}: no mid-tree split: {:?}", p.objects);
            let (off, obj) = p.objects_with_offsets().next().unwrap();
            let props = p.props_of_char(off);
            assert!(props.del.is_none() && props.ins.is_none(), "depth {depth} level {level}: anchor unmarked");
            cur_id = obj.text_box().expect("nested story");
        }
        let leaf_runs = shape_story_runs(&s.doc, cur_id);
        assert!(leaf_runs.iter().any(|(t, _, del)| t == "pending" && *del), "depth {depth}: leaf del missing: {leaf_runs:?}");
        assert!(leaf_runs.iter().any(|(t, ins, _)| t == "approved" && *ins), "depth {depth}: leaf ins missing: {leaf_runs:?}");

        let marked_bytes = serde_json::to_vec(&s.doc).unwrap();
        let expected_prefix: Vec<String> = (1..depth).map(|l| format!("Level {l}")).collect();
        for (cmd, want_leaf) in [("review.acceptAll", "Deep status approved"), ("review.rejectAll", "Deep status pending")] {
            let mut resolved = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let mut want = expected_prefix.clone();
            want.push(want_leaf.to_string());
            let got = collect_linear_chain_texts(&resolved.doc, (depth as usize) + 5);
            assert_eq!(got, want, "depth {depth} {cmd}: chain mismatch");
        }
    }

    // Beyond limit (MAX_STORY_DEPTH + 1 and 40): atomic whole-shape replacement at root,
    // zero extra merged stories allocated, exact Accept/Reject endpoints.
    for depth in [max_depth + 1, 40u32] {
        let base_doc = build_deep_vml_doc(&template, depth, "Deep status pending");
        let rev_doc = build_deep_vml_doc(&template, depth, "Deep status approved");
        let base_parts = base_doc.parts.len();
        let rev_parts = rev_doc.parts.len();

        let tmp = TempTestDir::new(&format!("wc-6257-deep-beyond-{depth}"));
        let rev_path = tmp.path("revised.json");
        std::fs::write(&rev_path, serde_json::to_vec(&rev_doc).unwrap()).unwrap();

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
        assert!(r["changes"].as_u64().unwrap() > 0, "depth {depth}: expected change: {r}");

        let top_shapes = body_shapes(&s.doc);
        assert_eq!(top_shapes.len(), 2, "depth {depth}: beyond-limit root must replace atomically: {top_shapes:?}");
        assert!(top_shapes[0].0 && !top_shapes[0].1, "depth {depth}: first root is deleted original");
        assert!(!top_shapes[1].0 && top_shapes[1].1, "depth {depth}: second root is inserted revised");
        assert_eq!(s.doc.parts.len(), base_parts + rev_parts, "depth {depth}: root pre-flight must decline before allocating any merged stories");

        let marked_bytes = serde_json::to_vec(&s.doc).unwrap();
        let expected_prefix: Vec<String> = (1..depth).map(|l| format!("Level {l}")).collect();
        for (cmd, want_leaf) in [("review.acceptAll", "Deep status approved"), ("review.rejectAll", "Deep status pending")] {
            let mut resolved = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let mut want = expected_prefix.clone();
            want.push(want_leaf.to_string());
            let got = collect_linear_chain_texts(&resolved.doc, (depth as usize) + 5);
            assert_eq!(got, want, "depth {depth} {cmd}: beyond-limit endpoints must be exact");
        }
    }
}

fn build_cyclic_vml_doc(template: &InlineObject, outer_text: &str, inner_text: &str) -> Document {
    let mut doc = Document::new();
    let mut top = Paragraph::new();
    top.insert_object(0, shape_with_story(template, 1), &CharProps::default()).unwrap();
    doc.body = vec![para_block(top)];

    let mut p1 = Paragraph::with_text(outer_text, CharProps::default());
    p1.insert_object(p1.len(), shape_with_story(template, 2), &CharProps::default()).unwrap();
    doc.parts.insert(1, wordcraft_doc::Part { kind: wordcraft_doc::PartKind::TextBox, blocks: vec![para_block(p1)], body: Default::default() });

    let mut p2 = Paragraph::with_text(inner_text, CharProps::default());
    p2.insert_object(p2.len(), shape_with_story(template, 1), &CharProps::default()).unwrap();
    doc.parts.insert(2, wordcraft_doc::Part { kind: wordcraft_doc::PartKind::TextBox, blocks: vec![para_block(p2)], body: Default::default() });
    doc
}

#[test]
fn cyclic_vml_textbox_compare_is_rejected_at_door_without_partial_output() {
    // #6257 closeout: cyclic textbox story graphs (1 -> 2 -> 1) are invalid OOXML containment and
    // must be rejected at the door with a clear error, leaving the session document untouched.
    let template = vml_shape_template();

    let cases: [(&str, Document, Document, &str); 4] = [
        ("same-cycle", build_cyclic_vml_doc(&template, "Outer", "Inner"), build_cyclic_vml_doc(&template, "Outer", "Inner"), "original"),
        (
            "edited-cycle",
            build_cyclic_vml_doc(&template, "Outer", "Inner pending"),
            build_cyclic_vml_doc(&template, "Outer", "Inner approved"),
            "original",
        ),
        (
            "cyclic-orig-finite-rev",
            build_cyclic_vml_doc(&template, "Outer", "Inner cyclic"),
            build_deep_vml_doc(&template, 2, "Inner finite"),
            "original",
        ),
        (
            "finite-orig-cyclic-rev",
            build_deep_vml_doc(&template, 2, "Inner finite"),
            build_cyclic_vml_doc(&template, "Outer", "Inner cyclic"),
            "revised",
        ),
    ];

    for (label, base_doc, rev_doc, expected_side) in cases {
        let before_snapshot = serde_json::to_vec(&base_doc).unwrap();
        let tmp = TempTestDir::new(&format!("wc-6257-cycle-{label}"));
        let rev_path = tmp.path("rev.json");
        std::fs::write(&rev_path, serde_json::to_vec(&rev_doc).unwrap()).unwrap();

        let mut s = Session::new(base_doc.clone());
        let err = s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "showIn": "new" })).unwrap_err();
        assert!(
            matches!(err, CmdError::Compare(CompareError::CyclicStoryGraph { side, .. }) if side == expected_side),
            "{label}: expected CmdError::Compare(CyclicStoryGraph) for {expected_side}, got {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("cyclic") && msg.contains(expected_side), "{label}: unexpected error: {msg}");
        assert_eq!(serde_json::to_vec(&s.doc).unwrap(), before_snapshot, "{label}: session doc must stay untouched on rejection");

        let mut budget = wordcraft_doc::AdoptBudget::default();
        let typed = compare_docs_with_budget_for_test(base_doc, rev_doc, &mut budget).unwrap_err();
        assert!(
            matches!(typed, CompareError::CyclicStoryGraph { side, .. } if side == expected_side),
            "{label}: expected typed CyclicStoryGraph for {expected_side}, got {typed:?}"
        );
    }
}

#[test]
fn compare_budget_exhaustion_fails_closed_with_typed_error_and_leaves_session_untouched() {
    // #6257 closeout: exhausting the story-count or byte adoption budget during compare must
    // surface a typed BudgetExceeded error out of `review.compare`, leave the session document
    // completely untouched, and never silently truncate stories.
    let template = vml_shape_template();

    // 1. Real command path: story-count budget (4097 boxes > MAX_PASTED_BOXES = 4096).
    {
        let base_doc = Document::from_text("Base body");
        let before_snapshot = serde_json::to_vec(&base_doc).unwrap();
        let mut rev_doc = Document::new();
        rev_doc.parts.insert(
            1,
            wordcraft_doc::Part {
                kind: wordcraft_doc::PartKind::TextBox,
                blocks: vec![para_block(Paragraph::with_text("x", CharProps::default()))],
                body: Default::default(),
            },
        );
        let mut p = Paragraph::new();
        for _ in 0..4097 {
            p.insert_object(p.len(), shape_with_story(&template, 1), &CharProps::default()).unwrap();
        }
        rev_doc.body = vec![para_block(p)];

        let tmp = TempTestDir::new("wc-6257-story-budget");
        let rev_path = tmp.path("rev.json");
        std::fs::write(&rev_path, serde_json::to_vec(&rev_doc).unwrap()).unwrap();

        let mut s = Session::new(base_doc);
        let err = s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "showIn": "new" })).unwrap_err();
        assert!(
            matches!(err, CmdError::Compare(CompareError::BudgetExceeded { ref detail }) if detail.contains("story limit")),
            "expected CmdError::Compare(BudgetExceeded) for story limit, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("budget exceeded"), "expected budget exceeded error, got: {msg}");
        assert_eq!(serde_json::to_vec(&s.doc).unwrap(), before_snapshot, "story-budget error must leave session untouched");
    }

    // 2. Real command path: byte budget (34 boxes sharing a 1 MiB story that contains a nested box
    //    forces 34 deep copies > 32 MiB).
    {
        let base_doc = Document::from_text("Base body");
        let before_snapshot = serde_json::to_vec(&base_doc).unwrap();
        let mut rev_doc = Document::new();
        let mut big = Paragraph::with_text(&"x".repeat(1 << 20), CharProps::default());
        big.insert_object(0, shape_with_story(&template, 2), &CharProps::default()).unwrap();
        rev_doc
            .parts
            .insert(1, wordcraft_doc::Part { kind: wordcraft_doc::PartKind::TextBox, blocks: vec![para_block(big)], body: Default::default() });
        rev_doc.parts.insert(
            2,
            wordcraft_doc::Part {
                kind: wordcraft_doc::PartKind::TextBox,
                blocks: vec![para_block(Paragraph::with_text("leaf", CharProps::default()))],
                body: Default::default(),
            },
        );
        let mut p = Paragraph::new();
        for _ in 0..34 {
            p.insert_object(p.len(), shape_with_story(&template, 1), &CharProps::default()).unwrap();
        }
        rev_doc.body = vec![para_block(p)];

        let tmp = TempTestDir::new("wc-6257-byte-budget");
        let rev_path = tmp.path("rev.json");
        std::fs::write(&rev_path, serde_json::to_vec(&rev_doc).unwrap()).unwrap();

        let mut s = Session::new(base_doc);
        let err = s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "showIn": "new" })).unwrap_err();
        assert!(
            matches!(err, CmdError::Compare(CompareError::BudgetExceeded { ref detail }) if detail.contains("byte limit")),
            "expected CmdError::Compare(BudgetExceeded) for byte limit, got: {err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("budget exceeded"), "expected byte budget exceeded error, got: {msg}");
        assert_eq!(serde_json::to_vec(&s.doc).unwrap(), before_snapshot, "byte-budget error must leave session untouched");
    }

    // 3. Direct typed error checks for both story and byte limits.
    let base_doc = Document::from_text("Base");
    let rev_doc = build_deep_vml_doc(&template, 3, "Leaf");
    let mut small_stories = wordcraft_doc::AdoptBudget::new(2, 32 << 20);
    let err = compare_docs_with_budget_for_test(base_doc.clone(), rev_doc.clone(), &mut small_stories).unwrap_err();
    assert!(matches!(err, CompareError::BudgetExceeded { .. }), "expected CompareError::BudgetExceeded, got {err:?}");

    let mut small_bytes = wordcraft_doc::AdoptBudget::new(4096, 1);
    let err = compare_docs_with_budget_for_test(base_doc, rev_doc, &mut small_bytes).unwrap_err();
    assert!(matches!(err, CompareError::BudgetExceeded { .. }), "expected CompareError::BudgetExceeded, got {err:?}");
}

#[test]
fn transactional_root_vml_merge_rolls_back_cleanly_on_inner_abort() {
    // #6257 closeout: if an inner nested VML shape cannot merge in place after outer stories were
    // already allocated, the root transaction rolls back every allocated part and revision and
    // returns `None` so the caller emits atomic whole-shape delete+insert at the root.
    let template = vml_shape_template();
    let mut tpl_wide = template.clone();
    if let InlineObject::Shape { w, .. } = &mut tpl_wide {
        *w += 20.0;
    }
    let mut doc = Document::new();

    // Inner layout [template, tpl_wide] vs [tpl_wide, template] has no common prefix/suffix, so
    // an exhausted LCS budget (0) forces inner pairing to abort AFTER the outer story has already
    // been allocated.
    let inner_a1 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("A old", CharProps::default()))]);
    let inner_a2 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("B old", CharProps::default()))]);
    let mut p_old = Paragraph::new();
    p_old.insert_object(p_old.len(), shape_with_story(&template, inner_a1), &CharProps::default()).unwrap();
    p_old.insert_object(p_old.len(), shape_with_story(&tpl_wide, inner_a2), &CharProps::default()).unwrap();
    let outer_a = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p_old)]);

    let inner_b1 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("A new", CharProps::default()))]);
    let inner_b2 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("B new", CharProps::default()))]);
    let mut p_new = Paragraph::new();
    p_new.insert_object(p_new.len(), shape_with_story(&tpl_wide, inner_b2), &CharProps::default()).unwrap();
    p_new.insert_object(p_new.len(), shape_with_story(&template, inner_b1), &CharProps::default()).unwrap();
    let outer_b = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p_new)]);

    doc.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Insert,
        author: "Test".into(),
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
    });
    doc.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Delete,
        author: "Test".into(),
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
    });

    let parts_before = doc.parts.len();
    let revs_before = doc.revisions.len();
    let mut zero_budget = 0u64;
    let res =
        diff_vml_shape_in_place_for_test(&mut doc, &shape_with_story(&template, outer_a), &shape_with_story(&template, outer_b), &mut zero_budget);
    assert!(res.is_none(), "inner pairing abort must roll back root merge");
    assert_eq!(doc.parts.len(), parts_before, "rolled-back root merge must leak zero parts");
    assert_eq!(doc.revisions.len(), revs_before, "rolled-back root merge must restore revisions");
}

fn shape_with_width_and_story(template: &InlineObject, width: f32, story_id: u32) -> InlineObject {
    let mut o = shape_with_story(template, story_id);
    if let InlineObject::Shape { w, .. } = &mut o {
        *w = width;
    }
    o
}

fn build_root_with_inner_shapes(template: &InlineObject, inner: &[(f32, &str)]) -> Document {
    let mut doc = Document::new();
    let mut outer_para = Paragraph::new();
    for &(width, text) in inner {
        let sid = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(text, CharProps::default()))]);
        outer_para.insert_object(outer_para.len(), shape_with_width_and_story(template, width, sid), &CharProps::default()).unwrap();
    }
    let outer_sid = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(outer_para)]);
    let mut top = Paragraph::new();
    top.insert_object(0, shape_with_story(template, outer_sid), &CharProps::default()).unwrap();
    doc.body = vec![para_block(top)];
    doc
}

fn root_inner_shapes(doc: &Document) -> Vec<(f32, String)> {
    let top_shapes = body_shapes(doc);
    assert_eq!(top_shapes.len(), 1, "resolved doc must have one root shape: {top_shapes:?}");
    assert!(!top_shapes[0].0 && !top_shapes[0].1, "resolved root shape must have no pending revisions: {top_shapes:?}");
    let outer_sid = top_shapes[0].2.expect("outer story");
    let outer_para = doc.parts.get(&outer_sid).expect("outer part").blocks[0].as_para().expect("outer para");
    let mut out = Vec::new();
    for (off, obj) in outer_para.objects_with_offsets() {
        let c = outer_para.props_of_char(off);
        assert!(c.ins.is_none() && c.del.is_none(), "resolved inner shape must have no pending revisions");
        if let InlineObject::Shape { w, story: Some(sid), .. } = obj {
            out.push((*w, doc.plain_text(StoryRef::Part(*sid))));
        }
    }
    out
}

#[test]
fn transactional_root_vml_merge_unwinds_whole_root_when_inner_tail_declines_after_matching_prefix() {
    // #6257 closeout: a matching first inner shell (width 60) must NOT mask an LCS budget decline
    // on the swapped tail ([80, 100] vs [100, 80]). Any inner decline — whether after a preserved
    // common prefix or suffix — must unwind the whole root merge to atomic delete+insert with no
    // leaked merged stories or inner anchors, and exact Accept/Reject endpoints.
    let template = vml_shape_template();

    let layouts: [(&str, [(f32, &str); 3], [(f32, &str); 3]); 2] = [
        (
            "matching-prefix-swapped-tail",
            [(60.0, "Prefix old"), (80.0, "Alpha old"), (100.0, "Beta old")],
            [(60.0, "Prefix new"), (100.0, "Beta new"), (80.0, "Alpha new")],
        ),
        (
            "swapped-head-matching-suffix",
            [(80.0, "Alpha old"), (100.0, "Beta old"), (60.0, "Suffix old")],
            [(100.0, "Beta new"), (80.0, "Alpha new"), (60.0, "Suffix new")],
        ),
    ];

    for (label, orig_inner, rev_inner) in layouts {
        let orig_doc = build_root_with_inner_shapes(&template, &orig_inner);
        let rev_doc = build_root_with_inner_shapes(&template, &rev_inner);
        let expected_orig: Vec<(f32, String)> = orig_inner.iter().map(|&(w, t)| (w, t.to_string())).collect();
        let expected_rev: Vec<(f32, String)> = rev_inner.iter().map(|&(w, t)| (w, t.to_string())).collect();

        // Zero budget and tight budgets that still fall short of the 2x2=4 inner pairing matrix
        // (1+9+3 = 13 leaves 3 cells for inner pairing after outer and inner word_diff).
        for cell_budget in [0u64, 3, 13] {
            let mut adopt_budget = wordcraft_doc::AdoptBudget::default();
            let (compared, changes) =
                compare_docs_with_cell_budget_for_test(orig_doc.clone(), rev_doc.clone(), &mut adopt_budget, cell_budget).unwrap();
            assert!(changes > 0, "{label} (budget {cell_budget}): expected tracked changes");

            // Whole-root atomic replacement: deleted original root + inserted revised root.
            let top_shapes = body_shapes(&compared);
            assert_eq!(top_shapes.len(), 2, "{label} (budget {cell_budget}): root must replace atomically, not merge: {top_shapes:?}");
            assert!(top_shapes[0].0 && !top_shapes[0].1, "{label} (budget {cell_budget}): first root must be deleted original");
            assert!(!top_shapes[1].0 && top_shapes[1].1, "{label} (budget {cell_budget}): second root must be inserted revised");

            // No leaked merged outer or inner stories beyond original + adopted revised stories.
            assert_eq!(
                compared.parts.len(),
                orig_doc.parts.len() + rev_doc.parts.len(),
                "{label} (budget {cell_budget}): rolled-back root merge must leak zero merged stories"
            );

            // Both root stories still point straight at clean original/revised inner shapes with no
            // inner revision anchors emitted inside either outer story.
            for &(_, _, sid, _) in &top_shapes {
                let outer_para = compared.parts.get(&sid.unwrap()).unwrap().blocks[0].as_para().unwrap();
                assert_eq!(outer_para.objects.len(), 3, "{label} (budget {cell_budget}): outer story must keep original 3 inner anchors");
                for (off, _) in outer_para.objects_with_offsets() {
                    let c = outer_para.props_of_char(off);
                    assert!(c.ins.is_none() && c.del.is_none(), "{label} (budget {cell_budget}): outer story must not carry inner diff anchors");
                }
            }

            // Accept All == revised, Reject All == original.
            let marked_bytes = serde_json::to_vec(&compared).unwrap();
            for (cmd, want) in [("review.acceptAll", &expected_rev), ("review.rejectAll", &expected_orig)] {
                let mut resolved = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
                resolved.run(cmd, &json!({})).unwrap();
                assert_eq!(&root_inner_shapes(&resolved.doc), want, "{label} (budget {cell_budget}) {cmd}: exact endpoints required");
            }
        }

        // Positive control: with sufficient budget, the same document merges in place cleanly and
        // preserves exact Accept/Reject endpoints.
        let mut adopt_budget = wordcraft_doc::AdoptBudget::default();
        let (merged, changes) = compare_docs_with_cell_budget_for_test(orig_doc, rev_doc, &mut adopt_budget, 100).unwrap();
        assert!(changes > 0, "{label} (sufficient budget): expected tracked changes");
        let top_shapes = body_shapes(&merged);
        assert_eq!(top_shapes.len(), 1, "{label} (sufficient budget): expected in-place root merge: {top_shapes:?}");
        assert!(!top_shapes[0].0 && !top_shapes[0].1, "{label} (sufficient budget): root anchor must stay unmarked");
        let marked_bytes = serde_json::to_vec(&merged).unwrap();
        for (cmd, want) in [("review.acceptAll", &expected_rev), ("review.rejectAll", &expected_orig)] {
            let mut resolved = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            assert_eq!(&root_inner_shapes(&resolved.doc), want, "{label} (sufficient budget) {cmd}: exact endpoints required");
        }
    }
}

#[test]
fn compare_shared_story_dag_does_not_exponentially_blow_up() {
    // A 24-level acyclic diamond DAG (each non-leaf story references the next story twice: 2^23
    // paths) must key and compare in linear time via memoization, both against a small revised
    // document and against an identical 24-level diamond DAG.
    let template = vml_shape_template();
    let build_diamond_dag = |leaf_text: &str| -> Document {
        let mut d = Document::new();
        let mut next_id = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(leaf_text, CharProps::default()))]);
        for _ in 0..23 {
            let mut p = Paragraph::new();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            next_id = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p)]);
        }
        let mut root_p = Paragraph::new();
        root_p.insert_object(0, shape_with_story(&template, next_id), &CharProps::default()).unwrap();
        d.body = vec![para_block(root_p)];
        d
    };

    let orig_dag = build_diamond_dag("Leaf");
    let mut rev_small = Document::new();
    let small_id = rev_small.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Small", CharProps::default()))]);
    let mut rev_p = Paragraph::new();
    rev_p.insert_object(0, shape_with_story(&template, small_id), &CharProps::default()).unwrap();
    rev_small.body = vec![para_block(rev_p)];

    let mut budget = wordcraft_doc::AdoptBudget::default();
    let (_, changes) = compare_docs_with_budget_for_test(orig_dag.clone(), rev_small, &mut budget).unwrap();
    assert!(changes > 0, "DAG original vs different small revised doc must report changes");

    // Directly test memoized subtree equality (`part_key_eq`) on two 24-level diamond DAGs (2^23
    // paths each) with completely distinct story IDs in one `parts` map, both matching and
    // differing only at the leaf.
    let mut combined = Document::new();
    let add_diamond = |doc: &mut Document, levels: usize, leaf: &str| -> Paragraph {
        let mut next_id = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(leaf, CharProps::default()))]);
        for _ in 0..levels {
            let mut p = Paragraph::new();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            next_id = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p)]);
        }
        let mut root_p = Paragraph::new();
        root_p.insert_object(0, shape_with_story(&template, next_id), &CharProps::default()).unwrap();
        root_p
    };
    let dag_a = add_diamond(&mut combined, 23, "Leaf");
    let dag_b = add_diamond(&mut combined, 23, "Leaf");
    let dag_diff = add_diamond(&mut combined, 23, "Other");
    assert!(
        crate::cmd::tools::compare::same_objects_for_test(&combined.parts, true, &dag_a, &dag_b),
        "identical 24-level DAGs with distinct IDs must compare equal"
    );
    assert!(
        !crate::cmd::tools::compare::same_objects_for_test(&combined.parts, true, &dag_a, &dag_diff),
        "24-level DAGs differing at leaf must compare unequal"
    );

    // End-to-end compare of two identical 10-level DAGs (fits within AdoptBudget::default()).
    let build_depth_dag = |depth: usize, leaf: &str| -> Document {
        let mut d = Document::new();
        let mut next_id = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(leaf, CharProps::default()))]);
        for _ in 0..depth {
            let mut p = Paragraph::new();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            p.insert_object(p.len(), shape_with_story(&template, next_id), &CharProps::default()).unwrap();
            next_id = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p)]);
        }
        let mut root_p = Paragraph::new();
        root_p.insert_object(0, shape_with_story(&template, next_id), &CharProps::default()).unwrap();
        d.body = vec![para_block(root_p)];
        d
    };
    let mut eq_budget = wordcraft_doc::AdoptBudget::default();
    let (_, eq_changes) = compare_docs_with_budget_for_test(build_depth_dag(10, "Leaf"), build_depth_dag(10, "Leaf"), &mut eq_budget).unwrap();
    assert_eq!(eq_changes, 0, "identical DAGs must compare equal with 0 changes");
}

#[test]
fn compare_group_detects_story_moved_between_child_slots() {
    // Moving a textbox story from child 0 to child 1 inside an otherwise identical group must NOT
    // compare equal in `same_objects`; Compare must record the change and Reject All must restore
    // the story onto child 0 while Accept All keeps it on child 1.
    let make_group_doc = |story_on_second: bool| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Moved", CharProps::default()))]);
        let make_child = |x: f32, story: Option<u32>| wordcraft_doc::para::GroupChild {
            x,
            y: 0.0,
            obj: InlineObject::Shape {
                kind: wordcraft_doc::para::ShapeKind::Rectangle,
                w: 50.0,
                h: 30.0,
                fill: None,
                stroke: None,
                stroke_width: 0.75,
                freeform: None,
                effects: Default::default(),
                story,
                float: Default::default(),
                extra: Default::default(),
            },
        };
        let group = InlineObject::Group {
            w: 120.0,
            h: 30.0,
            ch_w: 120.0,
            ch_h: 30.0,
            children: vec![
                make_child(0.0, if story_on_second { None } else { Some(sid) }),
                make_child(60.0, if story_on_second { Some(sid) } else { None }),
            ],
            float: Default::default(),
            canvas: None,
        };
        let mut p = Paragraph::new();
        p.insert_object(0, group, &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let orig = make_group_doc(false);
    let rev = make_group_doc(true);
    let mut budget = wordcraft_doc::AdoptBudget::default();
    let (compared, changes) = compare_docs_with_budget_for_test(orig, rev, &mut budget).unwrap();
    assert!(changes > 0, "moving a textbox story between group child slots must be detected as a change");

    let child_texts = |d: &Document| -> Vec<Option<String>> {
        let p = d.body[0].as_para().unwrap();
        assert_eq!(p.objects.len(), 1, "resolved doc should have one group: {:?}", p.objects);
        let InlineObject::Group { children, .. } = &p.objects[0] else { panic!("expected group") };
        children.iter().map(|c| c.obj.text_box().map(|id| d.plain_text(StoryRef::Part(id)))).collect()
    };

    let marked_bytes = serde_json::to_vec(&compared).unwrap();
    let mut rejected = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(child_texts(&rejected.doc), vec![Some("Moved".into()), None], "Reject All must restore story on child 0");

    let mut accepted = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(child_texts(&accepted.doc), vec![None, Some("Moved".into())], "Accept All must keep story on child 1");
}

#[test]
fn compare_vml_textbox_formatting_only_change_tracked_and_rejectable() {
    // Making "Status" bold inside a VML textbox with no text or shell edit must be detected and
    // tracked in place when `formatting: true`, so Reject All restores unbold formatting, while
    // `formatting: false` keeps ignoring the formatting-only edit.
    let template = vml_shape_template();
    let make_doc = |bold: Option<bool>| -> Document {
        let mut d = Document::new();
        let props = CharProps { bold, ..Default::default() };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Status", props))]);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let dir = TempTestDir::new("wc-6257-vml-fmt-only");
    let orig_path = dir.path("orig.docx");
    let rev_path = dir.path("rev.docx");
    crate::io::save_path(&orig_path, &make_doc(None)).unwrap();
    crate::io::save_path(&rev_path, &make_doc(Some(true))).unwrap();

    // With formatting: true — tracked in place inside the VML textbox, exact Accept/Reject endpoints.
    let mut s_fmt = Session::new(crate::io::open_path(&orig_path).unwrap());
    let res = s_fmt.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "formatting": true })).unwrap();
    assert!(res["changes"].as_u64().unwrap() > 0, "bold-only edit inside VML textbox must record a change: {res}");
    let top_shapes = body_shapes(&s_fmt.doc);
    assert_eq!(top_shapes.len(), 1, "formatting-only edit inside VML textbox should merge in place: {top_shapes:?}");
    assert!(!top_shapes[0].0 && !top_shapes[0].1, "root VML shape must stay unmarked");

    let status_bold = |d: &Document| -> Option<bool> {
        let sid = body_shapes(d)[0].2.expect("textbox story");
        let p = d.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(p.plain_text(), "Status");
        p.props_of_char(0).bold
    };

    let marked_bytes = serde_json::to_vec(&s_fmt.doc).unwrap();
    let mut accepted = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
    accepted.run("review.acceptAll", &json!({})).unwrap();
    assert_eq!(status_bold(&accepted.doc), Some(true), "Accept All must keep Status bold");

    let mut rejected = Session::new(serde_json::from_slice(&marked_bytes).unwrap());
    rejected.run("review.rejectAll", &json!({})).unwrap();
    assert_ne!(status_bold(&rejected.doc), Some(true), "Reject All must restore Status to unbold");

    // With formatting: false — formatting-only change stays ignored.
    let mut s_no_fmt = Session::new(crate::io::open_path(&orig_path).unwrap());
    let res_no_fmt = s_no_fmt.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "formatting": false })).unwrap();
    assert_eq!(res_no_fmt["changes"].as_u64().unwrap(), 0, "formatting: false must ignore bold-only textbox edit: {res_no_fmt}");
}

#[test]
fn aborted_root_vml_merge_keeps_evaluated_cells_charged() {
    // Cells already evaluated before a root VML merge aborts must stay charged against the
    // per-compare cell budget rather than being refunded on rollback.
    let template = vml_shape_template();
    let mut tpl_wide = template.clone();
    if let InlineObject::Shape { w, .. } = &mut tpl_wide {
        *w = 120.0;
    }

    let mut doc = Document::new();
    let inner_a1 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("A old", CharProps::default()))]);
    let inner_a2 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("B old", CharProps::default()))]);
    let mut p_old = Paragraph::new();
    p_old.insert_object(p_old.len(), shape_with_story(&template, inner_a1), &CharProps::default()).unwrap();
    p_old.insert_object(p_old.len(), shape_with_story(&tpl_wide, inner_a2), &CharProps::default()).unwrap();
    let outer_a = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p_old)]);

    let inner_b1 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("A new", CharProps::default()))]);
    let inner_b2 = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("B new", CharProps::default()))]);
    let mut p_new = Paragraph::new();
    p_new.insert_object(p_new.len(), shape_with_story(&tpl_wide, inner_b2), &CharProps::default()).unwrap();
    p_new.insert_object(p_new.len(), shape_with_story(&template, inner_b1), &CharProps::default()).unwrap();
    let outer_b = doc.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p_new)]);

    doc.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Insert,
        author: "Test".into(),
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
    });
    doc.revisions.push(wordcraft_doc::Revision {
        kind: RevisionKind::Delete,
        author: "Test".into(),
        date: "2026-01-01T00:00:00Z".into(),
        move_name: None,
    });

    // 5 cells allows the inner word_diff (2x2 = 4 cells) to run, leaving 1 cell < 4 for the inner
    // pairing LCS so the root aborts after spending 4 cells.
    let mut budget = 5u64;
    let parts_before = doc.parts.len();
    let res = diff_vml_shape_in_place_for_test(&mut doc, &shape_with_story(&template, outer_a), &shape_with_story(&template, outer_b), &mut budget);
    assert!(res.is_none(), "expected root merge abort");
    assert_eq!(doc.parts.len(), parts_before, "parts must still roll back");
    assert!(budget < 5, "evaluated cells must remain charged after rollback (budget={budget})");
}

#[test]
fn nested_text_diff_budget_decline_aborts_root_vml_merge() {
    // With 1 cell at compare entry, the outer token LCS spends that 1 cell; the single matching
    // VML shell pairs via prefix with 0 cells; then the inner text diff ("old" -> "new") declines
    // its LCS window with 0 cells left and must abort the root merge to atomic delete+insert.
    let template = vml_shape_template();
    let make_doc = |text: &str| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(text, CharProps::default()))]);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let orig = make_doc("old");
    let rev = make_doc("new");
    let mut adopt_budget = wordcraft_doc::AdoptBudget::default();
    let (compared, changes) = compare_docs_with_cell_budget_for_test(orig.clone(), rev.clone(), &mut adopt_budget, 1).unwrap();
    assert!(changes > 0);
    let top = body_shapes(&compared);
    assert_eq!(top.len(), 2, "declined inner text LCS must unwind root merge to atomic delete+insert: {top:?}");
    assert!(top[0].0 && !top[0].1);
    assert!(!top[1].0 && top[1].1);
    assert_eq!(compared.parts.len(), orig.parts.len() + rev.parts.len(), "aborted root merge must leak zero parts");

    // Positive control: with 3 cells (1 outer token + 1 inner block + 1 inner token), merges in place.
    let mut adopt_budget_ok = wordcraft_doc::AdoptBudget::default();
    let (merged, merged_changes) = compare_docs_with_cell_budget_for_test(orig, rev, &mut adopt_budget_ok, 3).unwrap();
    assert!(merged_changes > 0);
    let merged_top = body_shapes(&merged);
    assert_eq!(merged_top.len(), 1, "sufficient cell budget must merge in place: {merged_top:?}");
    assert!(!merged_top[0].0 && !merged_top[0].1);
}
