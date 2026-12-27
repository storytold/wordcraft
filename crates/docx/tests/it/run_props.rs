//! Run and style properties that must survive repeated DOCX saves.

fn docx(body: &str, styles: &str) -> Vec<u8> {
    let root = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/></Relationships>"#;
    let document = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}<w:sectPr/></w:body></w:document>"#
    );
    let styles = format!(r#"<w:styles xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">{styles}</w:styles>"#);
    let mut zip = craft_zip::Writer::new();
    for (name, xml) in [
        ("_rels/.rels", root.to_string()),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", rels.to_string()),
        ("word/styles.xml", styles),
    ] {
        zip.add(name, xml.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

fn part(bytes: &[u8], name: &str) -> String {
    let mut zip = craft_zip::Archive::open(bytes, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();

    String::from_utf8(zip.read(name, 16 << 20).unwrap().unwrap()).unwrap()
}

#[test]
fn paragraph_adjust_right_indent_inherits_from_style() {
    let styles =
        r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:adjustRightInd/></w:pPr></w:style>"#;
    let body = r#"<w:p><w:pPr><w:adjustRightInd w:val="0"/></w:pPr><w:r><w:t>off</w:t></w:r></w:p>
        <w:p><w:r><w:t>inherited</w:t></w:r></w:p>"#;
    let mut d = wordcraft_docx::read(&docx(body, styles)).unwrap();
    let paragraphs: Vec<_> = d.body.iter().filter_map(|b| b.as_para()).collect();
    assert_eq!(paragraphs[0].props.adjust_right_indent, Some(false));
    assert!(!d.styles.resolve_para(&paragraphs[0].props).adjust_right_indent);
    assert!(d.styles.resolve_para(&paragraphs[1].props).adjust_right_indent);

    for _ in 0..2 {
        let out = wordcraft_docx::write(&d).unwrap();
        assert!(part(&out, "word/document.xml").contains(r#"<w:adjustRightInd w:val="0""#));
        assert!(part(&out, "word/styles.xml").contains("<w:adjustRightInd/>"));
        d = wordcraft_docx::read(&out).unwrap();
        let paragraphs: Vec<_> = d.body.iter().filter_map(|b| b.as_para()).collect();
        assert!(!d.styles.resolve_para(&paragraphs[0].props).adjust_right_indent);
        assert!(d.styles.resolve_para(&paragraphs[1].props).adjust_right_indent);
        assert_eq!(paragraphs[0].props.adjust_right_indent, Some(false));
    }
}

#[test]
fn run_and_style_snap_to_grid_and_web_hidden_survive_two_saves() {
    let styles = r#"
        <w:style w:type="character" w:styleId="On"><w:rPr><w:snapToGrid/><w:webHidden/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="Off"><w:rPr><w:snapToGrid w:val="0"/><w:webHidden w:val="0"/></w:rPr></w:style>
    "#;
    let body = r#"
        <w:p>
          <w:r><w:rPr><w:rStyle w:val="On"/></w:rPr><w:t>inherit</w:t></w:r>
          <w:r><w:rPr><w:snapToGrid/><w:webHidden/></w:rPr><w:t>direct true</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="On"/><w:snapToGrid w:val="0"/><w:webHidden w:val="0"/></w:rPr><w:t>override</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="Off"/><w:vanish/></w:rPr><w:t>visible in print</w:t></w:r>
          <w:r><w:t>absent</w:t></w:r>
        </w:p>
    "#;
    let mut doc = wordcraft_docx::read(&docx(body, styles)).unwrap();
    let p = doc.body.iter().find_map(|b| b.as_para()).unwrap();
    assert_eq!(p.runs[0].props.snap_to_grid, None);
    assert_eq!(p.runs[0].props.web_hidden, None);
    assert_eq!(p.runs[1].props.snap_to_grid, Some(true));
    assert_eq!(p.runs[1].props.web_hidden, Some(true));
    assert_eq!(p.runs[2].props.snap_to_grid, Some(false));
    assert_eq!(p.runs[2].props.web_hidden, Some(false));
    assert_eq!(p.runs[3].props.hidden, Some(true));
    assert_eq!(p.runs[3].props.web_hidden, None);
    assert_eq!(p.runs[4].props.snap_to_grid, None);
    assert_eq!(p.runs[4].props.web_hidden, None);
    assert!(!doc.styles.resolve_char(None, &p.runs[0].props).hidden, "w:webHidden does not hide Print Layout text");
    assert!(doc.styles.resolve_char(None, &p.runs[3].props).hidden, "w:vanish still controls hidden text");
    for pass in 0..2 {
        let out = wordcraft_docx::write(&doc).unwrap();
        let style_xml = part(&out, "word/styles.xml");
        assert!(style_xml.contains(r#"<w:snapToGrid/><w:webHidden/>"#), "pass {pass}: {style_xml}");
        assert!(style_xml.contains(r#"<w:snapToGrid w:val="0"/><w:webHidden w:val="0"/>"#), "pass {pass}: {style_xml}");
        let document_xml = part(&out, "word/document.xml");
        assert!(document_xml.contains(r#"<w:snapToGrid w:val="0"/>"#), "pass {pass}: {document_xml}");
        assert!(document_xml.contains(r#"<w:webHidden w:val="0"/>"#), "pass {pass}: {document_xml}");
        assert!(document_xml.contains("<w:snapToGrid/><w:webHidden/>"), "pass {pass}: {document_xml}");
        assert!(document_xml.contains("<w:vanish/>"), "pass {pass}: {document_xml}");
        assert!(document_xml.contains("visible in print"));
        doc = wordcraft_docx::read(&out).unwrap();
    }
}

/// Keeps run and style emphasis values intact across repeated DOCX saves.
#[test]
fn run_and_style_emphasis_marks_survive_two_saves() {
    use wordcraft_doc::props::EmphasisMark;

    let styles = r#"
        <w:style w:type="character" w:styleId="Dot"><w:rPr><w:em w:val="dot"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="Comma"><w:rPr><w:em w:val="comma"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="Circle"><w:rPr><w:em w:val="circle"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="UnderDot"><w:rPr><w:em w:val="underDot"/></w:rPr></w:style>
        <w:style w:type="character" w:styleId="NoMark"><w:rPr><w:em w:val="none"/></w:rPr></w:style>
    "#;
    let body = r#"
        <w:p>
          <w:r><w:rPr><w:rStyle w:val="Dot"/></w:rPr><w:t>default dot</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="Comma"/></w:rPr><w:t>comma</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="Circle"/></w:rPr><w:t>circle</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="UnderDot"/></w:rPr><w:t>under dot</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="Dot"/><w:em w:val="none"/></w:rPr><w:t>explicit none</w:t></w:r>
          <w:r><w:rPr><w:rStyle w:val="NoMark"/></w:rPr><w:t>style none</w:t></w:r>
          <w:r><w:rPr><w:em w:val="dot"/></w:rPr><w:t>run dot</w:t></w:r>
          <w:r><w:rPr><w:em w:val="comma"/></w:rPr><w:t>run comma</w:t></w:r>
          <w:r><w:rPr><w:em w:val="circle"/></w:rPr><w:t>run circle</w:t></w:r>
          <w:r><w:rPr><w:em w:val="underDot"/></w:rPr><w:t>run under dot</w:t></w:r>
          <w:r><w:rPr><w:em w:val="none"/></w:rPr><w:t>run none</w:t></w:r>
          <w:r><w:t>inherit absent</w:t></w:r>
        </w:p>
    "#;
    let mut doc = wordcraft_docx::read(&docx(body, styles)).unwrap();
    let expected_styles = [
        ("Dot", Some(EmphasisMark::Dot)),
        ("Comma", Some(EmphasisMark::Comma)),
        ("Circle", Some(EmphasisMark::Circle)),
        ("UnderDot", Some(EmphasisMark::UnderDot)),
        ("NoMark", Some(EmphasisMark::None)),
    ];
    let expected_runs = [
        (Some("Dot"), None, EmphasisMark::Dot),
        (Some("Comma"), None, EmphasisMark::Comma),
        (Some("Circle"), None, EmphasisMark::Circle),
        (Some("UnderDot"), None, EmphasisMark::UnderDot),
        (Some("Dot"), Some(EmphasisMark::None), EmphasisMark::None),
        (Some("NoMark"), None, EmphasisMark::None),
        (None, Some(EmphasisMark::Dot), EmphasisMark::Dot),
        (None, Some(EmphasisMark::Comma), EmphasisMark::Comma),
        (None, Some(EmphasisMark::Circle), EmphasisMark::Circle),
        (None, Some(EmphasisMark::UnderDot), EmphasisMark::UnderDot),
        (None, Some(EmphasisMark::None), EmphasisMark::None),
        (None, None, EmphasisMark::None),
    ];
    let assert_state = |doc: &wordcraft_doc::Document, stage: &str| {
        for (id, mark) in expected_styles {
            assert_eq!(doc.styles.get(id).and_then(|style| style.chr.emphasis), mark, "{stage}: style {id}");
        }
        let p = doc.body.iter().find_map(|b| b.as_para()).unwrap();
        let actual: Vec<_> = p
            .runs
            .iter()
            .map(|r| (r.props.style.as_deref(), r.props.emphasis, doc.styles.resolve_char(p.props.style.as_deref(), &r.props).emphasis))
            .collect();
        assert_eq!(actual, expected_runs, "{stage}");
    };
    assert_state(&doc, "initial read");

    for pass in 0..2 {
        let out = wordcraft_docx::write(&doc).unwrap();
        let style_xml = part(&out, "word/styles.xml");
        for value in ["dot", "comma", "circle", "underDot", "none"] {
            assert!(style_xml.contains(&format!(r#"<w:em w:val="{value}"/>"#)), "pass {pass}: {style_xml}");
        }
        let document_xml = part(&out, "word/document.xml");
        assert!(document_xml.contains(r#"<w:em w:val="none"/>"#), "pass {pass}: {document_xml}");
        assert!(document_xml.contains("default dot"));
        doc = wordcraft_docx::read(&out).unwrap();
        assert_state(&doc, &format!("pass {pass}"));
    }
}

#[test]
fn style_paragraph_and_run_changes_keep_independent_authors() {
    let styles = r#"
        <w:style w:type="paragraph" w:styleId="Mine">
          <w:name w:val="Mine"/>
          <w:pPr><w:jc w:val="center"/><w:pPrChange w:id="1" w:author="Ana" w:date="2026-10-01T00:00:00Z"><w:pPr><w:jc w:val="right"/></w:pPr></w:pPrChange></w:pPr>
          <w:rPr><w:b/><w:rPrChange w:id="2" w:author="Bo" w:date="2026-10-02T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>
        </w:style>
    "#;
    let doc = wordcraft_docx::read(&docx("<w:p/>", styles)).unwrap();
    let st = doc.styles.get("Mine").unwrap();
    let p = st.para_change.as_ref().expect("paragraph revision");
    let r = st.chr_change.as_ref().expect("run revision");
    assert_eq!(doc.revisions[p.rev as usize].author, "Ana");
    assert_eq!(doc.revisions[r.rev as usize].author, "Bo");

    let out = wordcraft_docx::write(&doc).unwrap();
    let xml = part(&out, "word/styles.xml");
    let p_xml = xml.split("<w:pPrChange").nth(1).unwrap_or("").split("</w:pPrChange>").next().unwrap_or("");
    let r_xml = xml.split("<w:rPrChange").nth(1).unwrap_or("").split("</w:rPrChange>").next().unwrap_or("");
    assert!(p_xml.contains("w:author=\"Ana\"") && r_xml.contains("w:author=\"Bo\""), "{xml}");
}

#[test]
fn old_style_paragraph_properties_get_heading_and_list_normalization() {
    let styles = r#"
        <w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/><w:pPr><w:numPr><w:numId w:val="7"/></w:numPr></w:pPr></w:style>
        <w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/><w:basedOn w:val="Normal"/><w:pPr><w:jc w:val="center"/><w:outlineLvl w:val="4"/><w:pPrChange w:id="3" w:author="Ana"><w:pPr><w:numPr><w:ilvl w:val="2"/></w:numPr></w:pPr></w:pPrChange></w:pPr></w:style>
    "#;
    let doc = wordcraft_docx::read(&docx("<w:p/>", styles)).unwrap();
    let st = doc.styles.get("Heading1").unwrap();
    let old = &st.para_change.as_ref().expect("paragraph revision").old;
    assert_eq!((st.para.outline_level, old.outline_level), (Some(4), Some(0)));
    assert_eq!(old.numbering.map(|n| (n.num, n.level)), Some((7, 2)), "the old list level follows the based-on style instead of leaking LEVEL_ONLY");
}
