//! Regression tests for #10832 Content-vs-Attribute (`EntityThenParameterEntity`, DESIGN-v4).
//!
//! Shipped expectations are written directly in this file (`MAIN_DOCUMENT_CELL_SHIPPED`,
//! `CUSTOM_XML_ITEM_CELL_SHIPPED`) and are completely independent of `DOCTYPE_CELLS` and of the
//! test-only Active tables exercised in unit tests (`grades.rs`). Both roles stay Held (`false`)
//! until their respective M1 grids clear and all DESIGN-v4 B2 conditions are met. Every case
//! checks both the overall package [`Verdict`] and the named part's `XML-DOCTYPE` finding.

use std::io::{Cursor, Write};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use wordcraft_validate::{Evidence, Report, Severity, Verdict, validate_bytes};

/// Whether the `(MainDocument, EntityThenParameterEntity)` refusal cell is Active in shipped code.
const MAIN_DOCUMENT_CELL_SHIPPED: bool = false;
/// Whether the `(CustomXmlItem, EntityThenParameterEntity)` refusal cell is Active in shipped code.
const CUSTOM_XML_ITEM_CELL_SHIPPED: bool = false;

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CT_XML_BASE: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n",
    "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n",
    "<Default Extension=\"xml\" ContentType=\"application/xml\"/>\n",
    "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n",
    "</Types>\n",
);
const ROOT_RELS_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
    "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
    "</Relationships>\n",
);
const CLEAN_MAIN_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>\n",
);
const FOOTNOTES_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<w:footnotes xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"/>\n",
);
const S3_FOOTNOTES_RELS_XML: &str = concat!(
    "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
    "<!DOCTYPE Relationships [<!ENTITY txt \"]]>\">]>\n",
    "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">&txt;</Relationships>\n",
);

fn zip_parts(parts: &[(&str, &str)]) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    {
        let mut z = zip::ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for &(name, body) in parts {
            z.start_file(name, opts).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }
    buf.into_inner()
}

fn ct_with_override(part_name: &str, content_type: &str) -> String {
    format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n",
            "<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n",
            "<Default Extension=\"xml\" ContentType=\"application/xml\"/>\n",
            "<Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/>\n",
            "<Override PartName=\"{}\" ContentType=\"{}\"/>\n",
            "</Types>\n",
        ),
        part_name, content_type
    )
}

fn doc_rels(children: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n{children}\n</Relationships>\n"
    )
}

fn assert_doctype_warning(report: &Report, part: &str, label: &str) {
    let findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).collect();
    assert_eq!(findings.len(), 1, "{label}: expected one XML-DOCTYPE finding on {part}: {report:?}");
    let f = findings[0];
    assert_eq!(
        (f.severity, f.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "{label}: expected Warning/ByConstruction on {part}: {report:?}"
    );
    assert!(!f.message.contains("see corpus/EVIDENCE.md"), "{label}: Warning must not carry measured-adverse suffix on {part}: {f:?}");
}

fn assert_doctype_error(report: &Report, part: &str, label: &str) {
    let findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part)).collect();
    assert_eq!(findings.len(), 1, "{label}: expected one XML-DOCTYPE finding on {part}: {report:?}");
    let f = findings[0];
    assert_eq!((f.severity, f.evidence), (Severity::Error, Evidence::ByConstruction), "{label}: expected Error/ByConstruction on {part}: {report:?}");
    assert!(f.message.contains("see corpus/EVIDENCE.md"), "{label}: Error must carry measured-adverse suffix on {part}: {f:?}");
}

fn assert_role_cell_outcome(shipped: bool, report: &Report, part: &str, label: &str) {
    if shipped {
        assert_eq!(report.verdict, Verdict::Fail, "{label}: expected Fail when role cell ships: {report:?}");
        assert_doctype_error(report, part, label);
    } else {
        assert_eq!(report.verdict, Verdict::Pass, "{label}: expected Pass when role cell is unshipped: {report:?}");
        assert_doctype_warning(report, part, label);
    }
}

fn main_pkg(document_xml: &str) -> Vec<u8> {
    zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", ROOT_RELS_XML), ("word/document.xml", document_xml)])
}

fn custom_xml_pkg(item_xml: &str) -> Vec<u8> {
    let rels = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &rels),
        ("customXml/item1.xml", item_xml),
    ])
}

/// DESIGN-v2 §3.3 test 1 (four opened files): exact part-payload constructions matching
/// `10832-s1a-header.docx`, `10832-s1a-orphan.docx`, `10832-s1b-diagram.docx`, and
/// `10832-s3-footnotesrels.docx` all keep `Verdict::Pass` with their existing `XML-DOCTYPE`
/// Warning on the named part.
#[test]
fn measured_four_opened_files_pass_with_warning() {
    // s1a-header
    let s1a_header = zip_parts(&[
        ("[Content_Types].xml", &ct_with_override("/word/header1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml")),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        (
            "word/header1.xml",
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
                "<!DOCTYPE hdr [<!ENTITY txt \"]]>\">]>\n",
                "<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:hdr>\n",
            ),
        ),
    ]);
    let r = validate_bytes(&s1a_header);
    assert_eq!(r.verdict, Verdict::Pass, "s1a-header: {r:?}");
    assert_doctype_warning(&r, "word/header1.xml", "s1a-header");

    // s1a-orphan
    let s1a_orphan = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/orphan.xml", r#"<!DOCTYPE r [<!ENTITY txt "]]>">]><r>&txt;</r>"#),
    ]);
    let r = validate_bytes(&s1a_orphan);
    assert_eq!(r.verdict, Verdict::Pass, "s1a-orphan: {r:?}");
    assert_doctype_warning(&r, "word/orphan.xml", "s1a-orphan");

    // s1b-diagram
    let s1b_rels = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/diagramLayout" Target="diagrams/layout1.xml"/>"#));
    let s1b = zip_parts(&[
        (
            "[Content_Types].xml",
            &ct_with_override("/word/diagrams/layout1.xml", "application/vnd.openxmlformats-officedocument.drawingml.diagramLayout+xml"),
        ),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &s1b_rels),
        (
            "word/diagrams/layout1.xml",
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<!DOCTYPE dgm [<!ENTITY txt \"]]>\">]>\n<dgm>&txt;</dgm>\n",
        ),
    ]);
    let r = validate_bytes(&s1b);
    assert_eq!(r.verdict, Verdict::Pass, "s1b-diagram: {r:?}");
    assert_doctype_warning(&r, "word/diagrams/layout1.xml", "s1b-diagram");

    // s3-footnotesrels
    let s3_rels = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#));
    let s3 = zip_parts(&[
        (
            "[Content_Types].xml",
            &ct_with_override("/word/footnotes.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml"),
        ),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &s3_rels),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
    ]);
    let r = validate_bytes(&s3);
    assert_eq!(r.verdict, Verdict::Pass, "s3-footnotesrels: {r:?}");
    assert_doctype_warning(&r, "word/_rels/footnotes.xml.rels", "s3-footnotesrels");
}

/// DESIGN-v2 §3.3 test 1 (`s2b-main`) and test 4 (MainDocument M1 grid variants, per-role).
#[test]
fn main_document_s2b_and_m1_grid_follow_main_cell() {
    let main_body = |prefix: &str, text: &str| {
        format!(r#"{prefix}<w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#)
    };

    // main-control: no DOCTYPE, literal `hello`, no XML declaration (matches s2b body).
    let control = validate_bytes(&main_pkg(&main_body("", "hello")));
    assert_eq!(control.verdict, Verdict::Pass, "main-control: {control:?}");
    assert!(!control.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "main-control must have no XML-DOCTYPE: {control:?}");

    let variants = [
        ("s2b / main-cdend-ref", r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]>"#, "&txt;"),
        ("main-hello-ref", r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]>"#, "&txt;"),
        ("main-cdend-unused", r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]>"#, "hello"),
        ("main-hello-unused", r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]>"#, "hello"),
    ];
    for (label, dtd, text) in variants {
        let report = validate_bytes(&main_pkg(&main_body(dtd, text)));
        assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &report, "word/document.xml", label);
    }

    // DESIGN-v4 §3.3 test 4: ordinary predefined entities (`&gt;`, `&amp;`) and numeric character
    // references in attributes do not withhold the cell.
    let predefined_attr = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="a&gt;b&amp;&#65;&#x42;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
    );
    let report = validate_bytes(&main_pkg(&predefined_attr));
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &report, "word/document.xml", "main predefined+numeric attr");

    // DESIGN-v4 §3.3 test 6 (A9 / Row 43): assembled `]]>` inherits the role's cell.
    let row43_main = main_body(r#"<!DOCTYPE w:document [<!ENTITY txt "]]"><!ENTITY % pe "x">]>"#, "&txt;>");
    let report = validate_bytes(&main_pkg(&row43_main));
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &report, "word/document.xml", "main row 43 assembled ]]>");
}

/// DESIGN-v2 §3.3 test 1 (`s2a-customxml`) and test 4 (CustomXmlItem M1 grid variants, per-role).
#[test]
fn custom_xml_s2a_and_m1_grid_follow_custom_xml_cell() {
    // item-control: no DOCTYPE, `<r>hello</r>`.
    let control = validate_bytes(&custom_xml_pkg("<r>hello</r>"));
    assert_eq!(control.verdict, Verdict::Pass, "item-control: {control:?}");
    assert!(!control.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "item-control must have no XML-DOCTYPE: {control:?}");

    let variants = [
        ("s2a / item-cdend-ref", r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#),
        ("item-hello-ref", r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>&txt;</r>"#),
        ("item-cdend-unused", r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>hello</r>"#),
        ("item-hello-unused", r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>hello</r>"#),
    ];
    for (label, item_xml) in variants {
        let report = validate_bytes(&custom_xml_pkg(item_xml));
        assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &report, "customXml/item1.xml", label);
    }

    // DESIGN-v4 §3.3 test 4: ordinary predefined entities (`&gt;`, `&amp;`) and numeric character
    // references in attributes do not withhold the cell.
    let predefined_attr = r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r a="a&gt;b&amp;&#65;&#x42;">&txt;</r>"#;
    let report = validate_bytes(&custom_xml_pkg(predefined_attr));
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &report, "customXml/item1.xml", "item predefined+numeric attr");

    // DESIGN-v4 §3.3 test 6 (A9 / Row 43): assembled `]]>` inherits the role's cell.
    let row43_item = r#"<!DOCTYPE r [<!ENTITY txt "]]"><!ENTITY % pe "x">]><r>&txt;></r>"#;
    let report = validate_bytes(&custom_xml_pkg(row43_item));
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &report, "customXml/item1.xml", "item row 43 assembled ]]>");
}

/// DESIGN-v2 §3.3 test 2: excluded subset shapes, non-plain literals, attribute-only use, and
/// mixed use receive `XML-DOCTYPE` Warning in BOTH `MainDocument` and `CustomXmlItem`, whatever
/// the file's verdict is, including the two cases whose verdict is set by another diagnostic.
#[test]
fn excluded_forms_and_uses_keep_warning_in_both_roles() {
    let subset_cases: &[(&str, &str, &str, Verdict)] = &[
        ("[G G2 P]", r#"[<!ENTITY txt "]]>"><!ENTITY g2 "y"><!ENTITY % pe "x">]"#, "&txt;", Verdict::Pass),
        ("[G P P2]", r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x"><!ENTITY % pe2 "y">]"#, "&txt;", Verdict::Pass),
        ("[P G] unused", r#"[<!ENTITY % pe "x"><!ENTITY txt "]]>">]"#, "hello", Verdict::Pass),
        ("[P G] referenced", r#"[<!ENTITY % pe "x"><!ENTITY txt "]]>">]"#, "&txt;", Verdict::Incomplete),
        ("[G P G2]", r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x"><!ENTITY g2 "y">]"#, "&txt;", Verdict::Pass),
        ("[G P %pe;]", r#"[<!ENTITY txt "]]>"><!ENTITY % pe "x">%pe;]"#, "&txt;", Verdict::Pass),
        ("comment between G and P", r#"[<!ENTITY txt "]]>"><!-- note --><!ENTITY % pe "x">]"#, "&txt;", Verdict::Pass),
        ("PI between G and P", r#"[<!ENTITY txt "]]>"><?pi?><!ENTITY % pe "x">]"#, "&txt;", Verdict::Pass),
        ("%pe; inside general literal", r#"[<!ENTITY txt "%pe;"><!ENTITY % pe "x">]"#, "&txt;", Verdict::Pass),
        ("%pe; inside param literal", r#"[<!ENTITY txt "hello"><!ENTITY % pe "%pe2;">]"#, "&txt;", Verdict::Pass),
        ("markup in general literal (unused)", r#"[<!ENTITY txt "<x/>"><!ENTITY % pe "x">]"#, "hello", Verdict::Pass),
        ("markup in general literal (ref)", r#"[<!ENTITY txt "<x/>"><!ENTITY % pe "x">]"#, "&txt;", Verdict::Incomplete),
        ("char ref in general literal (unused)", r#"[<!ENTITY txt "&#65;"><!ENTITY % pe "x">]"#, "hello", Verdict::Pass),
        ("char ref in general literal (ref)", r#"[<!ENTITY txt "&#65;"><!ENTITY % pe "x">]"#, "&txt;", Verdict::Incomplete),
        ("markup in param literal", r#"[<!ENTITY txt "hello"><!ENTITY % pe "<x/>">]"#, "&txt;", Verdict::Pass),
        ("amp in param literal", r#"[<!ENTITY txt "hello"><!ENTITY % pe "&amp;">]"#, "&txt;", Verdict::Pass),
    ];

    for &(label, subset, text, expected_verdict) in subset_cases {
        let main_xml = format!(
            r#"<!DOCTYPE w:document {subset}><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p></w:body></w:document>"#
        );
        let main_report = validate_bytes(&main_pkg(&main_xml));
        assert_eq!(main_report.verdict, expected_verdict, "main {label}: {main_report:?}");
        assert_doctype_warning(&main_report, "word/document.xml", &format!("main {label}"));

        let item_xml = format!(r#"<!DOCTYPE r {subset}><r>{text}</r>"#);
        let item_report = validate_bytes(&custom_xml_pkg(&item_xml));
        assert_eq!(item_report.verdict, expected_verdict, "item {label}: {item_report:?}");
        assert_doctype_warning(&item_report, "customXml/item1.xml", &format!("item {label}"));
    }

    // External ID combined with [G P] stays Other (Warning; entity reference leaves file Incomplete).
    let ext_main = format!(
        r#"<!DOCTYPE w:document SYSTEM "ext.dtd" [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#
    );
    let ext_main_report = validate_bytes(&main_pkg(&ext_main));
    assert_eq!(ext_main_report.verdict, Verdict::Pass, "main ext+GP: {ext_main_report:?}");
    assert_doctype_warning(&ext_main_report, "word/document.xml", "main ext+GP");

    let ext_item = r#"<!DOCTYPE r SYSTEM "ext.dtd" [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r>hello</r>"#;
    let ext_item_report = validate_bytes(&custom_xml_pkg(ext_item));
    assert_eq!(ext_item_report.verdict, Verdict::Pass, "item ext+GP: {ext_item_report:?}");
    assert_doctype_warning(&ext_item_report, "customXml/item1.xml", "item ext+GP");

    // Attribute-only and mixed use (both reading orders, both plain texts) stay Warning in both roles.
    for literal in ["hello", "]]>"] {
        let main_attr_cases = [
            (
                "attr-only",
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
            ),
            (
                "mixed attr-before-content",
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
            ),
            (
                "mixed content-before-attr",
                format!(
                    r#"<!DOCTYPE w:document [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p><w:sdt><w:sdtPr><w:tag w:val="&txt;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>ok</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
            ),
        ];
        for (kind, xml) in main_attr_cases {
            let report = validate_bytes(&main_pkg(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "main {kind} ({literal}): {report:?}");
            assert_doctype_warning(&report, "word/document.xml", &format!("main {kind} ({literal})"));
        }

        let item_attr_cases = [
            ("attr-only", format!(r#"<!DOCTYPE r [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><r a="&txt;">hello</r>"#)),
            ("mixed attr-before-content", format!(r#"<!DOCTYPE r [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><r a="&txt;">&txt;</r>"#)),
            ("mixed content-before-attr", format!(r#"<!DOCTYPE r [<!ENTITY txt "{literal}"><!ENTITY % pe "x">]><r>&txt;<c a="&txt;"/></r>"#)),
        ];
        for (kind, xml) in item_attr_cases {
            let report = validate_bytes(&custom_xml_pkg(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "item {kind} ({literal}): {report:?}");
            assert_doctype_warning(&report, "customXml/item1.xml", &format!("item {kind} ({literal})"));
        }
    }

    // DESIGN-v2 §3.3 test 2 special verdict case: main [G G2 P] with a table cell that has no
    // paragraph Fails through STRUCT-TC-NO-P while XML-DOCTYPE stays Warning.
    let tc_no_p_main = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY g2 "y"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:tbl><w:tr><w:tc/></w:tr></w:tbl></w:body></w:document>"#
    );
    let tc_report = validate_bytes(&main_pkg(&tc_no_p_main));
    assert_eq!(tc_report.verdict, Verdict::Fail, "main [G G2 P] + empty tc: {tc_report:?}");
    assert!(
        tc_report.findings.iter().any(|f| f.rule == "STRUCT-TC-NO-P" && f.severity == Severity::Error),
        "expected STRUCT-TC-NO-P Error: {tc_report:?}"
    );
    assert_doctype_warning(&tc_report, "word/document.xml", "main [G G2 P] + empty tc");
}

/// DESIGN-v2 §3.3 test 3 + Minor 1 (T7): positive reachability under s3's incomplete discovery.
/// T1, T2, T3, and T7 (both `]]>` and `hello` variants of s3) stay Warning on `customXml/item1.xml`;
/// T6 follows `CUSTOM_XML_ITEM_CELL_SHIPPED`; and a DOCTYPE in `_rels/.rels` withholds `MainDocument`.
#[test]
fn reachability_positive_chain_gates_entity_then_pe() {
    let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
    let footnotes_ct = ct_with_override("/word/footnotes.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml");
    let doc_rels_fn_only = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#));
    let custom_rel_entry = format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);

    // T1: s3 + item, no customXml link anywhere -> Pass + Warning.
    let t1 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_only),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t1);
    assert_eq!(r.verdict, Verdict::Pass, "T1: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T1");

    // T2: s3 + item linked only from a .rels whose owner is missing -> Pass + Warning.
    let orphan_rels = doc_rels(&custom_rel_entry);
    let t2 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_only),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
        ("word/_rels/missing.xml.rels", &orphan_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t2);
    assert_eq!(r.verdict, Verdict::Pass, "T2: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T2");

    // T3: s3 + item linked only from a .rels whose owner exists but is unreached -> Pass + Warning.
    let t3 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_only),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
        ("word/unreached.xml", "<u/>"),
        ("word/_rels/unreached.xml.rels", &orphan_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t3);
    assert_eq!(r.verdict, Verdict::Pass, "T3: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T3");

    // T6: s3 + item linked normally from the main part's clean .rels.
    // Per Amendment 3(c) and Build-review Minor 2, T6 asserts ONLY the conditional
    // `customXml/item1.xml` item finding (Error when the CustomXmlItem cell ships, Warning when
    // Held). The combined-package Word outcome remains a prediction pending M10, and the
    // standalone s3 test above already asserts s3's verdict and footnotes Warning.
    let doc_rels_fn_and_custom =
        doc_rels(&format!("<Relationship Id=\"rId1\" Type=\"{R_NS}/footnotes\" Target=\"footnotes.xml\"/>\n{custom_rel_entry}"));
    let t6 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_and_custom),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t6);
    if CUSTOM_XML_ITEM_CELL_SHIPPED {
        assert_doctype_error(&r, "customXml/item1.xml", "T6 item cell (active)");
    } else {
        assert_doctype_warning(&r, "customXml/item1.xml", "T6 item cell (inactive)");
    }

    // T7 (Minor 1): s3 + item linked ONLY from inside s3's own DOCTYPE-bearing footnotes.xml.rels -> Warning.
    // Test both `]]>` (inventory incomplete) and `hello` (inventory complete, still DOCTYPE-bearing).
    for (label, text) in [("T7 (]]>)", "]]>"), ("T7 (hello)", "hello")] {
        let fn_rels_with_custom = format!(
            concat!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
                "<!DOCTYPE Relationships [<!ENTITY txt \"{}\">]>\n",
                "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">&txt;{}</Relationships>\n",
            ),
            text, custom_rel_entry
        );
        let t7 = zip_parts(&[
            ("[Content_Types].xml", &footnotes_ct),
            ("_rels/.rels", ROOT_RELS_XML),
            ("word/document.xml", CLEAN_MAIN_XML),
            ("word/_rels/document.xml.rels", &doc_rels_fn_only),
            ("word/footnotes.xml", FOOTNOTES_XML),
            ("word/_rels/footnotes.xml.rels", &fn_rels_with_custom),
            ("customXml/item1.xml", item_gp),
        ]);
        let r = validate_bytes(&t7);
        assert_eq!(r.verdict, Verdict::Pass, "{label}: {r:?}");
        assert_doctype_warning(&r, "customXml/item1.xml", label);
        assert_doctype_warning(&r, "word/_rels/footnotes.xml.rels", &format!("{label} footnotes.xml.rels"));
    }

    // T13: MainDocument with a DOCTYPE-bearing `_rels/.rels` withholds EntityThenParameterEntity
    // on `word/document.xml` (while `_rels/.rels` itself fails via its existing InternalEntity cell).
    let dtd_root_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
        "<!DOCTYPE Relationships [<!ENTITY txt \"hello\">]>\n",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
        "</Relationships>\n",
    );
    let main_gp = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
    );
    let t13 = zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", dtd_root_rels), ("word/document.xml", &main_gp)]);
    let r = validate_bytes(&t13);
    assert_eq!(r.verdict, Verdict::Fail, "T13: {r:?}");
    assert_doctype_warning(&r, "word/document.xml", "T13 main via DOCTYPE _rels/.rels");
    assert_doctype_error(&r, "_rels/.rels", "T13 _rels/.rels own InternalEntity cell");

    // T6-main: s3 + main [G P] follows MAIN_DOCUMENT_CELL_SHIPPED.
    let t6_main = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", &main_gp),
        ("word/_rels/document.xml.rels", &doc_rels_fn_only),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", S3_FOOTNOTES_RELS_XML),
    ]);
    let r = validate_bytes(&t6_main);
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &r, "word/document.xml", "T6-main");
    assert_doctype_warning(&r, "word/_rels/footnotes.xml.rels", "T6-main footnotes.xml.rels");
}

/// DESIGN-v4 A6, A8, §3.3 test 5, and REVIEW-DELTA-V4 Minor 2 in the shipped validator:
/// direct-link sources (T9, T10, T11, T14) and clean-list checks on both `word/_rels/document.xml.rels`
/// (T8, T12) and `_rels/.rels` (T13-on-s2a, DOCTYPE-free incomplete root).
#[test]
fn a6_direct_link_and_clean_list_checks_in_shipped_validator() {
    let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
    let main_gp = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
    );
    let footnotes_ct = ct_with_override("/word/footnotes.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml");
    let header_ct = ct_with_override("/word/header1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml");
    let doc_rels_fn_only = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/footnotes" Target="footnotes.xml"/>"#));
    let doc_rels_hdr_only = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let custom_rel_entry = format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#);
    let clean_item_rels = doc_rels(&custom_rel_entry);
    let doc_rels_fn_and_custom =
        doc_rels(&format!("<Relationship Id=\"rId1\" Type=\"{R_NS}/footnotes\" Target=\"footnotes.xml\"/>\n{custom_rel_entry}"));

    // T8: direct link, complete main .rels with unused [G] DOCTYPE -> file Fail from .rels, item Warning.
    let t8_rels = format!(
        concat!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
            "<!DOCTYPE Relationships [<!ENTITY note \"hello\">]>\n",
            "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">{}</Relationships>\n",
        ),
        custom_rel_entry
    );
    let t8 = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &t8_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t8);
    assert_eq!(r.verdict, Verdict::Fail, "T8: {r:?}");
    assert_doctype_error(&r, "word/_rels/document.xml.rels", "T8 main .rels own InternalEntity cell");
    assert_doctype_warning(&r, "customXml/item1.xml", "T8 item");

    // T9: item linked only from clean, complete footnotes.xml.rels -> Pass + Warning.
    let t9 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_only),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t9);
    assert_eq!(r.verdict, Verdict::Pass, "T9: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T9");

    // T10: T9 plus direct link from main part -> follows CUSTOM_XML_ITEM_CELL_SHIPPED.
    let t10 = zip_parts(&[
        ("[Content_Types].xml", &footnotes_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_fn_and_custom),
        ("word/footnotes.xml", FOOTNOTES_XML),
        ("word/_rels/footnotes.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t10);
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &r, "customXml/item1.xml", "T10");

    // T11: item linked only from _rels/.rels -> Pass + Warning.
    let root_with_custom = doc_rels(&format!(
        "<Relationship Id=\"rId1\" Type=\"{R_NS}/officeDocument\" Target=\"word/document.xml\"/>\n\
         <Relationship Id=\"rC1\" Type=\"{R_NS}/customXml\" Target=\"customXml/item1.xml\"/>"
    ));
    let t11 = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", &root_with_custom),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t11);
    assert_eq!(r.verdict, Verdict::Pass, "T11: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T11");

    // T12: direct link, DOCTYPE-free main .rels with literal `]]>` after link -> Pass + Warning.
    let t12_rels = doc_rels(&format!("{custom_rel_entry}]]>"));
    let t12 = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &t12_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t12);
    assert_eq!(r.verdict, Verdict::Pass, "T12: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T12");

    // T14: item linked only from a linked header's clean .rels -> Pass + Warning.
    let t14 = zip_parts(&[
        ("[Content_Types].xml", &header_ct),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &doc_rels_hdr_only),
        ("word/header1.xml", r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p/></w:hdr>"#),
        ("word/_rels/header1.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t14);
    assert_eq!(r.verdict, Verdict::Pass, "T14: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "T14");

    // T13-on-s2a (Minor 2): DOCTYPE-bearing _rels/.rels + clean main .rels -> file Fail from root, item Warning.
    let dtd_root_rels = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n",
        "<!DOCTYPE Relationships [<!ENTITY note \"hello\">]>\n",
        "<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">",
        "<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/>",
        "</Relationships>\n",
    );
    let t13_item = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", dtd_root_rels),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&t13_item);
    assert_eq!(r.verdict, Verdict::Fail, "T13-on-s2a: {r:?}");
    assert_doctype_error(&r, "_rels/.rels", "T13-on-s2a _rels/.rels own InternalEntity cell");
    assert_doctype_warning(&r, "customXml/item1.xml", "T13-on-s2a item");

    // DOCTYPE-free incomplete _rels/.rels (Minor 2): literal `]]>` after officeDocument rel makes
    // package relationships inventory incomplete (which causes COREPROP-TIMESTAMP to mark the
    // package Incomplete), while the target XML-DOCTYPE finding stays Warning in both roles.
    let incomplete_root_rels = doc_rels(&format!("<Relationship Id=\"rId1\" Type=\"{R_NS}/officeDocument\" Target=\"word/document.xml\"/>]]>"));
    let inc_root_main = zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", &incomplete_root_rels), ("word/document.xml", &main_gp)]);
    let r = validate_bytes(&inc_root_main);
    assert_eq!(r.verdict, Verdict::Incomplete, "incomplete root main: {r:?}");
    assert_doctype_warning(&r, "word/document.xml", "incomplete root main");

    let inc_root_item = zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", &incomplete_root_rels),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]);
    let r = validate_bytes(&inc_root_item);
    assert_eq!(r.verdict, Verdict::Incomplete, "incomplete root item: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "incomplete root item");
}

/// Amendment 1 (delta Major 1): when the declared general entity's own name is one of the five
/// predefined XML entity names (`amp`, `lt`, `gt`, `quot`, `apos`), the eligibility rule withholds
/// the `EntityThenParameterEntity` refusal grade in BOTH `MainDocument` and `CustomXmlItem` —
/// whether referenced in an attribute, referenced in content, or unused — so the five-name
/// predefined exemption in the attribute scan cannot bypass attribute withholding.
#[test]
fn predefined_entity_name_declarations_withhold_in_both_roles() {
    for name in ["amp", "lt", "gt", "quot", "apos"] {
        let dtd_main = format!(r#"<!DOCTYPE w:document [<!ENTITY {name} "hello"><!ENTITY % pe "x">]>"#);
        let dtd_item = format!(r#"<!DOCTYPE r [<!ENTITY {name} "hello"><!ENTITY % pe "x">]>"#);

        let main_cases = [
            (
                "attr-ref",
                format!(
                    r#"{dtd_main}<w:document xmlns:w="{W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&{name};"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
                ),
            ),
            (
                "content-ref",
                format!(r#"{dtd_main}<w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&{name};</w:t></w:r></w:p></w:body></w:document>"#),
            ),
            ("unused", format!(r#"{dtd_main}<w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:body></w:document>"#)),
        ];
        for (kind, xml) in main_cases {
            let report = validate_bytes(&main_pkg(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "main predefined `{name}` ({kind}): {report:?}");
            assert_doctype_warning(&report, "word/document.xml", &format!("main predefined `{name}` ({kind})"));
        }

        let item_cases = [
            ("attr-ref", format!(r#"{dtd_item}<r a="&{name};">hello</r>"#)),
            ("content-ref", format!(r#"{dtd_item}<r>&{name};</r>"#)),
            ("unused", format!(r#"{dtd_item}<r>hello</r>"#)),
        ];
        for (kind, xml) in item_cases {
            let report = validate_bytes(&custom_xml_pkg(&xml));
            assert_eq!(report.verdict, Verdict::Pass, "item predefined `{name}` ({kind}): {report:?}");
            assert_doctype_warning(&report, "customXml/item1.xml", &format!("item predefined `{name}` ({kind})"));
        }
    }
}

/// Unmeasured roles (the other 33) and internal-form precedence (`DiagramLayout` before
/// `CustomXmlItem`) keep `XML-DOCTYPE` at Warning for `EntityThenParameterEntity`.
#[test]
fn other_roles_and_diagram_precedence_stay_warning_for_entity_then_pe() {
    // Linked header with [G P] -> Pass + Warning (unmeasured role, M3).
    let header_rels = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/header" Target="header1.xml"/>"#));
    let header_pkg = zip_parts(&[
        ("[Content_Types].xml", &ct_with_override("/word/header1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml")),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &header_rels),
        (
            "word/header1.xml",
            r#"<!DOCTYPE w:hdr [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:hdr>"#,
        ),
    ]);
    let r = validate_bytes(&header_pkg);
    assert_eq!(r.verdict, Verdict::Pass, "linked header [G P]: {r:?}");
    assert_doctype_warning(&r, "word/header1.xml", "linked header [G P]");

    // Linked diagram layout ALSO targeted as customXml: internal-form precedence assigns
    // DiagramLayout (unmeasured Warning) rather than CustomXmlItem.
    let dual_rels = doc_rels(&format!("<Relationship Id=\"rId1\" Type=\"{R_NS}/customXml\" Target=\"diagrams/layout1.xml\"/>"));
    let dual_pkg = zip_parts(&[
        ("[Content_Types].xml", &ct_with_override("/word/diagrams/layout1.xml", "application/xml")),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &dual_rels),
        ("word/diagrams/layout1.xml", r#"<!DOCTYPE dgm [<!ENTITY txt "hello"><!ENTITY % pe "x">]><dgm>&txt;</dgm>"#),
    ]);
    let r = validate_bytes(&dual_pkg);
    assert_eq!(r.verdict, Verdict::Pass, "diagram layout precedence over customXml [G P]: {r:?}");
    assert_doctype_warning(&r, "word/diagrams/layout1.xml", "diagram layout precedence [G P]");
}

/// Build-review Major 2, Major 3, and Minor 3 in the shipped public validator:
/// - sole invalid `TargetMode` edges at root and customXml positions stay Warning, while a valid
///   alternate `TargetMode::Internal` edge follows each role's shipped flag;
/// - ordinary and percent-encoded target spellings (`/%2FcustomXml/item1.xml`, `/%2Fword/document.xml`)
///   match at both finding and verdict level for `EntityThenParameterEntity` while preserving
///   existing `[G]` behavior;
/// - malformed numeric character references (`&#0;`) in attributes keep `XML-DOCTYPE` at Warning
///   independently of the `XML-INVALID-CHAR` Error finding in both roles.
#[test]
fn target_mode_encoded_spellings_and_malformed_numeric_attr_refs_in_shipped_validator() {
    let item_gp = r#"<!DOCTYPE r [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><r>&txt;</r>"#;
    let main_gp = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "]]>"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&txt;</w:t></w:r></w:p></w:body></w:document>"#
    );

    // Major 2: sole invalid TargetMode edges stay Warning; adding a valid Internal alternate follows the shipped flag.
    let bad_root = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="word/document.xml" TargetMode="unknown"/>"#));
    let alt_root = doc_rels(&format!(
        "<Relationship Id=\"rId1\" Type=\"{R_NS}/officeDocument\" Target=\"word/document.xml\" TargetMode=\"unknown\"/>\n\
         <Relationship Id=\"rId2\" Type=\"{R_NS}/officeDocument\" Target=\"word/document.xml\" TargetMode=\"Internal\"/>"
    ));
    let clean_item_rels = doc_rels(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml"/>"#));
    let bad_item_rels =
        doc_rels(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="../customXml/item1.xml" TargetMode="unknown"/>"#));
    let alt_item_rels = doc_rels(&format!(
        "<Relationship Id=\"rC1\" Type=\"{R_NS}/customXml\" Target=\"../customXml/item1.xml\" TargetMode=\"unknown\"/>\n\
         <Relationship Id=\"rC2\" Type=\"{R_NS}/customXml\" Target=\"../customXml/item1.xml\" TargetMode=\"Internal\"/>"
    ));

    let r = validate_bytes(&zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", &bad_root), ("word/document.xml", &main_gp)]));
    assert_eq!(r.verdict, Verdict::Pass, "sole invalid root TargetMode (main): {r:?}");
    assert_doctype_warning(&r, "word/document.xml", "sole invalid root TargetMode (main)");

    let r = validate_bytes(&zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", &alt_root), ("word/document.xml", &main_gp)]));
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &r, "word/document.xml", "alternate Internal root TargetMode (main)");

    let r = validate_bytes(&zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &bad_item_rels),
        ("customXml/item1.xml", item_gp),
    ]));
    assert_eq!(r.verdict, Verdict::Pass, "sole invalid customXml TargetMode: {r:?}");
    assert_doctype_warning(&r, "customXml/item1.xml", "sole invalid customXml TargetMode");

    let r = validate_bytes(&zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &alt_item_rels),
        ("customXml/item1.xml", item_gp),
    ]));
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &r, "customXml/item1.xml", "alternate Internal customXml TargetMode");

    // Major 3: ordinary vs percent-encoded target spellings match at finding and verdict level.
    let encoded_item_rels = doc_rels(&format!(r#"<Relationship Id="rC1" Type="{R_NS}/customXml" Target="/%2FcustomXml/item1.xml"/>"#));
    let encoded_root = doc_rels(&format!(r#"<Relationship Id="rId1" Type="{R_NS}/officeDocument" Target="/%2Fword/document.xml"/>"#));
    let ord_item = validate_bytes(&custom_xml_pkg(item_gp));
    let enc_item = validate_bytes(&zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &encoded_item_rels),
        ("customXml/item1.xml", item_gp),
    ]));
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &ord_item, "customXml/item1.xml", "ordinary item spelling");
    assert_role_cell_outcome(CUSTOM_XML_ITEM_CELL_SHIPPED, &enc_item, "customXml/item1.xml", "encoded item spelling");
    assert_eq!(enc_item.verdict, ord_item.verdict, "encoded vs ordinary item verdict");

    let ord_main = validate_bytes(&main_pkg(&main_gp));
    let enc_main =
        validate_bytes(&zip_parts(&[("[Content_Types].xml", CT_XML_BASE), ("_rels/.rels", &encoded_root), ("word/document.xml", &main_gp)]));
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &ord_main, "word/document.xml", "ordinary main spelling");
    assert_role_cell_outcome(MAIN_DOCUMENT_CELL_SHIPPED, &enc_main, "word/document.xml", "encoded main spelling");
    assert_eq!(enc_main.verdict, ord_main.verdict, "encoded vs ordinary main verdict");

    // Existing `[G]` form preserves prior lookup behavior on `/%2FcustomXml/item1.xml` (Invariant 2).
    let item_g = r#"<!DOCTYPE r [<!ENTITY txt "hello">]><r>&txt;</r>"#;
    let g_ord = validate_bytes(&custom_xml_pkg(item_g));
    let g_enc = validate_bytes(&zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", ROOT_RELS_XML),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &encoded_item_rels),
        ("customXml/item1.xml", item_g),
    ]));
    assert_eq!(g_ord.verdict, Verdict::Fail, "existing [G] ordinary: {g_ord:?}");
    assert_doctype_error(&g_ord, "customXml/item1.xml", "existing [G] ordinary");
    assert_eq!(g_enc.verdict, Verdict::Pass, "existing [G] encoded preserved: {g_enc:?}");
    assert_doctype_warning(&g_enc, "customXml/item1.xml", "existing [G] encoded preserved");

    // Minor 3: `&#0;` in an attribute fails via XML-INVALID-CHAR while XML-DOCTYPE stays Warning in both roles.
    let item_nul = validate_bytes(&custom_xml_pkg(r#"<!DOCTYPE r [<!ENTITY txt "hello"><!ENTITY % pe "x">]><r a="&#0;">hello</r>"#));
    assert_eq!(item_nul.verdict, Verdict::Fail, "item &#0;: {item_nul:?}");
    assert!(item_nul.findings.iter().any(|f| f.rule == "XML-INVALID-CHAR" && f.severity == Severity::Corrupt));
    assert_doctype_warning(&item_nul, "customXml/item1.xml", "item &#0; DOCTYPE stays Warning");

    let main_nul_xml = format!(
        r#"<!DOCTYPE w:document [<!ENTITY txt "hello"><!ENTITY % pe "x">]><w:document xmlns:w="{W_NS}"><w:body><w:sdt><w:sdtPr><w:tag w:val="&#0;"/></w:sdtPr><w:sdtContent><w:p><w:r><w:t>hello</w:t></w:r></w:p></w:sdtContent></w:sdt></w:body></w:document>"#
    );
    let main_nul = validate_bytes(&main_pkg(&main_nul_xml));
    assert_eq!(main_nul.verdict, Verdict::Fail, "main &#0;: {main_nul:?}");
    assert!(main_nul.findings.iter().any(|f| f.rule == "XML-INVALID-CHAR" && f.severity == Severity::Corrupt));
    assert_doctype_warning(&main_nul, "word/document.xml", "main &#0; DOCTYPE stays Warning");

    // Verify clean_item_rels with sole invalid root TargetMode stays Warning on item as well.
    let item_bad_root = validate_bytes(&zip_parts(&[
        ("[Content_Types].xml", CT_XML_BASE),
        ("_rels/.rels", &bad_root),
        ("word/document.xml", CLEAN_MAIN_XML),
        ("word/_rels/document.xml.rels", &clean_item_rels),
        ("customXml/item1.xml", item_gp),
    ]));
    assert_eq!(item_bad_root.verdict, Verdict::Pass, "sole invalid root TargetMode (item): {item_bad_root:?}");
    assert_doctype_warning(&item_bad_root, "customXml/item1.xml", "sole invalid root TargetMode (item)");
}
