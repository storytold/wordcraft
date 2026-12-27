//! Resolution controls exercise discovery states independently of report gates.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
#[allow(dead_code, clippy::duplicate_mod)]
#[path = "../tests/common/mod.rs"]
pub(super) mod common;
use common::{CT_STYLES, Doc, NS};

#[test]
fn empty_incomplete_discovery_is_unknown() {
    let mut pkg = package::load(&Doc::minimal().build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::Absent));
    pkg.entries_truncated = true;
    assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::Unknown(_)));
    assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::Unknown(_)));
    pkg.entries_truncated = false;
    pkg.identity_incomplete = true;
    assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::Unknown(_)));
    assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::Unknown(_)));
}

#[test]
fn content_type_singletons_never_choose_by_zip_order() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        for name in ["word/a.xml", "word/b.xml"] {
            d.add_with_override(name, CT_STYLES, format!(r#"<w:styles {NS}/>"#));
        }
        if reverse {
            d.entries.reverse();
        }
        let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
        assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::Ambiguous(_)));
    }
}

#[test]
fn unreadable_root_discovery_never_establishes_absence() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", vec![0xff]);
    let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(pkg.main, Resolution::Unknown(_)));
    assert!(matches!(package::entry_point_profile(&pkg), Resolution::Unknown(_)));
}

/// R18/45: identity loss never erases a found prefix or establishes missing identity.
#[test]
fn round18_entry_lookup_truth_table() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.add_with_override("word/Header.XML", common::CT_HEADER, format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
        d.set_doc_rels(
            r#"<Relationship Id="h" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="Header.XML"/>"#,
        );
        if reverse {
            d.entries.reverse();
        }
        for (truncated, identity) in [(false, false), (true, false), (false, true), (true, true)] {
            let mut pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
            pkg.entries_truncated = truncated;
            pkg.identity_incomplete = identity;
            assert!(matches!(canonical_entry(&pkg, "/WORD/header.xml"), Resolution::One(n) if n == "word/Header.XML"));
            assert!(matches!(entry_by_name(&pkg, "/WORD/header.xml"), Resolution::One(e) if e.name == "word/Header.XML"));
            assert!(matches!(package::content_unavailable(&pkg, "word/Header.XML"), Resolution::One(false)));
            let missing = canonical_entry(&pkg, "word/missing.xml");
            let unavailable = package::content_unavailable(&pkg, "word/missing.xml");
            if truncated || identity {
                assert!(matches!(missing, Resolution::Unknown(_)));
                assert!(matches!(unavailable, Resolution::Unknown(_)));
            } else {
                assert!(matches!(missing, Resolution::Absent));
                assert!(matches!(unavailable, Resolution::Absent));
            }
            // Positive role classification survives a truncated prefix.
            assert_eq!(story_roles(&pkg).get("word/header.xml"), Some(&scan::PartRole::Story));
            let mut acc = Acc::with_limits(Limits::default());
            let xml = check_xml(&pkg, &mut acc);
            check_rels(&pkg, &xml, &mut acc);
            assert!(!acc.finish().findings.iter().any(|f| f.rule == "REL-DANGLING"));
            pkg.entries.retain(|e| !e.name.eq_ignore_ascii_case("word/Header.XML"));
            pkg.rebuild_entry_index();
            let mut acc = Acc::with_limits(Limits::default());
            let xml = check_xml(&pkg, &mut acc);
            check_rels(&pkg, &xml, &mut acc);
            assert_eq!(acc.finish().findings.iter().any(|f| f.rule == "REL-DANGLING"), !truncated && !identity);
        }
    }
}

/// R18/32: the retained whole-source gates are conservative and necessary independently.
#[test]
fn round18_discovery_loss_polarity() {
    for (truncated, identity) in [(false, false), (true, false), (false, true)] {
        let mut pkg = package::load(&Doc::minimal().build(), &mut Acc::with_limits(Limits::default())).unwrap();
        pkg.entries_truncated = truncated;
        pkg.identity_incomplete = identity;
        assert_eq!(discovery_unavailable(&pkg, None), truncated || identity);
        assert_eq!(discovery_unavailable(&pkg, Some("word/document.xml")), truncated || identity);
        assert_eq!(ownership_discovery_complete(&pkg), !truncated && !identity);
    }
}

/// R18/46: each availability consumer has separate readable, unavailable, missing and unknown controls.
#[test]
fn round18_content_availability_sites() {
    for reverse in [false, true] {
        for state in ["readable", "unavailable", "absent", "unknown"] {
            let mut d = Doc::minimal();
            d.set_document(r#"<w:p><w:r><w:drawing><a:blip xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" r:embed="h"/></w:drawing></w:r></w:p>"#);
            d.set_doc_rels(r#"<Relationship Id="h" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="image.xml"/><Relationship Id="header" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="image.xml"/>"#);
            d.add_with_override("word/image.xml", common::CT_STYLES, format!(r#"<w:styles {NS}/>"#));
            if reverse {
                d.entries.reverse();
            }
            let mut pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
            match state {
                "unavailable" => {
                    let e = pkg.entries.iter_mut().find(|e| e.name == "[Content_Types].xml").unwrap();
                    e.content_unavailable = true;
                    e.decoded = None;
                    pkg.content_types.incomplete = true;
                }
                "absent" | "unknown" => {
                    pkg.entries.retain(|e| e.name != "[Content_Types].xml");
                    pkg.rebuild_entry_index();
                    pkg.content_types_present = false;
                    pkg.entries_truncated = state == "unknown";
                    pkg.content_types.incomplete = state == "unknown";
                }
                _ => {}
            }
            let unavailable = package::content_unavailable(&pkg, "[Content_Types].xml");
            match state {
                "readable" => assert!(matches!(unavailable, Resolution::One(false))),
                "unavailable" => assert!(matches!(unavailable, Resolution::One(true))),
                "absent" => assert!(matches!(unavailable, Resolution::Absent)),
                _ => assert!(matches!(unavailable, Resolution::Unknown(_))),
            }
            let skip = matches!(state, "unavailable" | "unknown");
            assert_eq!(discovery_unavailable(&pkg, None), skip, "2756/{state}");
            assert_eq!(ownership_discovery_complete(&pkg), !skip, "2780/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            check_content_types(&pkg, &mut acc);
            let ct_report = acc.finish();
            assert_eq!(ct_report.checks_run.contains(&"CT-UNDECLARED"), state == "readable", "905/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            let xml = check_xml(&pkg, &mut acc);
            let mut acc = Acc::with_limits(Limits::default());
            check_typed_image_refs(&pkg, &xml.references(), &mut acc);
            let img_report = acc.finish();
            assert_eq!(img_report.findings.iter().any(|f| f.rule == "REL-TYPED"), !skip, "2034/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            check_typed_targets(&pkg, &mut acc);
            let target_report = acc.finish();
            assert_eq!(target_report.findings.iter().any(|f| f.rule == "REL-TYPED"), !skip, "2097/{state}");
            // Site 3650's manifest-driven note belongs to the explicit no-owner fallback.
            pkg.main = Resolution::Absent;
            pkg.glossary = Resolution::Absent;
            let mut acc = Acc::with_limits(Limits::default());
            let xml = check_xml(&pkg, &mut acc);
            let mut acc = Acc::with_limits(Limits::default());
            check_custom_xml(&pkg, &xml, &mut acc);
            let custom_report = acc.finish();
            assert!(!custom_report.findings.iter().any(|f| f.rule == "CUSTOMXML-SCHEMA"), "3650/{state}");
            assert_eq!(
                custom_report.coverage_notes.iter().any(|n| n.contains("custom XML schema references were not checked")),
                state == "unavailable",
                "3650 informational/{state}"
            );
        }
    }
}

/// R18/47: actual ZIP limits move a target between the examined prefix and suffix.
#[test]
fn round18_archive_prefix_permutations() {
    let mut d = Doc::minimal();
    d.add_with_override("word/header.xml", common::CT_HEADER, format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    d.set_doc_rels(r#"<Relationship Id="h" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header.xml"/>"#);
    let complete = serde_json::to_vec(&validate_bytes(&d.build())).unwrap();
    let entries = d.entries.clone();
    for shift in 0..entries.len() {
        d.entries = entries.clone();
        d.entries.rotate_left(shift);
        assert_eq!(serde_json::to_vec(&validate_bytes(&d.build())).unwrap(), complete);
        for cap in 0..=entries.len() {
            let mut acc = Acc::with_limits(Limits { entries: cap, ..Limits::default() });
            let pkg = package::load(&d.build(), &mut acc).unwrap();
            let examined = d.entries.iter().take(cap).any(|(name, _)| name == "word/header.xml");
            assert_eq!(matches!(canonical_entry(&pkg, "word/header.xml"), Resolution::One(_)), examined);
            if !examined {
                assert!(matches!(canonical_entry(&pkg, "word/header.xml"), Resolution::Unknown(_)));
            }
            let report = validate_bytes_limited(&d.build(), Limits { entries: cap, ..Limits::default() });
            assert!(!report.findings.iter().any(|f| f.rule == "REL-DANGLING"), "shift={shift}/cap={cap}: {report:?}");
        }
    }
}

/// R18/2304: the name lookup only supplies display spelling to an independent typed finding.
#[test]
fn round18_typed_finding_display_polarity() {
    for state in ["found", "absent", "unknown"] {
        let mut d = Doc::minimal();
        d.add_with_override("word/Mixed.XML", common::CT_STYLES, format!(r#"<w:styles {NS}/>"#));
        d.set_doc_rels(
            r#"<Relationship Id="c" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="mixed.xml"/>"#,
        );
        let mut pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
        if state != "found" {
            pkg.entries.retain(|e| e.name != "word/Mixed.XML");
            pkg.rebuild_entry_index();
        }
        pkg.entries_truncated = state == "unknown";
        let mut acc = Acc::with_limits(Limits::default());
        let xml = check_xml(&pkg, &mut acc);
        let mut acc = Acc::with_limits(Limits::default());
        check_typed_content(&pkg, &xml, &mut acc);
        let report = acc.finish();
        let finding = report.findings.iter().find(|f| f.rule == "CT-MISMATCH").unwrap();
        assert_eq!(finding.part.as_deref(), Some(if state == "found" { "word/Mixed.XML" } else { "word/mixed.xml" }), "{state}");
    }
}

/// CodeRabbit PR#18: proven REL-TYPED mismatches survive unknown_unreadable, while absence stays suppressed.
#[test]
fn rel_typed_preserves_proven_mismatches_under_unknown_unreadable() {
    const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS} xmlns:a="{A_NS}"><w:body><w:p>
  <a:blip r:embed="rImgNonImage"/>
  <a:blip r:embed="rImgExternal"/>
  <a:blip r:embed="rImgWrongCt"/>
  <a:blip r:embed="rImgNoCt"/>
</w:p></w:body></w:document>"#
        ),
    );
    d.add_with_override("word/header1.xml", "application/xml", r#"<raw/>"#);
    d.add_with_override("word/img_wrong.dat", "application/xml", b"raw".to_vec());
    d.set("word/img_missing.undeclared", b"raw".to_vec());
    d.set_doc_rels(
        r#"
  <Relationship Id="rHdrWrongCt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>
  <Relationship Id="rHdrNoCt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="img_missing.undeclared"/>
  <Relationship Id="rImgNonImage" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="header1.xml"/>
  <Relationship Id="rImgExternal" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/a.png" TargetMode="External"/>
  <Relationship Id="rImgWrongCt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="img_wrong.dat"/>
  <Relationship Id="rImgNoCt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="img_missing.undeclared"/>
"#,
    );
    let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    let mut scan_acc = Acc::with_limits(Limits::default());
    let xml = check_xml(&pkg, &mut scan_acc);

    let mut acc = Acc::with_limits(Limits::default());
    acc.set_unknown_unreadable();
    check_typed_targets(&pkg, &mut acc);
    let image_refs: Vec<(String, Vec<RefFact>)> = xml.parts.values().map(|p| (p.name.clone(), p.references.prefix().to_vec())).collect();
    check_typed_image_refs(&pkg, &image_refs, &mut acc);
    let report = acc.finish();

    let messages: Vec<&str> = report.findings.iter().filter(|f| f.rule == "REL-TYPED").map(|f| f.message.as_str()).collect();
    assert!(messages.iter().any(|m| m.contains("rHdrWrongCt")), "expected header ct mismatch: {messages:?}");
    assert!(!messages.iter().any(|m| m.contains("rHdrNoCt")), "expected absence finding suppressed: {messages:?}");
    assert!(messages.iter().any(|m| m.contains("rImgNonImage")), "expected non-image role mismatch: {messages:?}");
    assert!(messages.iter().any(|m| m.contains("rImgExternal")), "expected external r:embed mismatch: {messages:?}");
    assert!(messages.iter().any(|m| m.contains("rImgWrongCt")), "expected image ct mismatch: {messages:?}");
    assert!(!messages.iter().any(|m| m.contains("rImgNoCt")), "expected image absence finding suppressed: {messages:?}");
}

/// CodeRabbit PR#18: capped retained refs still check against complete owned defs and mark skipped.
#[test]
fn check_owned_ids_retained_refs_fire_when_refs_capped() {
    const CT_COMMENTS: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS}><w:body><w:p>
  <w:r><w:commentReference w:id="99"/></w:r>
  <w:r><w:commentReference w:id="1"/></w:r>
  <w:r><w:commentReference w:id="2"/></w:r>
</w:p></w:body></w:document>"#
        ),
    );
    d.add_with_override("word/comments.xml", CT_COMMENTS, format!(r#"<w:comments {NS}><w:comment w:id="1"><w:p/></w:comment></w:comments>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rCom" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );

    let report = validate_bytes_limited(&d.build(), Limits { facts: 2, ..Limits::default() });
    assert!(
        report.findings.iter().any(|f| f.rule == "ID-COMMENT-REF" && f.message.contains("99")),
        "expected ID-COMMENT-REF for retained dangling id 99: {report:?}"
    );
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("fact/reference budget")), "{report:?}");

    // When all retained refs are valid and refs are capped, coverage stays incomplete.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document {NS}><w:body><w:p>
  <w:r><w:commentReference w:id="1"/></w:r>
  <w:r><w:commentReference w:id="1"/></w:r>
  <w:r><w:commentReference w:id="1"/></w:r>
</w:p></w:body></w:document>"#
        ),
    );
    let clean_report = validate_bytes_limited(&d.build(), Limits { facts: 2, ..Limits::default() });
    assert_eq!(clean_report.verdict, Verdict::Incomplete, "{clean_report:?}");
}

/// PR #8303 item 9: per-entry `entry_consumption` must retain at most the IDs admitted into the
/// pooled `contentPart` and exemption stores (bounded by their combined allowances) while keeping
/// complete variants, exact entry identities, incomplete status, and pooled positive facts.
#[test]
fn cr8303_item9_entry_consumption_respects_pooled_fact_allowances() {
    const CT_HEADER: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml";
    const CT_INK: &str = "application/inkml+xml";
    let mut d = Doc::minimal();
    d.add_with_override("word/ink0.xml", CT_INK, "<ink/>");

    let make_body = |tag: &str, count: usize| {
        let mut body = String::new();
        for i in 0..count {
            body.push_str(&format!(r#"<w:contentPart r:id="rC{i}"/>"#));
            body.push_str(&format!(r#"<w14:contentPart r:id="rI{i}"/>"#));
        }
        if tag == "document" {
            format!(r#"<?xml version="1.0"?><w:document {NS} xmlns:w14="{NS_W14}"><w:body><w:p>{body}</w:p></w:body></w:document>"#)
        } else {
            format!(r#"<?xml version="1.0"?><w:hdr {NS} xmlns:w14="{NS_W14}"><w:p>{body}</w:p></w:hdr>"#)
        }
    };
    let make_rels = |count: usize| {
        let mut s = String::new();
        for i in 0..count {
            s.push_str(&format!(
                r#"<Relationship Id="rI{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="ink0.xml"/>"#
            ));
        }
        format!(r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{s}</Relationships>"#)
    };

    // Owner 1 fits cleanly within facts=4 (2 contentPart + 2 ink exemption = 4 refs).
    d.set("word/document.xml", make_body("document", 2));
    d.set("word/_rels/document.xml.rels", make_rels(2));
    // Owners 2..5 each carry 4 contentPart + 4 ink exemptions, exhausting both pools at owner 2.
    for h in 1..=4 {
        d.add_with_override(&format!("word/header{h}.xml"), CT_HEADER, make_body("hdr", 4));
        d.set(&format!("word/_rels/header{h}.xml.rels"), make_rels(4));
    }

    let limits = Limits { facts: 4, ..Limits::default() };
    let pkg = package::load(&d.build(), &mut Acc::with_limits(limits)).unwrap();
    let mut scan_acc = Acc::with_limits(limits);
    let xml = check_xml(&pkg, &mut scan_acc);

    let total_retained: usize = xml.entry_consumption.values().map(|obs| obs.prefix().len()).sum();
    assert!(total_retained <= 2 * limits.facts, "per-entry retention ({total_retained}) exceeded combined pool allowance ({})", 2 * limits.facts);

    let index_of = |name: &str| pkg.entries.iter().position(|e| e.name == name).unwrap();
    let doc_obs = xml.entry_consumption.get(&index_of("word/document.xml")).expect("document entry_consumption");
    assert!(doc_obs.is_complete(), "first complete owner must stay Complete");
    assert_eq!(doc_obs.prefix().len(), 4);

    let doc_facts = xml.parts.get(&PartId::new("word/document.xml")).unwrap();
    assert_eq!(doc_facts.content.prefix().len(), 2, "pooled contentPart positive facts preserved");
    assert_eq!(doc_facts.exemptions.prefix().len(), 2, "pooled exemption positive facts preserved");

    let h1_obs = xml.entry_consumption.get(&index_of("word/header1.xml")).expect("header1 entry_consumption");
    assert!(!h1_obs.is_complete(), "partially capped owner must be Incomplete");
    assert_eq!(h1_obs.prefix().len(), 4, "partially capped owner keeps admitted slice only");

    for h in 2..=4 {
        let obs = xml.entry_consumption.get(&index_of(&format!("word/header{h}.xml"))).expect("later owner entry_consumption");
        assert!(!obs.is_complete(), "header{h} must be Incomplete");
        assert!(obs.prefix().is_empty(), "header{h} after pool exhaustion must retain 0 IDs, got {}", obs.prefix().len());
    }
}

/// CodeRabbit PR#18: failing decompression still charges partially read bytes against total_bytes.
#[test]
fn failed_decompression_counts_partial_bytes_against_total_budget() {
    use std::io::Write;
    let payload_bad = vec![b'A'; 400];
    let payload_next = vec![b'B'; 200];
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    w.start_file("word/bad.xml", opts).unwrap();
    w.write_all(&payload_bad).unwrap();
    w.start_file("word/next.xml", opts).unwrap();
    w.write_all(&payload_next).unwrap();
    let mut raw = w.finish().unwrap().into_inner();
    let pos = raw.windows(8).position(|s| s == b"AAAAAAAA").expect("stored payload");
    raw[pos] = b'Z';

    let mut acc = Acc::with_limits(Limits { part_bytes: 500, total_bytes: 500, ..Limits::default() });
    let _ = package::load(&raw, &mut acc);
    let report = acc.finish();
    assert!(report.coverage_notes.iter().any(|n| n.contains("could not be decompressed")), "expected bad entry decompression note: {report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("total limit")), "expected total budget enforcement after partial read: {report:?}");
}

#[test]
fn conflicted_singleton_declaration_establishes_no_source() {
    // A part whose selecting declaration carries two disagreeing values
    // establishes no source, in either declaration order: singleton
    // discovery must not let the last-wins map pick one.
    for overrides in [
        vec![("/word/a.xml", "application/xml"), ("/word/a.xml", CT_STYLES), ("/word/b.xml", CT_STYLES), ("/word/b.xml", "application/xml")],
        vec![("/word/a.xml", CT_STYLES), ("/word/a.xml", "application/xml"), ("/word/b.xml", "application/xml"), ("/word/b.xml", CT_STYLES)],
    ] {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", common::content_types_xml(&[], &overrides));
        d.set("word/a.xml", format!(r#"<w:styles {NS}/>"#));
        d.set("word/b.xml", format!(r#"<w:styles {NS}/>"#));
        let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
        assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::Unknown(_)), "{overrides:?}");
    }
}

#[test]
fn established_singleton_alone_resolves_one() {
    // One established candidate and no other candidate of any kind: the
    // singleton is established.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", common::content_types_xml(&[], &[("/word/a.xml", CT_STYLES)]));
    d.set("word/a.xml", format!(r#"<w:styles {NS}/>"#));
    let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::One(e) if e.name == "word/a.xml"));
}

#[test]
fn established_singleton_is_not_unique_against_a_conflicted_competitor() {
    // One established candidate plus a distinct possible candidate: the
    // established part is not established as the singleton. The conflicted
    // declaration may still select the type, and a package relationship
    // may select that part (the DOCX reader follows the relationship), so
    // type-based discovery withholds rather than checking the established
    // part as if it were the document's source.
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        common::content_types_xml(&[], &[("/word/a.xml", CT_STYLES), ("/word/b.xml", "application/xml"), ("/word/b.xml", CT_STYLES)]),
    );
    d.set("word/a.xml", format!(r#"<w:styles {NS}/>"#));
    d.set("word/b.xml", format!(r#"<w:styles {NS}/>"#));
    let pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(find_by_type(&pkg, CT_STYLES), Resolution::Unknown(_)));
}

/// PR #10695 review: an embedded altChunk package is excluded from XML classification only when
/// package-level discovery is complete. A truncated archive keeps it XML-classified (a zip in an
/// XML-typed part is reported as malformed), while the complete archive keeps the exemption.
#[test]
fn altchunk_exemption_requires_complete_package_discovery() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/document.xml", common::document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.bin"/>"#));
    d.add_with_override("word/afchunk.bin", "application/xml", Doc::minimal().build());
    d.set("zz/trailing.bin", b"unexamined".to_vec());
    let cap = d.entries.len() - 1;
    assert_eq!(d.entries.last().map(|(n, _)| n.as_str()), Some("zz/trailing.bin"));
    let malformed = |r: &Report| r.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/afchunk.bin"));
    let complete = validate_bytes(&d.build());
    assert!(!malformed(&complete), "{complete:?}");
    let truncated = validate_bytes_limited(&d.build(), Limits { entries: cap, ..Limits::default() });
    assert!(malformed(&truncated), "{truncated:?}");
}

/// Issue #10722: an aFChunk target whose bytes were skipped (over the per-part limit) cannot be shown
/// to be a second main document, so it is not reported as one; the run is Incomplete and names the part.
/// A main-typed part reached by another relationship is still reported when its bytes are skipped.
#[test]
fn skipped_altchunk_target_is_not_a_second_main_document() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let embedded = Doc::minimal().build();
    let build = |rel_type: &str| {
        let mut d = Doc::minimal();
        d.set("word/document.xml", common::document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
        d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/{rel_type}" Target="afchunk.docx"/>"#));
        d.add_with_override("word/afchunk.docx", common::CT_MAIN, embedded.clone());
        d.build()
    };
    let limits = Limits { part_bytes: embedded.len() as u64 - 1, ..Limits::default() };
    let dup = |r: &Report| r.findings.iter().any(|f| f.rule == "CT-DUP-MAIN");

    // Control: loaded with the default limits, the embedded package keeps its exemption.
    let loaded = validate_bytes(&build("aFChunk"));
    assert!(!dup(&loaded), "{loaded:?}");

    let skipped = validate_bytes_limited(&build("aFChunk"), limits);
    assert!(!dup(&skipped), "{skipped:?}");
    assert_eq!(skipped.verdict, Verdict::Incomplete, "{skipped:?}");
    assert!(skipped.coverage_notes.iter().any(|n| n.contains("word/afchunk.docx")), "{skipped:?}");

    // Control: the same skipped part reached by a relationship that is not aFChunk is still a second main.
    let other = validate_bytes_limited(&build("subDocument"), limits);
    assert!(dup(&other), "{other:?}");

    // Effectively external aFChunk edges (explicit TargetMode="External" or a DTD-defaulted
    // External mode) must never qualify a local part for the unloaded CT-DUP-MAIN exemption;
    // only explicit Internal qualifies.
    let build_with_dtd = |target_mode_attr: &str| {
        let mut d = Doc::minimal();
        d.set("word/document.xml", common::document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
        d.set(
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.docx"{target_mode_attr}/></Relationships>"#
            ),
        );
        d.add_with_override("word/afchunk.docx", common::CT_MAIN, embedded.clone());
        d.build()
    };

    // Under the small per-part limit: only explicit Internal qualifies for the unloaded exemption.
    let internal_skipped = validate_bytes_limited(&build_with_dtd(r#" TargetMode="Internal""#), limits);
    assert!(!dup(&internal_skipped), "explicit Internal should keep exemption: {internal_skipped:?}");
    assert_eq!(internal_skipped.verdict, Verdict::Incomplete, "{internal_skipped:?}");
    assert!(
        internal_skipped.coverage_notes.iter().any(|n| n.contains("CT-DUP-MAIN: word/afchunk.docx")),
        "explicit Internal should emit unloaded altChunk note: {:?}",
        internal_skipped.coverage_notes
    );

    for (label, attr) in [("explicit External", r#" TargetMode="External""#), ("defaulted External", "")] {
        let skipped_ext = validate_bytes_limited(&build_with_dtd(attr), limits);
        assert!(dup(&skipped_ext), "{label} must emit CT-DUP-MAIN when skipped: {skipped_ext:?}");
        assert_eq!(skipped_ext.verdict, Verdict::Fail, "{label} must Fail when skipped: {skipped_ext:?}");
        assert!(
            !skipped_ext.coverage_notes.iter().any(|n| n.contains("targeted by an altChunk")),
            "{label} must not emit unloaded altChunk exemption note: {:?}",
            skipped_ext.coverage_notes
        );
    }
}

/// Issue #10764: package indexes preserve first-entry lookup, uniqueness, live `.rels`
/// incompleteness across case twins, and leading-slash reachability.
#[test]
fn package_indexes_preserve_case_twin_and_leading_slash_semantics() {
    let mut d = Doc::minimal();
    let chart_body = r#"<?xml version="1.0"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#;
    let empty_rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;
    let bad_rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Broken"#;
    d.set_doc_rels(
        r#"<Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="/%2Fword/charts/chart1.xml"/>"#,
    );
    d.add_with_override("word/charts/chart1.xml", common::CT_CHART, chart_body);
    d.add_with_override("word/charts/CHART1.xml", common::CT_CHART, chart_body);
    d.set("word/charts/_rels/chart1.xml.rels", empty_rels);
    d.set("WORD/charts/_rels/chart1.xml.rels", empty_rels);
    d.add_with_override("word/charts/chart2.xml", common::CT_CHART, chart_body);
    let mut pkg = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();

    // Entry index preserves first-wins spelling while marking the case-twin pair non-unique.
    assert!(matches!(canonical_entry(&pkg, "/WORD/charts/chart1.xml"), Resolution::One(name) if name == "word/charts/chart1.xml"));
    assert!(matches!(entry_by_name(&pkg, "/WORD/charts/chart1.xml"), Resolution::One(entry) if entry.name == "word/charts/chart1.xml"));
    assert!(!package::has_unique_entry(&pkg, "word/charts/chart1.xml"));
    assert!(!has_unique_rels_owner(&pkg, "word/charts/chart1.xml"));
    assert!(package::has_unique_entry(&pkg, "/WORD/charts/chart2.xml"));
    assert!(has_unique_rels_owner(&pkg, "word/charts/chart2.xml"));

    // Rels index returns the first declaration and reads `incomplete` live on every case twin.
    assert_eq!(package::rels_part(&pkg, "WORD/charts/_rels/chart1.xml.rels").map(|rp| rp.name.as_str()), Some("word/charts/_rels/chart1.xml.rels"));
    assert!(!package::relationships_incomplete(&pkg, "word/charts/chart1.xml"));
    pkg.rels.iter_mut().find(|rp| rp.name == "WORD/charts/_rels/chart1.xml.rels").unwrap().incomplete = true;
    assert!(package::relationships_incomplete(&pkg, "word/charts/chart1.xml"));

    // Malformed second case twin is also observed at load time.
    d.set("WORD/charts/_rels/chart1.xml.rels", bad_rels);
    let pkg_bad = package::load(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert_eq!(
        package::rels_part(&pkg_bad, "word/charts/_rels/chart1.xml.rels").map(|rp| rp.name.as_str()),
        Some("word/charts/_rels/chart1.xml.rels")
    );
    assert!(package::relationships_incomplete(&pkg_bad, "word/charts/chart1.xml"));

    // Reachability handles leading-slash spellings without linear scans and rejects orphans.
    assert!(part_reached(&pkg, "word/charts/chart1.xml"));
    assert!(part_reached(&pkg, "/WORD/charts/chart1.xml"));
    assert!(!part_reached(&pkg, "word/charts/chart2.xml"));
}

/// Build a deflated ZIP with a collapsed duplicate `word/_rels/document.xml.rels`: the first
/// record carries both `aFChunk` (`a`) and `customXml` (`b`) targeting the embedded-DOCX bytes in
/// `word/chunk.xml`, while the trailing duplicate record carries only `aFChunk` (`a`). With
/// `pad_dirs` distinct empty directories between them, the raw directory holds `7 + pad_dirs + 1`
/// records that collapse to `7 + pad_dirs` reader entries.
fn altchunk_collapsed_rels_zip(pad_dirs: usize) -> Vec<u8> {
    use std::io::Write;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(&[], &[("/word/item.xml", "text/xml")]);
    let doc = common::document_xml(r#"<w:altChunk r:id="a"/><w:p/>"#);
    let doc_rels_first = common::rels_xml(&format!(
        r#"<Relationship Id="a" Type="{REL_NS}/aFChunk" Target="chunk.xml"/><Relationship Id="b" Type="{REL_NS}/customXml" Target="chunk.xml"/>"#
    ));
    let doc_rels_second = common::rels_xml(&format!(r#"<Relationship Id="a" Type="{REL_NS}/aFChunk" Target="chunk.xml"/>"#));
    let chunk_rels = common::rels_xml(&format!(r#"<Relationship Id="c" Type="{REL_NS}/customXml" Target="item.xml"/>"#));
    let embedded_docx = Doc::minimal().build();

    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let write_file = |w: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, name: &str, bytes: &[u8]| {
        w.start_file(name, opts).unwrap();
        w.write_all(bytes).unwrap();
    };
    write_file(&mut w, "[Content_Types].xml", &ct);
    write_file(&mut w, "_rels/.rels", &common::package_rels_xml());
    write_file(&mut w, "word/document.xml", &doc);
    write_file(&mut w, "word/_rels/document.xml.rels", &doc_rels_first);
    write_file(&mut w, "word/chunk.xml", &embedded_docx);
    write_file(&mut w, "word/_rels/chunk.xml.rels", &chunk_rels);
    write_file(&mut w, "word/item.xml", b"<x/>");
    for i in 0..pad_dirs {
        w.add_directory(format!("pad/d{i:05}/"), opts).unwrap();
    }
    write_file(&mut w, "word/_rels/document.xml.xels", &doc_rels_second);
    let raw = w.finish().unwrap().into_inner();
    common::replace_all(&raw, b"word/_rels/document.xml.xels", b"word/_rels/document.xml.rels")
}

/// PR #8303 delta fix: when a duplicate `.rels` record collapses across the default 20,000-entry
/// raw-directory boundary, `discovery_complete` stays true while `role_targets_complete` becomes
/// false. `classified_xml_parts` must not apply the altChunk embedded-package exclusion while
/// role-target discovery is incomplete, so `word/chunk.xml` stays XML-classified and reports
/// `XML-MALFORMED` Error instead of being silently dropped.
#[test]
fn cr8303_altchunk_exclusion_requires_complete_role_targets_at_default_limits() {
    let report = validate_bytes(&altchunk_collapsed_rels_zip(19_993));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(
        report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.part.as_deref() == Some("word/chunk.xml")),
        "expected XML-MALFORMED Error on word/chunk.xml: {report:?}"
    );
}

/// PR #8303 delta fix (compact entry-limit variant): the identical collapsed-duplicate archive
/// without padding directories validated under `Limits { entries: 7 }` must likewise keep
/// `word/chunk.xml` XML-classified and report `XML-MALFORMED` Error.
#[test]
fn cr8303_altchunk_exclusion_requires_complete_role_targets_under_custom_entry_limit() {
    let report = validate_bytes_limited(&altchunk_collapsed_rels_zip(0), Limits { entries: 7, ..Limits::default() });
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(
        report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.severity == Severity::Error && f.part.as_deref() == Some("word/chunk.xml")),
        "expected XML-MALFORMED Error on word/chunk.xml: {report:?}"
    );
}

/// PR #8303 CR fix item 1: a settings part skipped by the per-part byte limit has
/// `content_unavailable = true` and `decode_error = None`. `check_xml` must mark
/// `compat_unreadable` from content availability so `xml.compat` resolves to `Compat::Unreadable`
/// (not `Compat::Off`), while preserving `Compat::On` precedence when another readable settings
/// part sets `w:uiCompat97to2003`, and keeping readable flag-free settings as `Compat::Off`.
#[test]
fn cr8303_cr1_byte_skipped_settings_part_marks_compat_unreadable() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    // The cap must sit above the largest [Content_Types].xml fixture (measured: 560 bytes with one
    // settings Override, 692 with two) so the manifest is read, and below the oversized settings body
    // (measured: 957 bytes) so that body alone is byte-skipped.
    let limits = Limits { part_bytes: 800, ..Limits::default() };
    let oversized_settings = format!(r#"<?xml version="1.0"?><w:settings {NS}><!-- {} --></w:settings>"#, "x".repeat(600));
    let assert_manifest_read = |raw: &[u8], max_manifest: usize, label: &str| {
        let wide = package::load(raw, &mut Acc::with_limits(Limits::default())).unwrap();
        let manifest_len = wide.entries.iter().find(|e| e.name == "[Content_Types].xml").and_then(|e| e.bytes.as_ref()).map(Vec::len).unwrap();
        assert!(manifest_len <= max_manifest, "{label}: manifest fixture is {manifest_len} bytes, over the {max_manifest} cap");
        let capped = package::load(raw, &mut Acc::with_limits(limits)).unwrap();
        let manifest = capped.entries.iter().find(|e| e.name == "[Content_Types].xml").unwrap();
        assert!(!manifest.content_unavailable && manifest.bytes.is_some(), "{label}: manifest must be read under the cap");
        assert!(!capped.content_types.incomplete, "{label}: content types must not be incomplete from a byte-skipped manifest");
        assert_eq!(
            capped.content_types.of("word/settings.xml"),
            Some(common::CT_SETTINGS),
            "{label}: settings Override must be read from the manifest"
        );
    };
    let small_off_settings = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#);
    let small_on_settings = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:compat><w:uiCompat97to2003/></w:compat></w:settings>"#);

    // 1. Oversized settings part skipped by byte limit -> Compat::Unreadable.
    let mut d_skipped = Doc::minimal();
    d_skipped.add_with_override("word/settings.xml", common::CT_SETTINGS, oversized_settings.clone());
    d_skipped.set_doc_rels(&format!(r#"<Relationship Id="rS" Type="{REL_NS}/settings" Target="settings.xml"/>"#));
    let raw_skipped = d_skipped.build();
    assert_manifest_read(&raw_skipped, 800, "skipped");
    let mut load_acc = Acc::with_limits(limits);
    let pkg_skipped = package::load(&raw_skipped, &mut load_acc).unwrap();
    let entry = pkg_skipped.entries.iter().find(|e| e.name == "word/settings.xml").unwrap();
    assert!(entry.content_unavailable && entry.decode_error.is_none(), "expected byte-skipped settings entry");
    let xml_skipped = check_xml(&pkg_skipped, &mut Acc::with_limits(limits));
    assert!(matches!(xml_skipped.compat, Compat::Unreadable), "byte-skipped settings must yield Compat::Unreadable");
    let report_skipped = validate_bytes_limited(&raw_skipped, limits);
    assert_eq!(report_skipped.verdict, Verdict::Incomplete, "{report_skipped:?}");
    assert!(
        report_skipped.coverage_notes.iter().any(|n| n.contains("a settings part could not be read")),
        "expected unreadable-settings compat note: {:?}",
        report_skipped.coverage_notes
    );

    // 2. Oversized settings part + readable On settings part -> Compat::On precedence preserved.
    let mut d_on = Doc::minimal();
    d_on.add_with_override("word/settings.xml", common::CT_SETTINGS, oversized_settings);
    d_on.add_with_override("word/settings2.xml", common::CT_SETTINGS, small_on_settings);
    d_on.set_doc_rels(&format!(
        r#"<Relationship Id="rS1" Type="{REL_NS}/settings" Target="settings.xml"/><Relationship Id="rS2" Type="{REL_NS}/settings" Target="settings2.xml"/>"#
    ));
    let raw_on = d_on.build();
    assert_manifest_read(&raw_on, 800, "on");
    let pkg_on = package::load(&raw_on, &mut Acc::with_limits(limits)).unwrap();
    let xml_on = check_xml(&pkg_on, &mut Acc::with_limits(limits));
    assert!(matches!(xml_on.compat, Compat::On), "readable On settings must still take precedence over unreadable settings");

    // 3. Readable settings part without flag -> Compat::Off (distinct from Unreadable).
    let mut d_off = Doc::minimal();
    d_off.add_with_override("word/settings.xml", common::CT_SETTINGS, small_off_settings);
    d_off.set_doc_rels(&format!(r#"<Relationship Id="rS" Type="{REL_NS}/settings" Target="settings.xml"/>"#));
    let raw_off = d_off.build();
    assert_manifest_read(&raw_off, 800, "off");
    let pkg_off = package::load(&raw_off, &mut Acc::with_limits(limits)).unwrap();
    let xml_off = check_xml(&pkg_off, &mut Acc::with_limits(limits));
    assert!(matches!(xml_off.compat, Compat::Off), "readable settings without flag must stay Compat::Off");
    let report_off = validate_bytes_limited(&raw_off, limits);
    assert!(
        !report_off.coverage_notes.iter().any(|n| n.contains("a settings part could not be read")),
        "readable flag-free settings must not emit unreadable compat note: {:?}",
        report_off.coverage_notes
    );
}

/// PR #8303 CR fix item 2: skipped `w:contentPart` candidate loss (pooled or per-part) must be
/// tracked separately from general owner consumption incompleteness and applied only to `.rels`
/// bodies where skipped `text/xml` candidates can qualify. A sibling `.rels` body targeting
/// `image/png` must preserve its `CT-MISMATCH` finding in every XML/rels body order while the
/// affected `text/xml` pairing remains withheld.
#[test]
fn cr8303_cr2_skipped_candidate_loss_preserves_png_ct_mismatch_in_both_orders() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(
        &[("png", "image/png")],
        &[("/word/header1.xml", common::CT_HEADER), ("/word/text0.xml", "text/xml"), ("/word/text1.xml", "text/xml")],
    );
    let skipped = |ids: &[&str]| -> String {
        let refs: String = ids.iter().map(|id| format!(r#"<w:contentPart r:id="{id}"/>"#)).collect();
        format!(
            r#"<mc:AlternateContent><mc:Choice Requires="w99"><w:p><w:r>{refs}</w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>"#
        )
    };
    let header_xml = format!(r#"<?xml version="1.0"?><w:hdr {NS}>{}</w:hdr>"#, skipped(&["rS0", "rS1"])).into_bytes();
    let header_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rS0" Type="{REL_NS}/customXml" Target="text0.xml"/><Relationship Id="rS1" Type="{REL_NS}/customXml" Target="text1.xml"/>"#
    ));
    let doc_xml = common::document_xml(&skipped(&["rC"]));
    let text_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{REL_NS}/customXml" Target="text1.xml"/>"#));
    let png_rels = common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{REL_NS}/customXml" Target="media/pic.png"/>"#));
    let limits = Limits { facts: 2, ..Limits::default() };

    for header_first in [true, false] {
        for text_rels_first in [true, false] {
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/text0.xml".to_string(), b"<root/>".to_vec()),
                ("word/text1.xml".to_string(), b"<root/>".to_vec()),
                ("word/media/pic.png".to_string(), b"\x89PNG\r\n\x1a\n".to_vec()),
                ("word/_rels/header1.xml.rels".to_string(), header_rels.clone()),
            ];
            let owners = [("word/header1.xml".to_string(), header_xml.clone()), ("word/document.xml".to_string(), doc_xml.clone())];
            if header_first {
                entries.extend(owners);
            } else {
                entries.extend(owners.into_iter().rev());
            }
            let doc_rels_pair =
                [("word/_rels/document.xml.rels".to_string(), text_rels.clone()), ("WORD/_RELS/DOCUMENT.XML.RELS".to_string(), png_rels.clone())];
            if text_rels_first {
                entries.extend(doc_rels_pair);
            } else {
                entries.extend(doc_rels_pair.into_iter().rev());
            }

            let report = validate_bytes_limited(&Doc { entries }.build(), limits);
            let ct_mismatches: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-MISMATCH").collect();
            assert!(
                ct_mismatches.iter().any(|f| f.part.as_deref() == Some("word/media/pic.png")),
                "header_first={header_first} text_rels_first={text_rels_first}: PNG CT-MISMATCH must be preserved: {report:?}"
            );
            assert!(
                !ct_mismatches.iter().any(|f| f.part.as_deref() == Some("word/text1.xml")),
                "header_first={header_first} text_rels_first={text_rels_first}: affected text/xml pairing must remain withheld/exempt: {report:?}"
            );
        }
    }
}

thread_local! {
    static CONTENT_CONSUMPTION_EVALS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static ENTRY_BY_NAME_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static CONFLICT_TYPE_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static NAME_INDEX_VARIANT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static VARIANT_CONSUMPTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(super) fn record_variant_consumption() {
    VARIANT_CONSUMPTIONS.with(|c| c.set(c.get() + 1));
}

pub(super) fn record_content_consumption_eval() {
    CONTENT_CONSUMPTION_EVALS.with(|c| c.set(c.get() + 1));
}

pub(super) fn record_entry_by_name_call() {
    ENTRY_BY_NAME_CALLS.with(|c| c.set(c.get() + 1));
}

pub(super) fn record_conflict_type_visit() {
    CONFLICT_TYPE_VISITS.with(|c| c.set(c.get() + 1));
}

pub(super) fn record_name_index_variant_visit() {
    NAME_INDEX_VARIANT_VISITS.with(|c| c.set(c.get() + 1));
}

/// PR #8303 CR fix item 3 (PERF): `check_typed_content` must defer and cache `content_consumption`
/// per `.rels` body on the first internal `customXml` relationship reaching the pairing check, so
/// empty, non-`customXml`, and external-only `.rels` bodies perform zero consumption work.
#[test]
fn cr8303_cr3_content_consumption_deferred_and_cached_per_rels_body() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.add_with_override("word/styles.xml", CT_STYLES, format!(r#"<w:styles {NS}/>"#));
    for i in 0..20 {
        d.set(&format!("word/_rels/empty{i}.xml.rels"), common::rels_xml(""));
    }
    for i in 0..10 {
        d.set(
            &format!("word/_rels/styles{i}.xml.rels"),
            common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{REL_NS}/styles" Target="styles.xml"/>"#)),
        );
    }
    for i in 0..5 {
        d.set(
            &format!("word/_rels/ext{i}.xml.rels"),
            common::rels_xml(&format!(
                r#"<Relationship Id="rE" Type="{REL_NS}/customXml" Target="https://example.invalid/{i}" TargetMode="External"/>"#
            )),
        );
    }
    // 1. No internal customXml relationships anywhere -> 0 content_consumption evaluations.
    let pkg_none = package::load(&d.build(), &mut Acc::default()).unwrap();
    let xml_none = check_xml(&pkg_none, &mut Acc::default());
    CONTENT_CONSUMPTION_EVALS.with(|c| c.set(0));
    check_typed_content(&pkg_none, &xml_none, &mut Acc::default());
    let evals_none = CONTENT_CONSUMPTION_EVALS.with(std::cell::Cell::get);
    assert_eq!(evals_none, 0, "empty/non-customXml/external-only rels bodies must do 0 consumption work, got {evals_none}");

    // 2. Add one `.rels` body with 4 internal customXml relationships reaching the pairing check -> exactly 1 cached evaluation.
    d.add_with_override("word/item.xml", "text/xml", "<root/>");
    d.set_doc_rels(&format!(
        r#"<Relationship Id="r1" Type="{REL_NS}/customXml" Target="item.xml"/>
           <Relationship Id="r2" Type="{REL_NS}/customXml" Target="item.xml"/>
           <Relationship Id="r3" Type="{REL_NS}/customXml" Target="item.xml"/>
           <Relationship Id="r4" Type="{REL_NS}/customXml" Target="item.xml"/>"#
    ));
    let pkg_one = package::load(&d.build(), &mut Acc::default()).unwrap();
    let xml_one = check_xml(&pkg_one, &mut Acc::default());
    CONTENT_CONSUMPTION_EVALS.with(|c| c.set(0));
    check_typed_content(&pkg_one, &xml_one, &mut Acc::default());
    let evals_one = CONTENT_CONSUMPTION_EVALS.with(std::cell::Cell::get);
    assert_eq!(evals_one, 1, "one rels body with 4 internal customXml links must evaluate consumption once, got {evals_one}");
}

/// Case-variant `.rels` bodies of one owner share that owner's consumption evidence: each owner
/// spelling is evaluated once per tier, however many bodies ask, and every body still reports.
#[test]
fn case_variant_rels_bodies_share_one_owner_consumption_evaluation() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const OWNERS: [&str; 4] = ["word/item.xml", "word/Item.xml", "word/iTem.xml", "word/itEm.xml"];
    const BODIES: [&str; 4] = ["word/_rels/item.xml.rels", "word/_rels/Item.xml.rels", "word/_rels/iTem.xml.rels", "word/_rels/itEm.xml.rels"];
    let mut d = Doc::minimal();
    d.add_with_override("word/data.xml", "text/xml", "<root/>");
    for owner in OWNERS {
        d.set(owner, "<root/>");
    }
    for body in BODIES {
        d.set(body, common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{REL_NS}/customXml" Target="data.xml"/>"#)));
    }
    let pkg = package::load(&d.build(), &mut Acc::default()).unwrap();
    let xml = check_xml(&pkg, &mut Acc::default());
    VARIANT_CONSUMPTIONS.with(|c| c.set(0));
    check_typed_content(&pkg, &xml, &mut Acc::default());
    let visits = VARIANT_CONSUMPTIONS.with(std::cell::Cell::get);
    assert!(visits <= 3 * OWNERS.len(), "each owner spelling is evaluated once per tier, not once per body; got {visits}");

    let report = validate_bytes(&d.build());
    let mismatches = report.findings.iter().filter(|f| f.rule == "CT-MISMATCH").count();
    assert_eq!(mismatches, BODIES.len(), "every body of the shared owner still reports: {report:?}");
}

/// Case-variant owners that disagree about consumption exempt only what all of them consume, in both
/// archive orders; a direct reference in one and a skipped `text/xml` reference in the other agree.
#[test]
fn case_variant_owners_exempt_only_what_every_spelling_consumes() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let owner = |body: &str| format!(r#"<w:hdr {NS} xmlns:x="urn:unknown">{body}</w:hdr>"#).into_bytes();
    let direct = owner(r#"<w:p><w:r><w:contentPart r:id="rC"/></w:r></w:p>"#);
    let skipped = owner(
        r#"<mc:AlternateContent><mc:Choice Requires="x"><w:p><w:r><w:contentPart r:id="rC"/></w:r></w:p></mc:Choice><mc:Fallback/></mc:AlternateContent>"#,
    );
    let silent = owner("<w:p/>");
    for (label, other, mismatch) in [("silent", &silent, true), ("skipped", &skipped, false), ("direct", &direct, false)] {
        for reversed in [false, true] {
            let mut d = Doc::minimal();
            d.add_with_override("word/data.xml", "text/xml", "<root/>");
            let mut owners = [("word/header1.xml", direct.clone()), ("word/Header1.xml", other.clone())];
            if reversed {
                owners.reverse();
            }
            for (name, body) in owners {
                d.set(name, body);
            }
            d.set(
                "word/_rels/header1.xml.rels",
                common::rels_xml(&format!(r#"<Relationship Id="rC" Type="{REL_NS}/customXml" Target="data.xml"/>"#)),
            );
            let report = validate_bytes(&d.build());
            assert_eq!(report.findings.iter().any(|f| f.rule == "CT-MISMATCH"), mismatch, "{label} reversed={reversed}: {report:?}");
        }
    }
}

/// A reached relationships part whose DTD is proven to hide no internal edge loses no settings
/// declaration, so padding past the entry limit does not leave settings discovery incomplete; a DTD
/// that could hide one still does.
#[test]
fn proven_external_default_sidecar_is_not_settings_discovery_loss() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels = |dtd: &str, body: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [{dtd}]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{body}</Relationships>"#
        )
        .into_bytes()
    };
    let link = format!(r#"<Relationship Id="rL" Type="{REL_NS}/hyperlink" Target="https://example.invalid/"/>"#);
    let header_link = format!(r#"<Relationship Id="rH" Type="{REL_NS}/header" Target="header1.xml"/>"#);
    let external = r#"<!ATTLIST Relationship TargetMode CDATA "External">"#;
    let unproven = "<!ELEMENT Relationships GARBAGE>";
    for (label, dtd, lost) in [("external default", external, false), ("unproven", unproven, true)] {
        for sidecar in ["word/_rels/header1.xml.rels", "word/_rels/document.xml.rels"] {
            let mut entries = vec![
                ("[Content_Types].xml".to_string(), common::content_types_xml(&[("bin", "application/octet-stream")], &[])),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/header1.xml".to_string(), format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#).into_bytes()),
            ];
            if sidecar == "word/_rels/header1.xml.rels" {
                entries.push(("word/_rels/document.xml.rels".to_string(), common::rels_xml(&header_link)));
            }
            entries.push((sidecar.to_string(), rels(dtd, &link)));
            let limits = Limits { entries: entries.len(), ..Limits::default() };
            entries.push(("pad/trailing.bin".to_string(), vec![0u8; 4]));
            let raw = Doc { entries }.build();
            let pkg = package::load(&raw, &mut Acc::with_limits(limits)).unwrap();
            assert_eq!(package::settings_discovery_incomplete(&pkg), lost, "{label} in {sidecar}");
        }
    }
}

/// PR #8303 CR fix item 5: a settings `<Override>` overwritten by a later `application/xml`
/// `<Override>` for the same part must remain visible to settings discovery checks under entry
/// truncation while preserving the effective `of()` map for other callers.
#[test]
fn cr8303_cr5_overwritten_settings_override_visible_to_discovery() {
    let ct = common::content_types_xml(
        &[("bin", "application/octet-stream")],
        &[("/word/settings.xml", common::CT_SETTINGS), ("/word/settings.xml", "application/xml")],
    );
    let settings = format!(r#"<?xml version="1.0"?><w:settings {NS}><w:compat><w:uiCompat97to2003/></w:compat></w:settings>"#).into_bytes();
    let entries = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ("pad/p1.bin".to_string(), vec![0u8; 4]),
        ("pad/p2.bin".to_string(), vec![0u8; 4]),
        ("word/settings.xml".to_string(), settings),
    ];
    let raw = Doc { entries }.build();
    let limits = Limits { entries: 6, ..Limits::default() };
    let pkg = package::load(&raw, &mut Acc::with_limits(limits)).unwrap();
    assert!(!pkg.content_types.incomplete, "[Content_Types].xml must parse completely");
    assert_eq!(pkg.content_types.of("word/settings.xml"), Some("application/xml"), "effective map must retain last Override");
    assert!(
        package::settings_discovery_incomplete(&pkg),
        "overwritten settings Override whose body lies in entry suffix must mark settings discovery incomplete"
    );
    let report = validate_bytes_limited(&raw, limits);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("settings part discovery was incomplete")),
        "expected settings-discovery-incomplete note: {:?}",
        report.coverage_notes
    );
}

/// PR #8303 CR fix item 8: when only unrelated padding lies past the entry body cap and the
/// archive has NO main `.rels` sidecar at all, settings discovery must not falsely report
/// incomplete when settings was fully read; it must still report incomplete when the main sidecar
/// lies in the suffix or a loaded main sidecar is incomplete, while preserving the separate
/// archive truncation note.
#[test]
fn cr8303_cr8_missing_main_rels_under_padding_truncation_is_not_discovery_incomplete() {
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/settings.xml", common::CT_SETTINGS)]);
    let settings = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();

    // 1. Archive has NO word/_rels/document.xml.rels anywhere; only padding past entry cap.
    let no_main_rels_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/settings.xml".to_string(), settings.clone()),
            ("pad/p1.bin".to_string(), vec![0u8; 4]),
            ("pad/p2.bin".to_string(), vec![0u8; 4]),
            ("pad/trailing.bin".to_string(), vec![0u8; 4]),
        ],
    }
    .build();
    let limits = Limits { entries: 6, ..Limits::default() };
    let pkg = package::load(&no_main_rels_raw, &mut Acc::with_limits(limits)).unwrap();
    assert!(!pkg.content_types.incomplete, "[Content_Types].xml must parse completely");
    assert!(
        !package::settings_discovery_incomplete(&pkg),
        "absent main .rels with only padding in suffix must not mark settings discovery incomplete"
    );
    let report = validate_bytes_limited(&no_main_rels_raw, limits);
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains("settings part discovery was incomplete")),
        "must not emit false settings-discovery-incomplete note: {:?}",
        report.coverage_notes
    );
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("only the first 6 were examined")),
        "must preserve separate entry truncation note: {:?}",
        report.coverage_notes
    );

    // 2. Control: main sidecar actually lies in the suffix -> discovery incomplete.
    let suffix_main_rels_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/settings.xml".to_string(), settings.clone()),
            ("pad/p1.bin".to_string(), vec![0u8; 4]),
            ("pad/p2.bin".to_string(), vec![0u8; 4]),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ],
    }
    .build();
    let pkg_suffix = package::load(&suffix_main_rels_raw, &mut Acc::with_limits(limits)).unwrap();
    assert!(package::settings_discovery_incomplete(&pkg_suffix), "main sidecar in entry suffix must mark settings discovery incomplete");

    // 3. Control: loaded main sidecar is incomplete -> discovery incomplete.
    let incomplete_main_rels_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/settings.xml".to_string(), settings),
            ("pad/p1.bin".to_string(), vec![0u8; 4]),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml(r#"<u:Relationship Id="r1" Type="urn:x" Target="x.xml"/>"#)),
            ("pad/trailing.bin".to_string(), vec![0u8; 4]),
        ],
    }
    .build();
    let pkg_inc = package::load(&incomplete_main_rels_raw, &mut Acc::with_limits(limits)).unwrap();
    assert!(
        package::settings_discovery_incomplete(&pkg_inc),
        "loaded incomplete main sidecar under truncation must mark settings discovery incomplete"
    );
}

/// PR #8303 CR fix item 9: DTD-defaulted External settings relationships must be treated like
/// explicit `TargetMode="External"` in both `settings_discovery_incomplete` target predicates
/// (body truncation and unexamined duplicate loss), while explicit `TargetMode="Internal"` still
/// participates.
#[test]
fn cr8303_cr9_dtd_defaulted_external_settings_rel_excluded_from_discovery_loss() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[("/word/header1.xml", common::CT_HEADER)]);
    let hdr = format!(r#"<?xml version="1.0"?><w:hdr {NS}/>"#).into_bytes();
    let dtd_rels = |mode: &str| {
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rS" Type="{REL_NS}/settings" Target="missing_settings.xml"{mode}/></Relationships>"#
        )
        .into_bytes()
    };

    // Part A: body-truncation predicate (line ~781).
    for (label, mode, expect_incomplete) in [
        ("dtd-defaulted-external", "", false),
        ("explicit-external", r#" TargetMode="External""#, false),
        ("explicit-internal-override", r#" TargetMode="Internal""#, true),
    ] {
        let raw = Doc {
            entries: vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
                ("word/header1.xml".to_string(), hdr.clone()),
                ("word/_rels/header1.xml.rels".to_string(), dtd_rels(mode)),
                ("pad/trailing.bin".to_string(), vec![0u8; 4]),
                // The settings target exists in the unexamined suffix (a name absent from the reader's
                // complete inventory is missing, not omitted, and is not discovery loss).
                ("word/missing_settings.xml".to_string(), format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes()),
            ],
        }
        .build();
        let pkg = package::load(&raw, &mut Acc::with_limits(Limits { entries: 6, ..Limits::default() })).unwrap();
        assert_eq!(package::settings_discovery_incomplete(&pkg), expect_incomplete, "body_loss {label}: unexpected settings_discovery_incomplete");
    }

    // Part B: unexamined-duplicate predicate (line ~798).
    for (label, mode, expect_incomplete) in [
        ("dtd-defaulted-external", "", false),
        ("explicit-external", r#" TargetMode="External""#, false),
        ("explicit-internal-override", r#" TargetMode="Internal""#, true),
    ] {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        let write = |w: &mut zip::ZipWriter<std::io::Cursor<Vec<u8>>>, name: &str, data: &[u8]| {
            w.start_file(name, opts).unwrap();
            w.write_all(data).unwrap();
        };
        write(&mut w, "[Content_Types].xml", &ct);
        write(&mut w, "_rels/.rels", &common::package_rels_xml());
        write(&mut w, "word/document.xml", &common::document_xml("<w:p/>"));
        write(&mut w, "word/_rels/document.xml.rels", &common::rels_xml(""));
        write(&mut w, "word/header1.xml", &hdr);
        write(&mut w, "word/_rels/header1.xml.rels", &dtd_rels(mode));
        write(&mut w, "word/missing_settings.xml", b"<x/>");
        write(&mut w, "word/missing_settings.xmk", b"<y/>");
        let raw = common::replace_all(&w.finish().unwrap().into_inner(), b"word/missing_settings.xmk", b"word/missing_settings.xml");
        let pkg = package::load(&raw, &mut Acc::with_limits(Limits { entries: 7, ..Limits::default() })).unwrap();
        assert!(pkg.unexamined_reader_dups && !pkg.entries_truncated, "{label}: expected dup_loss setup");
        assert_eq!(package::settings_discovery_incomplete(&pkg), expect_incomplete, "dup_loss {label}: unexpected settings_discovery_incomplete");
    }
}

/// PR #8303 CR fix item 10 (PERF): `settings_discovery_incomplete` must query the canonical
/// `name_index` (testing loaded body indices in O(1)) instead of repeating `entry_by_name` linear
/// scans per settings relationship and settings Override, while preserving loaded-vs-unexamined
/// semantics.
#[test]
fn cr8303_cr10_settings_discovery_uses_name_index_without_linear_scans() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut overrides: Vec<(String, &str)> = Vec::new();
    let mut rel_children = String::new();
    let mut entries =
        vec![("_rels/.rels".to_string(), common::package_rels_xml()), ("word/document.xml".to_string(), common::document_xml("<w:p/>"))];
    for i in 0..25 {
        let name = format!("word/settings{i}.xml");
        overrides.push((format!("/{name}"), common::CT_SETTINGS));
        rel_children.push_str(&format!(r#"<Relationship Id="rS{i}" Type="{REL_NS}/settings" Target="settings{i}.xml"/>"#));
        entries.push((name, format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes()));
    }
    let ov_refs: Vec<(&str, &str)> = overrides.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    entries.insert(0, ("[Content_Types].xml".to_string(), common::content_types_xml(&[("bin", "application/octet-stream")], &ov_refs)));
    entries.push(("word/_rels/document.xml.rels".to_string(), common::rels_xml(&rel_children)));
    let loaded_count = entries.len();
    entries.push(("pad/trailing.bin".to_string(), vec![0u8; 4]));

    let raw_loaded = Doc { entries: entries.clone() }.build();
    let pkg_loaded = package::load(&raw_loaded, &mut Acc::with_limits(Limits { entries: loaded_count, ..Limits::default() })).unwrap();
    ENTRY_BY_NAME_CALLS.with(|c| c.set(0));
    assert!(!package::settings_discovery_incomplete(&pkg_loaded), "all settings targets loaded -> discovery complete");
    assert_eq!(ENTRY_BY_NAME_CALLS.with(std::cell::Cell::get), 0, "settings_discovery_incomplete must not invoke entry_by_name linear scans");

    // Unexamined distinction: truncate one settings part into the suffix -> discovery incomplete, still 0 linear scans.
    let pkg_unexamined = package::load(&raw_loaded, &mut Acc::with_limits(Limits { entries: loaded_count - 2, ..Limits::default() })).unwrap();
    ENTRY_BY_NAME_CALLS.with(|c| c.set(0));
    assert!(package::settings_discovery_incomplete(&pkg_unexamined), "settings target in suffix -> discovery incomplete");
    assert_eq!(
        ENTRY_BY_NAME_CALLS.with(std::cell::Cell::get),
        0,
        "settings_discovery_incomplete must not invoke entry_by_name linear scans even when unexamined"
    );

    // Relationship-target evidence alone: the main `.rels` sidecar stays before the cap and the suffix
    // settings target has no settings content-type Override, so neither the suffix content-type check
    // nor a hidden sidecar can answer; only the settings relationship's target lookup can.
    let target_only = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), common::content_types_xml(&[("bin", "application/octet-stream")], &[])),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            (
                "word/_rels/document.xml.rels".to_string(),
                common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{REL_NS}/settings" Target="settings_suffix.xml"/>"#)),
            ),
            ("word/settings_suffix.xml".to_string(), format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes()),
        ],
    }
    .build();
    let pkg_target = package::load(&target_only, &mut Acc::with_limits(Limits { entries: 4, ..Limits::default() })).unwrap();
    assert!(pkg_target.entries_truncated, "fixture must truncate the entry list");
    assert!(pkg_target.content_types.overrides_for(common::CT_SETTINGS).next().is_none(), "no settings Override may supply evidence");
    assert!(
        pkg_target.indexed_parts("word/_rels/document.xml.rels").iter().all(|p| p.entry_index.is_some()),
        "main sidecar must stay before the cap"
    );
    ENTRY_BY_NAME_CALLS.with(|c| c.set(0));
    assert!(package::settings_discovery_incomplete(&pkg_target), "suffix settings relationship target alone -> discovery incomplete");
    assert_eq!(ENTRY_BY_NAME_CALLS.with(std::cell::Cell::get), 0, "relationship-target lookup must not invoke entry_by_name linear scans");
}

/// PR #8303 CR fix item 6 (MAJOR): DOCTYPE grading for the main document part must use the
/// retained `observed_main` rather than ordinary `pkg.main` (which becomes `Unknown` when
/// unrelated padding lies past the entry body cap), while preserving the Warning downgrade when
/// competing or incomplete roots prevent `observed_main`.
#[test]
fn cr8303_cr6_doctype_on_proven_main_keeps_error_under_padding_truncation() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);
    let main_with_doctype =
        format!(r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY greeting "hello">]><w:document {NS}><w:body><w:p/></w:body></w:document>"#)
            .into_bytes();

    // 1. Complete, unambiguous _rels/.rels + unrelated padding past entry cap -> observed_main proven -> Error.
    let truncated_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), main_with_doctype.clone()),
            ("pad/p1.bin".to_string(), vec![0u8; 4]),
            ("pad/p2.bin".to_string(), vec![0u8; 4]),
            ("pad/trailing.bin".to_string(), vec![0u8; 4]),
        ],
    }
    .build();
    let limits = Limits { entries: 5, ..Limits::default() };
    let pkg = package::load(&truncated_raw, &mut Acc::with_limits(limits)).unwrap();
    assert!(matches!(pkg.main, Resolution::Unknown(_)), "ordinary pkg.main must be Unknown under truncation");
    assert_eq!(pkg.observed_main.as_deref(), Some("word/document.xml"), "observed_main must retain proven main");
    let report = validate_bytes_limited(&truncated_raw, limits);
    let f = report
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml"))
        .expect("expected XML-DOCTYPE on word/document.xml");
    assert_eq!(
        (f.severity, f.evidence),
        (Severity::Error, Evidence::ByConstruction),
        "internal-entity DOCTYPE on proven observed_main must retain Error grade under padding truncation: {report:?}"
    );

    // 2. Control: competing roots prevent observed_main -> downgrade to Warning.
    let competing_rels = common::rels_xml(&format!(
        r#"<Relationship Id="r1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="r2" Type="{REL_NS}/officeDocument" Target="word/other.xml"/>"#
    ));
    let competing_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), competing_rels),
            ("word/document.xml".to_string(), main_with_doctype.clone()),
            ("word/other.xml".to_string(), common::document_xml("<w:p/>")),
        ],
    }
    .build();
    let report_competing = validate_bytes(&competing_raw);
    let f_competing = report_competing
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml"))
        .expect("expected XML-DOCTYPE on competing main");
    assert_eq!(
        (f_competing.severity, f_competing.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "competing roots preventing observed_main must keep Warning downgrade: {report_competing:?}"
    );

    // 3. Control: incomplete _rels/.rels prevents observed_main -> downgrade to Warning.
    let incomplete_rels = common::rels_xml(&format!(
        r#"<Relationship Id="r1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><u:Relationship Id="rU" Type="{REL_NS}/officeDocument" Target="word/other.xml"/>"#
    ));
    let incomplete_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), incomplete_rels),
            ("word/document.xml".to_string(), main_with_doctype),
        ],
    }
    .build();
    let report_incomplete = validate_bytes(&incomplete_raw);
    let f_incomplete = report_incomplete
        .findings
        .iter()
        .find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some("word/document.xml"))
        .expect("expected XML-DOCTYPE on main with incomplete root rels");
    assert_eq!(
        (f_incomplete.severity, f_incomplete.evidence),
        (Severity::Warning, Evidence::ByConstruction),
        "incomplete root rels preventing observed_main must keep Warning downgrade: {report_incomplete:?}"
    );
}

/// PR #8303 CR fix item 11 (MAJOR): an XML event/depth budget stop after a complete
/// DTD-defaulted External `<Relationship>` must preserve the retained relationship's proven
/// external mode (keeping later-edge loss separate), and when a retained relationship's mode is
/// itself unresolved, `check_rels` must not treat it as an established Internal link and emit
/// `REL-DANGLING` (while explicit `TargetMode="Internal"` still reports `REL-DANGLING`).
#[test]
fn cr8303_cr11_event_budget_stop_preserves_dtd_defaulted_external_mode() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(&[], &[]);

    // 1. Event budget stop after a complete DTD-defaulted External relationship.
    let fillers: String = (0..30).map(|i| format!(r#"<pad n="{i}"/>"#)).collect();
    let budget_rels = format!(
        r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rExt" Type="{REL_NS}/hyperlink" Target="not_in_archive.html"/>{fillers}</Relationships>"#
    )
    .into_bytes();
    let budget_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), budget_rels),
        ],
    }
    .build();
    let event_limits = Limits { events: 20, ..Limits::default() };
    let pkg = package::load(&budget_raw, &mut Acc::with_limits(event_limits)).unwrap();
    let rp = pkg.rels.iter().find(|r| r.name == "word/_rels/document.xml.rels").unwrap();
    assert!(rp.truncated && rp.edges_incomplete && rp.incomplete, "later-edge loss must remain recorded");
    let r_ext = rp.rels.iter().find(|r| r.id.as_str() == "rExt").expect("rExt must be retained");
    assert!(
        r_ext.dtd_defaulted_external && r_ext.is_effective_external(),
        "event budget stop after complete DTD-defaulted External rel must preserve proven external mode"
    );
    let report = validate_bytes_limited(&budget_raw, event_limits);
    assert!(
        !report.findings.iter().any(|f| f.rule == "REL-DANGLING"),
        "proven DTD-defaulted External rel before event budget stop must not emit REL-DANGLING: {report:?}"
    );

    // 2. Depth budget stop after a complete DTD-defaulted External relationship.
    let deep_rels = format!(
        r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rExt" Type="{REL_NS}/hyperlink" Target="not_in_archive.html"/><a><b><c><d><e/></d></c></b></a></Relationships>"#
    )
    .into_bytes();
    let deep_raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct.clone()),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), deep_rels),
        ],
    }
    .build();
    let depth_limits = Limits { depth: 4, ..Limits::default() };
    let pkg_deep = package::load(&deep_raw, &mut Acc::with_limits(depth_limits)).unwrap();
    let rp_deep = pkg_deep.rels.iter().find(|r| r.name == "word/_rels/document.xml.rels").unwrap();
    assert!(rp_deep.truncated && rp_deep.edges_incomplete, "depth stop must record later-edge loss");
    assert!(rp_deep.rels[0].is_effective_external(), "depth stop after complete rel must preserve proven external mode");
    let report_deep = validate_bytes_limited(&deep_raw, depth_limits);
    assert!(
        !report_deep.findings.iter().any(|f| f.rule == "REL-DANGLING"),
        "proven DTD-defaulted External rel before depth budget stop must not emit REL-DANGLING: {report_deep:?}"
    );

    // 3. Mode uncertainty (later structural/DTD edge risk or unmodeled ATTLIST):
    //    omitted-TargetMode rel must not be treated as established Internal (no REL-DANGLING),
    //    while an explicit TargetMode="Internal" rel still reports REL-DANGLING.
    let uncertain_cases = [
        (
            "structural-loss-after-defaulted-rel",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rExt" Type="{REL_NS}/hyperlink" Target="not_in_archive.html"/><Relationship Id="rInt" Type="{REL_NS}/hyperlink" Target="also_missing.xml" TargetMode="Internal"/><u:Relationship Id="rU" Type="urn:x" Target="x.xml"/></Relationships>"#
            ),
        ),
        (
            "unmodeled-attlist-subset",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External"><!ATTLIST Relationship Foo CDATA "Bar">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rExt" Type="{REL_NS}/hyperlink" Target="not_in_archive.html"/><Relationship Id="rInt" Type="{REL_NS}/hyperlink" Target="also_missing.xml" TargetMode="Internal"/></Relationships>"#
            ),
        ),
    ];
    for (label, rels_xml) in uncertain_cases {
        let raw = Doc {
            entries: vec![
                ("[Content_Types].xml".to_string(), ct.clone()),
                ("_rels/.rels".to_string(), common::package_rels_xml()),
                ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
                ("word/_rels/document.xml.rels".to_string(), rels_xml.into_bytes()),
            ],
        }
        .build();
        let report = validate_bytes(&raw);
        let dangling: Vec<_> = report.findings.iter().filter(|f| f.rule == "REL-DANGLING").collect();
        assert!(!dangling.iter().any(|f| f.message.contains("rExt")), "{label}: unresolved-mode rel rExt must not emit REL-DANGLING: {dangling:?}");
        assert!(
            dangling.iter().any(|f| f.message.contains("rInt")),
            "{label}: explicit Internal rel rInt must still emit REL-DANGLING: {dangling:?}"
        );
    }
}

/// PR #8303 CR fix round 2, Major 1 (item 11): general DTD declaration or edge loss must not
/// mark an omitted `TargetMode` unresolved when bounded DOCTYPE analysis proves no `External`
/// `TargetMode` default applies (no applicable ATTLIST, `#IMPLIED`, or literal `'Internal'`),
/// while unsupported subsets that could supply `External` stay conservatively unresolved.
#[test]
fn cr8303_cr2_r11_doctype_without_external_default_retains_rel_dangling() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let build_single_link = |doctype: &str, mode_attr: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/_rels/document.xml.rels",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE {doctype}><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="only" Type="{REL_NS}/hyperlink" Target="missing.xml"{mode_attr}/></Relationships>"#
            )
            .into_bytes(),
        );
        d.build()
    };

    // Reviewer's four single-link controls: OPC default is Internal / Expat delivers Internal.
    for (label, doctype) in [
        ("element-decl-only", "Relationships [<!ELEMENT Relationships ANY>]"),
        ("unrelated-attlist", "Relationships [<!ATTLIST Relationships value CDATA 'hello'>]"),
        ("targetmode-implied", "Relationships [<!ATTLIST Relationship TargetMode CDATA #IMPLIED>]"),
        ("targetmode-internal-default", "Relationships [<!ATTLIST Relationship TargetMode CDATA 'Internal'>]"),
    ] {
        let report = validate_bytes(&build_single_link(doctype, ""));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: established internal dangling link must yield Fail: {report:?}");
        let dangling = report
            .findings
            .iter()
            .find(|f| f.rule == "REL-DANGLING")
            .unwrap_or_else(|| panic!("{label}: expected REL-DANGLING Error, got {report:?}"));
        assert_eq!(dangling.severity, Severity::Error, "{label}: REL-DANGLING must be Error: {dangling:?}");
    }

    // Genuine uncertainty controls: unsupported subsets that could supply External keep omitted mode
    // unresolved (no REL-DANGLING), while explicit TargetMode="Internal" still emits REL-DANGLING.
    for (label, doctype) in [
        ("external-subset-system", r#"Relationships SYSTEM "ext.dtd""#),
        ("parameter-entity", "Relationships [%pe;]"),
        ("mixed-element-and-external-default", r#"Relationships [<!ELEMENT Relationships ANY><!ATTLIST Relationship TargetMode CDATA "External">]"#),
        ("prefixed-relationship-external-default", r#"Relationships [<!ATTLIST r:Relationship TargetMode CDATA "External">]"#),
        ("entity-ref-in-targetmode-default", r#"Relationships [<!ATTLIST Relationship TargetMode CDATA "Ext&#x65;rnal">]"#),
    ] {
        let omitted = validate_bytes(&build_single_link(doctype, ""));
        assert!(
            !omitted.findings.iter().any(|f| f.rule == "REL-DANGLING"),
            "{label}: uncertain DTD must keep omitted TargetMode unresolved (no REL-DANGLING): {omitted:?}"
        );
        let explicit = validate_bytes(&build_single_link(doctype, r#" TargetMode="Internal""#));
        assert!(
            explicit.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
            "{label}: explicit TargetMode=\"Internal\" must still emit REL-DANGLING Error: {explicit:?}"
        );
    }
}

/// PR #8303 CR fix round 3, Major (item 11): malformed internal-subset declarations that Expat
/// rejects must never establish an omitted `TargetMode` as `Internal` (so `REL-DANGLING` is
/// withheld and the report stays `Incomplete` with `XML-DOCTYPE` Warning), while explicit
/// `TargetMode="Internal"` still reports `REL-DANGLING`.
#[test]
fn cr8303_cr3_r11_malformed_doctype_keeps_omitted_targetmode_unresolved() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let build_single_link = |subset: &str, mode_attr: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/_rels/document.xml.rels",
            format!(
                r#"<!DOCTYPE Relationships [{subset}]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="only" Type="{REL_NS}/hyperlink" Target="missing.xml"{mode_attr}/></Relationships>"#
            )
            .into_bytes(),
        );
        d.build()
    };

    let mut failures = Vec::new();
    for (label, subset) in [
        ("unknown-element-model", "<!ELEMENT Relationships GARBAGE>"),
        ("missing-choice-alternative", "<!ELEMENT Relationships (Relationship|)>"),
        ("empty-enum-member", "<!ATTLIST Relationship TargetMode (Internal||External) 'Internal'>"),
        ("unterminated-default-ref", "<!ATTLIST Relationships a CDATA '&broken'>"),
        ("empty-pi-target", "<!ELEMENT Relationships ANY><??>"),
        ("comment-trailing-hyphen", "<!-- illegal ---><!ELEMENT Relationships ANY>"),
        ("pe-ref-in-internal-entity", "<!ENTITY foo '%pe;'><!ELEMENT Relationships ANY>"),
    ] {
        let omitted = validate_bytes(&build_single_link(subset, ""));
        let has_dangling = omitted.findings.iter().any(|f| f.rule == "REL-DANGLING");
        let has_doctype_warn = omitted.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning);
        if omitted.verdict != Verdict::Incomplete || has_dangling || !has_doctype_warn {
            failures.push(format!(
                "{label}: expected Incomplete without REL-DANGLING and with XML-DOCTYPE Warning; got verdict={:?}, rel_dangling={has_dangling}, doctype_warn={has_doctype_warn}",
                omitted.verdict
            ));
        }

        let explicit = validate_bytes(&build_single_link(subset, r#" TargetMode="Internal""#));
        assert_eq!(explicit.verdict, Verdict::Fail, "{label}: explicit Internal control must yield Fail: {explicit:?}");
        assert!(
            explicit.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
            "{label}: explicit Internal control must emit REL-DANGLING Error: {explicit:?}"
        );
    }
    assert!(failures.is_empty(), "malformed DTD cases failed:\n{}", failures.join("\n"));
}

/// PR #8303 CR fix round 4: value-bearing namespace/qualified ATTLIST defaults and invalid
/// predefined entity redeclarations must withhold the omitted-`TargetMode` proof (`Incomplete`
/// with `XML-DOCTYPE` Warning and no `REL-DANGLING`), while inline-namespace controls, valid
/// canonical predefined entity redeclarations, and explicit `TargetMode="Internal"` on established
/// OPC elements remain unaffected.
#[test]
fn cr8303_cr4_r11_namespace_defaults_and_predefined_entities() {
    const OPC_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    let build_rels_doc = |rels_xml: String| {
        let mut d = Doc::minimal();
        d.set("word/_rels/document.xml.rels", rels_xml.into_bytes());
        d.build()
    };
    let build_default_link = |subset: &str, child_extra: &str| {
        build_rels_doc(format!(
            r#"<!DOCTYPE Relationships [{subset}]><Relationships xmlns="{OPC_REL_NS}"><Relationship Id="only" Type="{REL_NS}/hyperlink" Target="missing.xml"{child_extra}/></Relationships>"#
        ))
    };
    let build_prefixed_link = |subset: &str, child_extra: &str| {
        build_rels_doc(format!(
            r#"<!DOCTYPE p:Relationships [{subset}]><p:Relationships xmlns:p="{OPC_REL_NS}"><p:Relationship Id="only" Type="{REL_NS}/hyperlink" Target="missing.xml"{child_extra}/></p:Relationships>"#
        ))
    };

    let mut failures = Vec::new();
    let mut check_withheld = |label: &str, raw: &[u8]| {
        let report = validate_bytes(raw);
        let has_dangling = report.findings.iter().any(|f| f.rule == "REL-DANGLING");
        let has_doctype_warn = report.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning);
        if report.verdict != Verdict::Incomplete || has_dangling || !has_doctype_warn {
            failures.push(format!(
                "{label}: expected Incomplete without REL-DANGLING and with XML-DOCTYPE Warning; got verdict={:?}, rel_dangling={has_dangling}, doctype_warn={has_doctype_warn}",
                report.verdict
            ));
        }
    };

    // 1. DTD-supplied namespace rebindings (element identity altered by DTD default).
    for (label, subset) in [
        ("dtd-xmlns-urn", "<!ATTLIST Relationship xmlns CDATA 'urn:q'>"),
        ("dtd-xmlns-empty", "<!ATTLIST Relationship xmlns CDATA ''>"),
        ("dtd-xmlns-fixed", "<!ATTLIST Relationship xmlns CDATA #FIXED 'urn:q'>"),
        ("dtd-root-xmlns-rebind", "<!ATTLIST Relationships xmlns CDATA 'urn:q'>"),
    ] {
        check_withheld(label, &build_default_link(subset, ""));
    }
    check_withheld("dtd-prefixed-xmlns-rebind", &build_prefixed_link("<!ATTLIST p:Relationship xmlns:p CDATA 'urn:alt'>", ""));

    // 2. Malformed namespace/qualified ATTLIST rows and invalid predefined entity redeclarations.
    for (label, subset) in [
        ("reserved-prefix-xml", "<!ATTLIST Relationship xmlns:xml CDATA 'urn:q'>"),
        ("reserved-prefix-xmlns", "<!ATTLIST Relationship xmlns:xmlns CDATA 'urn:q'>"),
        ("undeclare-named-prefix", "<!ATTLIST Relationship xmlns:p CDATA ''>"),
        ("unbound-prefix-attr", "<!ATTLIST Relationship x:meta CDATA 'ok'>"),
        ("duplicate-expanded-attr", "<!ATTLIST Relationship xmlns:a CDATA 'urn:a' xmlns:b CDATA 'urn:a' a:v CDATA 'a' b:v CDATA 'b'>"),
        ("bad-predefined-amp", "<!ENTITY amp '&#38;'><!ELEMENT Relationships ANY>"),
        ("bad-predefined-lt", "<!ENTITY lt '&#60;'><!ELEMENT Relationships ANY>"),
        ("bad-predefined-gt", "<!ENTITY gt '&#65;'><!ELEMENT Relationships ANY>"),
        ("bad-predefined-apos", "<!ENTITY apos 'x'><!ELEMENT Relationships ANY>"),
    ] {
        check_withheld(label, &build_default_link(subset, ""));

        // Explicit TargetMode="Internal" remains checkable on established OPC elements.
        let explicit = validate_bytes(&build_default_link(subset, r#" TargetMode="Internal""#));
        assert_eq!(explicit.verdict, Verdict::Fail, "{label}: explicit Internal control must yield Fail: {explicit:?}");
        assert!(
            explicit.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
            "{label}: explicit Internal control must emit REL-DANGLING Error: {explicit:?}"
        );
    }

    assert!(failures.is_empty(), "namespace default / predefined entity cases failed:\n{}", failures.join("\n"));

    // 3. Inline-namespace controls: child written in foreign namespace is not an OPC link.
    let inline_with_dtd = validate_bytes(&build_default_link("<!ATTLIST Relationship xmlns CDATA 'urn:q'>", r#" xmlns="urn:q""#));
    assert_eq!(inline_with_dtd.verdict, Verdict::Incomplete, "inline foreign ns with DTD must stay Incomplete: {inline_with_dtd:?}");
    assert!(!inline_with_dtd.findings.iter().any(|f| f.rule == "REL-DANGLING"), "inline foreign ns must not emit REL-DANGLING: {inline_with_dtd:?}");
    assert!(
        inline_with_dtd.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning),
        "inline foreign ns with DTD must still emit XML-DOCTYPE Warning: {inline_with_dtd:?}"
    );

    for (label, xml) in [
        (
            "inline-urn-no-doctype",
            format!(
                r#"<Relationships xmlns="{OPC_REL_NS}"><Relationship Id="only" xmlns="urn:q" Type="{REL_NS}/hyperlink" Target="missing.xml"/></Relationships>"#
            ),
        ),
        (
            "inline-empty-no-doctype",
            format!(
                r#"<Relationships xmlns="{OPC_REL_NS}"><Relationship Id="only" xmlns="" Type="{REL_NS}/hyperlink" Target="missing.xml"/></Relationships>"#
            ),
        ),
        (
            "inline-prefixed-no-doctype",
            format!(
                r#"<p:Relationships xmlns:p="{OPC_REL_NS}"><p:Relationship Id="only" xmlns:p="urn:alt" Type="{REL_NS}/hyperlink" Target="missing.xml"/></p:Relationships>"#
            ),
        ),
    ] {
        let report = validate_bytes(&build_rels_doc(xml));
        assert_eq!(report.verdict, Verdict::Pass, "{label}: inline foreign ns without DOCTYPE must Pass: {report:?}");
        assert!(report.findings.is_empty(), "{label}: inline foreign ns without DOCTYPE must emit no findings: {report:?}");
    }

    // 4. Reviewer-verified good predefined entity redeclarations retain established Internal REL-DANGLING.
    for (label, subset) in [
        ("good-predefined-amp", "<!ENTITY amp '&#38;#38;'><!ELEMENT Relationships ANY>"),
        ("good-predefined-lt", "<!ENTITY lt '&#38;#60;'><!ELEMENT Relationships ANY>"),
        ("good-predefined-quot", "<!ENTITY quot '&#34;'><!ELEMENT Relationships ANY>"),
    ] {
        let report = validate_bytes(&build_default_link(subset, ""));
        assert_eq!(report.verdict, Verdict::Fail, "{label}: valid predefined entity redeclaration must yield Fail: {report:?}");
        assert!(
            report.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
            "{label}: valid predefined entity redeclaration must emit REL-DANGLING Error: {report:?}"
        );
        assert!(
            report.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning),
            "{label}: valid predefined entity redeclaration must emit XML-DOCTYPE Warning: {report:?}"
        );
    }
}

/// PR #8303 CR fix round 5 (item 11): `quick_xml` delivers the same DOCTYPE payload for
/// malformed openers (`<!doctype `, `<!DoCtYpE `, `<!DOCTYPERelationships`, `<!doctypeRelationships`)
/// as for a well-formed uppercase `<!DOCTYPE` + XML whitespace opener. Package-level loading must
/// verify the original opener at the DOCTYPE event's source offset before using either default-mode
/// proof (External DTD-default or Internal-absence), keeping omitted modes unresolved while
/// preserving explicit `TargetMode="Internal"` checks and well-formed uppercase opener controls.
#[test]
fn cr8303_cr5_r11_malformed_doctype_opener_retains_mode_uncertainty() {
    const OPC_REL_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

    let build_doc = |prolog: &str, opener: &str, subset: &str, mode_attr: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/_rels/document.xml.rels",
            format!(
                r#"{prolog}{opener}Relationships [{subset}]><Relationships xmlns="{OPC_REL_NS}"><Relationship Id="only" Type="{REL_NS}/hyperlink" Target="missing.xml"{mode_attr}/></Relationships>"#
            )
            .into_bytes(),
        );
        d.build()
    };

    let prologs = [
        ("byte0", ""),
        ("xml-decl", r#"<?xml version="1.0"?>"#),
        ("comment", "<!-- prolog comment -->\n"),
        ("decl-and-comment", "<?xml version=\"1.0\"?>\r\n<!-- prolog comment -->\r\n"),
    ];
    let malformed_openers =
        [("lower-space", "<!doctype "), ("mixed-space", "<!DoCtYpE "), ("upper-nospace", "<!DOCTYPE"), ("lower-nospace", "<!doctype")];
    let internal_subsets =
        [("element-any", "<!ELEMENT Relationships ANY>"), ("attlist-internal", "<!ATTLIST Relationship TargetMode CDATA 'Internal'>")];

    let mut failures = Vec::new();

    // 1. Malformed openers with Internal-absence subsets: omitted mode must stay unresolved
    //    (Incomplete, no REL-DANGLING), while explicit TargetMode="Internal" remains checkable.
    for (open_label, opener) in malformed_openers {
        for (prolog_label, prolog) in prologs {
            for (sub_label, subset) in internal_subsets {
                let raw_omitted = build_doc(prolog, opener, subset, "");
                let report = validate_bytes(&raw_omitted);
                let has_dangling = report.findings.iter().any(|f| f.rule == "REL-DANGLING");
                if report.verdict != Verdict::Incomplete || has_dangling {
                    failures.push(format!(
                        "internal/{open_label}/{prolog_label}/{sub_label}: expected Incomplete without REL-DANGLING; got verdict={:?}, rel_dangling={has_dangling}, findings={:?}",
                        report.verdict, report.findings
                    ));
                }

                let pkg = package::load(&raw_omitted, &mut Acc::default()).unwrap();
                let rp = pkg.rels.iter().find(|r| r.name == "word/_rels/document.xml.rels").unwrap();
                let rel = rp.rels.first().expect("retained link");
                if !rel.mode_unresolved || rel.is_effective_external() {
                    failures.push(format!(
                        "internal-pkg/{open_label}/{prolog_label}/{sub_label}: expected mode_unresolved=true and !external; got mode_unresolved={}, dtd_defaulted_external={}",
                        rel.mode_unresolved, rel.dtd_defaulted_external
                    ));
                }
            }

            // Explicit Internal on a malformed-opener body stays checkable as before.
            let raw_explicit = build_doc(prolog, opener, "<!ELEMENT Relationships ANY>", r#" TargetMode="Internal""#);
            let explicit = validate_bytes(&raw_explicit);
            assert_eq!(explicit.verdict, Verdict::Fail, "explicit/{open_label}/{prolog_label}: expected Fail, got {explicit:?}");
            assert!(
                explicit.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
                "explicit/{open_label}/{prolog_label}: expected REL-DANGLING Error, got {explicit:?}"
            );

            // 2. Malformed openers with External DTD-default subset must NOT use the External proof.
            let raw_ext = build_doc(prolog, opener, "<!ATTLIST Relationship TargetMode CDATA 'External'>", "");
            let pkg_ext = package::load(&raw_ext, &mut Acc::default()).unwrap();
            let rp_ext = pkg_ext.rels.iter().find(|r| r.name == "word/_rels/document.xml.rels").unwrap();
            let rel_ext = rp_ext.rels.first().expect("retained link");
            if rel_ext.dtd_defaulted_external || !rel_ext.mode_unresolved || !rp_ext.edges_incomplete {
                failures.push(format!(
                    "external-pkg/{open_label}/{prolog_label}: malformed opener must not establish External default; got dtd_defaulted_external={}, mode_unresolved={}, edges_incomplete={}",
                    rel_ext.dtd_defaulted_external, rel_ext.mode_unresolved, rp_ext.edges_incomplete
                ));
            }
            let report_ext = validate_bytes(&raw_ext);
            assert_eq!(report_ext.verdict, Verdict::Incomplete, "external/{open_label}/{prolog_label}: expected Incomplete, got {report_ext:?}");
            assert!(
                !report_ext.findings.iter().any(|f| f.rule == "REL-DANGLING"),
                "external/{open_label}/{prolog_label}: expected no REL-DANGLING, got {report_ext:?}"
            );
        }
    }

    assert!(failures.is_empty(), "malformed DOCTYPE opener cases failed:\n{}", failures.join("\n"));

    // 3. Controls: well-formed uppercase `<!DOCTYPE` openers with space/tab/LF/CR/CRLF preserve
    //    both the genuine Internal REL-DANGLING and the valid External DTD-default proof, with
    //    and without preceding prolog content.
    let valid_openers = [("space", "<!DOCTYPE "), ("tab", "<!DOCTYPE\t"), ("lf", "<!DOCTYPE\n"), ("cr", "<!DOCTYPE\r"), ("crlf", "<!DOCTYPE\r\n")];
    for (open_label, opener) in valid_openers {
        for (prolog_label, prolog) in [prologs[0], prologs[3]] {
            for (sub_label, subset) in internal_subsets {
                let report = validate_bytes(&build_doc(prolog, opener, subset, ""));
                assert_eq!(report.verdict, Verdict::Fail, "valid-internal/{open_label}/{prolog_label}/{sub_label}: expected Fail, got {report:?}");
                assert!(
                    report.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.severity == Severity::Error),
                    "valid-internal/{open_label}/{prolog_label}/{sub_label}: expected REL-DANGLING Error, got {report:?}"
                );
                assert!(
                    report.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning),
                    "valid-internal/{open_label}/{prolog_label}/{sub_label}: expected XML-DOCTYPE Warning, got {report:?}"
                );
            }

            let raw_ext = build_doc(prolog, opener, "<!ATTLIST Relationship TargetMode CDATA 'External'>", "");
            let pkg_ext = package::load(&raw_ext, &mut Acc::default()).unwrap();
            let rp_ext = pkg_ext.rels.iter().find(|r| r.name == "word/_rels/document.xml.rels").unwrap();
            let rel_ext = rp_ext.rels.first().expect("retained link");
            assert!(
                rel_ext.dtd_defaulted_external && !rel_ext.mode_unresolved && !rp_ext.edges_incomplete,
                "valid-external/{open_label}/{prolog_label}: expected proven External default; got dtd_defaulted_external={}, mode_unresolved={}, edges_incomplete={}",
                rel_ext.dtd_defaulted_external,
                rel_ext.mode_unresolved,
                rp_ext.edges_incomplete
            );
            let report_ext = validate_bytes(&raw_ext);
            assert_eq!(
                report_ext.verdict,
                Verdict::Incomplete,
                "valid-external/{open_label}/{prolog_label}: expected Incomplete, got {report_ext:?}"
            );
            assert!(
                !report_ext.findings.iter().any(|f| f.rule == "REL-DANGLING"),
                "valid-external/{open_label}/{prolog_label}: expected no REL-DANGLING, got {report_ext:?}"
            );
            assert!(
                report_ext.findings.iter().any(|f| f.rule == "XML-DOCTYPE" && f.severity == Severity::Warning),
                "valid-external/{open_label}/{prolog_label}: expected XML-DOCTYPE Warning, got {report_ext:?}"
            );
        }
    }
}

/// PR #8303 CR fix round 2, Major 2 (item 4 PERF): repeated relationships targeting a part with
/// many conflicting Override content types must reuse precomputed per-target summaries (special-type
/// membership flags and deterministic per-tier mismatch representatives) rather than copying or
/// scanning the entire conflict set per relationship (O(rels + conflicts), not O(rels * conflicts)).
#[test]
fn cr8303_cr2_r4_conflict_content_types_do_not_scale_quadratically() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const N: usize = 64;

    // 1. Non-exempt conflicts: N distinct application/x-i Overrides on word/item.xml,
    //    and N distinct internal customXml relationships targeting word/item.xml.
    let mut ov_owned: Vec<(String, String)> = Vec::with_capacity(N);
    let mut rel_children = String::new();
    for i in 0..N {
        ov_owned.push(("/word/item.xml".to_string(), format!("application/x-{i:04}")));
        rel_children.push_str(&format!(r#"<Relationship Id="r{i}" Type="{REL_NS}/customXml" Target="item.xml"/>"#));
    }
    let ov_refs: Vec<(&str, &str)> = ov_owned.iter().map(|(p, ct)| (p.as_str(), ct.as_str())).collect();
    let raw_mismatch = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), common::content_types_xml(&[], &ov_refs)),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&rel_children)),
            ("word/item.xml".to_string(), b"<root/>".to_vec()),
        ],
    }
    .build();
    let pkg = package::load(&raw_mismatch, &mut Acc::default()).unwrap();
    CONFLICT_TYPE_VISITS.with(|c| c.set(0));
    let xml = check_xml(&pkg, &mut Acc::default());
    let xml_visits = CONFLICT_TYPE_VISITS.with(std::cell::Cell::get);
    assert_eq!(xml_visits, 0, "check_xml must not linearly scan conflicting Override sets, got {xml_visits}");

    CONFLICT_TYPE_VISITS.with(|c| c.set(0));
    CONTENT_CONSUMPTION_EVALS.with(|c| c.set(0));
    let mut ct_acc = Acc::default();
    check_typed_content(&pkg, &xml, &mut ct_acc);
    let mismatch_visits = CONFLICT_TYPE_VISITS.with(std::cell::Cell::get);
    let evals = CONTENT_CONSUMPTION_EVALS.with(std::cell::Cell::get);
    let report = ct_acc.finish();
    let mismatches: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-MISMATCH").collect();
    assert_eq!(mismatches.len(), N, "expected {N} CT-MISMATCH findings, got {}", mismatches.len());
    assert!(
        mismatches.iter().all(|f| f.message.contains("application/x-0000")),
        "deterministic smallest conflicting type must be reported for every relationship"
    );
    assert_eq!(evals, 1, "owner consumption must be evaluated once per body");
    assert!(
        mismatch_visits <= N,
        "non-exempt conflict candidate visits must scale linearly with relationships (<= {N}), not N*N; got {mismatch_visits}"
    );

    // 2. All-exempt conflicts (including text/xml + application/inkml+xml + N application/x-i):
    //    every relationship is directly consumed by w:contentPart, so all tiers are checked and
    //    exempt. Visits must remain bounded by 3 * N (at most one representative per tier), not N * (N + 2).
    let mut ov_exempt = ov_owned;
    ov_exempt.push(("/word/item.xml".to_string(), "text/xml".to_string()));
    ov_exempt.push(("/word/item.xml".to_string(), "application/inkml+xml".to_string()));
    let ov_exempt_refs: Vec<(&str, &str)> = ov_exempt.iter().map(|(p, ct)| (p.as_str(), ct.as_str())).collect();
    let direct_refs: String = (0..N).map(|i| format!(r#"<w:contentPart r:id="r{i}"/>"#)).collect();
    let raw_exempt = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), common::content_types_xml(&[], &ov_exempt_refs)),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml(&format!("<w:p><w:r>{direct_refs}</w:r></w:p>"))),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&rel_children)),
            ("word/item.xml".to_string(), b"<root/>".to_vec()),
        ],
    }
    .build();
    let pkg_ex = package::load(&raw_exempt, &mut Acc::default()).unwrap();
    CONFLICT_TYPE_VISITS.with(|c| c.set(0));
    let xml_ex = check_xml(&pkg_ex, &mut Acc::default());
    let xml_ex_visits = CONFLICT_TYPE_VISITS.with(std::cell::Cell::get);
    assert_eq!(xml_ex_visits, 0, "skipped/native qualification must use precomputed special-type flags, got {xml_ex_visits}");

    CONFLICT_TYPE_VISITS.with(|c| c.set(0));
    let mut ex_acc = Acc::default();
    check_typed_content(&pkg_ex, &xml_ex, &mut ex_acc);
    let exempt_visits = CONFLICT_TYPE_VISITS.with(std::cell::Cell::get);
    let ex_report = ex_acc.finish();
    assert!(
        !ex_report.findings.iter().any(|f| f.rule == "CT-MISMATCH"),
        "all directly-consumed customXml rels must be exempt across all conflicting types: {ex_report:?}"
    );
    assert!(exempt_visits <= 3 * N, "all-exempt conflict candidate visits must stay bounded by 3*N (<= {}), not N*(N+2); got {exempt_visits}", 3 * N);
}

/// PR #8303 CR fix round 2, Minor 1 (item 10 PERF): `has_unexamined_body` must check one folded
/// key in O(1) via `build_name_index`'s prefix-then-suffix order rather than scanning every
/// case-variant spelling per settings link. Exercises both an all-loaded collision and a
/// boundary-straddling collision with the main `.rels` sidecar loaded.
#[test]
fn cr8303_cr2_r10_has_unexamined_body_does_not_rescan_case_variant_bucket() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const N: usize = 64;
    let variant_name = |mask: usize| -> String {
        let base = b"abcdefghijk";
        let mut s = String::from("word/");
        for (bit, &ch) in base.iter().enumerate() {
            let c = if (mask >> bit) & 1 == 1 { ch.to_ascii_uppercase() } else { ch };
            s.push(char::from(c));
        }
        s.push_str(".xml");
        s
    };

    let rel_children: String = (0..N).map(|i| format!(r#"<Relationship Id="rS{i}" Type="{REL_NS}/settings" Target="abcdefghijk.xml"/>"#)).collect();
    let settings_body = format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes();
    let ct = common::content_types_xml(&[("bin", "application/octet-stream")], &[]);

    // 1. All-loaded collision: N loaded ASCII case variants + main sidecar loaded + padding suffix.
    let mut entries_loaded = vec![
        ("[Content_Types].xml".to_string(), ct.clone()),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&rel_children)),
    ];
    for i in 0..N {
        entries_loaded.push((variant_name(i), settings_body.clone()));
    }
    let loaded_limit = entries_loaded.len();
    entries_loaded.push(("pad/trailing.bin".to_string(), vec![0u8; 4]));

    let raw_loaded = Doc { entries: entries_loaded }.build();
    let pkg_loaded = package::load(&raw_loaded, &mut Acc::with_limits(Limits { entries: loaded_limit, ..Limits::default() })).unwrap();
    let loaded_bucket = pkg_loaded.indexed_parts("word/abcdefghijk.xml");
    assert_eq!(loaded_bucket.len(), N);
    assert!(loaded_bucket.iter().all(|p| p.entry_index.is_some()), "all variants must be loaded");

    ENTRY_BY_NAME_CALLS.with(|c| c.set(0));
    NAME_INDEX_VARIANT_VISITS.with(|c| c.set(0));
    assert!(!package::settings_discovery_incomplete(&pkg_loaded), "all-loaded case-variant settings targets must report complete discovery");
    assert_eq!(ENTRY_BY_NAME_CALLS.with(std::cell::Cell::get), 0, "must not call entry_by_name");
    let loaded_visits = NAME_INDEX_VARIANT_VISITS.with(std::cell::Cell::get);
    assert!(loaded_visits <= N, "all-loaded collision must inspect at most 1 variant per settings link ({N}), not N*N; got {loaded_visits}");

    // 2. Straddling collision with main sidecar LOADED: N-1 loaded variants + main sidecar before
    //    entry limit, and 1 competing case-variant spelling past the entry limit.
    let mut entries_straddle = vec![
        ("[Content_Types].xml".to_string(), ct),
        ("_rels/.rels".to_string(), common::package_rels_xml()),
        ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
        ("word/_rels/document.xml.rels".to_string(), common::rels_xml(&rel_children)),
    ];
    for i in 0..(N - 1) {
        entries_straddle.push((variant_name(i), settings_body.clone()));
    }
    let straddle_limit = entries_straddle.len();
    entries_straddle.push((variant_name(N - 1), settings_body));

    let raw_straddle = Doc { entries: entries_straddle }.build();
    let pkg_straddle = package::load(&raw_straddle, &mut Acc::with_limits(Limits { entries: straddle_limit, ..Limits::default() })).unwrap();
    let straddle_bucket = pkg_straddle.indexed_parts("word/abcdefghijk.xml");
    assert_eq!(straddle_bucket.len(), N);
    assert!(
        straddle_bucket[..N - 1].iter().all(|p| p.entry_index.is_some()) && straddle_bucket[N - 1].entry_index.is_none(),
        "build_name_index must preserve prefix-then-suffix order within a folded key"
    );

    ENTRY_BY_NAME_CALLS.with(|c| c.set(0));
    NAME_INDEX_VARIANT_VISITS.with(|c| c.set(0));
    assert!(
        package::settings_discovery_incomplete(&pkg_straddle),
        "straddling case-variant collision with loaded main sidecar must report incomplete discovery"
    );
    assert_eq!(ENTRY_BY_NAME_CALLS.with(std::cell::Cell::get), 0, "must not call entry_by_name");
    let straddle_visits = NAME_INDEX_VARIANT_VISITS.with(std::cell::Cell::get);
    assert_eq!(
        straddle_visits, 1,
        "straddling collision must detect suffix variant in O(1) on first link (1 visit, proving main sidecar did not short-circuit); got {straddle_visits}"
    );
}

/// PR #8303 CR fix round 2, Low 1 (item 2): when the XML scan completes and only skipped `text/xml`
/// exemption IDs are lost under the fact budget while a PNG `customXml` mismatch in the same body
/// is retained, the coverage notes must scope to the affected `text/xml` exemption evidence rather
/// than claiming the owner was not fully examined as XML or that its `customXml` pairing was not
/// checked at all.
#[test]
fn cr8303_cr2_r2_skipped_exemption_loss_note_is_scoped_to_affected_tier() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let ct = common::content_types_xml(&[("png", "image/png")], &[("/word/text0.xml", "text/xml"), ("/word/text1.xml", "text/xml")]);
    let doc_xml = common::document_xml(
        r#"<mc:AlternateContent><mc:Choice Requires="w99"><w:p><w:r><w:contentPart r:id="rT0"/><w:contentPart r:id="rT1"/></w:r></w:p></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>"#,
    );
    let doc_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rT0" Type="{REL_NS}/customXml" Target="text0.xml"/>
           <Relationship Id="rT1" Type="{REL_NS}/customXml" Target="text1.xml"/>
           <Relationship Id="rPng" Type="{REL_NS}/customXml" Target="media/pic.png"/>"#
    ));
    let raw = Doc {
        entries: vec![
            ("[Content_Types].xml".to_string(), ct),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), doc_xml),
            ("word/_rels/document.xml.rels".to_string(), doc_rels),
            ("word/text0.xml".to_string(), b"<root/>".to_vec()),
            ("word/text1.xml".to_string(), b"<root/>".to_vec()),
            ("word/media/pic.png".to_string(), b"\x89PNG\r\n\x1a\n".to_vec()),
        ],
    }
    .build();

    let report = validate_bytes_limited(&raw, Limits { facts: 1, ..Limits::default() });
    let ct_mismatches: Vec<_> = report.findings.iter().filter(|f| f.rule == "CT-MISMATCH").collect();
    assert!(
        ct_mismatches.iter().any(|f| f.part.as_deref() == Some("word/media/pic.png")),
        "PNG CT-MISMATCH must be retained in the same body: {report:?}"
    );
    assert!(
        !ct_mismatches.iter().any(|f| matches!(f.part.as_deref(), Some("word/text0.xml" | "word/text1.xml"))),
        "affected text/xml pairings must stay withheld/exempt: {report:?}"
    );
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("contentPart pairing") && n.contains("text/xml")),
        "expected coverage note scoped to text/xml contentPart pairing exemptions: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains("its customXml pairing was not checked")),
        "coverage note must not claim the owner's entire customXml pairing was not checked: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains("was not fully examined as XML")),
        "coverage note must not claim a completed XML scan was not fully examined as XML: {:?}",
        report.coverage_notes
    );
}

const CR6_REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const CR6_OPC_NS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";

fn cr6_rels(prolog: &str, root_attrs: &str, children: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0"?>{prolog}<Relationships xmlns="{CR6_OPC_NS}"{root_attrs}>{children}</Relationships>"#).into_bytes()
}

/// PR #8303 CR fix round 6, item D: a settings Override naming a part that exists nowhere (not in
/// the loaded prefix, not in the reader's suffix name inventory) is missing, not omitted, so unrelated
/// padding past the entry cap must not report discovery incomplete. A real suffix body still does,
/// even when its Override is superseded.
#[test]
fn cr8303_cr6_d_nonexistent_settings_target_is_not_discovery_loss() {
    let build = |overrides: &[(&str, &str)], suffix_settings: bool| {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), common::content_types_xml(&[("bin", "application/octet-stream")], overrides)),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            ("word/_rels/document.xml.rels".to_string(), common::rels_xml("")),
        ];
        // Loaded filler keeps the manifest's declaration count within the entry cap.
        entries.extend((0..4).map(|i| (format!("word/a{i}.bin"), vec![0u8; 4])));
        entries.push(("pad/p1.bin".to_string(), vec![0u8; 4]));
        entries.push(("pad/p2.bin".to_string(), vec![0u8; 4]));
        if suffix_settings {
            entries.push(("word/settings.xml".to_string(), format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes()));
        }
        Doc { entries }.build()
    };
    let load = |raw: &[u8]| package::load(raw, &mut Acc::with_limits(Limits { entries: 8, ..Limits::default() })).unwrap();

    let missing = load(&build(&[("/word/settings_gone.xml", common::CT_SETTINGS)], false));
    assert!(missing.entries_truncated);
    assert!(!package::settings_discovery_incomplete(&missing), "nonexistent Override target + padding is not discovery loss");

    // The settings Override is NOT the effective (last) one, so `settings_in_entry_suffix` cannot decide; the
    // inventory-backed `has_unexamined_body` lookup over the empty index bucket is the only evidence.
    let present = load(&build(&[("/word/settings.xml", common::CT_SETTINGS), ("/word/settings.xml", "application/xml")], true));
    assert!(package::settings_discovery_incomplete(&present), "suffix body behind a superseded settings Override is discovery loss");
    let gone = load(&build(&[("/word/settings_gone.xml", common::CT_SETTINGS), ("/word/settings_gone.xml", "application/xml")], false));
    assert!(!package::settings_discovery_incomplete(&gone), "the same shape without a suffix body is not discovery loss");
}

/// PR #8303 CR fix round 6, item E: a loaded sidecar of a REACHED part may point (through a suffix
/// sidecar the entry cap hid) at a loaded settings body, so discovery is incomplete; unrelated
/// padding past the cap stays complete.
#[test]
fn cr8303_cr6_e_reached_part_sidecar_beyond_cap_is_discovery_loss() {
    let header_rels = common::rels_xml(&format!(r#"<Relationship Id="rS" Type="{CR6_REL_NS}/settings" Target="settings.xml"/>"#));
    // `loaded`: the header sidecar sits inside the cap but is itself incomplete (control).
    let build = |hidden_sidecar: bool, loaded_incomplete: bool| {
        let mut entries = vec![
            ("[Content_Types].xml".to_string(), common::content_types_xml(&[], &[("/word/header1.xml", common::CT_HEADER)])),
            ("_rels/.rels".to_string(), common::package_rels_xml()),
            ("word/document.xml".to_string(), common::document_xml("<w:p/>")),
            (
                "word/_rels/document.xml.rels".to_string(),
                common::rels_xml(&format!(r#"<Relationship Id="rH" Type="{CR6_REL_NS}/header" Target="header1.xml"/>"#)),
            ),
            ("word/header1.xml".to_string(), format!(r#"<?xml version="1.0"?><w:hdr {NS}/>"#).into_bytes()),
            ("word/settings.xml".to_string(), format!(r#"<?xml version="1.0"?><w:settings {NS}/>"#).into_bytes()),
        ];
        if loaded_incomplete {
            entries.push(("word/_rels/header1.xml.rels".to_string(), cr6_rels("<!DOCTYPE Relationships [<!ELEMENT Relationships ANY>]>", "", "")));
            entries.push(("pad/extra.bin".to_string(), vec![0u8; 4]));
        }
        entries.push(if hidden_sidecar {
            ("word/_rels/header1.xml.rels".to_string(), header_rels.clone())
        } else {
            ("pad/unrelated.bin".to_string(), vec![0u8; 4])
        });
        Doc { entries }.build()
    };
    let load = |raw: &[u8]| package::load(raw, &mut Acc::with_limits(Limits { entries: 6, ..Limits::default() })).unwrap();

    let hidden = load(&build(true, false));
    assert!(hidden.entries_truncated);
    assert!(package::settings_discovery_incomplete(&hidden), "sidecar of a reached header beyond the cap is discovery loss");
    let report = validate_bytes_limited(&build(true, false), Limits { entries: 6, ..Limits::default() });
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("settings part discovery was incomplete")),
        "expected the discovery-specific coverage note: {:?}",
        report.coverage_notes
    );
    let hidden_limits = Limits { entries: 6, ..Limits::default() };
    let compat = |pkg: &Package| check_xml(pkg, &mut Acc::with_limits(hidden_limits)).compat;
    assert!(matches!(compat(&hidden), Compat::DiscoveryIncomplete), "hidden sidecar must resolve to Compat::DiscoveryIncomplete");

    let padding = load(&build(false, false));
    assert!(padding.entries_truncated);
    assert!(!package::settings_discovery_incomplete(&padding), "unrelated padding beyond the cap stays complete");

    // Control: a loaded header sidecar that is itself incomplete also withholds settings discovery.
    let loaded = package::load(&build(false, true), &mut Acc::with_limits(Limits { entries: 7, ..Limits::default() })).unwrap();
    assert!(loaded.entries_truncated && loaded.rels.iter().any(|r| r.name == "word/_rels/header1.xml.rels" && r.incomplete));
    assert!(package::settings_discovery_incomplete(&loaded), "loaded incomplete sidecar of a reached part is discovery loss");
    assert!(matches!(check_xml(&loaded, &mut Acc::with_limits(hidden_limits)).compat, Compat::DiscoveryIncomplete));
    assert!(matches!(compat(&padding), Compat::Off), "unrelated padding resolves to Compat::Off");
}

fn entry_resolution_key(res: Resolution<&package::Entry>) -> Resolution<(*const package::Entry, &str, usize)> {
    match res {
        Resolution::One(e) => Resolution::One((std::ptr::from_ref(e), e.name.as_str(), e.offset)),
        Resolution::Absent => Resolution::Absent,
        Resolution::Ambiguous(r) => Resolution::Ambiguous(r),
        Resolution::Unknown(r) => Resolution::Unknown(r),
    }
}

fn rels_part_key(rp: Option<&RelsPart>) -> Option<(*const RelsPart, &str, usize)> {
    rp.map(|r| (std::ptr::from_ref(r), r.name.as_str(), r.rels.len()))
}

fn linear_scan_entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a package::Entry> {
    let n = name.trim_start_matches('/');
    Resolution::discovered(
        pkg.entries.iter().find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(n)),
        !pkg.entries_truncated && !pkg.identity_incomplete,
    )
}

fn linear_scan_has_collapsed(pkg: &Package, name: &str) -> bool {
    let n = name.trim_start_matches('/');
    pkg.collapsed_names.iter().any(|c| c.eq_ignore_ascii_case(n))
}

fn linear_scan_owner_rel_part<'a>(pkg: &'a Package, owner: &str, kind: &str) -> Resolution<&'a package::Entry> {
    let want = rels_part_name(owner);
    let Some(rp) = pkg.rels.iter().find(|r| r.name.eq_ignore_ascii_case(&want)) else {
        return Resolution::discovered(None, !discovery_unavailable(pkg, Some(owner)));
    };
    let mut target: Option<&str> = None;
    for r in &rp.rels {
        if r.is_effective_external() || r.role.kind() != Some(kind) {
            continue;
        }
        if let Some(t) = r.target_abs.as_deref() {
            if target.is_some_and(|first| !first.eq_ignore_ascii_case(t)) {
                return Resolution::Ambiguous("distinct official targets compete");
            }
            target = Some(t);
        }
    }
    match target {
        Some(name) => match linear_scan_entry_by_name(pkg, name) {
            Resolution::One(entry) => Resolution::One(entry),
            Resolution::Absent => Resolution::discovered(None, !discovery_unavailable(pkg, Some(owner))),
            Resolution::Unknown(reason) => Resolution::Unknown(reason),
            Resolution::Ambiguous(reason) => Resolution::Ambiguous(reason),
        },
        None => Resolution::discovered(None, !discovery_unavailable(pkg, Some(owner))),
    }
}

fn zip_with_stored_entries(dirs: &[&str], files: &[(&str, &[u8])]) -> Vec<u8> {
    use std::io::Write;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for dir in dirs {
        w.add_directory(*dir, opts).unwrap();
    }
    for (name, bytes) in files {
        w.start_file(*name, opts).unwrap();
        w.write_all(bytes).unwrap();
    }
    w.finish().unwrap().into_inner()
}

fn assert_entry_by_name_matches_scan() {
    let ct = common::content_types_xml(&[], &[]);
    let pkg_rels = common::package_rels_xml();
    let doc = common::document_xml("<w:p/>");
    let empty_rels = common::rels_xml("");
    let queries =
        ["word/twin.xml", "word/TWIN.XML", "/word/twin.xml", "///WORD/Twin.xml", "word/dir/", "/WORD/DIR/", "word/missing.xml", "/word/missing.xml"];
    let dir_queries = ["word/twin.xml", "/WORD/Twin.XML", "word/dironly.xml", "/WORD/DIRONLY.XML"];

    for upper_first in [false, true] {
        let (first_twin, second_twin) = if upper_first { ("word/TWIN.XML", "word/twin.xml") } else { ("word/twin.xml", "word/TWIN.XML") };
        let raw = zip_with_stored_entries(
            &["word/dir/"],
            &[
                ("[Content_Types].xml", &ct),
                ("_rels/.rels", &pkg_rels),
                ("word/document.xml", &doc),
                ("word/_rels/document.xml.rels", &empty_rels),
                (first_twin, b"<first/>"),
                (second_twin, b"<second/>"),
            ],
        );
        let mut pkg = package::load(&raw, &mut Acc::with_limits(Limits::default())).unwrap();
        assert!(pkg.entries.iter().any(|e| e.is_dir && e.name == "word/dir/"));
        assert_entry_queries_match_scan(&mut pkg, &queries, first_twin, "/WORD/DIR/");

        // Same-name `is_dir = true` entries (one ahead of non-dir case twins, one directory-only)
        // must be skipped by both linear scan and indexed lookup.
        pkg.entries.insert(
            0,
            package::Entry {
                name: "word/Twin.XML".to_string(),
                offset: 900,
                bytes: None,
                is_dir: true,
                decoded: None,
                decode_error: None,
                content_unavailable: false,
            },
        );
        pkg.entries.push(package::Entry {
            name: "word/DirOnly.xml".to_string(),
            offset: 901,
            bytes: None,
            is_dir: true,
            decoded: None,
            decode_error: None,
            content_unavailable: false,
        });
        pkg.rebuild_entry_index();
        assert_entry_queries_match_scan(&mut pkg, &dir_queries, first_twin, "/WORD/DIRONLY.XML");
    }
}

fn assert_entry_queries_match_scan(pkg: &mut Package, queries: &[&str], first_twin: &str, dir_query: &str) {
    for (truncated, identity) in [(false, false), (true, false), (false, true), (true, true)] {
        pkg.entries_truncated = truncated;
        pkg.identity_incomplete = identity;
        for &q in queries {
            assert_eq!(
                entry_resolution_key(entry_by_name(pkg, q)),
                entry_resolution_key(linear_scan_entry_by_name(pkg, q)),
                "entry_by_name mismatch (trunc={truncated}, id={identity}, q={q})"
            );
        }
        assert!(matches!(entry_by_name(pkg, "/WORD/Twin.XML"), Resolution::One(e) if !e.is_dir && e.name == first_twin));
        let complete = !truncated && !identity;
        assert_eq!(matches!(entry_by_name(pkg, dir_query), Resolution::Absent), complete);
        assert_eq!(matches!(entry_by_name(pkg, dir_query), Resolution::Unknown(_)), !complete);
    }
}

fn assert_collapsed_and_part_refs_match_scan() {
    let empty_pkg = package::load(&Doc::minimal().build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(empty_pkg.collapsed_names.is_empty());
    for q in ["word/_rels/document.xml.rels", "/WORD/_RELS/document.xml.rels", "word/document.xml", ""] {
        assert_eq!(package::has_collapsed_name(&empty_pkg, q), linear_scan_has_collapsed(&empty_pkg, q));
        assert!(!package::has_collapsed_name(&empty_pkg, q));
    }

    let ct = common::content_types_xml(&[], &[]);
    let pkg_rels = common::package_rels_xml();
    let doc_ref = common::document_xml(r#"<w:p><w:hyperlink r:id="rMissing"/></w:p>"#);
    let empty_rels = common::rels_xml("");
    let raw = zip_with_stored_entries(
        &[],
        &[
            ("[Content_Types].xml", &ct),
            ("_rels/.rels", &pkg_rels),
            ("word/document.xml", &doc_ref),
            ("WORD/_rels/document.xml.rels", &empty_rels),
            ("WORD/_rels/document.xml.xels", &empty_rels),
            ("word/charts/Chart1.xml", b"<c/>"),
            ("word/charts/Chart1.xmx", b"<c/>"),
        ],
    );
    let raw = common::replace_all(&raw, b"WORD/_rels/document.xml.xels", b"WORD/_rels/document.xml.rels");
    let raw = common::replace_all(&raw, b"word/charts/Chart1.xmx", b"word/charts/Chart1.xml");
    let collapsed_pkg = package::load(&raw, &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(collapsed_pkg.collapsed_names.contains("WORD/_rels/document.xml.rels"));
    assert!(collapsed_pkg.collapsed_names.contains("word/charts/Chart1.xml"));
    assert!(!collapsed_pkg.collapsed_names.contains("word/document.xml"));
    for q in [
        "word/_rels/document.xml.rels",
        "WORD/_RELS/DOCUMENT.XML.RELS",
        "/word/_rels/document.xml.rels",
        "///WORD/_rels/Document.xml.rels",
        "word/charts/chart1.xml",
        "/WORD/CHARTS/CHART1.XML",
        "word/_rels/other.xml.rels",
        "/word/_rels/other.xml.rels",
    ] {
        assert_eq!(package::has_collapsed_name(&collapsed_pkg, q), linear_scan_has_collapsed(&collapsed_pkg, q), "collapsed mismatch for {q}");
    }
    let rels_name = rels_part_name("word/document.xml");
    assert_eq!(
        package::has_collapsed_name(&collapsed_pkg, &rels_name),
        collapsed_pkg.collapsed_names.iter().any(|n| n.eq_ignore_ascii_case(&rels_name))
    );
    assert!(package::has_collapsed_name(&collapsed_pkg, &rels_name));
    let xml_collapsed = check_xml(&collapsed_pkg, &mut Acc::with_limits(Limits::default()));
    let mut refs_acc = Acc::with_limits(Limits::default());
    assert!(check_part_refs(&collapsed_pkg, &xml_collapsed, &mut refs_acc).skipped);
    assert!(!refs_acc.finish().findings.iter().any(|f| f.rule == "REL-REF-MISSING"));

    // Site 3: check_part_refs rels-presence test on empty-reference parts with case-variant .rels.
    let doc_empty = common::document_xml("<w:p/>");
    for with_rels in [false, true] {
        let mut files: Vec<(&str, &[u8])> = vec![("[Content_Types].xml", &ct), ("_rels/.rels", &pkg_rels), ("word/document.xml", &doc_empty)];
        if with_rels {
            files.push(("WORD/_RELS/document.xml.rels", &empty_rels));
        }
        let pkg_site3 = package::load(&zip_with_stored_entries(&[], &files), &mut Acc::with_limits(Limits::default())).unwrap();
        let want = rels_part_name("word/document.xml");
        assert_eq!(package::rels_part(&pkg_site3, &want).is_some(), pkg_site3.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case(&want)));
        assert_eq!(package::rels_part(&pkg_site3, &want).is_some(), with_rels);
        let xml_site3 = check_xml(&pkg_site3, &mut Acc::with_limits(Limits::default()));
        let completion = check_part_refs(&pkg_site3, &xml_site3, &mut Acc::with_limits(Limits::default()));
        assert_eq!(completion.active, with_rels);
    }
}

fn assert_rels_and_owner_rel_part_match_scan() {
    let ct = common::content_types_xml(
        &[],
        &[
            ("/word/Styles_Upper.xml", CT_STYLES),
            ("/word/Styles_Lower.xml", CT_STYLES),
            ("/word/fn_a.xml", common::CT_FOOTNOTES),
            ("/word/fn_b.xml", common::CT_FOOTNOTES),
            ("/word/header_upper_only.xml", common::CT_HEADER),
            ("/word/num_lower_only.xml", common::CT_NUMBERING),
        ],
    );
    let pkg_rels = common::package_rels_xml();
    let doc = common::document_xml("<w:p/>");
    let upper_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{CR6_REL_NS}/styles" Target="styles_upper.xml"/>
           <Relationship Id="rF1" Type="{CR6_REL_NS}/footnotes" Target="fn_a.xml"/>
           <Relationship Id="rF2" Type="{CR6_REL_NS}/footnotes" Target="fn_b.xml"/>
           <Relationship Id="rC" Type="{CR6_REL_NS}/comments" Target="missing_comments.xml"/>
           <Relationship Id="rH" Type="{CR6_REL_NS}/header" Target="header_upper_only.xml"/>"#
    ));
    let lower_rels = common::rels_xml(&format!(
        r#"<Relationship Id="rS" Type="{CR6_REL_NS}/styles" Target="styles_lower.xml"/>
           <Relationship Id="rN" Type="{CR6_REL_NS}/numbering" Target="num_lower_only.xml"/>"#
    ));
    let styles_xml = format!(r#"<w:styles {NS}/>"#).into_bytes();
    let fn_xml = format!(r#"<w:footnotes {NS}/>"#).into_bytes();
    let hdr_xml = format!(r#"<w:hdr {NS}/>"#).into_bytes();
    let num_xml = format!(r#"<w:numbering {NS}/>"#).into_bytes();

    for upper_first in [false, true] {
        let rels_pair: [(&str, &[u8]); 2] = if upper_first {
            [("WORD/_rels/document.xml.rels", &upper_rels), ("word/_rels/document.xml.rels", &lower_rels)]
        } else {
            [("word/_rels/document.xml.rels", &lower_rels), ("WORD/_rels/document.xml.rels", &upper_rels)]
        };
        let raw = zip_with_stored_entries(
            &[],
            &[
                ("[Content_Types].xml", &ct),
                ("_rels/.rels", &pkg_rels),
                ("word/document.xml", &doc),
                rels_pair[0],
                rels_pair[1],
                ("word/Styles_Upper.xml", &styles_xml),
                ("word/styles_upper.xml", &styles_xml),
                ("word/Styles_Lower.xml", &styles_xml),
                ("word/styles_lower.xml", &styles_xml),
                ("word/fn_a.xml", &fn_xml),
                ("word/fn_b.xml", &fn_xml),
                ("word/header_upper_only.xml", &hdr_xml),
                ("word/num_lower_only.xml", &num_xml),
                ("word/no_rels.xml", &hdr_xml),
            ],
        );
        let mut pkg = package::load(&raw, &mut Acc::with_limits(Limits::default())).unwrap();
        assert_eq!(pkg.rels.iter().filter(|r| r.name.eq_ignore_ascii_case("word/_rels/document.xml.rels")).count(), 2);
        let expected_first_rels = if upper_first { "WORD/_rels/document.xml.rels" } else { "word/_rels/document.xml.rels" };
        for q in [
            "word/_rels/document.xml.rels",
            "WORD/_RELS/DOCUMENT.XML.RELS",
            "word/_rels/Document.xml.rels",
            "/word/_rels/document.xml.rels",
            "word/_rels/no_rels.xml.rels",
        ] {
            assert_eq!(
                rels_part_key(package::rels_part(&pkg, q)),
                rels_part_key(pkg.rels.iter().find(|r| r.name.eq_ignore_ascii_case(q))),
                "rels_part mismatch (upper_first={upper_first}, q={q})"
            );
        }
        assert_eq!(package::rels_part(&pkg, "WORD/_RELS/DOCUMENT.XML.RELS").map(|r| r.name.as_str()), Some(expected_first_rels));
        assert_owner_rel_part_states_match_scan(&mut pkg, upper_first);
    }
}

fn assert_owner_rel_part_states_match_scan(pkg: &mut Package, upper_first: bool) {
    for (truncated, identity) in [(false, false), (true, false), (false, true), (true, true)] {
        pkg.entries_truncated = truncated;
        pkg.identity_incomplete = identity;
        for owner in ["word/document.xml", "/WORD/document.xml", "word/no_rels.xml", "/WORD/no_rels.xml"] {
            for kind in ["styles", "numbering", "header", "footnotes", "comments", "endnotes"] {
                assert_eq!(
                    entry_resolution_key(owner_rel_part(pkg, owner, kind)),
                    entry_resolution_key(linear_scan_owner_rel_part(pkg, owner, kind)),
                    "owner_rel_part mismatch (upper_first={upper_first}, trunc={truncated}, id={identity}, owner={owner}, kind={kind})"
                );
            }
        }
    }
    pkg.entries_truncated = false;
    pkg.identity_incomplete = false;
    let expected_styles = if upper_first { "word/Styles_Upper.xml" } else { "word/Styles_Lower.xml" };
    assert!(matches!(owner_rel_part(pkg, "/WORD/document.xml", "styles"), Resolution::One(e) if e.name == expected_styles));
    if upper_first {
        assert!(matches!(owner_rel_part(pkg, "word/document.xml", "header"), Resolution::One(e) if e.name == "word/header_upper_only.xml"));
        assert!(matches!(owner_rel_part(pkg, "word/document.xml", "numbering"), Resolution::Absent));
        assert!(matches!(owner_rel_part(pkg, "word/document.xml", "footnotes"), Resolution::Ambiguous(_)));
    } else {
        assert!(matches!(owner_rel_part(pkg, "word/document.xml", "numbering"), Resolution::One(e) if e.name == "word/num_lower_only.xml"));
        assert!(matches!(owner_rel_part(pkg, "word/document.xml", "header"), Resolution::Absent));
    }
}

fn assert_owner_rel_part_dtd_external_matches_scan() {
    let ct = common::content_types_xml(&[], &[("/word/styles.xml", CT_STYLES)]);
    let pkg_rels = common::package_rels_xml();
    let doc = common::document_xml("<w:p/>");
    let dtd_rels = cr6_rels(
        r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#,
        "",
        &format!(r#"<Relationship Id="rS" Type="{CR6_REL_NS}/styles" Target="styles.xml"/>"#),
    );
    let styles_xml = format!(r#"<w:styles {NS}/>"#).into_bytes();
    let raw = zip_with_stored_entries(
        &[],
        &[
            ("[Content_Types].xml", &ct),
            ("_rels/.rels", &pkg_rels),
            ("word/document.xml", &doc),
            ("WORD/_rels/document.xml.rels", &dtd_rels),
            ("word/styles.xml", &styles_xml),
        ],
    );
    let pkg_dtd = package::load(&raw, &mut Acc::with_limits(Limits::default())).unwrap();
    let dtd_rel = &package::rels_part(&pkg_dtd, "word/_rels/document.xml.rels").unwrap().rels[0];
    assert!(!dtd_rel.external && dtd_rel.dtd_defaulted_external && dtd_rel.is_effective_external());
    assert_eq!(
        entry_resolution_key(owner_rel_part(&pkg_dtd, "word/document.xml", "styles")),
        entry_resolution_key(linear_scan_owner_rel_part(&pkg_dtd, "word/document.xml", "styles"))
    );
    assert!(
        !matches!(owner_rel_part(&pkg_dtd, "word/document.xml", "styles"), Resolution::One(_)),
        "DTD-defaulted external relationship must be ignored by owner_rel_part"
    );
}

/// PR #8303 finding 11: pin result equivalence between the restored indexed lookups
/// (`entry_by_name`, `has_collapsed_name`, `rels_part`, `owner_rel_part`, and `check_part_refs`'s
/// collapsed/rels predicates) and their inline linear-scan forms across boundary cases.
#[test]
fn indexed_lookups_match_linear_scans_on_boundary_cases() {
    assert_entry_by_name_matches_scan();
    assert_collapsed_and_part_refs_match_scan();
    assert_rels_and_owner_rel_part_match_scan();
    assert_owner_rel_part_dtd_external_matches_scan();
}
