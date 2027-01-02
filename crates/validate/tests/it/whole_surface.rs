//! Whole-surface review controls: owner roots, singleton loss and negative evidence.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{
    CT_COMMENTS, CT_CORE_PROPS, CT_CUSTOM_PROPS, CT_GLOSSARY, CT_HEADER, Doc, NS, REL_CORE_PROPS, document_xml, package_rels_xml, rels_xml,
};
use crate::validate_bytes;
use wordcraft_validate::{Evidence, Report, Severity, Verdict};

fn rel(kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{target}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/>"#)
}

fn glossary(body: &str) -> String {
    format!(r#"<w:glossaryDocument {NS}><w:docParts><w:docPart><w:docPartBody>{body}</w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#)
}

/// Compare the entire serialized report, including coverage and checks, across ZIP order.
fn both_orders(mut doc: Doc, check: impl Fn(&Report)) {
    let forward = validate_bytes(&doc.build());
    check(&forward);
    doc.entries.reverse();
    let reverse = validate_bytes(&doc.build());
    check(&reverse);
    assert_eq!(serde_json::to_vec(&forward).unwrap(), serde_json::to_vec(&reverse).unwrap());
}

fn nested_glossary(root: &str, direct: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("word/a.xml", CT_GLOSSARY, glossary("<w:p/>"));
    d.add_with_override("word/b.xml", CT_GLOSSARY, root);
    d.set_doc_rels(&rel("glossaryDocument", if direct { "b.xml" } else { "a.xml" }));
    if !direct {
        d.set("word/_rels/a.xml.rels", rels_xml(&rel("glossaryDocument", "b.xml")));
    }
    d
}

fn unsupported_glossary(root: &str) {
    for direct in [false, true] {
        both_orders(nested_glossary(root, direct), |r| {
            assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
            assert!(r.findings.is_empty(), "{r:?}");
            assert!(r.coverage_notes.iter().any(|n| n.contains("word/b.xml") && n.contains("root")), "{r:?}");
        });
    }
}

#[test]
fn every_glossary_owner_gates_strict_roots() {
    unsupported_glossary(
        &glossary(r#"<w:p><w:r><w:footnoteReference w:id="999"/></w:r></w:p>"#)
            .replace("http://schemas.openxmlformats.org/wordprocessingml/2006/main", "http://purl.oclc.org/ooxml/wordprocessingml/main"),
    );
}

#[test]
fn every_glossary_owner_gates_foreign_roots() {
    unsupported_glossary("<foreign/>");
}

#[test]
fn nested_transitional_glossary_retains_genuine_missing_note() {
    for direct in [false, true] {
        both_orders(nested_glossary(&glossary(r#"<w:p><w:r><w:footnoteReference w:id="999"/></w:r></w:p>"#), direct), |r| {
            assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
            assert!(r.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/b.xml")), "{r:?}");
        });
    }
}

fn custom_properties(competing: bool) -> Doc {
    let mut d = Doc::minimal();
    let xml = r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties"><property pid="2" name="Same"/><property pid="3" name="same"/></Properties>"#;
    d.add_with_override("docProps/custom.xml", CT_CUSTOM_PROPS, xml);
    let mut root_rels = String::from_utf8(package_rels_xml()).unwrap();
    root_rels = root_rels.replace("</Relationships>", &(rel("custom-properties", "docProps/custom.xml") + "</Relationships>"));
    d.set("_rels/.rels", root_rels);
    if competing {
        d.add_with_override("docProps/unrelated.xml", CT_CUSTOM_PROPS, xml);
    }
    d
}

#[test]
fn ambiguous_custom_properties_cannot_claim_duplicate_check_ran() {
    both_orders(custom_properties(true), |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(!r.checks_run.contains(&"PROP-DUP-NAME"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("PROP-DUP-NAME") && n.contains("ambiguous")), "{r:?}");
    });
}

#[test]
fn unique_custom_properties_keep_duplicate_error() {
    both_orders(custom_properties(false), |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PROP-DUP-NAME"), "{r:?}");
        assert!(r.checks_run.contains(&"PROP-DUP-NAME"), "{r:?}");
    });
}

#[test]
fn absent_custom_properties_are_complete_and_inapplicable() {
    both_orders(Doc::minimal(), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.coverage_notes.is_empty(), "{r:?}");
        assert!(r.checks_run.contains(&"PROP-DUP-NAME"), "{r:?}");
    });
}

#[test]
fn unknown_custom_properties_do_not_claim_duplicate_check_ran() {
    let mut d = Doc::minimal();
    // Discovery cannot prove the unexamined manifest suffix contains no candidate.
    let manifest = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    d.set("[Content_Types].xml", manifest.replace("</Types>", "<"));
    both_orders(d, |r| {
        assert!(!r.checks_run.contains(&"PROP-DUP-NAME"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("PROP-DUP-NAME") && n.contains("unknown")), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "PROP-DUP-NAME"), "{r:?}");
        // Core-properties selection uses _rels/.rels (not [Content_Types].xml): absent here, so not claimed.
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
    });
}

fn properties_xml(first: &str, second: &str) -> String {
    format!(
        r#"<Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties"><property pid="2" name="{first}"/><property pid="3" name="{second}"/></Properties>"#
    )
}

/// A rooted package whose custom-properties relationship selects
/// `docProps/custom.xml`, whose content-type declaration is conflicted
/// (application/xml and the custom-properties type, in either order),
/// while an unlinked `docProps/unused.xml` is established as the type.
fn linked_conflicted_custom_properties(established: (&str, &str), linked: (&str, &str), xml_first: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/unused.xml", CT_CUSTOM_PROPS, properties_xml(established.0, established.1));
    let linked_xml = properties_xml(linked.0, linked.1);
    let (first, second) = if xml_first { ("application/xml", CT_CUSTOM_PROPS) } else { (CT_CUSTOM_PROPS, "application/xml") };
    d.add_with_override("docProps/custom.xml", first, linked_xml.clone());
    d.add_with_override("docProps/custom.xml", second, linked_xml);
    d.link_package("custom-properties", "docProps/custom.xml");
    d
}

#[test]
fn relationship_selected_conflicted_custom_properties_are_not_displaced() {
    fn withheld(r: &Report) {
        assert!(!r.findings.iter().any(|f| f.rule == "PROP-DUP-NAME"), "{r:?}");
        assert!(!r.checks_run.contains(&"PROP-DUP-NAME"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("PROP-DUP-NAME") && n.contains("unknown")), "{r:?}");
    }
    for xml_first in [true, false] {
        // The established unlinked part carries the name collision; the
        // part the package relationship selects does not. The collision
        // must not be reported against a part the document does not load.
        both_orders(linked_conflicted_custom_properties(("Reviewer", "REVIEWER"), ("Reviewer", "Editor"), xml_first), withheld);
        // The relationship-selected part carries the collision; the
        // established unlinked part does not. The check must not claim to
        // have run against the unlinked part while the selected part's
        // collision goes unexamined.
        both_orders(linked_conflicted_custom_properties(("Reviewer", "Editor"), ("Reviewer", "REVIEWER"), xml_first), withheld);
    }
}

/// Main establishes membership of comments before fanout exhausts the shared graph budget.
fn graph_fanout(fanout: usize, genuine: bool) -> Doc {
    let mut d = Doc::minimal();
    if genuine {
        d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="999"/></w:r></w:p>"#);
    }
    d.add_with_override("word/a.xml", CT_GLOSSARY, glossary(r#"<w:p><w:r><w:commentReference w:id="7"/></w:r></w:p>"#));
    d.add_with_override("word/comments.xml", CT_COMMENTS, format!(r#"<w:comments {NS}><w:comment w:id="7"><w:p/></w:comment></w:comments>"#));
    d.add_with_override("word/empty.xml", CT_HEADER, format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    d.set("word/_rels/a.xml.rels", rels_xml(&rel("comments", "comments.xml")));
    let mut main = rel("glossaryDocument", "a.xml");
    let fanout_rels: String = (0..18_000).map(|i| format!(r#"<Relationship Id="r{i}" Type="urn:custom" Target="empty.xml"/>"#)).collect();
    for i in 0..fanout {
        d.set(&format!("word/fanout{i}.xml"), "<x/>");
        d.set(&format!("word/_rels/fanout{i}.xml.rels"), rels_xml(&fanout_rels));
        main += &rel("urn:custom", &format!("fanout{i}.xml"));
    }
    main += &rel("comments", "comments.xml");
    d.set_doc_rels(&main);
    d
}

#[test]
fn incomplete_graph_memberships_cannot_prove_unused_comment() {
    both_orders(graph_fanout(6, false), |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("graph") && n.contains("budget")), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("never referenced")), "{r:?}");
    });
}

#[test]
fn complete_graph_keeps_shared_comment_reference() {
    both_orders(graph_fanout(5, false), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(r.coverage_notes.is_empty(), "{r:?}");
    });
}

#[test]
fn incomplete_graph_keeps_independent_missing_note() {
    both_orders(graph_fanout(6, true), |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("never referenced")), "{r:?}");
    });
}

fn unowned_header(reached: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("word/orphan.xml", CT_HEADER, format!(r#"<w:hdr {NS}><w:p><w:pPr><w:pStyle w:val="absent"/><w:numPr><w:numId w:val="9"/></w:numPr></w:pPr><w:r><w:footnoteReference w:id="9"/><w:commentReference w:id="9"/></w:r></w:p></w:hdr>"#));
    if reached {
        d.set_doc_rels(&rel("header", "orphan.xml"));
    } else {
        // Reachable from the package root, yet in no document owner's scope.
        d.link_package("header", "word/orphan.xml");
    }
    d
}

#[test]
fn established_unowned_references_have_out_of_scope_coverage() {
    both_orders(unowned_header(false), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert_eq!(r.coverage_notes.iter().filter(|n| n.contains("out of scope") && n.contains("1 established-unowned")).count(), 1, "{r:?}");
    });
}

#[test]
fn reached_references_remain_in_scope() {
    both_orders(unowned_header(true), |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "REF-NOTE"), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("out of scope")), "{r:?}");
    });
}

fn core_properties_doc(core_xml: &str, competing_rel: bool, unlinked_lookalike: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml);
    let mut root_rels = String::from_utf8(package_rels_xml()).unwrap();
    let mut extra = format!(r#"<Relationship Id="rCore1" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#);
    if competing_rel {
        d.add_with_override("docProps/core-second.xml", CT_CORE_PROPS, core_xml);
        extra.push_str(&format!(r#"<Relationship Id="rCore2" Type="{REL_CORE_PROPS}" Target="docProps/core-second.xml"/>"#));
    }
    root_rels = root_rels.replace("</Relationships>", &(extra + "</Relationships>"));
    d.set("_rels/.rels", root_rels);
    if unlinked_lookalike {
        let bad = concat!(
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        );
        d.add_with_override("docProps/core-unlinked.xml", CT_CORE_PROPS, bad);
    }
    d
}

#[test]
fn absent_core_properties_do_not_claim_timestamp_check_ran() {
    both_orders(Doc::minimal(), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.coverage_notes.is_empty(), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });
}

#[test]
fn unlinked_core_properties_lookalike_does_not_suppress_or_fire() {
    let canonical = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    both_orders(core_properties_doc(canonical, false, true), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });

    let bad = canonical.replace("2026-12-02T15:04:05Z", "2026-12-02T25:04:05Z");
    both_orders(core_properties_doc(&bad, false, true), |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        let ts: Vec<_> = r.findings.iter().filter(|f| f.rule == "COREPROP-TIMESTAMP").collect();
        assert_eq!(ts.len(), 1, "{r:?}");
        assert_eq!(ts[0].part.as_deref(), Some("docProps/core.xml"));
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });
}

#[test]
fn competing_core_properties_relationships_are_ambiguous_and_unclaimed() {
    let bad = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    both_orders(core_properties_doc(bad, true, false), |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("ambiguous")), "{r:?}");
    });
}

#[test]
fn malformed_core_properties_or_package_rels_do_not_claim_timestamp_check_ran() {
    let valid_core = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dc:title>Test</dc:title>"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    for malformed_core in [
        "<cp:coreProperties",
        &format!("{valid_core}<extra/>"),
        &valid_core.replace("</cp:coreProperties>", "<!-- -- --></cp:coreProperties>"),
        &valid_core.replace("<dc:title>Test</dc:title>", "<dc:title>one]]>two</dc:title>"),
        &format!(r#"{valid_core}<?xml version="1.0" encoding="UTF-8"?>"#),
        &valid_core.replace("<dc:title>Test</dc:title>", "<dc:title>&#x0;</dc:title>"),
        &valid_core.replace("</cp:coreProperties>", "<?XML bad?></cp:coreProperties>"),
    ] {
        both_orders(core_properties_doc(malformed_core, false, false), |r| {
            assert_ne!(r.verdict, Verdict::Pass, "{r:?}");
            assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
            assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("does not parse")), "{r:?}");
        });
    }

    for mutate_rels in [
        |rels: String| rels.replace("</Relationships>", "<"),
        |rels: String| format!("{rels}<extra/>"),
        |rels: String| rels.replace("</Relationships>", "<!-- -- --></Relationships>"),
        |rels: String| format!(r#"{rels}<?xml version="1.0" encoding="UTF-8"?>"#),
    ] {
        let mut bad_rels = core_properties_doc(valid_core, false, false);
        let rels = String::from_utf8(bad_rels.get("_rels/.rels").to_vec()).unwrap();
        bad_rels.set("_rels/.rels", mutate_rels(rels));
        both_orders(bad_rels, |r| {
            assert_ne!(r.verdict, Verdict::Pass, "{r:?}");
            assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
            assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("unknown")), "{r:?}");
        });
    }
}

#[test]
fn core_properties_namespace_budget_retains_prefix_findings_and_reports_coverage_loss() {
    let long_ns = format!("urn:example:{}", "a".repeat(4096));
    let attrs: String = (1..=25).map(|i| format!(r#" p:a{i:02}="""#)).collect();
    let build = |timestamps: &str| {
        format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
                r#"xmlns:p="{long_ns}">{timestamps}<dc:subject{attrs}/></cp:coreProperties>"#,
            ),
            long_ns = long_ns,
            timestamps = timestamps,
            attrs = attrs,
        )
    };

    let refuse_core = build(r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#);
    both_orders(core_properties_doc(&refuse_core, false, false), |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(
            r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"
                && f.part.as_deref() == Some("docProps/core.xml")
                && f.severity == Severity::Error
                && f.evidence == Evidence::Observed),
            "{r:?}"
        );
        assert!(r.coverage_notes.iter().any(|n| n.contains("namespace budget")), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("does not parse")), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });

    let canonical_core = build(concat!(
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
    ));
    both_orders(core_properties_doc(&canonical_core, false, false), |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("namespace budget")), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("does not parse")), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });
}

#[test]
fn core_properties_doctype_validation_distinguishes_malformed_bare_and_unevaluated() {
    let decl = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let body = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );

    for bad_doctype in ["<!DOCTYPE cp:coreProperties GARBAGE>", "<!doctype cp:coreProperties>"] {
        let core = format!("{decl}{bad_doctype}{body}");
        both_orders(core_properties_doc(&core, false, false), |r| {
            assert_eq!(r.verdict, Verdict::Incomplete, "{bad_doctype}: {r:?}");
            assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("does not parse")), "{bad_doctype}: {r:?}");
            assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{bad_doctype}: {r:?}");
        });
    }

    let bare = format!("{decl}<!DOCTYPE cp:coreProperties>{body}");
    both_orders(core_properties_doc(&bare, false, false), |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP")), "{r:?}");
    });

    let garbage_body = body.replace(
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
    );
    let ext_core = format!(r#"{decl}<!DOCTYPE cp:coreProperties SYSTEM "x.dtd">{garbage_body}"#);
    let mut ext_doc = Doc::minimal();
    ext_doc.add_with_override("docProps/core.bin", "application/octet-stream", ext_core);
    let root_rels = String::from_utf8(package_rels_xml())
        .unwrap()
        .replace("</Relationships>", &format!(r#"<Relationship Id="rCore" Type="{REL_CORE_PROPS}" Target="docProps/core.bin"/></Relationships>"#));
    ext_doc.set("_rels/.rels", root_rels);
    both_orders(ext_doc, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(
            r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"
                && f.part.as_deref() == Some("docProps/core.bin")
                && f.severity == Severity::Error
                && f.evidence == Evidence::Observed),
            "{r:?}"
        );
        assert!(r.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });
}

#[test]
fn core_properties_combined_doctype_and_namespace_budget_emit_both_notes() {
    let decl = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
    let doctype = r#"<!DOCTYPE cp:coreProperties SYSTEM "x.dtd">"#;
    let long_ns = format!("urn:example:{}", "a".repeat(4096));
    let attrs: String = (1..=25).map(|i| format!(r#" p:a{i:02}="""#)).collect();
    let subject = format!(r#"<dc:subject{attrs}/>"#);
    let created = r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#;
    let modified = r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#;

    let build_doc = |inner: String| {
        let xml = format!(
            concat!(
                r#"{decl}{doctype}"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dc="http://purl.org/dc/elements/1.1/" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" "#,
                r#"xmlns:p="{long_ns}">{inner}</cp:coreProperties>"#,
            ),
            decl = decl,
            doctype = doctype,
            long_ns = long_ns,
            inner = inner,
        );
        let mut doc = Doc::minimal();
        doc.add_with_override("docProps/core.bin", "application/octet-stream", xml);
        let root_rels = String::from_utf8(package_rels_xml()).unwrap().replace(
            "</Relationships>",
            &format!(r#"<Relationship Id="rCore" Type="{REL_CORE_PROPS}" Target="docProps/core.bin"/></Relationships>"#),
        );
        doc.set("_rels/.rels", root_rels);
        doc
    };

    for (label, inner, expected_budget_suffix) in [
        ("subject before both timestamps", format!("{subject}{created}{modified}"), "COREPROP-TIMESTAMP was not checked"),
        ("subject after completed timestamp", format!("{created}{subject}{modified}"), "later core-property timestamps were not checked"),
    ] {
        both_orders(build_doc(inner), |r| {
            assert_eq!(r.verdict, Verdict::Incomplete, "{label}: {r:?}");
            assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{label}: {r:?}");
            assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {r:?}");
            assert!(
                r.coverage_notes.iter().any(|n| n.contains("unevaluated DOCTYPE subset") && n.contains("COREPROP-TIMESTAMP")),
                "{label}: {:?}",
                r.coverage_notes
            );
            assert!(
                r.coverage_notes.iter().any(|n| n.contains("namespace budget") && n.contains(expected_budget_suffix)),
                "{label}: {:?}",
                r.coverage_notes
            );
            assert!(!r.coverage_notes.iter().any(|n| n.contains("does not parse")), "{label}: {:?}", r.coverage_notes);
        });
    }
}

#[test]
fn discarded_core_properties_relationship_reports_unknown_coverage() {
    let valid_core = concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:created>"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let mut doc = Doc::minimal();
    doc.add_with_override("docProps/core.xml", CT_CORE_PROPS, valid_core);
    let root_rels = String::from_utf8(package_rels_xml())
        .unwrap()
        .replace("</Relationships>", &format!(r#"<Relationship Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/></Relationships>"#));
    doc.set("_rels/.rels", root_rels);
    both_orders(doc, |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("unknown")), "{r:?}");
    });
}

#[test]
fn non_package_core_properties_relationship_does_not_classify_target_as_xml() {
    let mut d = Doc::minimal();
    d.add_with_override("word/opaque.bin", "application/octet-stream", b"not xml at all <<<".to_vec());
    d.set_doc_rels(&format!(r#"<Relationship Id="rFakeCore" Type="{REL_CORE_PROPS}" Target="opaque.bin"/>"#));
    both_orders(d, |r| {
        assert_eq!(r.verdict, Verdict::Pass, "{r:?}");
        assert!(r.findings.is_empty(), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });

    let canonical = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let mut pkg_rel = Doc::minimal();
    pkg_rel.add_with_override("docProps/core.bin", "application/octet-stream", canonical);
    let root_rels = String::from_utf8(package_rels_xml())
        .unwrap()
        .replace("</Relationships>", &format!(r#"<Relationship Id="rCore" Type="{REL_CORE_PROPS}" Target="docProps/core.bin"/></Relationships>"#));
    pkg_rel.set("_rels/.rels", root_rels);
    both_orders(pkg_rel, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP" && f.part.as_deref() == Some("docProps/core.bin")), "{r:?}");
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });
}

#[test]
fn case_colliding_core_properties_or_package_rels_selection_is_zip_order_independent() {
    let canonical = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );
    let bad = canonical.replace("2026-12-02T15:04:05Z", "2026-12-02T25:04:05Z");

    let mut target_collision = core_properties_doc(canonical, false, false);
    target_collision.set("docProps/CORE.XML", bad.clone());
    let forward = validate_bytes(&target_collision.build());
    target_collision.entries.reverse();
    let reversed = validate_bytes(&target_collision.build());
    assert_eq!(serde_json::to_vec(&forward).unwrap(), serde_json::to_vec(&reversed).unwrap());
    for r in [&forward, &reversed] {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("ambiguous")), "{r:?}");
    }

    let mut rels_collision = core_properties_doc(&bad, false, false);
    rels_collision.set("_RELS/.RELS", package_rels_xml());
    let forward = validate_bytes(&rels_collision.build());
    rels_collision.entries.reverse();
    let reversed = validate_bytes(&rels_collision.build());
    assert_eq!(serde_json::to_vec(&forward).unwrap(), serde_json::to_vec(&reversed).unwrap());
    for r in [&forward, &reversed] {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("ambiguous")), "{r:?}");
    }

    let mut mixed_profile_collision = core_properties_doc(&bad, false, false);
    mixed_profile_collision.set(
        "_RELS/.RELS",
        rels_xml(
            r#"<Relationship Id="rStrictMain" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#,
        ),
    );
    both_orders(mixed_profile_collision, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("mixed Transitional/Strict") && n.contains("entry points")), "{r:?}");
    });
}

#[test]
fn core_properties_check_is_not_silently_suppressed_by_document_owner_gates() {
    let bad = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );

    let mut amb_glossary = core_properties_doc(bad, false, false);
    amb_glossary.add_with_override("word/g1.xml", CT_GLOSSARY, glossary("<w:p/>"));
    amb_glossary.add_with_override("word/g2.xml", CT_GLOSSARY, glossary("<w:p/>"));
    amb_glossary.set_doc_rels(&(rel("glossaryDocument", "g1.xml") + &rel("glossaryDocument", "g2.xml")));
    both_orders(amb_glossary, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });

    let mut amb_main = core_properties_doc(bad, false, false);
    amb_main.set("word/other.xml", document_xml("<w:p/>"));
    let root_rels = String::from_utf8(amb_main.get("_rels/.rels").to_vec()).unwrap().replace(
        "</Relationships>",
        r#"<Relationship Id="rMain2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/other.xml"/></Relationships>"#,
    );
    amb_main.set("_rels/.rels", root_rels);
    both_orders(amb_main, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
    });

    let mut strict_root = core_properties_doc(bad, false, false);
    strict_root.set_document_raw(r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"><w:body><w:p/></w:body></w:document>"#);
    both_orders(strict_root, |r| {
        assert_eq!(r.verdict, Verdict::Incomplete, "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("document checks require")), "{r:?}");
    });
}

#[test]
fn f8_combined_main_ambiguity_and_mixed_profile_case_collision_is_zip_order_independent() {
    let bad = concat!(
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T15:04:05.1234567890Z</dcterms:modified>"#,
        r#"</cp:coreProperties>"#,
    );

    // Astra F8 construction: _rels/.rels has two Transitional officeDocument targets (one absent)
    // plus core-properties; case-colliding _RELS/.RELS has one Strict officeDocument target plus
    // core-properties. Both ZIP orders must produce identical reports.
    let mut mixed_combined = core_properties_doc(bad, false, false);
    let root_rels = String::from_utf8(mixed_combined.get("_rels/.rels").to_vec()).unwrap().replace(
        "</Relationships>",
        r#"<Relationship Id="rMain2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="other.xml"/></Relationships>"#,
    );
    mixed_combined.set("_rels/.rels", root_rels);
    mixed_combined.set(
        "_RELS/.RELS",
        rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rCore1" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            ),
            REL_CORE_PROPS = REL_CORE_PROPS,
        )),
    );
    both_orders(mixed_combined, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "REL-DANGLING"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("ambiguous officeDocument")), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("ambiguous")), "{r:?}");
    });

    // Non-mixed variant: _rels/.rels has two Transitional officeDocument targets and _RELS/.RELS
    // has one Transitional target. Both ZIP orders must agree too.
    let mut same_profile_combined = core_properties_doc(bad, false, false);
    let root_rels = String::from_utf8(same_profile_combined.get("_rels/.rels").to_vec()).unwrap().replace(
        "</Relationships>",
        r#"<Relationship Id="rMain2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="other.xml"/></Relationships>"#,
    );
    same_profile_combined.set("_rels/.rels", root_rels);
    same_profile_combined.set(
        "_RELS/.RELS",
        rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rCore1" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#,
            ),
            REL_CORE_PROPS = REL_CORE_PROPS,
        )),
    );
    both_orders(same_profile_combined, |r| {
        assert_eq!(r.verdict, Verdict::Fail, "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{r:?}");
        assert!(r.findings.iter().any(|f| f.rule == "REL-DANGLING"), "{r:?}");
        assert!(!r.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), "{r:?}");
        assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("ambiguous officeDocument")), "{r:?}");
        assert!(r.coverage_notes.iter().any(|n| n.contains("COREPROP-TIMESTAMP") && n.contains("ambiguous")), "{r:?}");
    });
}

#[test]
fn foreign_core_properties_root_is_incomplete_and_unclaimed() {
    for (label, xml) in [
        (
            "start foreign root",
            concat!(
                r#"<x:root xmlns:x="urn:foreign" xmlns:dcterms="http://purl.org/dc/terms/" "#,
                r#"xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">2026-12-02T25:04:05Z</dcterms:modified>"#,
                r#"</x:root>"#,
            ),
        ),
        ("empty foreign root", r#"<x:root xmlns:x="urn:foreign"/>"#),
        ("foreign-namespace coreProperties", r#"<x:coreProperties xmlns:x="urn:foreign"/>"#),
        ("cp prefix bound to foreign URI", r#"<cp:coreProperties xmlns:cp="urn:foreign"/>"#),
    ] {
        both_orders(core_properties_doc(xml, false, false), |r| {
            assert_eq!(r.verdict, Verdict::Incomplete, "{label}: {r:?}");
            assert!(r.findings.is_empty(), "{label}: {:?}", r.findings);
            assert!(!r.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label}: {r:?}");
            assert!(
                r.coverage_notes.iter().any(|n| n.contains("docProps/core.xml") && n.contains("COREPROP-TIMESTAMP")),
                "{label}: {:?}",
                r.coverage_notes
            );
        });
    }
}
