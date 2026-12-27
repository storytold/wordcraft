//! Slice S0 behaviour-pin tests on unmodified `main`.
//!
//! Every test here pins current observable validator behaviour (exact verdicts, findings,
//! grades, coverage notes, `checks_run`, and internal decision truth tables) without
//! altering production behaviour or making any package-authority / closure claim.

use crate::grades::Acc;
use crate::ownership::OwnerContext;
use crate::package::{self, Package};
use crate::resolution::Resolution;
use crate::resolution_tests::common;
use crate::{
    Evidence, Limits, NS_DS, NS_W, Report, Severity, Verdict, check_custom_xml, check_doctypes, check_xml, discovery_incomplete,
    discovery_unavailable, has_unique_rels_owner, ownership_discovery_complete, validate_bytes, validate_bytes_limited,
};

fn load_pkg(bytes: &[u8], limits: Limits) -> Option<Package> {
    let mut acc = Acc::with_limits(limits);
    package::load(bytes, &mut acc)
}

fn rels_with_doctype(inner: &str) -> Vec<u8> {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE Relationships [<!ENTITY x "y">]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{inner}</Relationships>"#
    )
    .into_bytes()
}

fn header_xml(body: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr xmlns:w="{NS_W}">{body}</w:hdr>"#).into_bytes()
}

fn header_xml_with_doctype() -> Vec<u8> {
    format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><!DOCTYPE hdr [<!ENTITY x "y">]><w:hdr xmlns:w="{NS_W}"><w:p/></w:hdr>"#)
        .into_bytes()
}

fn doctype_finding_for<'a>(report: &'a Report, part: &str) -> Option<&'a crate::Finding> {
    report.findings.iter().find(|f| f.rule == "XML-DOCTYPE" && f.part.as_deref() == Some(part))
}

fn build_unique_owner_fixture(collapsed_twin: bool, case_twin_present: bool) -> Vec<u8> {
    let mut d = common::Doc::minimal();
    d.add_linked("word/header1.xml", common::CT_HEADER, header_xml("<w:p/>"));
    d.set("word/_rels/header1.xml.rels", rels_with_doctype(""));
    if case_twin_present {
        d.add_with_override("word/HEADER1.xml", common::CT_HEADER, header_xml("<w:p/>"));
    }
    if collapsed_twin {
        d.set("word/xeader1.xml", header_xml("<w:p/>"));
        common::replace_all(&d.build(), b"word/xeader1.xml", b"word/header1.xml")
    } else {
        d.build()
    }
}

/// A7 / m1 truth table: `has_unique_rels_owner` and end-to-end `XML-DOCTYPE` grading across
/// all five causes (entries truncated, identity incomplete, directory truncated, collapsed
/// duplicate twin, and case-colliding twin). Dropping either twin check fails this test.
#[test]
fn s0_a7_has_unique_rels_owner_truth_table() {
    for collapsed_twin in [false, true] {
        for case_twin_present in [false, true] {
            let bytes = build_unique_owner_fixture(collapsed_twin, case_twin_present);
            for entries_truncated in [false, true] {
                for identity_incomplete in [false, true] {
                    for directory_truncated in [false, true] {
                        let pkg = load_pkg(&bytes, Limits::default());
                        assert!(pkg.is_some(), "fixture must load");
                        let Some(mut pkg) = pkg else { return };
                        assert_eq!(package::has_collapsed_name(&pkg, "word/header1.xml"), collapsed_twin);
                        assert_eq!(package::has_unique_entry(&pkg, "word/header1.xml"), !case_twin_present);
                        pkg.entries_truncated = entries_truncated;
                        pkg.identity_incomplete = identity_incomplete;
                        pkg.directory_truncated = directory_truncated;

                        let expected_unique =
                            !(entries_truncated || identity_incomplete || directory_truncated || collapsed_twin || case_twin_present);
                        assert_eq!(
                            has_unique_rels_owner(&pkg, "word/header1.xml"),
                            expected_unique,
                            "collapsed={collapsed_twin} case_twin={case_twin_present} entries={entries_truncated} id={identity_incomplete} dir={directory_truncated}"
                        );

                        let mut acc = Acc::with_limits(Limits::default());
                        check_doctypes(&pkg, &mut acc);
                        let report = acc.finish();
                        let finding = doctype_finding_for(&report, "word/_rels/header1.xml.rels");
                        assert!(finding.is_some(), "missing XML-DOCTYPE finding: {report:?}");
                        let Some(finding) = finding else { return };
                        let expected_severity = if expected_unique { Severity::Error } else { Severity::Warning };
                        assert_eq!(
                            (finding.severity, finding.evidence),
                            (expected_severity, Evidence::ByConstruction),
                            "collapsed={collapsed_twin} case_twin={case_twin_present} entries={entries_truncated} id={identity_incomplete} dir={directory_truncated}"
                        );
                    }
                }
            }
        }
    }
}

/// A7 / m1 truth table: `discovery_incomplete` deliberately ignores `directory_truncated`
/// alone, while responding to `entries_truncated`, `identity_incomplete`, and incomplete or
/// malformed `.rels` inventories on `_rels/.rels` or reachable owners (never on orphans).
#[test]
fn s0_a7_discovery_incomplete_ignores_directory_truncated_truth_table() {
    let mut d = common::Doc::minimal();
    d.add_linked("word/header1.xml", common::CT_HEADER, header_xml("<w:p/>"));
    d.set("word/_rels/header1.xml.rels", common::rels_xml(""));
    d.add_with_override("word/orphan_hdr.xml", common::CT_HEADER, header_xml_with_doctype());
    d.set("word/_rels/orphan_hdr.xml.rels", common::rels_xml(""));
    let base_bytes = d.build();

    // Flag truth table: directory_truncated alone keeps discovery_incomplete == false.
    for entries_truncated in [false, true] {
        for identity_incomplete in [false, true] {
            for directory_truncated in [false, true] {
                let pkg = load_pkg(&base_bytes, Limits::default());
                assert!(pkg.is_some());
                let Some(mut pkg) = pkg else { return };
                pkg.entries_truncated = entries_truncated;
                pkg.identity_incomplete = identity_incomplete;
                pkg.directory_truncated = directory_truncated;
                assert_eq!(
                    discovery_incomplete(&pkg),
                    entries_truncated || identity_incomplete,
                    "entries={entries_truncated} id={identity_incomplete} dir={directory_truncated}"
                );
            }
        }
    }

    // Inventory completeness truth table: root and reachable owner `.rels` trigger
    // discovery_incomplete; an unreached orphan `.rels` does not.
    for (rels_name, expected) in [("_rels/.rels", true), ("word/_rels/header1.xml.rels", true), ("word/_rels/orphan_hdr.xml.rels", false)] {
        for corrupt_inventory in [false, true] {
            let pkg = load_pkg(&base_bytes, Limits::default());
            assert!(pkg.is_some());
            let Some(mut pkg) = pkg else { return };
            let target = pkg.rels.iter_mut().find(|rp| rp.name.eq_ignore_ascii_case(rels_name));
            assert!(target.is_some(), "missing {rels_name}");
            let Some(rp) = target else { return };
            if corrupt_inventory {
                rp.inventory_complete = false;
            } else {
                rp.incomplete = true;
            }
            assert_eq!(discovery_incomplete(&pkg), expected, "rels={rels_name} corrupt_inventory={corrupt_inventory}");
        }
    }

    // End-to-end real archive: directory_truncated alone leaves the orphan DOCTYPE unestablished
    // (Warning/ByConstruction); truncating one fewer entry flips discovery_incomplete to true
    // and upgrades the orphan DOCTYPE to Error/ByConstruction.
    let mut dir_doc = d;
    dir_doc.set("word/pad.xml", b"<pad/>".to_vec());
    dir_doc.set("word/xad.xml", b"<pad/>".to_vec());
    let dir_bytes = common::replace_all(&dir_doc.build(), b"word/xad.xml", b"word/pad.xml");

    let dir_only_limits = Limits { entries: 9, ..Limits::default() };
    let pkg = load_pkg(&dir_bytes, dir_only_limits);
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(pkg.directory_truncated && !pkg.entries_truncated && !pkg.identity_incomplete);
    assert!(!discovery_incomplete(&pkg));
    let report = validate_bytes_limited(&dir_bytes, dir_only_limits);
    let finding = doctype_finding_for(&report, "word/orphan_hdr.xml");
    assert!(finding.is_some(), "missing orphan XML-DOCTYPE finding: {report:?}");
    let Some(finding) = finding else { return };
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));

    let entry_cut_limits = Limits { entries: 8, ..Limits::default() };
    let pkg_cut = load_pkg(&dir_bytes, entry_cut_limits);
    assert!(pkg_cut.is_some());
    let Some(pkg_cut) = pkg_cut else { return };
    assert!(pkg_cut.entries_truncated);
    assert!(discovery_incomplete(&pkg_cut));
    let report_cut = validate_bytes_limited(&dir_bytes, entry_cut_limits);
    let finding_cut = doctype_finding_for(&report_cut, "word/orphan_hdr.xml");
    assert!(finding_cut.is_some(), "missing orphan XML-DOCTYPE finding under entry cap: {report_cut:?}");
    let Some(finding_cut) = finding_cut else { return };
    assert_eq!((finding_cut.severity, finding_cut.evidence), (Severity::Error, Evidence::ByConstruction));
}

fn custom_xml_fixture(with_main: bool) -> Vec<u8> {
    let props_xml = format!(
        r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{NS_DS}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:unattached"/></ds:schemaRefs></ds:datastoreItem>"#
    );
    let settings_xml = format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"/>"#);
    if with_main {
        let mut d = common::Doc::minimal();
        d.add_linked("word/settings.xml", common::CT_SETTINGS, settings_xml);
        d.add_with_override("customXml/itemProps1.xml", common::CT_CUSTOMXML_PROPS, props_xml);
        d.link_main("customXmlProps", "/customXml/itemProps1.xml");
        d.build()
    } else {
        let mut d = common::Doc::minimal();
        d.remove("_rels/.rels");
        d.remove("word/document.xml");
        d.remove("word/_rels/document.xml.rels");
        d.add_with_override("word/settings.xml", common::CT_SETTINGS, settings_xml);
        d.add_with_override("customXml/itemProps1.xml", common::CT_CUSTOMXML_PROPS, props_xml);
        d.build()
    }
}

/// A7 truth table: `discovery_unavailable`, `ownership_discovery_complete`, and BOTH exact
/// `check_custom_xml` coverage-note wordings (`directory_truncated` vs non-directory loss)
/// in both established-owner and fallback scopes.
#[test]
fn s0_a7_discovery_predicates_and_custom_xml_note_wordings() {
    let base = common::Doc::minimal().build();
    for entries_truncated in [false, true] {
        for identity_incomplete in [false, true] {
            for directory_truncated in [false, true] {
                let pkg = load_pkg(&base, Limits::default());
                assert!(pkg.is_some());
                let Some(mut pkg) = pkg else { return };
                pkg.entries_truncated = entries_truncated;
                pkg.identity_incomplete = identity_incomplete;
                pkg.directory_truncated = directory_truncated;

                let any_loss = entries_truncated || identity_incomplete || directory_truncated;
                assert_eq!(discovery_unavailable(&pkg, Some("word/document.xml")), any_loss);
                assert_eq!(discovery_unavailable(&pkg, None), any_loss);
                assert_eq!(ownership_discovery_complete(&pkg), !any_loss);
            }
        }
    }

    // Owner scope: `custom_xml_owners` contains OwnerId(0) because `customXml/itemProps1.xml` is
    // linked to `word/document.xml`, so `directory_truncated` vs non-directory loss select the two
    // distinct note wordings on `word/_rels/document.xml.rels`.
    let owner_bytes = custom_xml_fixture(true);
    assert_custom_xml_note(
        &owner_bytes,
        OwnerContext::Main("word/document.xml".to_string()),
        true,
        false,
        "word/_rels/document.xml.rels could not be confirmed complete because the archive directory was truncated; custom XML schema references were not checked",
    );
    assert_custom_xml_note(
        &owner_bytes,
        OwnerContext::Main("word/document.xml".to_string()),
        false,
        true,
        "word/_rels/document.xml.rels could not be read; custom XML schema references were not checked",
    );

    // Fallback scope with readable manifest: incomplete discovery leaves fallback ownership unknown,
    // so `check_custom_xml` records the ownership-unestablished note rather than the manifest note.
    let fallback_bytes = custom_xml_fixture(false);
    assert_custom_xml_note(
        &fallback_bytes,
        OwnerContext::Fallback,
        true,
        false,
        "custom XML ownership could not be established; custom XML schema references were not checked",
    );
    assert_custom_xml_note(
        &fallback_bytes,
        OwnerContext::Fallback,
        false,
        true,
        "custom XML ownership could not be established; custom XML schema references were not checked",
    );

    // Fallback scope with unavailable `[Content_Types].xml`: the manifest gate emits the two
    // distinct `[Content_Types].xml` note wordings depending on `directory_truncated`.
    let corrupt_ct_fallback = common::corrupt_entry_data(&fallback_bytes, "[Content_Types].xml");
    assert_custom_xml_note(
        &corrupt_ct_fallback,
        OwnerContext::Fallback,
        true,
        false,
        "[Content_Types].xml could not be confirmed complete because the archive directory was truncated; custom XML schema references were not checked",
    );
    assert_custom_xml_note(
        &corrupt_ct_fallback,
        OwnerContext::Fallback,
        false,
        false,
        "[Content_Types].xml could not be read; custom XML schema references were not checked",
    );

    // Confirm missing-entry lookup ignores `directory_truncated` alone (names-complete predicate).
    let pkg = load_pkg(&base, Limits::default());
    assert!(pkg.is_some());
    let Some(mut pkg) = pkg else { return };
    pkg.directory_truncated = true;
    assert!(matches!(package::canonical_entry(&pkg, "word/missing.xml"), Resolution::Absent));
}

fn assert_custom_xml_note(bytes: &[u8], expected_owner: OwnerContext, dir_cut: bool, entry_cut: bool, expected_note: &str) {
    let pkg = load_pkg(bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(mut pkg) = pkg else { return };
    assert_eq!(crate::ownership::owner_scopes(&pkg), vec![expected_owner]);
    pkg.directory_truncated = dir_cut;
    pkg.entries_truncated = entry_cut;
    let mut acc = Acc::with_limits(Limits::default());
    let xml = check_xml(&pkg, &mut acc);
    check_custom_xml(&pkg, &xml, &mut acc);
    let report = acc.finish();
    assert_eq!(report.verdict, Verdict::Incomplete, "dir={dir_cut} entry={entry_cut}: {report:?}");
    assert!(report.coverage_notes.iter().any(|n| n == expected_note), "expected note {expected_note:?} in {:?}", report.coverage_notes);
    assert!(
        !report.coverage_notes.iter().any(|n| n.ends_with("which is not attached in settings.xml")),
        "unattached schema note must be withheld: {:?}",
        report.coverage_notes
    );
}

// ---------- S0-T2: A14 loading / stage-order behaviour pins ----------

/// A14(a) align before classify: an entry stored as `word/my%20styles.bin` targeted by a styles
/// relationship spelled `my%20styles.bin` (with a non-XML manifest type) is aligned before XML
/// classification, so it is classified as XML, decoded, and checked. Controls: an incomplete
/// archive (`entries_truncated`) skips alignment, and a literal-space target (`my styles.bin`)
/// does not match `word/my%20styles.bin`.
#[test]
fn s0_a14_align_before_classify() {
    let dup_styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="Dup"/><w:style w:type="paragraph" w:styleId="Dup"/></w:styles>"#
    );
    let mut d = common::Doc::minimal();
    d.set("[Content_Types].xml", common::content_types_xml(&[("bin", "application/octet-stream")], &[]));
    d.set("word/my%20styles.bin", dup_styles.as_bytes().to_vec());
    d.link_main("styles", "my%20styles.bin");
    let bytes = d.build();

    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(package::is_xml_part(&pkg, "word/my%20styles.bin"), "aligned styles target must be classified as XML");
    let entry = package::entry_by_name(&pkg, "word/my%20styles.bin");
    assert!(matches!(entry, Resolution::One(e) if e.decoded.is_some()), "classified styles part must be decoded");

    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(
        report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some("word/my%20styles.bin")),
        "expected STYLE-DUP-ID on decoded styles part: {report:?}"
    );
    assert!(!report.findings.iter().any(|f| f.rule == "REL-DANGLING"), "{report:?}");

    // Control 1: incomplete archive (`entries_truncated`) skips target alignment, so the `.bin`
    // entry is not classified as XML and not decoded.
    let mut truncated_doc = d;
    truncated_doc.set("word/trailing.bin", b"pad".to_vec());
    let truncated_bytes = truncated_doc.build();
    let pkg_cut = load_pkg(&truncated_bytes, Limits { entries: 5, ..Limits::default() });
    assert!(pkg_cut.is_some());
    let Some(pkg_cut) = pkg_cut else { return };
    assert!(pkg_cut.entries_truncated);
    assert!(!package::is_xml_part(&pkg_cut, "word/my%20styles.bin"));
    assert!(matches!(package::entry_by_name(&pkg_cut, "word/my%20styles.bin"), Resolution::One(e) if e.decoded.is_none()));

    // Control 2: literal-space target (`my styles.bin`) does not match `word/my%20styles.bin`.
    let mut space_doc = common::Doc::minimal();
    space_doc.set("[Content_Types].xml", common::content_types_xml(&[("bin", "application/octet-stream")], &[]));
    space_doc.set("word/my%20styles.bin", dup_styles.as_bytes().to_vec());
    space_doc.link_main("styles", "my styles.bin");
    let space_bytes = space_doc.build();
    let pkg_space = load_pkg(&space_bytes, Limits::default());
    assert!(pkg_space.is_some());
    let Some(pkg_space) = pkg_space else { return };
    assert!(!package::is_xml_part(&pkg_space, "word/my%20styles.bin"));
    assert!(matches!(package::entry_by_name(&pkg_space, "word/my%20styles.bin"), Resolution::One(e) if e.decoded.is_none()));
    let space_report = validate_bytes(&space_bytes);
    assert!(space_report.findings.iter().any(|f| f.rule == "REL-DANGLING"), "{space_report:?}");
    assert!(!space_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID"), "{space_report:?}");
}

/// A14(b) align before choosing main: when the entry and root `officeDocument` target are both
/// spelled with `%20`, alignment runs before main selection so `pkg.main` resolves and no
/// `PKG-NO-MAIN` finding is emitted. Control: a literal-space target triggers `PKG-NO-MAIN`.
#[test]
fn s0_a14_align_before_choosing_main() {
    let build_main_doc = |target: &str| {
        let mut d = common::Doc::minimal();
        d.remove("word/document.xml");
        d.remove("word/_rels/document.xml.rels");
        d.set("[Content_Types].xml", common::content_types_xml(&[], &[("/word/my%20doc.xml", common::CT_MAIN)]));
        d.set(
            "_rels/.rels",
            common::rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{target}"/>"#
            )),
        );
        d.set("word/my%20doc.xml", common::document_xml(r#"<w:p><w:r><w:t>Hi</w:t></w:r></w:p>"#));
        d.set("word/_rels/my%20doc.xml.rels", common::rels_xml(""));
        d.build()
    };

    let aligned_bytes = build_main_doc("word/my%20doc.xml");
    let pkg = load_pkg(&aligned_bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert_eq!(pkg.main, Resolution::One("word/my%20doc.xml".to_string()));
    let report = validate_bytes(&aligned_bytes);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!report.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{report:?}");

    let mismatch_bytes = build_main_doc("word/my doc.xml");
    let pkg_bad = load_pkg(&mismatch_bytes, Limits::default());
    assert!(pkg_bad.is_some());
    let Some(pkg_bad) = pkg_bad else { return };
    assert_eq!(pkg_bad.main, Resolution::Absent);
    let report_bad = validate_bytes(&mismatch_bytes);
    assert!(report_bad.findings.iter().any(|f| f.rule == "PKG-NO-MAIN"), "{report_bad:?}");
}

fn raw_crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 0 { crc >> 1 } else { (crc >> 1) ^ 0xedb8_8320 };
        }
    }
    !crc
}

fn raw_zip_disagreement(real: &[(&str, &[u8])], decoy_rename: (&str, &str)) -> Vec<u8> {
    let mut out = Vec::new();
    let mut offsets = Vec::with_capacity(real.len());
    for (name, body) in real {
        offsets.push(out.len() as u32);
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend(20u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(0x21u16.to_le_bytes());
        out.extend(raw_crc32(body).to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(name.as_bytes());
        out.extend(*body);
    }
    let write_cd = |entries: &[(&str, &[u8])], offs: &[u32]| {
        let mut cd = Vec::new();
        for ((name, body), offset) in entries.iter().zip(offs) {
            cd.extend(0x0201_4b50u32.to_le_bytes());
            cd.extend(20u16.to_le_bytes());
            cd.extend(20u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0x21u16.to_le_bytes());
            cd.extend(raw_crc32(body).to_le_bytes());
            cd.extend((body.len() as u32).to_le_bytes());
            cd.extend((body.len() as u32).to_le_bytes());
            cd.extend((name.len() as u16).to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u16.to_le_bytes());
            cd.extend(0u32.to_le_bytes());
            cd.extend(offset.to_le_bytes());
            cd.extend(name.as_bytes());
        }
        cd
    };
    let write_eocd = |count: u16, cd_size: u32, cd_off: u32, comment_len: u16| {
        let mut rec = Vec::new();
        rec.extend(0x0605_4b50u32.to_le_bytes());
        rec.extend(0u16.to_le_bytes());
        rec.extend(0u16.to_le_bytes());
        rec.extend(count.to_le_bytes());
        rec.extend(count.to_le_bytes());
        rec.extend(cd_size.to_le_bytes());
        rec.extend(cd_off.to_le_bytes());
        rec.extend(comment_len.to_le_bytes());
        rec
    };
    let decoy: Vec<(&str, &[u8])> = real.iter().map(|&(n, b)| (if n == decoy_rename.0 { decoy_rename.1 } else { n }, b)).collect();
    let decoy_off = out.len() as u32;
    let decoy_cd = write_cd(&decoy, &offsets);
    let real_cd = write_cd(real, &offsets);
    out.extend(&decoy_cd);
    out.extend(write_eocd(decoy.len() as u16, decoy_cd.len() as u32, decoy_off, (real_cd.len() + 23) as u16));
    let real_off = out.len() as u32;
    out.extend(&real_cd);
    out.extend(write_eocd(real.len() as u16, real_cd.len() as u32, real_off, 0));
    out.push(b'X');
    out
}

/// A14(c) stop before inspecting bodies: when the central directory disagrees with the ZIP reader,
/// `package::load` stops and returns `None` before any body-level finding (DOCTYPE, malformed XML)
/// can be emitted, preserving the exact loader coverage-note order.
#[test]
fn s0_a14_stop_before_inspecting_bodies_on_directory_disagreement() {
    let ct = common::content_types_xml(&[], &[]);
    let pkg_rels = common::package_rels_xml();
    let bad_doc = format!(r#"<?xml version="1.0"?><!DOCTYPE document [<!ENTITY x "y">]><w:document xmlns:w="{NS_W}"><w:body><broken"#).into_bytes();
    let empty_rels = common::rels_xml("");
    let pad = b"<pad/>".to_vec();

    // Control without disagreement: both XML-DOCTYPE and XML-MALFORMED fire.
    let mut ctrl = common::Doc::minimal();
    ctrl.set("word/document.xml", bad_doc.clone());
    let ctrl_report = validate_bytes(&ctrl.build());
    assert_eq!(ctrl_report.verdict, Verdict::Fail, "{ctrl_report:?}");
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "{ctrl_report:?}");
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{ctrl_report:?}");

    // Disagreement archive: reader sees `word/pad.xml`, nested directory renames it to `word/zad.xml`.
    let disputed = raw_zip_disagreement(
        &[
            ("[Content_Types].xml", ct.as_slice()),
            ("_rels/.rels", pkg_rels.as_slice()),
            ("word/document.xml", bad_doc.as_slice()),
            ("word/_rels/document.xml.rels", empty_rels.as_slice()),
            ("word/pad.xml", pad.as_slice()),
        ],
        ("word/pad.xml", "word/zad.xml"),
    );
    assert!(load_pkg(&disputed, Limits::default()).is_none(), "disagreement must return None from package::load");
    let report = validate_bytes(&disputed);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.findings.is_empty(), "no body findings may appear on directory disagreement: {report:?}");
    assert_eq!(
        report.coverage_notes,
        vec![
            "the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped",
            "the selected entry bodies were not checked because their directory identities could not be established",
        ]
    );

    // Prepended-stub unparseable directory also stops before inspecting bodies, with exact note order.
    let mut stubbed = vec![b'X'; 64];
    stubbed.extend_from_slice(&ctrl.build());
    assert!(load_pkg(&stubbed, Limits::default()).is_none());
    let stub_report = validate_bytes(&stubbed);
    assert_eq!(stub_report.verdict, Verdict::Incomplete, "{stub_report:?}");
    assert!(stub_report.findings.is_empty(), "{stub_report:?}");
    assert_eq!(
        stub_report.coverage_notes,
        vec![
            "the zip central directory could not be parsed; duplicate entry names were not checked",
            "the selected entry bodies were not checked because their directory identities could not be established",
        ]
    );
}
