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

fn vml_textbox_content(content: &str) -> Vec<u8> {
    build_vml_docx(&format!(
        r#"<w:p><w:r><w:pict><v:rect id="Rect1" style="width:200pt;height:40pt" filled="f" stroked="t"><v:textbox><w:txbxContent>{content}</w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#
    ))
}

#[test]
fn vml_textbox_compare_keeps_a_pending_run_insertion_rejectable() {
    let base = vml_textbox_content(
        r#"<w:p><w:ins w:id="17" w:author="Fixture"><w:r><w:t>X</w:t></w:r></w:ins><w:r><w:t xml:space="preserve"> stays</w:t></w:r></w:p><w:p><w:r><w:t>old</w:t></w:r></w:p>"#,
    );
    let revised = vml_textbox_content(r#"<w:p><w:r><w:t>X stays</w:t></w:r></w:p><w:p><w:r><w:t>new</w:t></w:r></w:p>"#);
    let (mut s, _, _) = compare_baseline(&base, &revised, "textbox-pending-run");
    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 1, "the textbox should be merged in place");
    let story = shapes[0].2.unwrap();
    assert_eq!(shape_story_runs(&s.doc, story), [("X".into(), true, false), (" stays".into(), false, false)]);
    s.run("review.rejectAll", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Part(story)), " stays\nold");

    let revised = vml_textbox_content(r#"<w:p><w:r><w:t>X changes</w:t></w:r></w:p><w:p><w:r><w:t>old</w:t></w:r></w:p>"#);
    let (mut s, _, _) = compare_baseline(&base, &revised, "textbox-edited-pending-run");
    s.run("review.rejectAll", &json!({})).unwrap();
    let shapes = body_shapes(&s.doc);
    assert_eq!(shapes.len(), 1);
    assert_eq!(s.doc.plain_text(StoryRef::Part(shapes[0].2.unwrap())), " stays\nold");
}

#[test]
fn vml_textbox_compare_tracks_links_on_matched_text_with_suffix_edits() {
    let linked = |target, suffix| {
        vml_textbox_content(&format!(
            r#"<w:p><w:hyperlink w:anchor="{target}"><w:r><w:t xml:space="preserve">Status </w:t></w:r></w:hyperlink><w:hyperlink w:anchor="{target}"><w:r><w:t>{suffix}</w:t></w:r></w:hyperlink></w:p>"#
        ))
    };
    let (s, bytes, _) = compare_baseline(&linked("old", "pending"), &linked("new", "approved"), "textbox-matched-link");
    assert_textbox_link_endpoints(&s.doc, &bytes, "pending", "approved");
}

#[test]
fn vml_textbox_compare_tracks_link_only_changes() {
    let linked = |target| {
        vml_textbox_content(&format!(
            r#"<w:p><w:hyperlink w:anchor="{target}"><w:r><w:t xml:space="preserve">Status </w:t></w:r></w:hyperlink></w:p>"#
        ))
    };
    let (s, bytes, _) = compare_baseline(&linked("old"), &linked("new"), "textbox-link-only");
    assert_textbox_link_endpoints(&s.doc, &bytes, "", "");
}

fn assert_textbox_link_endpoints(doc: &Document, bytes: &[u8], old_suffix: &str, new_suffix: &str) {
    let shapes = body_shapes(doc);
    assert_eq!(shapes.len(), 1);
    assert!(!shapes[0].0 && !shapes[0].1, "textbox must be merged in place");
    let p = doc.parts[&shapes[0].2.unwrap()].blocks[0].as_para().unwrap();
    assert!(p.props_of_char(0).fmt_change.is_some(), "matched text must carry a property revision");

    for doc in [doc.clone(), wordcraft_docx::read(bytes).unwrap()] {
        for (cmd, suffix, target) in [("review.rejectAll", old_suffix, "#old"), ("review.acceptAll", new_suffix, "#new")] {
            let mut resolved = Session::new(doc.clone());
            resolved.run(cmd, &json!({})).unwrap();
            let shapes = body_shapes(&resolved.doc);
            assert_eq!(shapes.len(), 1);
            let p = resolved.doc.parts[&shapes[0].2.unwrap()].blocks[0].as_para().unwrap();
            assert_eq!(p.text, format!("Status {suffix}"), "{cmd}");
            assert!(p.run_ranges().all(|(_, props)| props.link.as_deref() == Some(target)), "{cmd}: {p:?}");
        }
    }
}

#[test]
fn vml_textbox_key_ignores_normalized_length_changes_in_links() {
    let dir = TempTestDir::new("textbox-normalized-link-length");
    let path = dir.path("revised.docx");
    for (a, b, case, whitespace) in [("A B", "A  B", true, false), ("ẞ", "ß", false, true)] {
        for (old, new) in [(a, b), (b, a)] {
            for (old_host, new_host) in [("", ""), ("Alpha ", "Beta ")] {
                let linked = |text| format!(r#"<w:hyperlink w:anchor="target"><w:r><w:t xml:space="preserve">{text}</w:t></w:r></w:hyperlink>"#);
                let base = vml_textbox_with_host(old_host, &linked(old));
                std::fs::write(&path, vml_textbox_with_host(new_host, &linked(new))).unwrap();
                for formatting in [false, true] {
                    let mut s = Session::new(wordcraft_docx::read(&base).unwrap());
                    let result = s
                        .run(
                            "review.compare",
                            &json!({
                                "path": path, "whiteSpace": whitespace, "caseChanges": case, "formatting": formatting, "level": "word"
                            }),
                        )
                        .unwrap();
                    assert_eq!(
                        result["changes"],
                        json!(usize::from(old_host != new_host)),
                        "{old:?} -> {new:?}, {old_host:?}, formatting={formatting}: {result}"
                    );
                    let shapes = body_shapes(&s.doc);
                    assert_eq!(shapes.len(), 1);
                    assert!(!shapes[0].0 && !shapes[0].1);
                    let p = s.doc.parts[&shapes[0].2.unwrap()].blocks[0].as_para().unwrap();
                    assert!(p.run_ranges().all(|(_, props)| props.link.as_deref() == Some("#target")
                        && props.ins.is_none()
                        && props.del.is_none()
                        && props.fmt_change.is_none()));
                }
            }
        }
    }
}

#[test]
fn vml_textbox_key_tracks_link_moves_in_normalized_text() {
    let dir = TempTestDir::new("textbox-normalized-link-move");
    let path = dir.path("revised.docx");
    let on_b = r#"<w:r><w:t xml:space="preserve">A  </w:t></w:r><w:hyperlink w:anchor="target"><w:r><w:t>B</w:t></w:r></w:hyperlink><w:r><w:t>C</w:t></w:r>"#;
    let on_c = r#"<w:r><w:t>A B</w:t></w:r><w:hyperlink w:anchor="target"><w:r><w:t>C</w:t></w:r></w:hyperlink>"#;
    for (old, new, old_link, new_link) in [(on_b, on_c, "B", "C"), (on_c, on_b, "C", "B")] {
        for (old_host, new_host) in [("", ""), ("Alpha ", "Beta ")] {
            let base = vml_textbox_with_host(old_host, old);
            std::fs::write(&path, vml_textbox_with_host(new_host, new)).unwrap();
            for formatting in [false, true] {
                let mut s = Session::new(wordcraft_docx::read(&base).unwrap());
                let result = s
                    .run(
                        "review.compare",
                        &json!({
                            "path": path, "whiteSpace": false, "formatting": formatting, "level": "word"
                        }),
                    )
                    .unwrap();
                assert!(result["changes"].as_u64().unwrap() > 0, "{old_link} -> {new_link}, {old_host:?}, formatting={formatting}: {result}");
                let shapes = body_shapes(&s.doc);
                assert_eq!(shapes.len(), 1);
                assert!(!shapes[0].0 && !shapes[0].1);
                let reopened = wordcraft_docx::read(&wordcraft_docx::write(&s.doc).unwrap()).unwrap();
                for doc in [s.doc, reopened] {
                    for (cmd, want) in [("review.rejectAll", old_link), ("review.acceptAll", new_link)] {
                        let mut resolved = Session::new(doc.clone());
                        resolved.run(cmd, &json!({})).unwrap();
                        let shapes = body_shapes(&resolved.doc);
                        assert_eq!(shapes.len(), 1);
                        let p = resolved.doc.parts[&shapes[0].2.unwrap()].blocks[0].as_para().unwrap();
                        let linked: Vec<_> = p.run_ranges().filter_map(|(range, props)| Some((&p.text[range], props.link.as_deref()?))).collect();
                        assert_eq!(linked, [(want, "#target")], "{old_link} -> {new_link}, {old_host:?}, formatting={formatting}, {cmd}");
                    }
                }
            }
        }
    }
}

#[test]
fn vml_textbox_key_distinguishes_targets_inside_collapsed_whitespace() {
    let dir = TempTestDir::new("textbox-mixed-whitespace-links");
    let path = dir.path("revised.docx");
    let make_doc = |first, second| {
        vml_textbox_with_host(
            "",
            &format!(
                r#"<w:r><w:t>A</w:t></w:r><w:hyperlink w:anchor="{first}"><w:r><w:t xml:space="preserve"> </w:t></w:r></w:hyperlink><w:hyperlink w:anchor="{second}"><w:r><w:t xml:space="preserve"> </w:t></w:r></w:hyperlink><w:r><w:t>B</w:t></w:r>"#
            ),
        )
    };
    std::fs::write(&path, make_doc("second", "first")).unwrap();
    let mut s = Session::new(wordcraft_docx::read(&make_doc("first", "second")).unwrap());
    let result = s.run("review.compare", &json!({"path": path, "whiteSpace": false, "formatting": false})).unwrap();
    assert!(result["changes"].as_u64().unwrap() > 0, "{result}");
    for (cmd, first, second) in [("review.rejectAll", "#first", "#second"), ("review.acceptAll", "#second", "#first")] {
        let mut resolved = Session::new(s.doc.clone());
        resolved.run(cmd, &json!({})).unwrap();
        let shapes = body_shapes(&resolved.doc);
        assert_eq!(shapes.len(), 1);
        let p = resolved.doc.parts[&shapes[0].2.unwrap()].blocks[0].as_para().unwrap();
        assert_eq!(p.text, "A  B");
        assert_eq!(p.props_of_char(1).link.as_deref(), Some(first), "{cmd}");
        assert_eq!(p.props_of_char(2).link.as_deref(), Some(second), "{cmd}");
    }
}

// Handwritten test markup, packaged with the shared VML test helper.
fn vml_textbox_with_host(host: &str, runs: &str) -> Vec<u8> {
    build_vml_docx(&format!(
        r#"<w:p><w:r><w:t xml:space="preserve">{host}</w:t></w:r><w:r><w:pict><v:rect id="Rect1" style="width:200pt;height:40pt" filled="f" stroked="t"><v:textbox><w:txbxContent><w:p>{runs}</w:p></w:txbxContent></v:textbox></v:rect></w:pict></w:r></w:p>"#
    ))
}

#[test]
fn compare_section_split_requires_a_follower_that_survives_rejection() {
    let dir = TempTestDir::new("compare-section-pending-follower");
    let revised_path = dir.path("revised.docx");
    let pending = r#"<w:p><w:pPr><w:rPr><w:ins w:id="17" w:author="Fixture"/></w:rPr></w:pPr><w:ins w:id="17" w:author="Fixture"><w:r><w:t>B</w:t></w:r></w:ins></w:p>"#;
    let clean = r#"<w:p><w:r><w:t>B</w:t></w:r></w:p>"#;
    for revised_text in ["A", "Edited"] {
        std::fs::write(
            &revised_path,
            build_vml_docx(&format!(
                r#"<w:p><w:pPr><w:sectPr><w:type w:val="nextPage"/></w:sectPr></w:pPr><w:r><w:t>{revised_text}</w:t></w:r></w:p>"#
            )),
        )
        .unwrap();
        for (follower, is_pending) in [(pending, true), (clean, false)] {
            let base = build_vml_docx(&format!(r#"<w:p><w:r><w:t>A</w:t></w:r></w:p>{follower}"#));
            let mut s = Session::new(wordcraft_docx::read(&base).unwrap());
            let result = s.run("review.compare", &json!({"path": revised_path, "level": "word"})).unwrap();
            assert_eq!(result["notHonoured"].as_array().unwrap().iter().any(|v| v == "sections"), is_pending);
            s.run("review.rejectAll", &json!({})).unwrap();
            assert_eq!(s.doc.plain_text(StoryRef::Body), if is_pending { "A" } else { "A\nB" });
            assert!(s.doc.body.iter().all(|b| b.as_para().unwrap().section.is_none()));
        }
    }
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

    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Test", "2026-01-01T00:00:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Test", "2026-01-01T00:00:00Z"));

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

    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Insert, "Test", "2026-01-01T00:00:00Z"));
    doc.revisions.push(wordcraft_doc::Revision::new(RevisionKind::Delete, "Test", "2026-01-01T00:00:00Z"));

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

#[test]
fn vml_textbox_edit_preserves_host_paragraph_section_break() {
    // Thread 4732513785: a bold-only edit inside a VML textbox sends the host paragraph through
    // `word_diff`; if that paragraph ends a section, the rebuilt paragraph must preserve its
    // section break and properties across both Accept All and Reject All.
    let template = vml_shape_template();
    let mut sect = wordcraft_doc::section::SectionProps { landscape: true, ..Default::default() };
    sect.columns.count = 2;
    let make_doc = |bold: Option<bool>, section: &wordcraft_doc::section::SectionProps| -> Document {
        let mut d = Document::new();
        let props = CharProps { bold, ..Default::default() };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Status", props))]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        host.section = Some(Box::new(section.clone()));
        d.body = vec![para_block(host), para_block(Paragraph::with_text("Section two.", CharProps::default()))];
        d
    };

    let dir = TempTestDir::new("wc-6257-host-section");
    let orig_path = dir.path("orig.docx");
    let rev_path = dir.path("rev.docx");
    crate::io::save_path(&orig_path, &make_doc(None, &sect)).unwrap();
    crate::io::save_path(&rev_path, &make_doc(Some(true), &sect)).unwrap();

    let expected_orig_sect = crate::io::open_path(&orig_path).unwrap().body[0].as_para().unwrap().section.clone().expect("orig section");
    let expected_rev_sect = crate::io::open_path(&rev_path).unwrap().body[0].as_para().unwrap().section.clone().expect("rev section");
    assert_eq!(expected_orig_sect, expected_rev_sect);

    let mut s = Session::new(crate::io::open_path(&orig_path).unwrap());
    let res = s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "formatting": true })).unwrap();
    assert!(res["changes"].as_u64().unwrap() > 0, "bold-only edit inside textbox must record a change: {res}");
    assert_eq!(body_shapes(&s.doc).len(), 1, "host textbox edit should stay in place");
    assert_eq!(
        s.doc.body[0].as_para().unwrap().section.as_ref(),
        Some(&expected_orig_sect),
        "rebuilt host paragraph must preserve its section break",
    );

    let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
    for (cmd, want_bold) in [("review.acceptAll", Some(true)), ("review.rejectAll", None)] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let host = reopened.doc.body[0].as_para().unwrap();
        assert_eq!(host.section.as_ref(), Some(&expected_orig_sect), "{cmd}: section break must survive");
        assert_eq!(reopened.doc.sections().len(), 2, "{cmd}: document must still have two sections");
        assert_eq!(reopened.doc.body[1].as_para().unwrap().plain_text(), "Section two.", "{cmd}");
        let sid = body_shapes(&reopened.doc)[0].2.expect("textbox story");
        let tb_para = reopened.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(tb_para.plain_text(), "Status", "{cmd}");
        assert_eq!(tb_para.props_of_char(0).bold, want_bold, "{cmd}: textbox bold mismatch");
    }

    // Companion: when section formatting ALSO changes alongside the textbox edit, Accept All keeps
    // the revised section formatting and Reject All restores the original section formatting.
    let mut rev_sect = sect.clone();
    rev_sect.landscape = false;
    rev_sect.columns.count = 3;
    let rev_sect_path = dir.path("rev-sect.docx");
    crate::io::save_path(&rev_sect_path, &make_doc(Some(true), &rev_sect)).unwrap();

    let mut s2 = Session::new(crate::io::open_path(&orig_path).unwrap());
    let res2 = s2.run("review.compare", &json!({ "path": rev_sect_path.to_string_lossy(), "formatting": true })).unwrap();
    assert!(res2["changes"].as_u64().unwrap() > 0);
    let out_bytes2 = wordcraft_docx::write(&s2.doc).unwrap();
    for (cmd, want_landscape, want_cols, want_bold) in [("review.acceptAll", false, 3, Some(true)), ("review.rejectAll", true, 2, None)] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes2).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let sec = reopened.doc.body[0].as_para().unwrap().section.as_deref().expect("section must survive");
        assert_eq!(sec.landscape, want_landscape, "{cmd}: landscape mismatch");
        assert_eq!(sec.columns.count, want_cols, "{cmd}: columns mismatch");
        let sid = body_shapes(&reopened.doc)[0].2.expect("textbox story");
        let tb_para = reopened.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(tb_para.props_of_char(0).bold, want_bold, "{cmd}: textbox bold mismatch");
    }
}

#[test]
fn vml_textbox_table_span_and_vmerge_edits_replace_root_shape_with_exact_endpoints() {
    // Thread 4732513791: horizontal span and vertical merge edits in a table inside a VML textbox
    // must stay in the structural comparison key (even with `formatting: false`) and abort in-place
    // merge to atomic root shape replacement so Accept All and Reject All recover exact boundaries.
    let template = vml_shape_template();

    let make_span_doc = |spans: [u32; 2]| -> Document {
        let mut d = Document::new();
        let make_cell = |text: &str, span: u32| wordcraft_doc::table::Cell {
            props: wordcraft_doc::props::CellProps { span, ..Default::default() },
            blocks: vec![para_block(Paragraph::with_text(text, CharProps::default()))],
            controls: Default::default(),
        };
        let table = wordcraft_doc::table::Table {
            grid: vec![100.0, 100.0, 100.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![make_cell("A", spans[0]), make_cell("B", spans[1])], ..Default::default() }],
            ..Default::default()
        };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let make_vmerge_doc = |vmerges: [wordcraft_doc::props::VMerge; 2]| -> Document {
        let mut d = Document::new();
        let make_row = |text: &str, vmerge: wordcraft_doc::props::VMerge| wordcraft_doc::table::Row {
            cells: vec![wordcraft_doc::table::Cell {
                props: wordcraft_doc::props::CellProps { span: 1, vmerge, ..Default::default() },
                blocks: vec![para_block(Paragraph::with_text(text, CharProps::default()))],
                controls: Default::default(),
            }],
            ..Default::default()
        };
        let table = wordcraft_doc::table::Table {
            grid: vec![120.0],
            rows: vec![make_row("Top", vmerges[0]), make_row("", vmerges[1])],
            ..Default::default()
        };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let dir = TempTestDir::new("wc-6257-textbox-table-layout");

    // 1. Horizontal spans [1, 2] -> [2, 1] on the same 3-column grid.
    let span_orig_path = dir.path("span-orig.docx");
    let span_rev_path = dir.path("span-rev.docx");
    crate::io::save_path(&span_orig_path, &make_span_doc([1, 2])).unwrap();
    crate::io::save_path(&span_rev_path, &make_span_doc([2, 1])).unwrap();

    for fmt in [true, false] {
        let mut s = Session::new(crate::io::open_path(&span_orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": span_rev_path.to_string_lossy(), "formatting": fmt })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "formatting={fmt}: span edit [1,2]->[2,1] must be detected: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 2, "formatting={fmt}: incompatible table span layout must replace root shape: {shapes:?}");
        assert!(shapes[0].0 && !shapes[0].1 && !shapes[1].0 && shapes[1].1, "formatting={fmt}: expected Del+Ins: {shapes:?}");

        let marked = serde_json::to_vec(&s.doc).unwrap();
        for (cmd, want_spans) in [("review.acceptAll", vec![2usize, 1]), ("review.rejectAll", vec![1usize, 2])] {
            let mut resolved = Session::new(serde_json::from_slice(&marked).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let resolved_shapes = body_shapes(&resolved.doc);
            assert_eq!(resolved_shapes.len(), 1, "formatting={fmt} {cmd}: {resolved_shapes:?}");
            let sid = resolved_shapes[0].2.unwrap();
            let Block::Table(t) = &*resolved.doc.parts.get(&sid).unwrap().blocks[0] else { panic!("expected table") };
            let got_spans: Vec<usize> = t.rows[0].cells.iter().map(|c| c.span()).collect();
            assert_eq!(got_spans, want_spans, "formatting={fmt} {cmd}: cell spans mismatch");
        }
    }

    // 2. Vertical merge [None, None] -> [Restart, Continue].
    let vm_orig_path = dir.path("vmerge-orig.docx");
    let vm_rev_path = dir.path("vmerge-rev.docx");
    crate::io::save_path(&vm_orig_path, &make_vmerge_doc([wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None])).unwrap();
    crate::io::save_path(&vm_rev_path, &make_vmerge_doc([wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue])).unwrap();

    for fmt in [true, false] {
        let mut s = Session::new(crate::io::open_path(&vm_orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": vm_rev_path.to_string_lossy(), "formatting": fmt })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "formatting={fmt}: vmerge edit must be detected: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 2, "formatting={fmt}: incompatible vmerge layout must replace root shape: {shapes:?}");
        assert!(shapes[0].0 && !shapes[0].1 && !shapes[1].0 && shapes[1].1, "formatting={fmt}: expected Del+Ins: {shapes:?}");

        let marked = serde_json::to_vec(&s.doc).unwrap();
        for (cmd, want_vmerges) in [
            ("review.acceptAll", vec![wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue]),
            ("review.rejectAll", vec![wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None]),
        ] {
            let mut resolved = Session::new(serde_json::from_slice(&marked).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let resolved_shapes = body_shapes(&resolved.doc);
            assert_eq!(resolved_shapes.len(), 1, "formatting={fmt} {cmd}: {resolved_shapes:?}");
            let sid = resolved_shapes[0].2.unwrap();
            let Block::Table(t) = &*resolved.doc.parts.get(&sid).unwrap().blocks[0] else { panic!("expected table") };
            let got_vmerges: Vec<_> = t.rows.iter().map(|r| r.cells[0].props.vmerge).collect();
            assert_eq!(got_vmerges, want_vmerges, "formatting={fmt} {cmd}: cell vmerge mismatch");
        }
    }
}

#[test]
fn vml_textbox_case_changes_option_honoured() {
    // Thread 4732513792: with `caseChanges: false`, a case-only edit inside a VML textbox
    // (`Draft` -> `draft`) must produce equal paragraph object keys (0 changes, no spurious
    // `word_diff`), while a true text edit (`Draft` -> `Final`) or `caseChanges: true` still
    // records tracked changes with exact Accept All / Reject All endpoints.
    let template = vml_shape_template();
    let make_doc = |host_prefix: &str, tb_text: &str| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(tb_text, CharProps::default()))]);
        let mut host = if host_prefix.is_empty() { Paragraph::new() } else { Paragraph::with_text(host_prefix, CharProps::default()) };
        let at = host.len();
        host.insert_object(at, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let dir = TempTestDir::new("wc-6257-textbox-case");
    let orig_path = dir.path("orig.docx");
    let case_rev_path = dir.path("case-rev.docx");
    let true_rev_path = dir.path("true-rev.docx");
    let host_orig_path = dir.path("host-orig.docx");
    let host_rev_path = dir.path("host-rev.docx");
    crate::io::save_path(&orig_path, &make_doc("", "Draft")).unwrap();
    crate::io::save_path(&case_rev_path, &make_doc("", "draft")).unwrap();
    crate::io::save_path(&true_rev_path, &make_doc("", "Final")).unwrap();
    crate::io::save_path(&host_orig_path, &make_doc("Alpha ", "Draft")).unwrap();
    crate::io::save_path(&host_rev_path, &make_doc("Beta ", "draft")).unwrap();

    // 1. Case-only edit inside textbox with `caseChanges: false` -> 0 changes.
    for fmt in [true, false] {
        let mut s = Session::new(crate::io::open_path(&orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": case_rev_path.to_string_lossy(), "caseChanges": false, "formatting": fmt })).unwrap();
        assert_eq!(res["changes"].as_u64().unwrap(), 0, "formatting={fmt}: case-only textbox edit must be ignored: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "formatting={fmt}: {shapes:?}");
        assert!(!shapes[0].0 && !shapes[0].1, "formatting={fmt}: shape must not be del/ins");
        let sid = shapes[0].2.unwrap();
        let tb_para = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(tb_para.plain_text(), "draft", "formatting={fmt}");
        assert!(tb_para.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none()), "formatting={fmt}: expected no tracked runs");
    }

    // 2. Case-only edit inside textbox with `caseChanges: true` -> tracked in place with exact endpoints.
    {
        let mut s = Session::new(crate::io::open_path(&orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": case_rev_path.to_string_lossy(), "caseChanges": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "caseChanges=true must track case edit: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{shapes:?}");
        assert!(!shapes[0].0 && !shapes[0].1);

        let marked = serde_json::to_vec(&s.doc).unwrap();
        for (cmd, want) in [("review.acceptAll", "draft"), ("review.rejectAll", "Draft")] {
            let mut resolved = Session::new(serde_json::from_slice(&marked).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let sid = body_shapes(&resolved.doc)[0].2.unwrap();
            let got = resolved.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap().plain_text();
            assert_eq!(got, want, "caseChanges=true {cmd}");
        }
    }

    // 3. True text edit inside textbox with `caseChanges: false` -> still tracked with exact endpoints.
    {
        let mut s = Session::new(crate::io::open_path(&orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": true_rev_path.to_string_lossy(), "caseChanges": false })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "true text edit must still be tracked with caseChanges=false: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{shapes:?}");
        assert!(!shapes[0].0 && !shapes[0].1);

        let marked = serde_json::to_vec(&s.doc).unwrap();
        for (cmd, want) in [("review.acceptAll", "Final"), ("review.rejectAll", "Draft")] {
            let mut resolved = Session::new(serde_json::from_slice(&marked).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            let sid = body_shapes(&resolved.doc)[0].2.unwrap();
            let got = resolved.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap().plain_text();
            assert_eq!(got, want, "true text edit {cmd}");
        }
    }

    // 4. Host paragraph text edit alongside case-only textbox edit with `caseChanges: false`:
    // `word_diff` must also treat the shape as `Op::Same` instead of diffing its textbox.
    {
        let mut s = Session::new(crate::io::open_path(&host_orig_path).unwrap());
        let res = s.run("review.compare", &json!({ "path": host_rev_path.to_string_lossy(), "caseChanges": false })).unwrap();
        assert_eq!(res["changes"].as_u64().unwrap(), 1, "only host text edit should count: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{shapes:?}");
        assert!(!shapes[0].0 && !shapes[0].1);
        let sid = shapes[0].2.unwrap();
        let tb_para = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert!(tb_para.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none()), "textbox must not carry revisions");

        let marked = serde_json::to_vec(&s.doc).unwrap();
        for (cmd, want_host, want_tb) in [("review.acceptAll", "Beta ", "draft"), ("review.rejectAll", "Alpha ", "draft")] {
            let mut resolved = Session::new(serde_json::from_slice(&marked).unwrap());
            resolved.run(cmd, &json!({})).unwrap();
            assert_eq!(resolved.doc.body[0].as_para().unwrap().plain_text(), want_host, "{cmd}: host text");
            let sid = body_shapes(&resolved.doc)[0].2.unwrap();
            let got = resolved.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap().plain_text();
            assert_eq!(got, want_tb, "{cmd}: textbox text");
        }
    }
}

fn story_tables(doc: &Document, sid: u32) -> Vec<&wordcraft_doc::table::Table> {
    doc.parts
        .get(&sid)
        .unwrap()
        .blocks
        .iter()
        .filter_map(|b| match &**b {
            Block::Table(t) => Some(t),
            _ => None,
        })
        .collect()
}

fn make_textbox_span_table_doc(template: &InlineObject, spans: [u32; 2], texts: [&str; 2]) -> Document {
    let mut d = Document::new();
    let make_cell = |text: &str, span: u32| wordcraft_doc::table::Cell {
        props: wordcraft_doc::props::CellProps { span, ..Default::default() },
        blocks: vec![para_block(Paragraph::with_text(text, CharProps::default()))],
        controls: Default::default(),
    };
    let table = wordcraft_doc::table::Table {
        grid: vec![100.0, 100.0, 100.0],
        rows: vec![wordcraft_doc::table::Row { cells: vec![make_cell(texts[0], spans[0]), make_cell(texts[1], spans[1])], ..Default::default() }],
        ..Default::default()
    };
    let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
    let mut p = Paragraph::new();
    p.insert_object(0, shape_with_story(template, sid), &CharProps::default()).unwrap();
    d.body = vec![para_block(p)];
    d
}

#[test]
fn vml_textbox_mixed_table_edits_round_trip_with_exact_endpoints() {
    // PR #8106 finding 1: mixed text+structure edits (span or vMerge + cell text) inside a VML
    // textbox must abort the root shape transaction to atomic replacement rather than emitting
    // unmatched table shells via `mark_block`, while same-structure text-only edits merge in place.
    let template = vml_shape_template();
    let make_vmerge_doc = |vmerges: [wordcraft_doc::props::VMerge; 2], top_text: &str| -> Document {
        let mut d = Document::new();
        let make_row = |text: &str, vmerge: wordcraft_doc::props::VMerge| wordcraft_doc::table::Row {
            cells: vec![wordcraft_doc::table::Cell {
                props: wordcraft_doc::props::CellProps { span: 1, vmerge, ..Default::default() },
                blocks: vec![para_block(Paragraph::with_text(text, CharProps::default()))],
                controls: Default::default(),
            }],
            ..Default::default()
        };
        let table = wordcraft_doc::table::Table {
            grid: vec![120.0],
            rows: vec![make_row(top_text, vmerges[0]), make_row("", vmerges[1])],
            ..Default::default()
        };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let dir = TempTestDir::new("wc-6257-mixed-tb-table");

    // 1. Mixed horizontal span + cell text edit: [1,2] ["A","B"] <-> [2,1] ["C","B"], both directions.
    let span_a = dir.path("span-a.docx");
    let span_b = dir.path("span-b.docx");
    crate::io::save_path(&span_a, &make_textbox_span_table_doc(&template, [1, 2], ["A", "B"])).unwrap();
    crate::io::save_path(&span_b, &make_textbox_span_table_doc(&template, [2, 1], ["C", "B"])).unwrap();

    for (label, orig_p, rev_p, orig_spans, orig_texts, rev_spans, rev_texts) in [
        ("fwd", &span_a, &span_b, vec![1usize, 2], vec!["A", "B"], vec![2usize, 1], vec!["C", "B"]),
        ("rev", &span_b, &span_a, vec![2usize, 1], vec!["C", "B"], vec![1usize, 2], vec!["A", "B"]),
    ] {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": fmt })).unwrap();
            assert!(res["changes"].as_u64().unwrap() > 0, "span {label} fmt={fmt}: {res}");
            let shapes = body_shapes(&s.doc);
            assert_eq!(shapes.len(), 2, "span {label} fmt={fmt}: must replace root shape atomically: {shapes:?}");
            assert!(shapes[0].0 && !shapes[0].1 && !shapes[1].0 && shapes[1].1);

            let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
            for (cmd, want_spans, want_texts) in [("review.acceptAll", &rev_spans, &rev_texts), ("review.rejectAll", &orig_spans, &orig_texts)] {
                let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
                reopened.run(cmd, &json!({})).unwrap();
                let resolved_shapes = body_shapes(&reopened.doc);
                assert_eq!(resolved_shapes.len(), 1, "span {label} fmt={fmt} {cmd}: {resolved_shapes:?}");
                let tables = story_tables(&reopened.doc, resolved_shapes[0].2.unwrap());
                assert_eq!(tables.len(), 1, "span {label} fmt={fmt} {cmd}: expected exactly one table");
                let got_spans: Vec<usize> = tables[0].rows[0].cells.iter().map(|c| c.span()).collect();
                let got_texts: Vec<String> = tables[0].rows[0].cells.iter().map(|c| c.blocks[0].as_para().unwrap().plain_text()).collect();
                assert_eq!(&got_spans, want_spans, "span {label} fmt={fmt} {cmd}: spans mismatch");
                assert_eq!(got_texts.iter().map(String::as_str).collect::<Vec<_>>(), *want_texts, "span {label} fmt={fmt} {cmd}: texts mismatch");
            }
        }
    }

    // 2. Mixed vMerge + cell text edit: [None, None] "A" <-> [Restart, Continue] "C", both directions.
    let vm_a = dir.path("vm-a.docx");
    let vm_b = dir.path("vm-b.docx");
    crate::io::save_path(&vm_a, &make_vmerge_doc([wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None], "A")).unwrap();
    crate::io::save_path(&vm_b, &make_vmerge_doc([wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue], "C")).unwrap();

    for (label, orig_p, rev_p, orig_vm, orig_t, rev_vm, rev_t) in [
        (
            "fwd",
            &vm_a,
            &vm_b,
            vec![wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None],
            "A",
            vec![wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue],
            "C",
        ),
        (
            "rev",
            &vm_b,
            &vm_a,
            vec![wordcraft_doc::props::VMerge::Restart, wordcraft_doc::props::VMerge::Continue],
            "C",
            vec![wordcraft_doc::props::VMerge::None, wordcraft_doc::props::VMerge::None],
            "A",
        ),
    ] {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": fmt })).unwrap();
            assert!(res["changes"].as_u64().unwrap() > 0, "vmerge {label} fmt={fmt}: {res}");
            let shapes = body_shapes(&s.doc);
            assert_eq!(shapes.len(), 2, "vmerge {label} fmt={fmt}: must replace root shape atomically: {shapes:?}");

            let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
            for (cmd, want_vm, want_t) in [("review.acceptAll", &rev_vm, rev_t), ("review.rejectAll", &orig_vm, orig_t)] {
                let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
                reopened.run(cmd, &json!({})).unwrap();
                let resolved_shapes = body_shapes(&reopened.doc);
                assert_eq!(resolved_shapes.len(), 1, "vmerge {label} fmt={fmt} {cmd}");
                let tables = story_tables(&reopened.doc, resolved_shapes[0].2.unwrap());
                assert_eq!(tables.len(), 1, "vmerge {label} fmt={fmt} {cmd}: expected 1 table");
                let got_vm: Vec<_> = tables[0].rows.iter().map(|r| r.cells[0].props.vmerge).collect();
                assert_eq!(&got_vm, want_vm, "vmerge {label} fmt={fmt} {cmd}: vmerge mismatch");
                assert_eq!(tables[0].rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), want_t, "vmerge {label} fmt={fmt} {cmd}: text");
            }
        }
    }
}

#[test]
fn vml_textbox_table_insert_remove_and_same_structure_text_edit_round_trip() {
    // PR #8106 finding 1: inserting or removing a table inside a VML textbox aborts to atomic root
    // shape replacement (0 tables vs 1 table after DOCX round-trip), while a same-structure
    // text-only cell edit diffs in place inside the single shape and table.
    let template = vml_shape_template();
    let make_para_and_opt_table = |with_table: bool| -> Document {
        let mut d = Document::new();
        let mut blocks: Vec<Arc<Block>> = vec![para_block(Paragraph::with_text("Intro", CharProps::default()))];
        if with_table {
            let table = wordcraft_doc::table::Table {
                grid: vec![100.0, 100.0],
                rows: vec![wordcraft_doc::table::Row {
                    cells: vec![wordcraft_doc::table::Cell::with_text("X"), wordcraft_doc::table::Cell::with_text("Y")],
                    ..Default::default()
                }],
                ..Default::default()
            };
            blocks.push(Arc::new(Block::Table(table)));
        }
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, blocks);
        let mut p = Paragraph::new();
        p.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(p)];
        d
    };

    let dir = TempTestDir::new("wc-6257-tb-table-ins-del");
    let no_tbl = dir.path("no-tbl.docx");
    let with_tbl = dir.path("with-tbl.docx");
    crate::io::save_path(&no_tbl, &make_para_and_opt_table(false)).unwrap();
    crate::io::save_path(&with_tbl, &make_para_and_opt_table(true)).unwrap();

    for (label, orig_p, rev_p, orig_has_tbl, rev_has_tbl) in
        [("insert", &no_tbl, &with_tbl, false, true), ("remove", &with_tbl, &no_tbl, true, false)]
    {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": fmt })).unwrap();
            assert!(res["changes"].as_u64().unwrap() > 0, "tbl-{label} fmt={fmt}: {res}");
            let shapes = body_shapes(&s.doc);
            assert_eq!(shapes.len(), 2, "tbl-{label} fmt={fmt}: must replace root shape atomically: {shapes:?}");

            let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
            for (cmd, want_tbl) in [("review.acceptAll", rev_has_tbl), ("review.rejectAll", orig_has_tbl)] {
                let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
                reopened.run(cmd, &json!({})).unwrap();
                let resolved_shapes = body_shapes(&reopened.doc);
                assert_eq!(resolved_shapes.len(), 1, "tbl-{label} fmt={fmt} {cmd}");
                let sid = resolved_shapes[0].2.unwrap();
                let tables = story_tables(&reopened.doc, sid);
                assert_eq!(tables.len(), usize::from(want_tbl), "tbl-{label} fmt={fmt} {cmd}: table count mismatch");
                assert_eq!(reopened.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap().plain_text(), "Intro", "tbl-{label} fmt={fmt} {cmd}");
                if want_tbl {
                    let cell_texts: Vec<String> = tables[0].rows[0].cells.iter().map(|c| c.blocks[0].as_para().unwrap().plain_text()).collect();
                    assert_eq!(cell_texts, vec!["X", "Y"], "tbl-{label} fmt={fmt} {cmd}");
                }
            }
        }
    }

    // Positive control: same-structure text-only table edit diffs cleanly in place (1 shape, 1 table).
    let same_struct_a = dir.path("same-struct-a.docx");
    let same_struct_b = dir.path("same-struct-b.docx");
    crate::io::save_path(&same_struct_a, &make_textbox_span_table_doc(&template, [1, 2], ["A", "B"])).unwrap();
    crate::io::save_path(&same_struct_b, &make_textbox_span_table_doc(&template, [1, 2], ["C", "B"])).unwrap();
    let mut s = Session::new(crate::io::open_path(&same_struct_a).unwrap());
    let res = s.run("review.compare", &json!({ "path": same_struct_b.to_string_lossy(), "formatting": true })).unwrap();
    assert!(res["changes"].as_u64().unwrap() > 0);
    assert_eq!(body_shapes(&s.doc).len(), 1, "same-structure table text edit merges in place");
    let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
    for (cmd, want_texts) in [("review.acceptAll", vec!["C", "B"]), ("review.rejectAll", vec!["A", "B"])] {
        let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        reopened.run(cmd, &json!({})).unwrap();
        let resolved_shapes = body_shapes(&reopened.doc);
        assert_eq!(resolved_shapes.len(), 1, "same-struct {cmd}");
        let tables = story_tables(&reopened.doc, resolved_shapes[0].2.unwrap());
        assert_eq!(tables.len(), 1, "same-struct {cmd}: exactly 1 table");
        let got_spans: Vec<usize> = tables[0].rows[0].cells.iter().map(|c| c.span()).collect();
        let got_texts: Vec<String> = tables[0].rows[0].cells.iter().map(|c| c.blocks[0].as_para().unwrap().plain_text()).collect();
        assert_eq!(got_spans, vec![1, 2], "same-struct {cmd}");
        assert_eq!(got_texts.iter().map(String::as_str).collect::<Vec<_>>(), want_texts, "same-struct {cmd}");
    }
}

#[test]
fn vml_host_one_sided_section_break_is_reversible_in_both_directions_with_neighboring_sections() {
    // PR #8106 finding 2: four body paragraphs with a break at index 0, an ordinary paragraph at
    // index 1, the VML shape host at index 2, and a final paragraph at index 3. Adding or removing
    // a section break on the host (alongside or without a textbox edit) must be reversible across
    // DOCX save/reopen under both formatting modes, preserving neighboring sections.
    let template = vml_shape_template();
    let mut lead_sect = wordcraft_doc::section::SectionProps::default();
    lead_sect.columns.count = 2;
    let mut host_sect = wordcraft_doc::section::SectionProps { landscape: true, ..Default::default() };
    host_sect.columns.count = 3;

    let make_four_para_doc = |tb_text: &str, host_has_break: bool| -> Document {
        let mut d = Document::new();
        let mut p0 = Paragraph::with_text("Lead section.", CharProps::default());
        p0.section = Some(Box::new(lead_sect.clone()));
        let p1 = Paragraph::with_text("Middle ordinary.", CharProps::default());
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(tb_text, CharProps::default()))]);
        let mut p2 = Paragraph::new();
        p2.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        if host_has_break {
            p2.section = Some(Box::new(host_sect.clone()));
        }
        let p3 = Paragraph::with_text("Final section.", CharProps::default());
        d.body = vec![para_block(p0), para_block(p1), para_block(p2), para_block(p3)];
        d
    };

    let section_ends = |d: &Document| -> Vec<usize> { d.sections().into_iter().map(|(end, _)| end).collect() };

    let dir = TempTestDir::new("wc-6257-one-sided-section");
    let no_break_a = dir.path("no-break-a.docx");
    let with_break_b = dir.path("with-break-b.docx");
    let with_break_a = dir.path("with-break-a.docx");
    crate::io::save_path(&no_break_a, &make_four_para_doc("A", false)).unwrap();
    crate::io::save_path(&with_break_b, &make_four_para_doc("B", true)).unwrap();
    crate::io::save_path(&with_break_a, &make_four_para_doc("A", true)).unwrap();

    // Both directions with textbox text change ("A" <-> "B") AND break-only change ("A" <-> "A").
    let cases = [
        ("add-break-with-edit", &no_break_a, &with_break_b, vec![0usize, 3], "A", false, vec![0usize, 2, 3], "B", true),
        ("remove-break-with-edit", &with_break_b, &no_break_a, vec![0usize, 2, 3], "B", true, vec![0usize, 3], "A", false),
        ("add-break-only", &no_break_a, &with_break_a, vec![0usize, 3], "A", false, vec![0usize, 2, 3], "A", true),
        ("remove-break-only", &with_break_a, &no_break_a, vec![0usize, 2, 3], "A", true, vec![0usize, 3], "A", false),
    ];

    for (label, orig_p, rev_p, orig_ends, orig_tb, orig_has_brk, rev_ends, rev_tb, rev_has_brk) in cases {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": fmt })).unwrap();
            assert!(res["changes"].as_u64().unwrap() > 0, "{label} fmt={fmt}: expected change: {res}");
            assert!(!res["notHonoured"].as_array().unwrap().iter().any(|v| v == "sections"), "{label} fmt={fmt}: should track reversibly: {res}");

            let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
            for (cmd, want_ends, want_tb, want_brk) in
                [("review.acceptAll", &rev_ends, rev_tb, rev_has_brk), ("review.rejectAll", &orig_ends, orig_tb, orig_has_brk)]
            {
                let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
                reopened.run(cmd, &json!({})).unwrap();
                assert_eq!(reopened.doc.body.len(), 4, "{label} fmt={fmt} {cmd}: body paragraph count");
                assert_eq!(&section_ends(&reopened.doc), want_ends, "{label} fmt={fmt} {cmd}: section ends mismatch");
                assert_eq!(reopened.doc.body[0].as_para().unwrap().section.as_ref().unwrap().columns.count, 2, "{label} fmt={fmt} {cmd}: p0 break");
                assert_eq!(reopened.doc.body[2].as_para().unwrap().section.is_some(), want_brk, "{label} fmt={fmt} {cmd}: host break presence");
                if want_brk {
                    let hsec = reopened.doc.body[2].as_para().unwrap().section.as_deref().unwrap();
                    assert!(hsec.landscape && hsec.columns.count == 3, "{label} fmt={fmt} {cmd}: host section props");
                }
                let shapes = body_shapes(&reopened.doc);
                assert_eq!(shapes.len(), 1, "{label} fmt={fmt} {cmd}: {shapes:?}");
                assert_eq!(reopened.doc.plain_text(StoryRef::Part(shapes[0].2.unwrap())), want_tb, "{label} fmt={fmt} {cmd}: textbox text");
                assert_eq!(reopened.doc.body[3].as_para().unwrap().plain_text(), "Final section.", "{label} fmt={fmt} {cmd}");
            }
        }
    }

    // Unsupported tail case: one-sided section break on the final body paragraph (no following
    // paragraph) must explicitly decline in `notHonoured` ("sections") and preserve original
    // section presence on Reject All instead of making a silent irreversible edit.
    let make_tail_doc = |tb_text: &str, has_break: bool| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(tb_text, CharProps::default()))]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        if has_break {
            host.section = Some(Box::new(host_sect.clone()));
        }
        d.body = vec![para_block(host)];
        d
    };
    let tail_no = dir.path("tail-no.docx");
    let tail_yes = dir.path("tail-yes.docx");
    crate::io::save_path(&tail_no, &make_tail_doc("A", false)).unwrap();
    crate::io::save_path(&tail_yes, &make_tail_doc("B", true)).unwrap();

    for (label, orig_p, rev_p, orig_has_brk) in [("tail-add", &tail_no, &tail_yes, false), ("tail-remove", &tail_yes, &tail_no, true)] {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": true })).unwrap();
        assert!(
            res["notHonoured"].as_array().unwrap().iter().any(|v| v == "sections"),
            "{label}: unsupported one-sided tail break must report sections in notHonoured: {res}"
        );
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        let mut rejected = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        rejected.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(
            rejected.doc.body[0].as_para().unwrap().section.is_some(),
            orig_has_brk,
            "{label}: Reject All must never suffer a silent irreversible break edit"
        );
    }
}

#[test]
fn case_insensitive_compare_still_tracks_host_section_and_textbox_run_formatting() {
    // PR #8106 finding 3: with `caseChanges: false` and `formatting: true`, in both directions
    // after DOCX round-trip:
    // (a) Changing "Draft" <-> "draft" inside a VML textbox while changing the host section
    //     orientation (portrait <-> landscape) must report a change and Reject All must restore
    //     the original section orientation while keeping the revised (ignored) spelling.
    // (b) Changing regular "Draft" <-> bold "draft" (and regular "ẞ" <-> bold "ß") inside a VML
    //     textbox must record the run formatting change so Reject All restores original run
    //     formatting while keeping the revised spelling.
    let template = vml_shape_template();
    let make_doc = |tb_text: &str, bold: Option<bool>, landscape: bool| -> Document {
        let mut d = Document::new();
        let props = CharProps { bold, ..Default::default() };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(tb_text, props))]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        host.section = Some(Box::new(wordcraft_doc::section::SectionProps { landscape, ..Default::default() }));
        d.body = vec![para_block(host), para_block(Paragraph::with_text("Next section.", CharProps::default()))];
        d
    };

    let dir = TempTestDir::new("wc-6257-case-fmt-sect");

    // (a) Equal-object host path + independent section orientation change (both directions).
    let sect_a = dir.path("sect-a.docx");
    let sect_b = dir.path("sect-b.docx");
    crate::io::save_path(&sect_a, &make_doc("Draft", None, false)).unwrap();
    crate::io::save_path(&sect_b, &make_doc("draft", None, true)).unwrap();

    for (label, orig_p, rev_p, orig_land, rev_land, rev_text) in
        [("portrait-to-landscape", &sect_a, &sect_b, false, true, "draft"), ("landscape-to-portrait", &sect_b, &sect_a, true, false, "Draft")]
    {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: section change must be counted: {res}");

        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want_land) in [("review.acceptAll", rev_land), ("review.rejectAll", orig_land)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let sec = reopened.doc.body[0].as_para().unwrap().section.as_deref().expect("host section");
            assert_eq!(sec.landscape, want_land, "{label} {cmd}: section orientation mismatch");
            let sid = body_shapes(&reopened.doc)[0].2.unwrap();
            let tb_text = reopened.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap().plain_text();
            assert_eq!(tb_text, rev_text, "{label} {cmd}: ignored spelling must stay revised");
        }
    }

    // (b) Normalized-text-equal paragraph inside textbox + run bold change (ASCII & multi-byte UTF-8,
    //     both directions, and whitespace-ignored bold change).
    let bold_cases = [
        ("draft-reg-to-bold", "Draft", None, "draft", Some(true), false, true),
        ("draft-bold-to-reg", "draft", Some(true), "Draft", None, false, true),
        ("eszett-reg-to-bold", "ẞ", None, "ß", Some(true), false, true),
        ("eszett-bold-to-reg", "ß", Some(true), "ẞ", None, false, true),
        ("space-reg-to-bold", "A B", None, "A  B", Some(true), true, false),
        ("space-bold-to-reg", "A  B", Some(true), "A B", None, true, false),
    ];

    for (label, orig_t, orig_bold, rev_t, rev_bold, case_flag, ws_flag) in bold_cases {
        let p_orig = dir.path(&format!("{label}-orig.docx"));
        let p_rev = dir.path(&format!("{label}-rev.docx"));
        crate::io::save_path(&p_orig, &make_doc(orig_t, orig_bold, false)).unwrap();
        crate::io::save_path(&p_rev, &make_doc(rev_t, rev_bold, false)).unwrap();

        let mut s = Session::new(crate::io::open_path(&p_orig).unwrap());
        let res = s
            .run("review.compare", &json!({ "path": p_rev.to_string_lossy(), "caseChanges": case_flag, "whiteSpace": ws_flag, "formatting": true }))
            .unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: bold change must be counted: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{label}: shape should merge in place: {shapes:?}");

        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want_bold) in [("review.acceptAll", rev_bold), ("review.rejectAll", orig_bold)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let sid = body_shapes(&reopened.doc)[0].2.unwrap();
            let tb_para = reopened.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb_para.plain_text(), rev_t, "{label} {cmd}: ignored spelling/spacing must stay revised");
            assert_eq!(tb_para.props_of_char(0).bold, want_bold, "{label} {cmd}: run bold mismatch");
        }
    }
}

#[test]
fn vml_textbox_key_honours_whitespace_and_unicode_case_lengths_preserving_object_boundaries() {
    // PR #8106 finding 4:
    // (a) `whiteSpace: false` must ignore "A B" <-> "A  B" inside a VML textbox in both directions
    //     and both formatting modes (and in both `same_objects` and `word_diff` key consumers),
    //     while `whiteSpace: true` still tracks the edit with exact endpoints.
    // (b) `caseChanges: false` must ignore "ẞ" (3 bytes) <-> "ß" (2 bytes) with identical default
    //     formatting in both directions and both formatting modes (normalized run coordinates),
    //     while `caseChanges: true` still tracks the edit with exact endpoints.
    // (c) Inline object boundaries must remain distinct during normalization ("A<obj>B" != "AB<obj>").
    let template = vml_shape_template();
    let make_doc = |host_prefix: &str, tb_text: &str| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text(tb_text, CharProps::default()))]);
        let mut host = if host_prefix.is_empty() { Paragraph::new() } else { Paragraph::with_text(host_prefix, CharProps::default()) };
        let at = host.len();
        host.insert_object(at, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let dir = TempTestDir::new("wc-6257-key-norm");

    // (a) Whitespace normalization ("A B" <-> "A  B") in both directions and both formatting modes.
    let ws_one = dir.path("ws-one.docx");
    let ws_two = dir.path("ws-two.docx");
    let ws_host_one = dir.path("ws-host-one.docx");
    let ws_host_two = dir.path("ws-host-two.docx");
    crate::io::save_path(&ws_one, &make_doc("", "A B")).unwrap();
    crate::io::save_path(&ws_two, &make_doc("", "A  B")).unwrap();
    crate::io::save_path(&ws_host_one, &make_doc("Alpha ", "A B")).unwrap();
    crate::io::save_path(&ws_host_two, &make_doc("Beta ", "A  B")).unwrap();

    for (label, orig_p, rev_p, orig_t, rev_t) in [("1-to-2", &ws_one, &ws_two, "A B", "A  B"), ("2-to-1", &ws_two, &ws_one, "A  B", "A B")] {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "whiteSpace": false, "formatting": fmt })).unwrap();
            assert_eq!(res["changes"].as_u64().unwrap(), 0, "ws {label} fmt={fmt}: ignored spacing must report 0 changes: {res}");
            let sid = body_shapes(&s.doc)[0].2.unwrap();
            let tb = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "ws {label} fmt={fmt}");
            assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
        }

        // Positive control: `whiteSpace: true` tracks the spacing change with exact endpoints.
        let mut s_pos = Session::new(crate::io::open_path(orig_p).unwrap());
        let res_pos = s_pos.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "whiteSpace": true, "formatting": true })).unwrap();
        assert!(res_pos["changes"].as_u64().unwrap() > 0, "ws {label} positive control: {res_pos}");
        let out_bytes = wordcraft_docx::write(&s_pos.doc).unwrap();
        for (cmd, want) in [("review.acceptAll", rev_t), ("review.rejectAll", orig_t)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let sid = body_shapes(&reopened.doc)[0].2.unwrap();
            assert_eq!(reopened.doc.plain_text(StoryRef::Part(sid)), want, "ws {label} positive {cmd}");
        }
    }

    // `word_diff` key consumer for `whiteSpace: false`: host text edit only -> 1 change, untouched box.
    {
        let mut s = Session::new(crate::io::open_path(&ws_host_one).unwrap());
        let res = s.run("review.compare", &json!({ "path": ws_host_two.to_string_lossy(), "whiteSpace": false, "formatting": true })).unwrap();
        assert_eq!(res["changes"].as_u64().unwrap(), 1, "ws word_diff consumer: only host text edit should count: {res}");
        let sid = body_shapes(&s.doc)[0].2.unwrap();
        let tb = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
    }

    // (b) Multi-byte Unicode case folding ("ẞ" 3 bytes <-> "ß" 2 bytes) in both directions & fmt modes.
    let esz_upper = dir.path("esz-upper.docx");
    let esz_lower = dir.path("esz-lower.docx");
    let esz_host_upper = dir.path("esz-host-upper.docx");
    let esz_host_lower = dir.path("esz-host-lower.docx");
    crate::io::save_path(&esz_upper, &make_doc("", "ẞ")).unwrap();
    crate::io::save_path(&esz_lower, &make_doc("", "ß")).unwrap();
    crate::io::save_path(&esz_host_upper, &make_doc("Alpha ", "ẞ")).unwrap();
    crate::io::save_path(&esz_host_lower, &make_doc("Beta ", "ß")).unwrap();

    for (label, orig_p, rev_p, orig_t, rev_t) in
        [("upper-to-lower", &esz_upper, &esz_lower, "ẞ", "ß"), ("lower-to-upper", &esz_lower, &esz_upper, "ß", "ẞ")]
    {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": fmt })).unwrap();
            assert_eq!(res["changes"].as_u64().unwrap(), 0, "eszett {label} fmt={fmt}: ignored Unicode case must report 0 changes: {res}");
            let sid = body_shapes(&s.doc)[0].2.unwrap();
            let tb = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "eszett {label} fmt={fmt}");
            assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
        }

        // Positive control: `caseChanges: true` tracks the edit with exact endpoints.
        let mut s_pos = Session::new(crate::io::open_path(orig_p).unwrap());
        let res_pos = s_pos.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": true, "formatting": true })).unwrap();
        assert!(res_pos["changes"].as_u64().unwrap() > 0, "eszett {label} positive control: {res_pos}");
        let out_bytes = wordcraft_docx::write(&s_pos.doc).unwrap();
        for (cmd, want) in [("review.acceptAll", rev_t), ("review.rejectAll", orig_t)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let sid = body_shapes(&reopened.doc)[0].2.unwrap();
            assert_eq!(reopened.doc.plain_text(StoryRef::Part(sid)), want, "eszett {label} positive {cmd}");
        }
    }

    // `word_diff` key consumer for Unicode case folding with `formatting: true`.
    {
        let mut s = Session::new(crate::io::open_path(&esz_host_upper).unwrap());
        let res = s.run("review.compare", &json!({ "path": esz_host_lower.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert_eq!(res["changes"].as_u64().unwrap(), 1, "eszett word_diff consumer: only host edit should count: {res}");
        let sid = body_shapes(&s.doc)[0].2.unwrap();
        let tb = s.doc.parts.get(&sid).unwrap().blocks[0].as_para().unwrap();
        assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
    }

    // (c) Object boundary preservation under normalization: "A<nested>B" vs "AB<nested>" stays distinct.
    let make_nested_pos_doc = |obj_in_middle: bool| -> Document {
        let mut d = Document::new();
        let inner = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(Paragraph::with_text("Box", CharProps::default()))]);
        let mut outer_p = Paragraph::with_text("AB", CharProps::default());
        let pos = if obj_in_middle { 1 } else { 2 };
        outer_p.insert_object(pos, shape_with_story(&template, inner), &CharProps::default()).unwrap();
        let outer = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(outer_p)]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, outer), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };
    let obj_mid = dir.path("obj-mid.json");
    let obj_end = dir.path("obj-end.json");
    std::fs::write(&obj_mid, serde_json::to_vec(&make_nested_pos_doc(true)).unwrap()).unwrap();
    std::fs::write(&obj_end, serde_json::to_vec(&make_nested_pos_doc(false)).unwrap()).unwrap();
    let mut s_obj = Session::new(serde_json::from_slice(&std::fs::read(&obj_mid).unwrap()).unwrap());
    let res_obj = s_obj
        .run("review.compare", &json!({ "path": obj_end.to_string_lossy(), "caseChanges": false, "whiteSpace": false, "formatting": true }))
        .unwrap();
    assert!(res_obj["changes"].as_u64().unwrap() > 0, "moving nested object across text must remain distinct: {res_obj}");
}

#[test]
fn vml_textbox_table_cell_paragraph_count_edits_preserve_exact_cell_blocks_on_round_trip() {
    // PR #8106 fix3 finding 1:
    // (a) Compatible textbox table (spans [1, 2], second cell ["B"]) whose first cell changes
    //     between ["A"] and ["C", "added"] must not retain a stray empty trailing paragraph
    //     (["A", ""]) on the shorter endpoint after DOCX save/reopen in either direction, either
    //     formatting mode, or word/character level.
    // (b) Same check for a trailing paragraph added/removed directly in a VML textbox story.
    // (c) Prepending/removing a non-final paragraph in a textbox table cell (["A"] <-> ["Lead", "A"])
    //     has a surviving following paragraph so its mark resolves cleanly in place across DOCX
    //     round-trip with exact cell block sequences at both endpoints.
    let template = vml_shape_template();

    let make_cell_paras_doc = |first_cell_paras: &[&str]| -> Document {
        let mut d = Document::new();
        let first_cell = wordcraft_doc::table::Cell {
            props: wordcraft_doc::props::CellProps { span: 1, ..Default::default() },
            blocks: first_cell_paras.iter().map(|t| para_block(Paragraph::with_text(t, CharProps::default()))).collect(),
            controls: Default::default(),
        };
        let second_cell = wordcraft_doc::table::Cell {
            props: wordcraft_doc::props::CellProps { span: 2, ..Default::default() },
            blocks: vec![para_block(Paragraph::with_text("B", CharProps::default()))],
            controls: Default::default(),
        };
        let table = wordcraft_doc::table::Table {
            grid: vec![100.0, 100.0, 100.0],
            rows: vec![wordcraft_doc::table::Row { cells: vec![first_cell, second_cell], ..Default::default() }],
            ..Default::default()
        };
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![Arc::new(Block::Table(table))]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let cell_para_texts = |cell: &wordcraft_doc::table::Cell| -> Vec<String> {
        cell.blocks
            .iter()
            .map(|b| match &**b {
                Block::Para(p) => p.plain_text(),
                Block::Table(_) => "<table/>".to_string(),
            })
            .collect()
    };

    let dir = TempTestDir::new("wc-6257-cell-para-count");
    let one_para = dir.path("one-para.docx");
    let two_para_tail = dir.path("two-para-tail.docx");
    let two_para_lead = dir.path("two-para-lead.docx");
    crate::io::save_path(&one_para, &make_cell_paras_doc(&["A"])).unwrap();
    crate::io::save_path(&two_para_tail, &make_cell_paras_doc(&["C", "added"])).unwrap();
    crate::io::save_path(&two_para_lead, &make_cell_paras_doc(&["Lead", "A"])).unwrap();

    // (a) Unmatched trailing cell paragraph ["A"] <-> ["C", "added"]:
    //     both directions, both formatting modes, word & character levels.
    for (dir_label, orig_p, rev_p, orig_c0, rev_c0) in [
        ("add-tail", &one_para, &two_para_tail, vec!["A"], vec!["C", "added"]),
        ("remove-tail", &two_para_tail, &one_para, vec!["C", "added"], vec!["A"]),
    ] {
        for fmt in [true, false] {
            for level in ["word", "character"] {
                let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
                let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": fmt, "level": level })).unwrap();
                assert!(res["changes"].as_u64().unwrap() > 0, "{dir_label} fmt={fmt} level={level}: {res}");
                let shapes = body_shapes(&s.doc);
                assert_eq!(
                    shapes.len(),
                    2,
                    "{dir_label} fmt={fmt} level={level}: unresolvable trailing cell mark must abort to atomic root replacement: {shapes:?}"
                );
                assert!(shapes[0].0 && !shapes[0].1 && !shapes[1].0 && shapes[1].1);

                let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
                for (cmd, want_c0) in [("review.acceptAll", &rev_c0), ("review.rejectAll", &orig_c0)] {
                    let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
                    reopened.run(cmd, &json!({})).unwrap();
                    let resolved_shapes = body_shapes(&reopened.doc);
                    assert_eq!(resolved_shapes.len(), 1, "{dir_label} fmt={fmt} level={level} {cmd}");
                    let tables = story_tables(&reopened.doc, resolved_shapes[0].2.unwrap());
                    assert_eq!(tables.len(), 1, "{dir_label} fmt={fmt} level={level} {cmd}");
                    let cells = &tables[0].rows[0].cells;
                    let got_spans: Vec<usize> = cells.iter().map(|c| c.span()).collect();
                    assert_eq!(got_spans, vec![1, 2], "{dir_label} fmt={fmt} level={level} {cmd}: spans");
                    assert_eq!(
                        cell_para_texts(&cells[0]),
                        want_c0.iter().map(|t| (*t).to_string()).collect::<Vec<_>>(),
                        "{dir_label} fmt={fmt} level={level} {cmd}: cell 0 full block sequence mismatch"
                    );
                    assert_eq!(
                        cell_para_texts(&cells[1]),
                        vec!["B".to_string()],
                        "{dir_label} fmt={fmt} level={level} {cmd}: cell 1 full block sequence mismatch"
                    );
                }
            }
        }
    }

    // (b) Trailing paragraph added/removed directly in a plain VML textbox story: ["A"] <-> ["C", "added"].
    let make_tb_paras_doc = |paras: &[&str]| -> Document {
        let mut d = Document::new();
        let blocks = paras.iter().map(|t| para_block(Paragraph::with_text(t, CharProps::default()))).collect();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, blocks);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };
    let tb_one = dir.path("tb-one.docx");
    let tb_two = dir.path("tb-two.docx");
    crate::io::save_path(&tb_one, &make_tb_paras_doc(&["A"])).unwrap();
    crate::io::save_path(&tb_two, &make_tb_paras_doc(&["C", "added"])).unwrap();

    for (label, orig_p, rev_p, orig_paras, rev_paras) in
        [("tb-add", &tb_one, &tb_two, vec!["A"], vec!["C", "added"]), ("tb-remove", &tb_two, &tb_one, vec!["C", "added"], vec!["A"])]
    {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: {res}");
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want) in [("review.acceptAll", &rev_paras), ("review.rejectAll", &orig_paras)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let resolved_shapes = body_shapes(&reopened.doc);
            assert_eq!(resolved_shapes.len(), 1, "{label} {cmd}");
            let sid = resolved_shapes[0].2.unwrap();
            let got: Vec<String> = reopened.doc.parts.get(&sid).unwrap().blocks.iter().map(|b| b.as_para().unwrap().plain_text()).collect();
            assert_eq!(got, want.iter().map(|t| (*t).to_string()).collect::<Vec<_>>(), "{label} {cmd}: textbox paragraphs");
        }
    }

    // (c) Non-final cell paragraph prepend/delete ["A"] <-> ["Lead", "A"] still merges in place and
    //     round-trips with exact cell block sequences on both endpoints.
    for (label, orig_p, rev_p, orig_c0, rev_c0) in [
        ("prepend", &one_para, &two_para_lead, vec!["A"], vec!["Lead", "A"]),
        ("delete-lead", &two_para_lead, &one_para, vec!["Lead", "A"], vec!["A"]),
    ] {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: {res}");
        assert_eq!(body_shapes(&s.doc).len(), 1, "{label}: reversible non-final mark should stay in place");
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want_c0) in [("review.acceptAll", &rev_c0), ("review.rejectAll", &orig_c0)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let resolved_shapes = body_shapes(&reopened.doc);
            assert_eq!(resolved_shapes.len(), 1, "{label} {cmd}");
            let tables = story_tables(&reopened.doc, resolved_shapes[0].2.unwrap());
            assert_eq!(tables.len(), 1, "{label} {cmd}");
            assert_eq!(
                cell_para_texts(&tables[0].rows[0].cells[0]),
                want_c0.iter().map(|t| (*t).to_string()).collect::<Vec<_>>(),
                "{label} {cmd}: cell 0 sequence"
            );
            assert_eq!(cell_para_texts(&tables[0].rows[0].cells[1]), vec!["B".to_string()], "{label} {cmd}: cell 1 sequence");
        }
    }
}

#[test]
fn vml_textbox_contextual_lowercase_final_sigma_preserves_formatting_and_no_spurious_changes() {
    // PR #8106 fix3 finding 2:
    // With `caseChanges: false`, Greek "ΟΣ" (which lowercases contextually to final sigma "ος")
    // must share the same normalization across block LCS, object keys, and normalized formatting
    // recording:
    // (a) Identical formatting ("ΟΣ" <-> "ος"): 0 changes in both orders and both formatting modes.
    // (b) Changed bold (regular "ΟΣ" <-> bold "ος"): tracks formatting revision in place so
    //     Accept All keeps revised spelling + revised bold and Reject All restores original bold
    //     on EVERY letter after DOCX round-trip in both orders; formatting=false reports 0 changes.
    // (c) Mixed per-letter formatting across contextual sigma ("Ο"[reg]+"Σ"[bold] <-> "ο"[bold]+"ς"[reg]).
    // (d) Host text edit alongside unchanged-formatting "ΟΣ" -> "ος" reports only the host change.
    let template = vml_shape_template();

    let make_doc = |host_prefix: &str, tb_para: Paragraph| -> Document {
        let mut d = Document::new();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(tb_para)]);
        let mut host = if host_prefix.is_empty() { Paragraph::new() } else { Paragraph::with_text(host_prefix, CharProps::default()) };
        let at = host.len();
        host.insert_object(at, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let char_bolds = |p: &Paragraph| -> Vec<Option<bool>> { p.text.char_indices().map(|(off, _)| p.props_of_char(off).bold).collect() };

    let dir = TempTestDir::new("wc-6257-final-sigma");
    let upper_reg = dir.path("upper-reg.docx");
    let lower_reg = dir.path("lower-reg.docx");
    let lower_bold = dir.path("lower-bold.docx");
    let upper_host = dir.path("upper-host.docx");
    let lower_host = dir.path("lower-host.docx");

    let bold_props = CharProps { bold: Some(true), ..Default::default() };
    crate::io::save_path(&upper_reg, &make_doc("", Paragraph::with_text("ΟΣ", CharProps::default()))).unwrap();
    crate::io::save_path(&lower_reg, &make_doc("", Paragraph::with_text("ος", CharProps::default()))).unwrap();
    crate::io::save_path(&lower_bold, &make_doc("", Paragraph::with_text("ος", bold_props.clone()))).unwrap();
    crate::io::save_path(&upper_host, &make_doc("Alpha ", Paragraph::with_text("ΟΣ", CharProps::default()))).unwrap();
    crate::io::save_path(&lower_host, &make_doc("Beta ", Paragraph::with_text("ος", CharProps::default()))).unwrap();

    // (a) Unchanged formatting: "ΟΣ" <-> "ος" reports 0 changes in both orders and both fmt modes.
    for (label, orig_p, rev_p, rev_t) in [("upper-to-lower", &upper_reg, &lower_reg, "ος"), ("lower-to-upper", &lower_reg, &upper_reg, "ΟΣ")] {
        for fmt in [true, false] {
            let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
            let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": fmt })).unwrap();
            assert_eq!(res["changes"].as_u64().unwrap(), 0, "unchanged-fmt {label} fmt={fmt}: spurious change: {res}");
            let shapes = body_shapes(&s.doc);
            assert_eq!(shapes.len(), 1, "unchanged-fmt {label} fmt={fmt}: {shapes:?}");
            let tb = s.doc.parts.get(&shapes[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "unchanged-fmt {label} fmt={fmt}");
            assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
        }
    }

    // (b) Changed bold: regular "ΟΣ" <-> bold "ος", both orders, formatting=true & formatting=false.
    for (label, orig_p, rev_p, rev_t, orig_bold, rev_bold) in [
        ("reg-ΟΣ-to-bold-ος", &upper_reg, &lower_bold, "ος", vec![None, None], vec![Some(true), Some(true)]),
        ("bold-ος-to-reg-ΟΣ", &lower_bold, &upper_reg, "ΟΣ", vec![Some(true), Some(true)], vec![None, None]),
    ] {
        // formatting=true: records formatting revision in place, DOCX round-trip restores original bold on Reject All.
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label} fmt=true: must detect bold change: {res}");
        assert_eq!(body_shapes(&s.doc).len(), 1, "{label} fmt=true: should merge in place");
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want_bold) in [("review.acceptAll", &rev_bold), ("review.rejectAll", &orig_bold)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let shapes = body_shapes(&reopened.doc);
            assert_eq!(shapes.len(), 1, "{label} {cmd}");
            let tb = reopened.doc.parts.get(&shapes[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "{label} {cmd}: ignored spelling must stay revised");
            assert_eq!(&char_bolds(tb), want_bold, "{label} {cmd}: per-letter bold mismatch");
        }

        // formatting=false: case & formatting both ignored -> 0 changes, keeps revised spelling & formatting.
        let mut s_nofmt = Session::new(crate::io::open_path(orig_p).unwrap());
        let res_nofmt =
            s_nofmt.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": false })).unwrap();
        assert_eq!(res_nofmt["changes"].as_u64().unwrap(), 0, "{label} fmt=false: expected 0 changes: {res_nofmt}");
        let out_nofmt = wordcraft_docx::write(&s_nofmt.doc).unwrap();
        for cmd in ["review.acceptAll", "review.rejectAll"] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_nofmt).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let tb = reopened.doc.parts.get(&body_shapes(&reopened.doc)[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "{label} fmt=false {cmd}");
            assert_eq!(&char_bolds(tb), &rev_bold, "{label} fmt=false {cmd}");
        }
    }

    // (c) Mixed per-character formatting across contextual sigma: "Ο"[reg]+"Σ"[bold] <-> "ο"[bold]+"ς"[reg].
    let mut mixed_upper = Paragraph::with_text("Ο", CharProps::default());
    mixed_upper.insert_text(mixed_upper.len(), "Σ", &bold_props).unwrap();
    let mut mixed_lower = Paragraph::with_text("ο", bold_props.clone());
    mixed_lower.insert_text(mixed_lower.len(), "ς", &CharProps::default()).unwrap();
    let mixed_u_path = dir.path("mixed-u.docx");
    let mixed_l_path = dir.path("mixed-l.docx");
    crate::io::save_path(&mixed_u_path, &make_doc("", mixed_upper)).unwrap();
    crate::io::save_path(&mixed_l_path, &make_doc("", mixed_lower)).unwrap();

    for (label, orig_p, rev_p, rev_t, orig_bold, rev_bold) in [
        ("mixed-fwd", &mixed_u_path, &mixed_l_path, "ος", vec![None, Some(true)], vec![Some(true), None]),
        ("mixed-rev", &mixed_l_path, &mixed_u_path, "ΟΣ", vec![Some(true), None], vec![None, Some(true)]),
    ] {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: {res}");
        assert_eq!(body_shapes(&s.doc).len(), 1, "{label}: merge in place");
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        for (cmd, want_bold) in [("review.acceptAll", &rev_bold), ("review.rejectAll", &orig_bold)] {
            let mut reopened = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
            reopened.run(cmd, &json!({})).unwrap();
            let tb = reopened.doc.parts.get(&body_shapes(&reopened.doc)[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
            assert_eq!(tb.plain_text(), rev_t, "{label} {cmd}");
            assert_eq!(&char_bolds(tb), want_bold, "{label} {cmd}: per-char bold alignment mismatch");
        }
    }

    // (d) Host text edit alongside case-only "ΟΣ" -> "ος" with `caseChanges: false`:
    //     `word_diff` key consumer treats the textbox as unchanged (only 1 host change).
    let mut s_host = Session::new(crate::io::open_path(&upper_host).unwrap());
    let res_host = s_host.run("review.compare", &json!({ "path": lower_host.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
    assert_eq!(res_host["changes"].as_u64().unwrap(), 1, "host-only change expected: {res_host}");
    let tb = s_host.doc.parts.get(&body_shapes(&s_host.doc)[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
    assert!(tb.runs.iter().all(|r| r.props.ins.is_none() && r.props.del.is_none() && r.props.fmt_change.is_none()));
}

fn assert_alternating_bold_runs(p: &Paragraph, n: usize, label: &str) {
    assert_eq!(p.runs.len(), n, "{label}: expected {n} alternating runs");
    for (i, r) in p.runs.iter().enumerate() {
        assert_eq!(r.len, 1, "{label} run {i} len");
        let want = (i % 2 == 0).then_some(true);
        assert_eq!(r.props.bold, want, "{label} run {i} bold");
    }
}

fn assert_alternating_fmt_changes(p: &Paragraph, n: usize, rev_bold_even: Option<bool>, old_bold_even: Option<bool>, label: &str) {
    assert_eq!(p.runs.len(), n, "{label}: single-pass merge should yield exactly {n} alternating runs");
    assert_eq!(p.runs.iter().map(|r| r.len).sum::<usize>(), n);
    for (i, r) in p.runs.iter().enumerate() {
        assert_eq!(r.len, 1);
        if i % 2 == 0 {
            assert_eq!(r.props.bold, rev_bold_even, "{label} run {i} current bold");
            assert!(r.props.fmt_change.is_some(), "{label} run {i} must carry fmt_change");
            assert_eq!(r.props.fmt_change.as_ref().and_then(|c| c.old.bold), old_bold_even, "{label} run {i} old bold");
        } else {
            assert_eq!(r.props.bold, None, "{label} run {i} odd bold");
            assert!(r.props.fmt_change.is_none(), "{label} run {i} must have no fmt_change");
        }
    }
}

#[test]
fn normalized_formatting_applies_many_disjoint_run_edits_in_single_pass_with_exact_endpoints() {
    // PR #8106 fix3 finding 3:
    // Comparing N uppercase 'A's in alternating single-character bold/regular runs against N
    // lowercase 'a's in one regular run (and vice versa) under `caseChanges: false, formatting: true`
    // must produce exact alternating run structure and exact DOCX round-trip endpoints without
    // per-edit O(E * (R + E)) vector rebuilds.
    let template = vml_shape_template();
    const N_LARGE: usize = 4_000;
    const N_ROUNDTRIP: usize = 256;
    let bold_props = CharProps { bold: Some(true), ..Default::default() };

    let make_alternating_upper_doc = |n: usize| -> Document {
        let mut d = Document::new();
        let mut p = Paragraph::new();
        p.text = "A".repeat(n);
        p.runs = (0..n).map(|i| wordcraft_doc::Run { len: 1, props: if i % 2 == 0 { bold_props.clone() } else { CharProps::default() } }).collect();
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p)]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let make_uniform_lower_doc = |n: usize| -> Document {
        let mut d = Document::new();
        let p = Paragraph::with_text(&"a".repeat(n), CharProps::default());
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(p)]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(&template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
        d
    };

    let dir = TempTestDir::new("wc-6257-norm-fmt-single-pass");

    // 1. Structural check at N = 4,000 in both directions (2,000 disjoint run edits).
    let alt_large = dir.path("alt-large.docx");
    let uni_large = dir.path("uni-large.docx");
    crate::io::save_path(&alt_large, &make_alternating_upper_doc(N_LARGE)).unwrap();
    crate::io::save_path(&uni_large, &make_uniform_lower_doc(N_LARGE)).unwrap();

    for (label, orig_p, rev_p, want_text, expect_rev_bold_even, expect_old_bold_even) in [
        ("fwd-4000", &alt_large, &uni_large, "a".repeat(N_LARGE), None, Some(true)),
        ("rev-4000", &uni_large, &alt_large, "A".repeat(N_LARGE), Some(true), None),
    ] {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0, "{label}: {res}");
        let shapes = body_shapes(&s.doc);
        assert_eq!(shapes.len(), 1, "{label}: merge in place");
        let tb = s.doc.parts.get(&shapes[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap();
        assert_eq!(tb.text, want_text, "{label}: ignored case stays revised");
        assert_alternating_fmt_changes(tb, N_LARGE, expect_rev_bold_even, expect_old_bold_even, label);
    }

    // 2. Full DOCX round-trip + Accept All / Reject All in both directions.
    let alt_rt = dir.path("alt-rt.docx");
    let uni_rt = dir.path("uni-rt.docx");
    crate::io::save_path(&alt_rt, &make_alternating_upper_doc(N_ROUNDTRIP)).unwrap();
    crate::io::save_path(&uni_rt, &make_uniform_lower_doc(N_ROUNDTRIP)).unwrap();

    let round_trip_tb = |orig_p: &std::path::Path, rev_p: &std::path::Path, cmd: &str| -> Paragraph {
        let mut s = Session::new(crate::io::open_path(orig_p).unwrap());
        let res = s.run("review.compare", &json!({ "path": rev_p.to_string_lossy(), "caseChanges": false, "formatting": true })).unwrap();
        assert!(res["changes"].as_u64().unwrap() > 0);
        let out_bytes = wordcraft_docx::write(&s.doc).unwrap();
        let mut resolved = Session::new(wordcraft_docx::read(&out_bytes).unwrap());
        resolved.run(cmd, &json!({})).unwrap();
        resolved.doc.parts.get(&body_shapes(&resolved.doc)[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap().clone()
    };

    let fwd_acc = round_trip_tb(&alt_rt, &uni_rt, "review.acceptAll");
    assert_eq!(fwd_acc.text, "a".repeat(N_ROUNDTRIP));
    assert_eq!(fwd_acc.runs.len(), 1, "fwd acceptAll: should coalesce to 1 regular run");
    assert_eq!(fwd_acc.runs[0].props.bold, None);

    let fwd_rej = round_trip_tb(&alt_rt, &uni_rt, "review.rejectAll");
    assert_eq!(fwd_rej.text, "a".repeat(N_ROUNDTRIP), "fwd rejectAll: ignored case stays revised");
    assert_alternating_bold_runs(&fwd_rej, N_ROUNDTRIP, "fwd rejectAll");

    let rev_acc = round_trip_tb(&uni_rt, &alt_rt, "review.acceptAll");
    assert_eq!(rev_acc.text, "A".repeat(N_ROUNDTRIP));
    assert_alternating_bold_runs(&rev_acc, N_ROUNDTRIP, "rev acceptAll");

    let rev_rej = round_trip_tb(&uni_rt, &alt_rt, "review.rejectAll");
    assert_eq!(rev_rej.text, "A".repeat(N_ROUNDTRIP), "rev rejectAll: ignored case stays revised");
    assert_eq!(rev_rej.runs.len(), 1, "rev rejectAll: should coalesce to 1 regular run");
    assert_eq!(rev_rej.runs[0].props.bold, None);
}

// --- PR #8106 UNIFY verification suite (Sections 7.4 & 7.5) -------------------------------------

fn make_body_or_vml_doc(para: &Paragraph, in_vml: bool, template: &InlineObject, media: Option<(&str, Vec<u8>)>) -> Document {
    let mut d = Document::new();
    if let Some((key, bytes)) = media {
        d.media.insert(key.to_string(), Arc::new(bytes));
    }
    if in_vml {
        let sid = d.add_part(wordcraft_doc::PartKind::TextBox, vec![para_block(para.clone())]);
        let mut host = Paragraph::new();
        host.insert_object(0, shape_with_story(template, sid), &CharProps::default()).unwrap();
        d.body = vec![para_block(host)];
    } else {
        d.body = vec![para_block(para.clone())];
    }
    d
}

fn extract_target_para(doc: &Document, in_vml: bool) -> Paragraph {
    if in_vml {
        let shapes = body_shapes(doc);
        assert_eq!(shapes.len(), 1, "expected single in-place VML shape: {shapes:?}");
        doc.parts.get(&shapes[0].2.unwrap()).unwrap().blocks[0].as_para().unwrap().clone()
    } else {
        doc.body[0].as_para().unwrap().clone()
    }
}

fn run_compare_endpoints(
    orig: &Document,
    rev: &Document,
    in_vml: bool,
    params: &serde_json::Value,
    dir: &TempTestDir,
    tag: &str,
) -> (u64, Paragraph, Paragraph, Paragraph) {
    let rev_path = dir.path(&format!("{tag}-rev.docx"));
    crate::io::save_path(&rev_path, rev).unwrap();
    let mut s = if in_vml {
        let orig_path = dir.path(&format!("{tag}-orig.docx"));
        crate::io::save_path(&orig_path, orig).unwrap();
        Session::new(crate::io::open_path(&orig_path).unwrap())
    } else {
        Session::new(orig.clone())
    };
    let mut full_params = params.clone();
    full_params["path"] = json!(rev_path.to_string_lossy());
    let res = s.run("review.compare", &full_params).unwrap();
    let changes = res["changes"].as_u64().unwrap();
    let compared = extract_target_para(&s.doc, in_vml);

    let bytes = wordcraft_docx::write(&s.doc).unwrap();
    let mut acc = Session::new(wordcraft_docx::read(&bytes).unwrap());
    acc.run("review.acceptAll", &json!({})).unwrap();
    let mut rej = Session::new(wordcraft_docx::read(&bytes).unwrap());
    rej.run("review.rejectAll", &json!({})).unwrap();
    let (accepted, rejected) = (extract_target_para(&acc.doc, in_vml), extract_target_para(&rej.doc, in_vml));
    (changes, compared, accepted, rejected)
}

fn char_bolds(p: &Paragraph) -> Vec<Option<bool>> {
    p.text.char_indices().map(|(off, _)| p.props_of_char(off).bold).collect()
}

fn char_italics(p: &Paragraph) -> Vec<Option<bool>> {
    p.text.char_indices().map(|(off, _)| p.props_of_char(off).italic).collect()
}

fn has_text_revision(p: &Paragraph) -> bool {
    p.runs.iter().any(|r| r.props.ins.is_some() || r.props.del.is_some())
}

fn make_para_runs(runs: &[(&str, CharProps)]) -> Paragraph {
    let mut p = Paragraph::new();
    for (text, props) in runs {
        let at = p.len();
        p.insert_text(at, text, props).unwrap();
    }
    p
}

#[test]
fn unify_reproducer_final_sigma_plain_and_bold() {
    // Sections 7.4 / 7.5 item 1:
    // "ΟΣ" <-> "οσ" (plain, bold 2nd letter on both sides, and bold-only-on-revised),
    // caseChanges=false, level=character & word, formatting=true & false, both directions,
    // body & VML DOCX round-trip.
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-sigma");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let os_plain = Paragraph::with_text("ΟΣ", reg.clone());
    let os_nonfinal_plain = Paragraph::with_text("οσ", reg.clone());
    let kalos_upper = Paragraph::with_text("ΚΑΛΟΣ.", reg.clone());
    let kalos_nonfinal = Paragraph::with_text("καλοσ.", reg.clone());
    let os_bold2 = make_para_runs(&[("Ο", reg.clone()), ("Σ", bold.clone())]);
    let os_nonfinal_bold2 = make_para_runs(&[("ο", reg.clone()), ("σ", bold.clone())]);

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (dir_label, orig_p, rev_p) in [
            ("fwd", &os_plain, &os_nonfinal_plain),
            ("rev", &os_nonfinal_plain, &os_plain),
            ("kalos-fwd", &kalos_upper, &kalos_nonfinal),
            ("kalos-rev", &kalos_nonfinal, &kalos_upper),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "caseChanges": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s1a-{tag_n}"),
                    );
                    assert!(changes > 0, "plain sigma {dir_label} vml={in_vml} fmt={fmt} level={level}: must report changes");
                    assert!(
                        has_text_revision(&compared),
                        "plain sigma {dir_label} vml={in_vml} fmt={fmt} level={level}: must emit tracked revisions"
                    );
                    assert_eq!(acc.plain_text(), rev_p.plain_text(), "plain sigma {dir_label} vml={in_vml} fmt={fmt} level={level} accept raw");
                    assert_eq!(rej.plain_text(), orig_p.plain_text(), "plain sigma {dir_label} vml={in_vml} fmt={fmt} level={level} reject raw");
                }
            }
        }

        for (label, orig_p, rev_p, want_orig_bold, want_rev_bold) in [
            ("both-bold-fwd", &os_bold2, &os_nonfinal_bold2, vec![None, Some(true)], vec![None, Some(true)]),
            ("both-bold-rev", &os_nonfinal_bold2, &os_bold2, vec![None, Some(true)], vec![None, Some(true)]),
            ("rev-only-bold-fwd", &os_plain, &os_nonfinal_bold2, vec![None, None], vec![None, Some(true)]),
            ("rev-only-bold-rev", &os_nonfinal_bold2, &os_plain, vec![None, Some(true)], vec![None, None]),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "caseChanges": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s1b-{tag_n}"),
                    );
                    assert!(changes > 0, "{label} vml={in_vml} fmt={fmt} level={level}");
                    assert!(has_text_revision(&compared), "{label} vml={in_vml} fmt={fmt} level={level}: non-empty diff");
                    assert_eq!(acc.plain_text(), rev_p.plain_text(), "{label} vml={in_vml} fmt={fmt} level={level} accept raw text");
                    assert_eq!(rej.plain_text(), orig_p.plain_text(), "{label} vml={in_vml} fmt={fmt} level={level} reject raw text");
                    assert_eq!(char_bolds(&acc), want_rev_bold, "{label} vml={in_vml} fmt={fmt} level={level} accept bold");
                    assert_eq!(char_bolds(&rej), want_orig_bold, "{label} vml={in_vml} fmt={fmt} level={level} reject bold");
                }
            }
        }
    }
}

#[test]
fn unify_reproducer_final_sigma_context_pairs() {
    // Sections 7.4 / 7.5 item 2 (suffix policy resolved explicitly for PR #8106 unify-fix2 §2):
    // - "ΟΣ A" <-> "ος B" with caseChanges=false: the first word "ΟΣ"/"ος" is an UNCHANGED word
    //   whose contextual lowercase keys both equal "ος", so it is NOT tracked as a text revision
    //   (no spurious sigma edit) and retains the revised casing on Accept/Reject ("ος B" / "ος A"
    //   forward, "ΟΣ A" / "ΟΣ B" reverse) — consistent with "Ος B" <-> "ΟΣ B" reporting 0 changes
    //   and "A\tB X" <-> "A B Y" keeping the revised delimiter on Same. Only the edited word
    //   ("A" <-> "B") is tracked; raw strings are verified after DOCX reopen in both body and VML.
    // - "Ος B" <-> "ΟΣ B" with caseChanges=false: 0 changes, revised spelling at both endpoints.
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-sigma-ctx");
    let reg = CharProps::default();

    let os_a = Paragraph::with_text("ΟΣ A", reg.clone());
    let os_b = Paragraph::with_text("ος B", reg.clone());
    let mixed_os_b = Paragraph::with_text("Ος B", reg.clone());
    let upper_os_b = Paragraph::with_text("ΟΣ B", reg.clone());

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (dir_label, orig_p, rev_p, want_acc, want_rej) in [("fwd", &os_a, &os_b, "ος B", "ος A"), ("rev", &os_b, &os_a, "ΟΣ A", "ΟΣ B")] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "caseChanges": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s2a-{tag_n}"),
                    );
                    assert!(changes > 0, "os-a-b {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    let del_text: String = compared.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| &compared.text[r]).collect();
                    let ins_text: String = compared.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| &compared.text[r]).collect();
                    assert!(!del_text.contains('Σ') && !del_text.contains('ς'), "no spurious sigma edit: del={del_text:?} ins={ins_text:?}");
                    assert_eq!(acc.plain_text(), want_acc, "os-a-b {dir_label} vml={in_vml} fmt={fmt} level={level} accept");
                    assert_eq!(rej.plain_text(), want_rej, "os-a-b {dir_label} vml={in_vml} fmt={fmt} level={level} reject");
                }
            }
        }

        for (dir_label, orig_p, rev_p) in [("fwd", &mixed_os_b, &upper_os_b), ("rev", &upper_os_b, &mixed_os_b)] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "caseChanges": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s2b-{tag_n}"),
                    );
                    assert_eq!(changes, 0, "equal-sigma {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    assert!(!has_text_revision(&compared));
                    assert_eq!(acc.plain_text(), rev_p.plain_text());
                    assert_eq!(rej.plain_text(), rev_p.plain_text());
                }
            }
        }
    }
}

#[test]
fn character_compare_restores_sigma_across_word_splits_and_joins() {
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-sigma-split-join");
    for (case, (original, revised)) in [("οσ", "ο Σ"), ("ο Σ", "οσ"), ("ο ς", "ΟΣ"), ("ΟΣ", "ο αΣ")].into_iter().enumerate() {
        let original_para = Paragraph::with_text(original, CharProps::default());
        let revised_para = Paragraph::with_text(revised, CharProps::default());
        for in_vml in [false, true] {
            let orig_doc = make_body_or_vml_doc(&original_para, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(&revised_para, in_vml, &template, None);
            for formatting in [false, true] {
                let (_, _, accepted, rejected) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "caseChanges": false, "formatting": formatting, "level": "character" }),
                    &dir,
                    &format!("{case}-{in_vml}-{formatting}"),
                );
                assert_eq!(accepted.text, revised, "Accept {original:?} → {revised:?}, vml={in_vml}, formatting={formatting}");
                assert_eq!(
                    rejected.text,
                    original,
                    "Reject {original:?} → {revised:?}, vml={in_vml}, formatting={formatting}; lowercase {:?} vs {:?}",
                    rejected.text.to_lowercase(),
                    original.to_lowercase()
                );
            }
        }
    }
}

#[test]
fn unify_reproducer_same_token_intra_word_bold_and_shifted_eszett() {
    // Sections 7.4 / 7.5 items 3 & 4:
    // - "foo bar" <-> "baz bar" with bold "r" (Op::Same preserves intra-word bold in formatting=true & false).
    // - "X aẞbcd" <-> "Y aßbcd" with intra-word bold/italic across shifted byte offsets (caseChanges=false & true).
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-intraword");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };
    let italic = CharProps { italic: Some(true), ..Default::default() };

    let foo_bar_bold_r = make_para_runs(&[("foo ba", reg.clone()), ("r", bold.clone())]);
    let baz_bar_bold_r = make_para_runs(&[("baz ba", reg.clone()), ("r", bold.clone())]);
    let baz_bar_reg_r = Paragraph::with_text("baz bar", reg.clone());

    let x_esz_bold_b = make_para_runs(&[("X aẞ", reg.clone()), ("b", bold.clone()), ("cd", reg.clone())]);
    let y_esz_ital_d = make_para_runs(&[("Y aßbc", reg.clone()), ("d", italic.clone())]);

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        // 3a. "foo ba[r]" <-> "baz ba[r]" (bold "r" on both sides)
        for (dir_label, orig_p, rev_p) in [("fwd", &foo_bar_bold_r, &baz_bar_bold_r), ("rev", &baz_bar_bold_r, &foo_bar_bold_r)] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, _, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s3a-{tag_n}"),
                    );
                    assert!(changes > 0, "foo-bar {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    assert_eq!(acc.plain_text(), rev_p.plain_text());
                    assert_eq!(rej.plain_text(), orig_p.plain_text());
                    assert_eq!(char_bolds(&acc), vec![None, None, None, None, None, None, Some(true)], "accept keeps bold 'r'");
                    assert_eq!(char_bolds(&rej), vec![None, None, None, None, None, None, Some(true)], "reject keeps bold 'r'");
                }
            }
        }

        // 3b. "foo ba[r]" <-> "baz bar" (bold "r" removed on revised, formatting=true tracks fmt_change)
        for (dir_label, orig_p, rev_p, want_orig_bold, want_rev_bold) in [
            ("fwd", &foo_bar_bold_r, &baz_bar_reg_r, vec![None, None, None, None, None, None, Some(true)], vec![None; 7]),
            ("rev", &baz_bar_reg_r, &foo_bar_bold_r, vec![None; 7], vec![None, None, None, None, None, None, Some(true)]),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for level in ["word", "character"] {
                tag_n += 1;
                let (changes, _, acc, rej) =
                    run_compare_endpoints(&orig_doc, &rev_doc, in_vml, &json!({ "formatting": true, "level": level }), &dir, &format!("s3b-{tag_n}"));
                assert!(changes > 0, "foo-bar-fmt {dir_label} vml={in_vml} level={level}");
                assert_eq!(char_bolds(&acc), want_rev_bold);
                assert_eq!(char_bolds(&rej), want_orig_bold);
            }
        }

        // 4. "X aẞ[b]cd" <-> "Y aßbc[d]" (caseChanges=false AND caseChanges=true)
        for (dir_label, orig_p, rev_p, orig_b, orig_i, rev_b, rev_i) in [
            (
                "fwd",
                &x_esz_bold_b,
                &y_esz_ital_d,
                vec![None, None, None, None, Some(true), None, None],
                vec![None; 7],
                vec![None; 7],
                vec![None, None, None, None, None, None, Some(true)],
            ),
            (
                "rev",
                &y_esz_ital_d,
                &x_esz_bold_b,
                vec![None; 7],
                vec![None, None, None, None, None, None, Some(true)],
                vec![None, None, None, None, Some(true), None, None],
                vec![None; 7],
            ),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for case_flag in [false, true] {
                for fmt in [true, false] {
                    for level in ["word", "character"] {
                        tag_n += 1;
                        let (changes, _, acc, rej) = run_compare_endpoints(
                            &orig_doc,
                            &rev_doc,
                            in_vml,
                            &json!({ "caseChanges": case_flag, "formatting": fmt, "level": level }),
                            &dir,
                            &format!("s4-{tag_n}"),
                        );
                        assert!(changes > 0, "esz {dir_label} vml={in_vml} case={case_flag} fmt={fmt} level={level}");
                        assert_eq!(acc.plain_text(), rev_p.plain_text());
                        assert_eq!(char_bolds(&acc), rev_b, "esz accept bold");
                        assert_eq!(char_italics(&acc), rev_i, "esz accept italic");
                        if fmt || (case_flag && level == "word") {
                            assert_eq!(char_bolds(&rej), orig_b, "esz {dir_label} vml={in_vml} case={case_flag} fmt={fmt} level={level} reject bold");
                            assert_eq!(
                                char_italics(&rej),
                                orig_i,
                                "esz {dir_label} vml={in_vml} case={case_flag} fmt={fmt} level={level} reject italic"
                            );
                        } else {
                            // fmt=false and 'b'/'d' are Op::Same (word+case=false, or char): revised formatting wins
                            assert_eq!(char_bolds(&rej), rev_b);
                            assert_eq!(char_italics(&rej), rev_i);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn unify_reproducer_whitespace_bookmark_trailing_word_and_tab() {
    // Sections 7.4 / 7.5 items 5, 6, 7:
    // - "A " + Bookmark + "B" <-> "A" + Bookmark + "B" (whiteSpace=false)
    // - "hello world" <-> "hello" (whiteSpace=false; Reject must restore "hello world", not "helloworld")
    // - "A\tB X" <-> "A B Y" (whiteSpace=false; "A\tB" aligns cleanly against "A B")
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-ws");
    let reg = CharProps::default();

    let make_bmk_para = |prefix: &str| -> Paragraph {
        let mut p = Paragraph::with_text(prefix, reg.clone());
        let at = p.len();
        p.insert_object(at, InlineObject::BookmarkStart { name: "bm1".into() }, &reg).unwrap();
        let at = p.len();
        p.insert_object(at, InlineObject::BookmarkEnd { name: "bm1".into() }, &reg).unwrap();
        let at = p.len();
        p.insert_text(at, "B", &reg).unwrap();
        p
    };

    let bmk_space = make_bmk_para("A ");
    let bmk_tight = make_bmk_para("A");
    let hw_two = Paragraph::with_text("hello world", reg.clone());
    let hw_one = Paragraph::with_text("hello", reg.clone());
    let tab_x = Paragraph::with_text("A\tB X", reg.clone());
    let spc_y = Paragraph::with_text("A B Y", reg.clone());

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        // 5. "A " + Bookmark + "B" <-> "A" + Bookmark + "B"
        for (dir_label, orig_p, rev_p) in [("fwd", &bmk_space, &bmk_tight), ("rev", &bmk_tight, &bmk_space)] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "whiteSpace": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s5-{tag_n}"),
                    );
                    assert!(changes > 0, "bmk {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    assert!(has_text_revision(&compared), "bmk {dir_label} vml={in_vml} fmt={fmt} level={level}: no ghost 0-rev diff");
                    assert_eq!(acc.plain_text(), rev_p.plain_text(), "bmk accept text");
                    assert_eq!(rej.plain_text(), orig_p.plain_text(), "bmk reject text");
                    assert!(acc.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { .. })), "bmk accept keeps bookmark");
                    assert!(rej.objects.iter().any(|o| matches!(o, InlineObject::BookmarkStart { .. })), "bmk reject keeps bookmark");
                }
            }
        }

        // 6. "hello world" <-> "hello"
        for (dir_label, orig_p, rev_p) in [("fwd", &hw_two, &hw_one), ("rev", &hw_one, &hw_two)] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, _, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "whiteSpace": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s6-{tag_n}"),
                    );
                    assert!(changes > 0, "hw {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    assert_eq!(acc.plain_text(), rev_p.plain_text(), "hw {dir_label} vml={in_vml} fmt={fmt} level={level} accept");
                    assert_eq!(rej.plain_text(), orig_p.plain_text(), "hw {dir_label} vml={in_vml} fmt={fmt} level={level} reject");
                }
            }
        }

        // 7. "A\tB X" <-> "A B Y"
        for (dir_label, orig_p, rev_p, want_acc, want_rej) in [("fwd", &tab_x, &spc_y, "A B Y", "A B X"), ("rev", &spc_y, &tab_x, "A\tB X", "A\tB Y")]
        {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for fmt in [true, false] {
                for level in ["word", "character"] {
                    tag_n += 1;
                    let (changes, compared, acc, rej) = run_compare_endpoints(
                        &orig_doc,
                        &rev_doc,
                        in_vml,
                        &json!({ "whiteSpace": false, "formatting": fmt, "level": level }),
                        &dir,
                        &format!("s7-{tag_n}"),
                    );
                    assert!(changes > 0, "tab {dir_label} vml={in_vml} fmt={fmt} level={level}");
                    let del_text: String = compared.run_ranges().filter(|(_, c)| c.del.is_some()).map(|(r, _)| &compared.text[r]).collect();
                    let ins_text: String = compared.run_ranges().filter(|(_, c)| c.ins.is_some()).map(|(r, _)| &compared.text[r]).collect();
                    assert!(!del_text.contains('A') && !del_text.contains('B'), "A/B must match cleanly: del={del_text:?} ins={ins_text:?}");
                    assert_eq!(acc.plain_text(), want_acc, "tab {dir_label} vml={in_vml} fmt={fmt} level={level} accept");
                    assert_eq!(rej.plain_text(), want_rej, "tab {dir_label} vml={in_vml} fmt={fmt} level={level} reject");
                }
            }
        }
    }
}

#[test]
fn unify_reproducer_combining_dot_conflict() {
    // Sections 7.4 / 7.5 item 8 (fix3 silent loss #1) + word_diff token-level FormatConflict:
    // - i + bold U+0307 <-> regular İ (caseChanges=false, formatting=true & false)
    // - "X i"+bold("\u{307}") <-> "Y İ" (Op::Same FormatConflict inside word_diff)
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-dot");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let i_bold_dot = make_para_runs(&[("i", reg.clone()), ("\u{307}", bold.clone())]);
    let cap_i_dot = Paragraph::with_text("İ", reg.clone());
    let x_i_dot = make_para_runs(&[("X i", reg.clone()), ("\u{307}", bold.clone())]);
    let y_cap_i = Paragraph::with_text("Y İ", reg.clone());

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (dir_label, orig_p, rev_p, want_acc_text, want_acc_bold, want_rej_text, want_rej_bold) in [
            ("split-to-precomposed", &i_bold_dot, &cap_i_dot, "İ", vec![None], "i\u{307}", vec![None, Some(true)]),
            ("precomposed-to-split", &cap_i_dot, &i_bold_dot, "i\u{307}", vec![None, Some(true)], "i\u{307}", vec![None, None]),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for level in ["word", "character"] {
                tag_n += 1;
                let (changes, _, acc, rej) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "caseChanges": false, "formatting": true, "level": level }),
                    &dir,
                    &format!("s8-fmt-{tag_n}"),
                );
                assert!(changes > 0, "dot {dir_label} vml={in_vml} level={level}: must detect formatting difference");
                assert_eq!(acc.plain_text(), want_acc_text, "dot {dir_label} vml={in_vml} level={level} accept text");
                assert_eq!(char_bolds(&acc), want_acc_bold, "dot {dir_label} vml={in_vml} level={level} accept bold");
                assert_eq!(rej.plain_text(), want_rej_text, "dot {dir_label} vml={in_vml} level={level} reject text");
                assert_eq!(char_bolds(&rej), want_rej_bold, "dot {dir_label} vml={in_vml} level={level} reject bold");

                tag_n += 1;
                let (changes_nf, _, acc_nf, rej_nf) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "caseChanges": false, "formatting": false, "level": level }),
                    &dir,
                    &format!("s8-nofmt-{tag_n}"),
                );
                assert_eq!(changes_nf, 0, "dot {dir_label} vml={in_vml} level={level} fmt=false: expected 0 changes");
                assert_eq!(acc_nf.plain_text(), want_acc_text);
                assert_eq!(rej_nf.plain_text(), want_acc_text);
            }
        }

        // Token-level Op::Same FormatConflict inside word_diff: "X i"+bold("\u{307}") -> "Y İ"
        tag_n += 1;
        let (changes, _, acc, rej) = run_compare_endpoints(
            &make_body_or_vml_doc(&x_i_dot, in_vml, &template, None),
            &make_body_or_vml_doc(&y_cap_i, in_vml, &template, None),
            in_vml,
            &json!({ "caseChanges": false, "formatting": true, "level": "word" }),
            &dir,
            &format!("s9c-{tag_n}"),
        );
        assert!(changes > 0, "tok-conflict vml={in_vml}");
        assert_eq!(acc.plain_text(), "Y İ");
        assert_eq!(char_bolds(&acc), vec![None, None, None]);
        assert_eq!(rej.plain_text(), "X i\u{307}");
        assert_eq!(char_bolds(&rej), vec![None, None, None, Some(true)]);
    }
}

#[test]
fn unify_reproducer_second_space_and_edge_whitespace_bold() {
    // Sections 7.4 / 7.5 item 9 (fix3 silent loss #2):
    // - "A  B" (bold 2nd space) <-> regular "A  B" AND <-> regular "a  b" (whiteSpace=false, caseChanges=false)
    // - "A  B" (bold 2nd space) <-> "A B" (reg) collapsed conflict
    // - bold(" ")+"A" <-> "A" edge-whitespace conflict
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-sp2");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let ab_bold_sp2 = make_para_runs(&[("A ", reg.clone()), (" ", bold.clone()), ("B", reg.clone())]);
    let ab_reg = Paragraph::with_text("A  B", reg.clone());
    let ab_lower_reg = Paragraph::with_text("a  b", reg.clone());
    let ab_one_space_reg = Paragraph::with_text("A B", reg.clone());
    let bold_lead = make_para_runs(&[(" ", bold.clone()), ("A", reg.clone())]);
    let bare_a = Paragraph::with_text("A", reg.clone());

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (label, orig_p, rev_p, orig_bold, rev_bold) in [
            ("same-case-fwd", &ab_bold_sp2, &ab_reg, vec![None, None, Some(true), None], vec![None; 4]),
            ("same-case-rev", &ab_reg, &ab_bold_sp2, vec![None; 4], vec![None, None, Some(true), None]),
            ("diff-case-fwd", &ab_bold_sp2, &ab_lower_reg, vec![None, None, Some(true), None], vec![None; 4]),
            ("diff-case-rev", &ab_lower_reg, &ab_bold_sp2, vec![None; 4], vec![None, None, Some(true), None]),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for level in ["word", "character"] {
                tag_n += 1;
                let (changes, _, acc, rej) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "caseChanges": false, "whiteSpace": false, "formatting": true, "level": level }),
                    &dir,
                    &format!("s9-fmt-{tag_n}"),
                );
                assert!(changes > 0, "sp2 {label} vml={in_vml} level={level}: must detect bold 2nd space");
                assert_eq!(acc.plain_text(), rev_p.plain_text(), "sp2 {label} accept text");
                assert_eq!(char_bolds(&acc), rev_bold, "sp2 {label} vml={in_vml} level={level} accept bold");
                assert_eq!(char_bolds(&rej), orig_bold, "sp2 {label} vml={in_vml} level={level} reject bold");

                tag_n += 1;
                let (changes_nf, _, _, _) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "caseChanges": false, "whiteSpace": false, "formatting": false, "level": level }),
                    &dir,
                    &format!("s9-nofmt-{tag_n}"),
                );
                assert_eq!(changes_nf, 0, "sp2 {label} vml={in_vml} level={level} fmt=false: expected 0 changes");
            }
        }

        for (dir_label, orig_p, rev_p, want_acc_bold, want_rej_bold) in [
            ("2-to-1", &ab_bold_sp2, &ab_one_space_reg, vec![None; 3], vec![None, None, Some(true), None]),
            ("1-to-2", &ab_one_space_reg, &ab_bold_sp2, vec![None, None, Some(true), None], vec![None; 4]),
        ] {
            tag_n += 1;
            let (changes, _, acc, rej) = run_compare_endpoints(
                &make_body_or_vml_doc(orig_p, in_vml, &template, None),
                &make_body_or_vml_doc(rev_p, in_vml, &template, None),
                in_vml,
                &json!({ "whiteSpace": false, "formatting": true }),
                &dir,
                &format!("s9b-{tag_n}"),
            );
            assert!(changes > 0, "sp2-collapse {dir_label} vml={in_vml}");
            assert_eq!(char_bolds(&acc), want_acc_bold, "sp2-collapse {dir_label} vml={in_vml} accept bold");
            assert_eq!(char_bolds(&rej), want_rej_bold, "sp2-collapse {dir_label} vml={in_vml} reject bold");
        }

        for (dir_label, orig_p, rev_p, want_acc_bold, want_rej_bold) in [
            ("lead-to-bare", &bold_lead, &bare_a, vec![None], vec![Some(true), None]),
            ("bare-to-lead", &bare_a, &bold_lead, vec![Some(true), None], vec![None]),
        ] {
            tag_n += 1;
            let (changes, _, acc, rej) = run_compare_endpoints(
                &make_body_or_vml_doc(orig_p, in_vml, &template, None),
                &make_body_or_vml_doc(rev_p, in_vml, &template, None),
                in_vml,
                &json!({ "whiteSpace": false, "formatting": true }),
                &dir,
                &format!("s9d-{tag_n}"),
            );
            assert!(changes > 0, "edge-ws {dir_label} vml={in_vml}");
            assert_eq!(acc.plain_text(), rev_p.plain_text());
            assert_eq!(rej.plain_text(), orig_p.plain_text());
            assert_eq!(char_bolds(&acc), want_acc_bold, "edge-ws {dir_label} vml={in_vml} accept bold");
            assert_eq!(char_bolds(&rej), want_rej_bold, "edge-ws {dir_label} vml={in_vml} reject bold");
        }
    }
}

#[test]
fn unify_reproducer_moved_image_and_expanded_field_object_boundaries() {
    // Section 7.5 item 10 + TokPiece::Expanded safety:
    // - "A" + Image + " B" <-> "A " + Image + "B" in body and VML textbox (DOCX round-trip, both
    //   directions, both formatting settings, both levels, both whiteSpace settings).
    // - Expanded text-bearing object (Field + PositionalTab) never leaks U+FFFC or panics.
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-img");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };
    let png_bytes: Vec<u8> = vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00,
        0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0B, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x60, 0x00,
        0x02, 0x00, 0x00, 0x05, 0x00, 0x01, 0xE2, 0x26, 0x05, 0x9B, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];
    let img = InlineObject::Image {
        media: "media/dot.png".into(),
        w: 12.0,
        h: 12.0,
        alt: String::new(),
        float: wordcraft_doc::para::Float::default(),
        crop: [0.0; 4],
        fx: wordcraft_doc::picfx::PicFx::default(),
        ole: None,
    };

    let mut img_before_sp = Paragraph::with_text("A", reg.clone());
    let at = img_before_sp.len();
    img_before_sp.insert_object(at, img.clone(), &reg).unwrap();
    let at = img_before_sp.len();
    img_before_sp.insert_text(at, " B", &reg).unwrap();

    let mut img_after_sp = Paragraph::with_text("A ", reg.clone());
    let at = img_after_sp.len();
    img_after_sp.insert_object(at, img.clone(), &reg).unwrap();
    let at = img_after_sp.len();
    img_after_sp.insert_text(at, "B", &reg).unwrap();

    let img_prefix = |p: &Paragraph| -> String {
        let off = p.object_offsets().first().copied().expect("image marker must exist");
        p.text[..off].to_string()
    };

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (dir_label, orig_p, rev_p, want_orig_pref, want_rev_pref) in
            [("fwd", &img_before_sp, &img_after_sp, "A", "A "), ("rev", &img_after_sp, &img_before_sp, "A ", "A")]
        {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, Some(("media/dot.png", png_bytes.clone())));
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, Some(("media/dot.png", png_bytes.clone())));
            for ws in [true, false] {
                for fmt in [true, false] {
                    for level in ["word", "character"] {
                        tag_n += 1;
                        let (changes, compared, acc, rej) = run_compare_endpoints(
                            &orig_doc,
                            &rev_doc,
                            in_vml,
                            &json!({ "whiteSpace": ws, "formatting": fmt, "level": level }),
                            &dir,
                            &format!("s10-{tag_n}"),
                        );
                        assert!(changes > 0, "img {dir_label} vml={in_vml} ws={ws} fmt={fmt} level={level}: must detect moved image");
                        assert!(has_text_revision(&compared), "img {dir_label} vml={in_vml} ws={ws} fmt={fmt} level={level}: non-empty diff");
                        assert_eq!(acc.objects.len(), 1, "img accept object count");
                        assert_eq!(rej.objects.len(), 1, "img reject object count");
                        assert_eq!(img_prefix(&acc), want_rev_pref, "img {dir_label} vml={in_vml} ws={ws} fmt={fmt} level={level} accept prefix");
                        assert_eq!(img_prefix(&rej), want_orig_pref, "img {dir_label} vml={in_vml} ws={ws} fmt={fmt} level={level} reject prefix");
                    }
                }
            }
        }
    }

    // Expanded object safety: Field mixed into a word alongside plain text never slices across OBJ.
    let mut field_orig = Paragraph::with_text("pre", reg.clone());
    let at = field_orig.len();
    field_orig
        .insert_object(
            at,
            InlineObject::Field { instr: "X".into(), result: "MID".into(), locked: false, dirty: false, code: false, form: String::new() },
            &bold,
        )
        .unwrap();
    let at = field_orig.len();
    field_orig.insert_text(at, "post old", &reg).unwrap();

    let field_rev = Paragraph::with_text("premidpost new", reg.clone());
    let mut s = Session::new(make_body_or_vml_doc(&field_orig, false, &template, None));
    let rev_path = dir.path("field-rev.docx");
    crate::io::save_path(&rev_path, &make_body_or_vml_doc(&field_rev, false, &template, None)).unwrap();
    let res = s
        .run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "caseChanges": false, "whiteSpace": false, "formatting": true }))
        .unwrap();
    assert!(res["changes"].as_u64().unwrap() > 0);
    let p = s.doc.body[0].as_para().unwrap();
    assert!(!p.text.contains(wordcraft_doc::para::OBJ), "expanded field tokens must never leak U+FFFC into text runs");
    assert_eq!(p.final_text(), "premidpost new");
}

#[test]
fn unify_reproducer_whitespace_utf8_boundary_conflict() {
    // PR #8106 unify-fix2 finding 1:
    // Equal byte lengths ("  " vs "\u{00A0}", both 2 UTF-8 bytes) where an old run boundary
    // (between the two ASCII spaces) falls inside the multi-byte NBSP in the revised paragraph
    // must never slice mid-codepoint and panic; with formatting=true it falls back to reversible
    // Del+Ins on the conflicting direction, and completes cleanly in both directions, body + VML,
    // word + character level, both matched-paragraph and changed-suffix token paths.
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-ws-utf8");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let ab_bold_sp2 = make_para_runs(&[("A ", reg.clone()), (" ", bold.clone()), ("B", reg.clone())]);
    let ab_nbsp_reg = Paragraph::with_text("A\u{00A0}B", reg.clone());
    let ab_bold_sp2_old = make_para_runs(&[("A ", reg.clone()), (" ", bold.clone()), ("B old", reg.clone())]);
    let ab_nbsp_reg_new = Paragraph::with_text("A\u{00A0}B new", reg.clone());

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        // 1. Matched-paragraph path: "A "+bold(" ")+"B" <-> "A\u{00A0}B"
        for (dir_label, orig_p, rev_p, want_acc_text, want_acc_bold, want_rej_text, want_rej_bold) in [
            ("fwd", &ab_bold_sp2, &ab_nbsp_reg, "A\u{00A0}B", vec![None; 3], "A  B", vec![None, None, Some(true), None]),
            ("rev", &ab_nbsp_reg, &ab_bold_sp2, "A  B", vec![None, None, Some(true), None], "A  B", vec![None; 4]),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for level in ["word", "character"] {
                tag_n += 1;
                let (changes, _, acc, rej) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "whiteSpace": false, "formatting": true, "level": level }),
                    &dir,
                    &format!("ws-utf8-m-fmt-{tag_n}"),
                );
                assert!(changes > 0, "ws-utf8 matched {dir_label} vml={in_vml} level={level}: must report formatting change");
                assert_eq!(acc.plain_text(), want_acc_text, "ws-utf8 matched {dir_label} vml={in_vml} level={level} accept text");
                assert_eq!(char_bolds(&acc), want_acc_bold, "ws-utf8 matched {dir_label} vml={in_vml} level={level} accept bold");
                assert_eq!(rej.plain_text(), want_rej_text, "ws-utf8 matched {dir_label} vml={in_vml} level={level} reject text");
                assert_eq!(char_bolds(&rej), want_rej_bold, "ws-utf8 matched {dir_label} vml={in_vml} level={level} reject bold");

                tag_n += 1;
                let (changes_nf, _, acc_nf, rej_nf) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "whiteSpace": false, "formatting": false, "level": level }),
                    &dir,
                    &format!("ws-utf8-m-nofmt-{tag_n}"),
                );
                assert_eq!(changes_nf, 0, "ws-utf8 matched {dir_label} vml={in_vml} level={level} fmt=false: expected 0 changes");
                assert_eq!(acc_nf.plain_text(), want_acc_text);
                assert_eq!(rej_nf.plain_text(), want_acc_text);
            }
        }

        // 2. Changed-suffix token path: "A "+bold(" ")+"B old" <-> "A\u{00A0}B new"
        for (dir_label, orig_p, rev_p, want_acc_text, want_acc_bold, want_rej_text, want_rej_bold) in [
            (
                "fwd",
                &ab_bold_sp2_old,
                &ab_nbsp_reg_new,
                "A\u{00A0}B new",
                vec![None; 7],
                "A  B old",
                vec![None, None, Some(true), None, None, None, None, None],
            ),
            (
                "rev",
                &ab_nbsp_reg_new,
                &ab_bold_sp2_old,
                "A  B old",
                vec![None, None, Some(true), None, None, None, None, None],
                "A  B new",
                vec![None; 8],
            ),
        ] {
            let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
            let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);
            for level in ["word", "character"] {
                tag_n += 1;
                let (changes, _, acc, rej) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "whiteSpace": false, "formatting": true, "level": level }),
                    &dir,
                    &format!("ws-utf8-s-fmt-{tag_n}"),
                );
                assert!(changes > 0, "ws-utf8 suffix {dir_label} vml={in_vml} level={level}");
                assert_eq!(acc.plain_text(), want_acc_text, "ws-utf8 suffix {dir_label} vml={in_vml} level={level} accept text");
                assert_eq!(char_bolds(&acc), want_acc_bold, "ws-utf8 suffix {dir_label} vml={in_vml} level={level} accept bold");
                assert_eq!(rej.plain_text(), want_rej_text, "ws-utf8 suffix {dir_label} vml={in_vml} level={level} reject text");
                assert_eq!(char_bolds(&rej), want_rej_bold, "ws-utf8 suffix {dir_label} vml={in_vml} level={level} reject bold");

                tag_n += 1;
                let (changes_nf, _, acc_nf, rej_nf) = run_compare_endpoints(
                    &orig_doc,
                    &rev_doc,
                    in_vml,
                    &json!({ "whiteSpace": false, "formatting": false, "level": level }),
                    &dir,
                    &format!("ws-utf8-s-nofmt-{tag_n}"),
                );
                assert!(changes_nf > 0, "ws-utf8 suffix {dir_label} vml={in_vml} level={level} fmt=false");
                assert_eq!(acc_nf.plain_text(), want_acc_text);
                assert_eq!(rej_nf.plain_text().split_whitespace().collect::<Vec<_>>(), orig_p.plain_text().split_whitespace().collect::<Vec<_>>());
            }
        }
    }
}

#[test]
fn unify_reproducer_expanded_field_alignment_linear_scaling() {
    // PR #8106 unify-fix2 finding 3:
    // Expanded-field alignment must scale linearly Θ(n) rather than rescanning `sub_spans` from 0
    // for every matched token (Θ(n²)). Verifies structural work counters (no wall-clock checks)
    // plus Accept/Reject correctness in both directions, both whitespace settings, word + character
    // level, and body + VML.
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-field-scale");
    let reg = CharProps::default();
    let bold = CharProps { bold: Some(true), ..Default::default() };

    let make_field_para = |result: String, suffix: &str, field_props: &CharProps| -> Paragraph {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Field { instr: "MERGEFIELD F".into(), result, locked: false, dirty: false, code: false, form: String::new() },
            field_props,
        )
        .unwrap();
        let at = p.len();
        p.insert_text(at, suffix, &reg).unwrap();
        p
    };

    let run_field_case = |n: usize, reverse: bool, in_vml: bool, ws: bool, level: &str, tag: &str| {
        let orig_raw = make_field_para("A ".repeat(n), "old", &bold);
        let rev_raw = make_field_para("a ".repeat(n), "new", &reg);
        let (orig_p, rev_p) = if reverse { (&rev_raw, &orig_raw) } else { (&orig_raw, &rev_raw) };
        let orig_doc = make_body_or_vml_doc(orig_p, in_vml, &template, None);
        let rev_doc = make_body_or_vml_doc(rev_p, in_vml, &template, None);

        let rev_path = dir.path(&format!("{tag}-rev.docx"));
        crate::io::save_path(&rev_path, &rev_doc).unwrap();

        let mut s = Session::new(orig_doc);
        crate::cmd::tools::compare::reset_compare_align_stats_for_test();
        let res = s
            .run(
                "review.compare",
                &json!({
                    "path": rev_path.to_string_lossy(),
                    "caseChanges": false,
                    "whiteSpace": ws,
                    "formatting": true,
                    "level": level,
                }),
            )
            .unwrap();
        let stats = crate::cmd::tools::compare::take_compare_align_stats_for_test();
        let changes = res["changes"].as_u64().unwrap();
        assert!(changes > 0, "{tag}: expected suffix change");

        let compared = extract_target_para(&s.doc, in_vml);
        assert!(!compared.text.contains(wordcraft_doc::para::OBJ), "{tag}: expanded field must not leak U+FFFC");

        let mut s_acc = Session::new(s.doc.clone());
        s_acc.run("review.acceptAll", &json!({})).unwrap();
        let acc = extract_target_para(&s_acc.doc, in_vml);
        assert_eq!(acc.plain_text(), format!("{}{}", if reverse { "A ".repeat(n) } else { "a ".repeat(n) }, if reverse { "old" } else { "new" }));

        let mut s_rej = Session::new(s.doc.clone());
        s_rej.run("review.rejectAll", &json!({})).unwrap();
        let rej = extract_target_para(&s_rej.doc, in_vml);
        let expected_rej_prefix = if reverse { "A ".repeat(n) } else { "a ".repeat(n) };
        let expected_rej_suffix = if reverse { "new" } else { "old" };
        assert_eq!(rej.plain_text(), format!("{expected_rej_prefix}{expected_rej_suffix}"));
        // Verify original field formatting (bold forward, regular reverse) survives Reject.
        let want_prefix_bold = if reverse { None } else { Some(true) };
        assert_eq!(rej.props_of_char(0).bold, want_prefix_bold, "{tag}: reject must restore field prefix bold");
        stats
    };

    // 1. Word level: 10x scale (n=50 vs n=500), both whitespace settings, both directions, body + VML.
    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for ws in [true, false] {
            for reverse in [false, true] {
                tag_n += 1;
                let s_small = run_field_case(50, reverse, in_vml, ws, "word", &format!("f-w-sm-{tag_n}"));
                let s_large = run_field_case(500, reverse, in_vml, ws, "word", &format!("f-w-lg-{tag_n}"));
                assert!(
                    s_small.expanded_subspan_visits > 0 && s_large.expanded_subspan_visits > 0,
                    "expanded alignment path must be exercised (vml={in_vml} ws={ws} rev={reverse})"
                );
                // Strictly linear: 10x input must stay well under 12x work (Θ(n²) would be ~100x = ~250k).
                assert!(
                    s_large.expanded_subspan_visits <= s_small.expanded_subspan_visits * 12,
                    "expanded subspan visits grew super-linearly (vml={in_vml} ws={ws} rev={reverse}): small={} large={}",
                    s_small.expanded_subspan_visits,
                    s_large.expanded_subspan_visits
                );
                assert!(
                    s_large.expanded_subspan_visits <= 500 * 6,
                    "expanded subspan visits exceeded O(n) bound (vml={in_vml} ws={ws} rev={reverse}): {}",
                    s_large.expanded_subspan_visits
                );
            }
        }
    }

    // 2. Character level (within MAX_CHAR_DIFF=2000): 8x scale (n=50 vs n=400).
    let s_char_sm = run_field_case(50, false, false, true, "character", "f-c-sm");
    let s_char_lg = run_field_case(400, false, false, true, "character", "f-c-lg");
    assert!(s_char_sm.expanded_subspan_visits > 0);
    assert!(
        s_char_lg.expanded_subspan_visits <= s_char_sm.expanded_subspan_visits * 10 && s_char_lg.expanded_subspan_visits <= 400 * 6,
        "char-level expanded subspan visits must scale linearly: sm={} lg={}",
        s_char_sm.expanded_subspan_visits,
        s_char_lg.expanded_subspan_visits
    );

    // 3. Plain-text source spans also advance linearly via persistent span_cursor.
    let run_source_case = |n: usize, tag: &str| {
        let orig_p = Paragraph::with_text(&format!("{}old", "A ".repeat(n)), bold.clone());
        let rev_p = Paragraph::with_text(&format!("{}new", "a ".repeat(n)), reg.clone());
        let orig_doc = make_body_or_vml_doc(&orig_p, false, &template, None);
        let rev_doc = make_body_or_vml_doc(&rev_p, false, &template, None);
        let rev_path = dir.path(&format!("{tag}-rev.docx"));
        crate::io::save_path(&rev_path, &rev_doc).unwrap();
        let mut s = Session::new(orig_doc);
        crate::cmd::tools::compare::reset_compare_align_stats_for_test();
        s.run("review.compare", &json!({ "path": rev_path.to_string_lossy(), "caseChanges": false, "formatting": true, "level": "word" })).unwrap();
        crate::cmd::tools::compare::take_compare_align_stats_for_test()
    };
    let src_sm = run_source_case(50, "src-sm");
    let src_lg = run_source_case(500, "src-lg");
    assert!(src_sm.source_span_steps > 0);
    assert!(
        src_lg.source_span_steps <= src_sm.source_span_steps * 12 && src_lg.source_span_steps <= 500 * 6,
        "source span cursor steps must scale linearly: sm={} lg={}",
        src_sm.source_span_steps,
        src_lg.source_span_steps
    );
}

fn run_compare_with_align_stats(
    orig_p: &Paragraph,
    rev_p: &Paragraph,
    in_vml: bool,
    template: &InlineObject,
    dir: &TempTestDir,
    level: &str,
    tag: &str,
) -> (u64, Paragraph, Paragraph, crate::cmd::tools::compare::CompareAlignStats) {
    let orig_doc = make_body_or_vml_doc(orig_p, in_vml, template, None);
    let rev_doc = make_body_or_vml_doc(rev_p, in_vml, template, None);
    let rev_path = dir.path(&format!("{tag}-rev.docx"));
    crate::io::save_path(&rev_path, &rev_doc).unwrap();
    let mut s = Session::new(orig_doc);
    crate::cmd::tools::compare::reset_compare_align_stats_for_test();
    let res = s
        .run(
            "review.compare",
            &json!({
                "path": rev_path.to_string_lossy(),
                "caseChanges": false,
                "formatting": true,
                "level": level,
            }),
        )
        .unwrap();
    let stats = crate::cmd::tools::compare::take_compare_align_stats_for_test();
    let changes = res["changes"].as_u64().unwrap();
    let mut s_acc = Session::new(s.doc.clone());
    s_acc.run("review.acceptAll", &json!({})).unwrap();
    let mut s_rej = Session::new(s.doc.clone());
    s_rej.run("review.rejectAll", &json!({})).unwrap();
    (changes, extract_target_para(&s_acc.doc, in_vml), extract_target_para(&s_rej.doc, in_vml), stats)
}

#[test]
fn unify_reproducer_conflict_buffer_and_char_props_constant_materialization() {
    // PR #8106 unify-fix2 finding 4:
    // Buffering borrowed run references and coalescing adjacent identical `(old_p, new_p)` pairs
    // before materializing `CharProps` must keep conflict-buffer entries and `CharProps`
    // materializations O(1) per run (independent of character count `n`), preventing Θ(nm)
    // multiplication of owned `font`/`link` strings on single long words (word & character level,
    // body & VML, both directions).
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-props-scale");

    let owned_font = "Liberation Serif".to_string();
    let owned_link = format!("https://example.invalid/{}", "p".repeat(512));
    let heavy_reg = CharProps { font: Some(owned_font.clone()), link: Some(owned_link.clone()), ..Default::default() };
    let heavy_bold = CharProps { font: Some(owned_font), link: Some(owned_link), bold: Some(true), ..Default::default() };

    let mut tag_n = 0usize;
    for in_vml in [false, true] {
        for (fmt_label, orig_props, rev_props) in [("same-fmt", &heavy_reg, &heavy_reg), ("bold-diff", &heavy_bold, &heavy_reg)] {
            for reverse in [false, true] {
                for (level, n_small, n_large) in [("word", 50usize, 5000usize), ("character", 50usize, 1500usize)] {
                    tag_n += 1;
                    let make_pair = |n: usize| {
                        let up = Paragraph::with_text(&format!("{} old", "A".repeat(n)), orig_props.clone());
                        let lo = Paragraph::with_text(&format!("{} new", "a".repeat(n)), rev_props.clone());
                        if reverse { (lo, up) } else { (up, lo) }
                    };
                    let (orig_sm, rev_sm) = make_pair(n_small);
                    let (orig_lg, rev_lg) = make_pair(n_large);
                    let (ch_sm, acc_sm, rej_sm, st_sm) =
                        run_compare_with_align_stats(&orig_sm, &rev_sm, in_vml, &template, &dir, level, &format!("lw-sm-{tag_n}"));
                    let (ch_lg, acc_lg, rej_lg, st_lg) =
                        run_compare_with_align_stats(&orig_lg, &rev_lg, in_vml, &template, &dir, level, &format!("lw-lg-{tag_n}"));

                    assert!(ch_sm > 0 && ch_lg > 0);
                    assert_eq!(acc_sm.plain_text(), rev_sm.plain_text());
                    assert_eq!(acc_lg.plain_text(), rev_lg.plain_text());
                    assert_eq!(acc_lg.props_of_char(0).font, rev_lg.props_of_char(0).font);
                    assert_eq!(acc_lg.props_of_char(0).link, rev_lg.props_of_char(0).link);
                    assert_eq!(acc_lg.props_of_char(0).bold, rev_lg.props_of_char(0).bold);
                    assert_eq!(rej_lg.props_of_char(0).bold, orig_lg.props_of_char(0).bold);
                    assert_eq!(rej_sm.props_of_char(0).bold, orig_sm.props_of_char(0).bold);

                    // Peak coalesced conflict buffer (per token) and CharProps materializations must be O(1) independent of n.
                    assert_eq!(
                        st_lg.conflict_buf_max_runs, 1,
                        "peak buffered runs must be 1 on single-run word ({fmt_label} vml={in_vml} rev={reverse} level={level}): lg={st_lg:?}"
                    );
                    assert_eq!(
                        st_lg.conflict_buf_max_pieces, 1,
                        "peak buffered raw pieces must coalesce to 1 on single-run word ({fmt_label} vml={in_vml} rev={reverse} level={level}): lg={st_lg:?}"
                    );
                    if level == "word" {
                        assert_eq!(
                            st_lg.conflict_buf_entries, st_sm.conflict_buf_entries,
                            "total conflict_buf_entries must be O(1) at word level ({fmt_label} vml={in_vml} rev={reverse}): sm={st_sm:?} lg={st_lg:?}"
                        );
                    }
                    assert_eq!(
                        st_lg.char_props_materialized, st_sm.char_props_materialized,
                        "char_props_materialized must be O(1) on single long word ({fmt_label} vml={in_vml} rev={reverse} level={level}): sm={st_sm:?} lg={st_lg:?}"
                    );
                    assert!(
                        st_lg.char_props_materialized <= 8,
                        "expected constant materializations, got {} ({fmt_label} vml={in_vml} rev={reverse} level={level})",
                        st_lg.char_props_materialized
                    );
                }
            }
        }
    }
}

#[test]
fn unify_reproducer_matched_para_field_and_conflict_constant_materialization() {
    // PR #8106 unify-fix2 finding 4 (continued):
    // Verifies O(1) `CharProps` materialization on:
    //   1. Matched-paragraph single long word (`compare_normalized_formatting` & `para_fmt_key_from_norm`)
    //   2. Many-word expanded field (`"A ".repeat(n)` vs `"a ".repeat(n)`)
    //   3. Mid-word `FormatConflict` fallback after a long case-folded prefix
    let template = vml_shape_template();
    let dir = TempTestDir::new("wc-6257-unify-props-scale2");

    let owned_font = "Liberation Serif".to_string();
    let owned_link = format!("https://example.invalid/{}", "p".repeat(512));
    let heavy_reg = CharProps { font: Some(owned_font.clone()), link: Some(owned_link.clone()), ..Default::default() };
    let heavy_bold = CharProps { font: Some(owned_font), link: Some(owned_link), bold: Some(true), ..Default::default() };

    // 1. Matched-paragraph single long word (`compare_normalized_formatting` + `para_fmt_key_from_norm`).
    for in_vml in [false, true] {
        let orig_sm = Paragraph::with_text(&"A".repeat(50), heavy_bold.clone());
        let rev_sm = Paragraph::with_text(&"a".repeat(50), heavy_reg.clone());
        let orig_lg = Paragraph::with_text(&"A".repeat(5000), heavy_bold.clone());
        let rev_lg = Paragraph::with_text(&"a".repeat(5000), heavy_reg.clone());
        let (ch_sm, acc_sm, rej_sm, st_sm) =
            run_compare_with_align_stats(&orig_sm, &rev_sm, in_vml, &template, &dir, "word", &format!("mp-sm-{in_vml}"));
        let (ch_lg, acc_lg, rej_lg, st_lg) =
            run_compare_with_align_stats(&orig_lg, &rev_lg, in_vml, &template, &dir, "word", &format!("mp-lg-{in_vml}"));
        assert!(ch_sm > 0 && ch_lg > 0);
        assert_eq!(acc_sm.props_of_char(0).bold, None);
        assert_eq!(rej_sm.props_of_char(0).bold, Some(true));
        assert_eq!(acc_lg.props_of_char(0).bold, None);
        assert_eq!(rej_lg.props_of_char(0).bold, Some(true));
        assert_eq!(
            st_lg.char_props_materialized, st_sm.char_props_materialized,
            "matched-paragraph CharProps materializations must be O(1) (vml={in_vml}): sm={st_sm:?} lg={st_lg:?}"
        );
        assert!(st_lg.char_props_materialized <= 8);
    }

    // 2. Many-word expanded field: O(1) CharProps materialization across all n words in one run.
    let make_field_para = |result: String, suffix: &str, props: &CharProps| -> Paragraph {
        let mut p = Paragraph::new();
        p.insert_object(
            0,
            InlineObject::Field { instr: "MERGEFIELD F".into(), result, locked: false, dirty: false, code: false, form: String::new() },
            props,
        )
        .unwrap();
        let at = p.len();
        p.insert_text(at, suffix, props).unwrap();
        p
    };
    for in_vml in [false, true] {
        for (fmt_label, orig_props, rev_props) in [("same-fmt", &heavy_reg, &heavy_reg), ("bold-diff", &heavy_bold, &heavy_reg)] {
            let orig_sm = make_field_para("A ".repeat(50), "old", orig_props);
            let rev_sm = make_field_para("a ".repeat(50), "new", rev_props);
            let orig_lg = make_field_para("A ".repeat(500), "old", orig_props);
            let rev_lg = make_field_para("a ".repeat(500), "new", rev_props);
            let (_, acc_lg, rej_lg, st_lg) =
                run_compare_with_align_stats(&orig_lg, &rev_lg, in_vml, &template, &dir, "word", &format!("fld-lg-{fmt_label}-{in_vml}"));
            let (_, _, _, st_sm) =
                run_compare_with_align_stats(&orig_sm, &rev_sm, in_vml, &template, &dir, "word", &format!("fld-sm-{fmt_label}-{in_vml}"));
            assert_eq!(acc_lg.plain_text(), format!("{}new", "a ".repeat(500)));
            assert_eq!(rej_lg.props_of_char(0).bold, orig_props.bold);
            assert_eq!(
                st_lg.char_props_materialized, st_sm.char_props_materialized,
                "many-word expanded field CharProps materializations must be O(1) ({fmt_label} vml={in_vml}): sm={st_sm:?} lg={st_lg:?}"
            );
            assert!(st_lg.char_props_materialized <= 8);
        }
    }

    // 3. Mid-word FormatConflict after a long prefix: reversible Del+Ins fallback with O(1) conflict buffer.
    let make_conflict_pair = |n: usize| {
        let orig =
            make_para_runs(&[(&format!("{}i", "A".repeat(n)), heavy_reg.clone()), ("\u{307}", heavy_bold.clone()), (" old", heavy_reg.clone())]);
        let rev = Paragraph::with_text(&format!("{}İ new", "a".repeat(n)), heavy_reg.clone());
        (orig, rev)
    };
    let (c_orig_sm, c_rev_sm) = make_conflict_pair(50);
    let (c_orig_lg, c_rev_lg) = make_conflict_pair(2000);
    let (_, c_acc, c_rej, c_st_lg) = run_compare_with_align_stats(&c_orig_lg, &c_rev_lg, false, &template, &dir, "word", "conf-lg");
    let (_, _, _, c_st_sm) = run_compare_with_align_stats(&c_orig_sm, &c_rev_sm, false, &template, &dir, "word", "conf-sm");
    assert_eq!(c_acc.plain_text(), c_rev_lg.plain_text());
    assert_eq!(c_rej.plain_text(), c_orig_lg.plain_text());
    assert_eq!(c_rej.props_of_char(2001).bold, Some(true), "combining dot bold must survive conflict fallback Reject");
    assert_eq!(c_st_lg.conflict_buf_entries, c_st_sm.conflict_buf_entries, "conflict buffer before fallback must stay O(1)");
    assert_eq!(c_st_lg.char_props_materialized, c_st_sm.char_props_materialized, "materializations on conflict fallback must stay O(1)");
}
