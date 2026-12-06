//! Resolution controls exercise discovery states independently of report gates.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
#[allow(dead_code, clippy::duplicate_mod)]
#[path = "../tests/common/mod.rs"]
pub(super) mod common;
use common::{CT_STYLES, Doc, NS};

#[test]
fn empty_incomplete_discovery_is_unknown() {
    let mut pkg = SealedPackage::open_and_seal(&Doc::minimal().build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(pkg.owner_rel_part_legacy("word/document.xml", "styles"), Resolution::Absent));
    pkg.test_set_entries_truncated(true);
    assert!(matches!(pkg.owner_rel_part_legacy("word/document.xml", "styles"), Resolution::Unknown(_)));
    assert!(matches!(pkg.find_by_type_legacy(CT_STYLES), Resolution::Unknown(_)));
    pkg.test_set_entries_truncated(false);
    pkg.test_set_identity_incomplete(true);
    assert!(matches!(pkg.owner_rel_part_legacy("word/document.xml", "styles"), Resolution::Unknown(_)));
    assert!(matches!(pkg.find_by_type_legacy(CT_STYLES), Resolution::Unknown(_)));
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
        let pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
        assert!(matches!(pkg.find_by_type_legacy(CT_STYLES), Resolution::Ambiguous(_)));
    }
}

#[test]
fn unreadable_root_discovery_never_establishes_absence() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", vec![0xff]);
    let pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    assert!(matches!(pkg.main_name(), Resolution::Unknown(_)));
    assert!(matches!(pkg.test_entry_point_profile(), Resolution::Unknown(_)));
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
            let mut pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
            pkg.test_set_entries_truncated(truncated);
            pkg.test_set_identity_incomplete(identity);
            assert!(matches!(pkg.test_canonical_entry("/WORD/header.xml"), Resolution::One(n) if n == "word/Header.XML"));
            assert!(matches!(pkg.part_ref_by_name_legacy("/WORD/header.xml"), Resolution::One(p) if pkg.part_name(p) == "word/Header.XML"));
            assert!(matches!(pkg.test_content_unavailable("word/Header.XML"), Resolution::One(false)));
            let missing = pkg.test_canonical_entry("word/missing.xml");
            let unavailable = pkg.test_content_unavailable("word/missing.xml");
            if truncated || identity {
                assert!(matches!(missing, Resolution::Unknown(_)));
                assert!(matches!(unavailable, Resolution::Unknown(_)));
            } else {
                assert!(matches!(missing, Resolution::Absent));
                assert!(matches!(unavailable, Resolution::Absent));
            }
            // Positive role classification survives a truncated prefix.
            let mut acc = Acc::with_limits(Limits::default());
            {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let ct = ctx.content_types(scope).ok().unwrap();
                assert_eq!(story_roles(&ctx, ct).get("word/header.xml"), Some(&scan::PartRole::Story));
                let xml = check_xml(&mut ctx, scope).ok().unwrap();
                let _ = check_rels(&mut ctx, scope, &xml);
            }
            assert!(!acc.finish().findings.iter().any(|f| f.rule == "REL-DANGLING"));
            pkg.test_remove_entry("word/Header.XML");
            let mut acc = Acc::with_limits(Limits::default());
            {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let xml = check_xml(&mut ctx, scope).ok().unwrap();
                let _ = check_rels(&mut ctx, scope, &xml);
            }
            assert_eq!(acc.finish().findings.iter().any(|f| f.rule == "REL-DANGLING"), !truncated && !identity);
        }
    }
}

/// R18/32: the retained whole-source gates are conservative and necessary independently.
#[test]
fn round18_discovery_loss_polarity() {
    for (truncated, identity) in [(false, false), (true, false), (false, true)] {
        let mut pkg = SealedPackage::open_and_seal(&Doc::minimal().build(), &mut Acc::with_limits(Limits::default())).unwrap();
        pkg.test_set_entries_truncated(truncated);
        pkg.test_set_identity_incomplete(identity);
        assert_eq!(pkg.discovery_unavailable(None), truncated || identity);
        assert_eq!(pkg.discovery_unavailable(Some("word/document.xml")), truncated || identity);
        assert_eq!(pkg.ownership_discovery_complete(), !truncated && !identity);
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
            let mut pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
            match state {
                "unavailable" => {
                    pkg.test_mark_content_types_unavailable();
                }
                "absent" | "unknown" => {
                    pkg.test_remove_content_types(state == "unknown");
                }
                _ => {}
            }
            let unavailable = pkg.test_content_unavailable("[Content_Types].xml");
            match state {
                "readable" => assert!(matches!(unavailable, Resolution::One(false))),
                "unavailable" => assert!(matches!(unavailable, Resolution::One(true))),
                "absent" => assert!(matches!(unavailable, Resolution::Absent)),
                _ => assert!(matches!(unavailable, Resolution::Unknown(_))),
            }
            let skip = matches!(state, "unavailable" | "unknown");
            assert_eq!(pkg.discovery_unavailable(None), skip, "2756/{state}");
            assert_eq!(pkg.ownership_discovery_complete(), !skip, "2780/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            let xml = {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let _ = check_content_types(&mut ctx, scope);
                assert_eq!(ctx.limits().facts, Limits::default().facts);
                check_xml(&mut ctx, scope).ok().unwrap()
            };
            assert_eq!(acc.checks.contains(&"CT-UNDECLARED"), state == "readable", "905/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let _ = check_typed_image_refs(&mut ctx, scope, &xml.references());
            }
            assert_eq!(acc.findings.iter().any(|f| f.rule == "REL-TYPED"), !skip, "2034/{state}");
            let mut acc = Acc::with_limits(Limits::default());
            {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let _ = check_typed_targets(&mut ctx, scope);
            }
            assert_eq!(acc.findings.iter().any(|f| f.rule == "REL-TYPED"), !skip, "2097/{state}");
            // Site 3650's manifest-driven note belongs to the explicit no-owner fallback.
            pkg.test_set_main(Resolution::Absent);
            pkg.test_set_glossary(Resolution::Absent);
            let mut acc = Acc::with_limits(Limits::default());
            let xml = {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                check_xml(&mut ctx, scope).ok().unwrap()
            };
            let mut acc = Acc::with_limits(Limits::default());
            {
                let mut ctx = pkg.context(&mut acc);
                let scope = ctx.transitional_scope().ok().unwrap();
                let _ = check_custom_xml(&mut ctx, scope, &xml);
            }
            assert!(!acc.findings.iter().any(|f| f.rule == "CUSTOMXML-SCHEMA"), "3650/{state}");
            assert_eq!(
                acc.coverage.iter().any(|n| n.contains("custom XML schema references were not checked")),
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
            let pkg = SealedPackage::open_and_seal(&d.build(), &mut acc).unwrap();
            let examined = d.entries.iter().take(cap).any(|(name, _)| name == "word/header.xml");
            assert_eq!(matches!(pkg.test_canonical_entry("word/header.xml"), Resolution::One(_)), examined);
            if !examined {
                assert!(matches!(pkg.test_canonical_entry("word/header.xml"), Resolution::Unknown(_)));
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
        let mut pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
        if state != "found" {
            pkg.test_remove_entry("word/Mixed.XML");
        }
        pkg.test_set_entries_truncated(state == "unknown");
        let mut acc = Acc::with_limits(Limits::default());
        let xml = {
            let mut ctx = pkg.context(&mut acc);
            let scope = ctx.transitional_scope().ok().unwrap();
            check_xml(&mut ctx, scope).ok().unwrap()
        };
        let mut acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = pkg.context(&mut acc);
            let scope = ctx.transitional_scope().ok().unwrap();
            let _ = check_typed_content(&mut ctx, scope, &xml);
        }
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
    let pkg = SealedPackage::open_and_seal(&d.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    let mut scan_acc = Acc::with_limits(Limits::default());
    let xml = {
        let mut ctx = pkg.context(&mut scan_acc);
        let scope = ctx.transitional_scope().ok().unwrap();
        check_xml(&mut ctx, scope).ok().unwrap()
    };

    let mut acc = Acc::with_limits(Limits::default());
    acc.set_unknown_unreadable();
    {
        let mut ctx = pkg.context(&mut acc);
        let scope = ctx.transitional_scope().ok().unwrap();
        let _ = check_typed_targets(&mut ctx, scope);
        let image_refs: Vec<(String, Vec<RefFact>)> = xml.parts.values().map(|p| (p.name.clone(), p.references.prefix().to_vec())).collect();
        let _ = check_typed_image_refs(&mut ctx, scope, &image_refs);
    }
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
    let _ = SealedPackage::open_and_seal(&raw, &mut acc);
    let report = acc.finish();
    assert!(report.coverage_notes.iter().any(|n| n.contains("could not be decompressed")), "expected bad entry decompression note: {report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("total limit")), "expected total budget enforcement after partial read: {report:?}");
}

/// H2: every dispatch boundary (`run_opc_check`, `run_pre_xml_check`, `run_xml_check`,
/// `run_dynamic_xml_scan`) and direct check callback must reject a foreign scope witness before
/// executing callback logic, recording an explanation and leaving `Verdict::Incomplete`.
#[test]
fn foreign_witness_fails_closed_at_every_dispatch_boundary() {
    let mut d_a = Doc::minimal();
    d_a.set("word/media/pic.png", b"not-png".to_vec());
    let mut d_b = Doc::minimal();
    d_b.set("word/media/pic.png", b"not-png".to_vec());
    // Include a dangling rel in pkg_b so any unguarded `check_rels` execution would emit REL-DANGLING.
    d_b.set_doc_rels(
        r#"<Relationship Id="rMissing" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="missing.png"/>"#,
    );

    let pkg_a = SealedPackage::open_and_seal(&d_a.build(), &mut Acc::with_limits(Limits::default())).unwrap();
    let pkg_b = SealedPackage::open_and_seal(&d_b.build(), &mut Acc::with_limits(Limits::default())).unwrap();

    let mut acc_a = Acc::with_limits(Limits::default());
    let (opc_a, trans_a) = {
        let mut ctx_a = pkg_a.context(&mut acc_a);
        (ctx_a.opc_scope().ok().unwrap(), ctx_a.transitional_scope().ok().unwrap())
    };
    let xml_b = {
        let mut acc_xml = Acc::with_limits(Limits::default());
        let mut ctx_xml = pkg_b.context(&mut acc_xml);
        let scope_b = ctx_xml.transitional_scope().ok().unwrap();
        check_xml(&mut ctx_xml, scope_b).ok().unwrap()
    };

    fn assert_rejected(label: &str, pkg: &SealedPackage, invoke: impl FnOnce(&mut CheckCtx<'_, '_>) -> bool) {
        let mut acc = Acc::with_limits(Limits::default());
        {
            let mut ctx = pkg.context(&mut acc);
            assert!(invoke(&mut ctx), "{label}: expected Err(Withheld)");
        }
        let report = acc.finish();
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: expected Incomplete, got {report:?}");
        assert!(report.findings.is_empty(), "{label}: foreign witness must emit no findings: {report:?}");
        assert!(report.checks_run.is_empty(), "{label}: foreign witness must not register checks: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n.contains("different package or validation context")),
            "{label}: expected mismatched-scope note: {:?}",
            report.coverage_notes
        );
    }

    assert_rejected("run_opc_check", &pkg_b, |ctx| run_opc_check(&PreXmlCheckEntry::DynamicOpcCtx(check_doctypes), ctx, opc_a).is_err());
    assert_rejected("run_pre_xml_check/DynamicCtx", &pkg_b, |ctx| {
        run_pre_xml_check(&PreXmlCheckEntry::DynamicCtx(check_content_types), ctx, trans_a).is_err()
    });
    assert_rejected("run_pre_xml_check/CompleteArchiveAudit", &pkg_b, |ctx| {
        run_pre_xml_check(&PreXmlCheckEntry::CompleteArchiveAudit, ctx, trans_a).is_err()
    });
    assert_rejected("run_dynamic_xml_scan", &pkg_b, |ctx| run_dynamic_xml_scan(check_xml, ctx, trans_a).is_err());
    assert_rejected("run_xml_check/PureIr", &pkg_b, |ctx| run_xml_check(&XmlCheckEntry::PureIr(check_story_counts), ctx, trans_a, &xml_b).is_err());
    assert_rejected("run_xml_check/check_rels", &pkg_b, |ctx| {
        run_xml_check(&XmlCheckEntry::DynamicXmlCtx(check_rels), ctx, trans_a, &xml_b).is_err()
    });
    assert_rejected("run_xml_check/check_media", &pkg_b, |ctx| {
        run_xml_check(&XmlCheckEntry::DynamicXmlCtx(check_media), ctx, trans_a, &xml_b).is_err()
    });
    // Direct check invocations outside the runner must also fail closed without leaving Pass.
    assert_rejected("direct/check_media", &pkg_b, |ctx| check_media(ctx, trans_a, &xml_b).is_err());
    assert_rejected("direct/check_rels", &pkg_b, |ctx| check_rels(ctx, trans_a, &xml_b).is_err());
    assert_rejected("direct/check_doctypes", &pkg_b, |ctx| check_doctypes(ctx, opc_a).is_err());
}
