//! Slice S0 behaviour-pin tests on unmodified `main`.
//!
//! Every test here pins current observable validator behaviour (exact verdicts, findings,
//! grades, coverage notes, `checks_run`, and internal decision truth tables) without
//! altering production behaviour or making any package-authority / closure claim.

use crate::grades::Acc;
use crate::observed::Completeness;
use crate::ownership::{OwnerContext, OwnerId, PartGraph, PartId, owner_scopes};
use crate::package::{self, Package};
use crate::resolution::Resolution;
use crate::resolution_tests::common;
use crate::{
    AlternateAssessment, Evidence, Limits, NS_DS, NS_MC, NS_R, NS_W, Report, Severity, Verdict, check_commentex, check_core_properties,
    check_custom_xml, check_doctypes, check_note_pr, check_numbering, check_owned_ids, check_story, check_style_refs, check_vocabulary, check_xml,
    decode_alternate_image, discovery_incomplete, discovery_unavailable, find_by_type, find_core_properties, has_unique_rels_owner, is_main_typed,
    owner_rel_part, owner_rel_selection, ownership_discovery_complete, part_reached, report_unreferenced_comments, supporting_part, validate_bytes,
    validate_bytes_limited, xml_source_complete,
};
use craft_image_codecs::{self as codecs, Format};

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

/// A14(c) stop before inspecting bodies or parsing relationships: when the central directory
/// disagrees with the ZIP reader or cannot be parsed, `package::load` stops and returns `None`
/// before `load_rels` or any body-level finding (DOCTYPE, malformed XML) can emit, preserving
/// the exact loader coverage-note order.
#[test]
fn s0_a14_stop_before_inspecting_bodies_on_directory_disagreement() {
    let ct = common::content_types_xml(&[], &[]);
    let pkg_rels = common::package_rels_xml();
    let bad_doc = format!(r#"<?xml version="1.0"?><!DOCTYPE document [<!ENTITY x "y">]><w:document xmlns:w="{NS_W}"><w:body><broken"#).into_bytes();
    let empty_rels = common::rels_xml("");
    let unreadable_rels = vec![0xffu8];
    let pad = b"<pad/>".to_vec();

    // Document control without disagreement: both XML-DOCTYPE and XML-MALFORMED fire.
    let mut ctrl = common::Doc::minimal();
    ctrl.set("word/document.xml", bad_doc.clone());
    let ctrl_report = validate_bytes(&ctrl.build());
    assert_eq!(ctrl_report.verdict, Verdict::Fail, "{ctrl_report:?}");
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "XML-DOCTYPE"), "{ctrl_report:?}");
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "XML-MALFORMED"), "{ctrl_report:?}");

    // Sidecar control without disagreement: `load_rels` emits the unreadable-sidecar note.
    let mut rels_ctrl = common::Doc::minimal();
    rels_ctrl.set("word/document.xml", bad_doc.clone());
    rels_ctrl.set("word/_rels/document.xml.rels", unreadable_rels.clone());
    let rels_ctrl_report = validate_bytes(&rels_ctrl.build());
    assert!(
        rels_ctrl_report
            .coverage_notes
            .iter()
            .any(|n| n == "word/_rels/document.xml.rels declarations could not be read; dependent absence checks were skipped"),
        "{:?}",
        rels_ctrl_report.coverage_notes
    );

    let expected_disagreement_notes = vec![
        "the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped",
        "the selected entry bodies were not checked because their directory identities could not be established",
    ];

    // Disagreement archives: reader sees `word/pad.xml`, nested directory renames it to
    // `word/zad.xml`. Both the readable-sidecar fixture and the unreadable-sidecar witness
    // (`vec![0xffu8]`) stop before `load_rels` and before any body check.
    for (label, doc_rels) in [("readable_rels", empty_rels.as_slice()), ("unreadable_rels", unreadable_rels.as_slice())] {
        let disputed = raw_zip_disagreement(
            &[
                ("[Content_Types].xml", ct.as_slice()),
                ("_rels/.rels", pkg_rels.as_slice()),
                ("word/document.xml", bad_doc.as_slice()),
                ("word/_rels/document.xml.rels", doc_rels),
                ("word/pad.xml", pad.as_slice()),
            ],
            ("word/pad.xml", "word/zad.xml"),
        );
        assert!(load_pkg(&disputed, Limits::default()).is_none(), "{label}: disagreement must return None from package::load");
        let report = validate_bytes(&disputed);
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: no body findings may appear on directory disagreement: {report:?}");
        assert_eq!(report.coverage_notes, expected_disagreement_notes, "{label}");
    }

    let expected_unparseable_notes = vec![
        "the zip central directory could not be parsed; duplicate entry names were not checked",
        "the selected entry bodies were not checked because their directory identities could not be established",
    ];

    // Prepended-stub unparseable directory also stops before `load_rels` and body inspection.
    for (label, inner) in [("readable_rels", ctrl.build()), ("unreadable_rels", rels_ctrl.build())] {
        let mut stubbed = vec![b'X'; 64];
        stubbed.extend_from_slice(&inner);
        assert!(load_pkg(&stubbed, Limits::default()).is_none(), "{label}");
        let stub_report = validate_bytes(&stubbed);
        assert_eq!(stub_report.verdict, Verdict::Incomplete, "{label}: {stub_report:?}");
        assert!(stub_report.findings.is_empty(), "{label}: {stub_report:?}");
        assert_eq!(stub_report.coverage_notes, expected_unparseable_notes, "{label}");
    }
}

// ---------- S0-T3: A1-A5, E6 permission rows, and unsupported-root notes ----------

/// A1: an unreferenced orphan styles part beside an established main with a complete `.rels`
/// resolves to `Resolution::Absent` in both ZIP orders (neither vocabulary nor style-ref joins
/// adopt it). Control: with no roots, `OwnerContext::Fallback` selects the orphan styles part.
#[test]
fn s0_a1_orphan_styles_vs_fallback() {
    let dup_styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="Used"/><w:style w:type="paragraph" w:styleId="Dup"/><w:style w:type="paragraph" w:styleId="Dup"/></w:styles>"#
    );
    let doc_body = r#"<w:p><w:pPr><w:pStyle w:val="Used"/></w:pPr><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    for reverse in [false, true] {
        let mut d = common::Doc::minimal();
        d.set_document(doc_body);
        d.add_with_override("word/styles.xml", common::CT_STYLES, dup_styles.as_bytes().to_vec());
        if reverse {
            d.entries.reverse();
        }
        let bytes = d.build();
        let pkg = load_pkg(&bytes, Limits::default());
        assert!(pkg.is_some());
        let Some(pkg) = pkg else { return };
        assert_eq!(owner_scopes(&pkg), vec![OwnerContext::Main("word/document.xml".to_string())]);
        assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::Absent), "reverse={reverse}");

        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Pass, "reverse={reverse}: {report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID"), "orphan styles must not run vocabulary: {report:?}");
        assert!(
            report.coverage_notes.iter().any(|n| n == "no styles part is reachable; w:pStyle/w:rStyle references were not checked"),
            "reverse={reverse}: {:?}",
            report.coverage_notes
        );
    }

    // Control: with no roots at all, fallback scope selects the orphan styles part.
    let mut fallback = common::Doc::minimal();
    fallback.remove("_rels/.rels");
    fallback.remove("word/document.xml");
    fallback.remove("word/_rels/document.xml.rels");
    fallback.add_with_override("word/styles.xml", common::CT_STYLES, dup_styles.as_bytes().to_vec());
    let fb_bytes = fallback.build();
    let fb_pkg = load_pkg(&fb_bytes, Limits::default());
    assert!(fb_pkg.is_some());
    let Some(fb_pkg) = fb_pkg else { return };
    assert_eq!(owner_scopes(&fb_pkg), vec![OwnerContext::Fallback]);
    assert!(matches!(
        owner_rel_selection(&fb_pkg, None, "styles", package::STYLES_CONTENT_TYPE),
        Resolution::One(e) if e.name == "word/styles.xml"
    ));
    let fb_report = validate_bytes(&fb_bytes);
    assert!(fb_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some("word/styles.xml")), "{fb_report:?}");
}

/// Invoke every real production caller of `supporting_part` for `kind` (bypassing any test-side
/// content-type constant) and return `(caller_name, report)` pairs.
fn run_real_supporting_callers(pkg: &Package, kind: &str) -> Vec<(&'static str, Report)> {
    let run_xml_check = |f: fn(&Package, &crate::XmlScan, &mut Acc)| -> Report {
        let mut scan_acc = Acc::with_limits(Limits::default());
        let xml = check_xml(pkg, &mut scan_acc);
        let mut acc = Acc::with_limits(Limits::default());
        f(pkg, &xml, &mut acc);
        acc.finish()
    };
    let run_vocab = || -> Report {
        let mut acc = Acc::with_limits(Limits::default());
        check_vocabulary(pkg, &mut acc);
        acc.finish()
    };
    match kind {
        "styles" => vec![
            ("check_style_refs", run_xml_check(check_style_refs)),
            ("check_vocabulary", run_vocab()),
            ("check_numbering", run_xml_check(check_numbering)),
        ],
        "fontTable" => vec![("check_vocabulary", run_vocab())],
        "numbering" => vec![("check_numbering", run_xml_check(check_numbering))],
        "settings" => vec![("check_note_pr", run_xml_check(check_note_pr)), ("check_custom_xml", run_xml_check(check_custom_xml))],
        "comments" => {
            vec![("check_story", run_xml_check(check_story)), ("report_unreferenced_comments", run_xml_check(report_unreferenced_comments))]
        }
        "commentsExtended" | "commentsIds" => vec![("check_commentex", run_xml_check(check_commentex))],
        "footnotes" | "endnotes" => vec![("check_note_pr", run_xml_check(check_note_pr)), ("check_story", run_xml_check(check_story))],
        _ => Vec::new(),
    }
}

fn assert_a2_ambiguous_role(kind: &str, ct: &str, ns: &str) {
    let expected_owner_ambig =
        format!("ambiguous {kind} selection for word/document.xml: distinct official targets compete; dependent checks were skipped");
    let expected_fb_ambig =
        format!("ambiguous {kind} selection for the package: multiple content-type candidates compete; dependent checks were skipped");

    // 1. Owner scope: two competing official relationships exercise both `validate_bytes` and
    // every real caller for `kind`.
    let mut d = common::Doc::minimal();
    d.add_with_override("word/a.xml", ct, b"<root/>".to_vec());
    d.add_with_override("word/b.xml", ct, b"<root/>".to_vec());
    d.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{ns}/{kind}" Target="a.xml"/><Relationship Id="r2" Type="{ns}/{kind}" Target="b.xml"/>"#));
    let bytes = d.build();
    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(matches!(owner_rel_part(&pkg, "word/document.xml", kind), Resolution::Ambiguous("distinct official targets compete")), "kind={kind}");

    let full_report = validate_bytes(&bytes);
    assert_eq!(full_report.verdict, Verdict::Incomplete, "owner validate_bytes kind={kind}: {full_report:?}");
    assert!(
        full_report.coverage_notes.iter().any(|n| n == &expected_owner_ambig),
        "owner validate_bytes missing exact note for kind={kind}: {:?}",
        full_report.coverage_notes
    );
    for (caller, rep) in run_real_supporting_callers(&pkg, kind) {
        assert_eq!(rep.verdict, Verdict::Incomplete, "owner caller={caller} kind={kind}: {rep:?}");
        assert!(rep.coverage_notes.iter().any(|n| n == &expected_owner_ambig), "owner caller={caller} kind={kind}: {:?}", rep.coverage_notes);
    }

    // 2. Fallback scope: two competing content-type candidates using ONLY the independent
    // literal `ct` string exercise `validate_bytes` and every real caller for `kind`.
    let mut fb = common::Doc::minimal();
    fb.remove("_rels/.rels");
    fb.remove("word/document.xml");
    fb.remove("word/_rels/document.xml.rels");
    fb.add_with_override("word/a.xml", ct, b"<root/>".to_vec());
    fb.add_with_override("word/b.xml", ct, b"<root/>".to_vec());
    let fb_bytes = fb.build();
    let fb_pkg = load_pkg(&fb_bytes, Limits::default());
    assert!(fb_pkg.is_some());
    let Some(fb_pkg) = fb_pkg else { return };

    let fb_full = validate_bytes(&fb_bytes);
    assert_eq!(fb_full.verdict, Verdict::Fail, "fallback validate_bytes has PKG-NO-MAIN kind={kind}: {fb_full:?}");
    assert!(
        fb_full.coverage_notes.iter().any(|n| n == &expected_fb_ambig),
        "fallback validate_bytes missing exact note for kind={kind}: {:?}",
        fb_full.coverage_notes
    );
    for (caller, rep) in run_real_supporting_callers(&fb_pkg, kind) {
        assert_eq!(rep.verdict, Verdict::Incomplete, "fallback caller={caller} kind={kind}: {rep:?}");
        assert!(rep.coverage_notes.iter().any(|n| n == &expected_fb_ambig), "fallback caller={caller} kind={kind}: {:?}", rep.coverage_notes);
    }

    if kind == "comments" {
        assert_a2_comments_commentex_caller(d, fb, ns, &expected_owner_ambig, &expected_fb_ambig);
    }
}

fn assert_a2_comments_commentex_caller(mut d_ce: common::Doc, mut fb_ce: common::Doc, ns: &str, expected_owner: &str, expected_fb: &str) {
    let ext_ct = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml";
    let ext_body = b"<w15:commentsEx xmlns:w15=\"http://schemas.microsoft.com/office/word/2012/wordml\"/>".to_vec();
    d_ce.add_with_override("word/ext.xml", ext_ct, ext_body.clone());
    d_ce.set_doc_rels(&format!(
        concat!(
            r#"<Relationship Id="r1" Type="{ns}/comments" Target="a.xml"/>"#,
            r#"<Relationship Id="r2" Type="{ns}/comments" Target="b.xml"/>"#,
            r#"<Relationship Id="rE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="ext.xml"/>"#,
        ),
        ns = ns
    ));
    fb_ce.add_with_override("word/ext.xml", ext_ct, ext_body);
    for (bytes, expected) in [(d_ce.build(), expected_owner), (fb_ce.build(), expected_fb)] {
        let pkg = load_pkg(&bytes, Limits::default());
        assert!(pkg.is_some());
        let Some(pkg) = pkg else { return };
        let xml = check_xml(&pkg, &mut Acc::with_limits(Limits::default()));
        let mut acc = Acc::with_limits(Limits::default());
        check_commentex(&pkg, &xml, &mut acc);
        let rep = acc.finish();
        assert_eq!(rep.verdict, Verdict::Incomplete);
        assert!(rep.coverage_notes.iter().any(|n| n == expected), "{:?}", rep.coverage_notes);
    }
}

fn assert_a2_unknown_roles(roles: &[(&str, &str, &str)]) {
    let mut unk_owner_doc = common::Doc::minimal();
    unk_owner_doc.set(
        "word/_rels/document.xml.rels",
        br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><broken"#.to_vec(),
    );
    let unk_owner_bytes = unk_owner_doc.build();
    let unk_owner_pkg = load_pkg(&unk_owner_bytes, Limits::default());
    assert!(unk_owner_pkg.is_some());
    let Some(unk_owner_pkg) = unk_owner_pkg else { return };
    assert_eq!(owner_scopes(&unk_owner_pkg), vec![OwnerContext::Main("word/document.xml".to_string())]);
    assert!(discovery_unavailable(&unk_owner_pkg, Some("word/document.xml")));
    let unk_owner_report = validate_bytes(&unk_owner_bytes);

    let mut unk_fb_doc = common::Doc::minimal();
    unk_fb_doc.remove("_rels/.rels");
    unk_fb_doc.remove("word/document.xml");
    unk_fb_doc.remove("word/_rels/document.xml.rels");
    unk_fb_doc.set("word/pad.xml", b"<pad/>".to_vec());
    unk_fb_doc.set("word/extra.xml", b"<extra/>".to_vec());
    let unk_fb_bytes = unk_fb_doc.build();
    let unk_fb_limits = Limits { entries: 2, ..Limits::default() };
    let unk_fb_pkg = load_pkg(&unk_fb_bytes, unk_fb_limits);
    assert!(unk_fb_pkg.is_some());
    let Some(unk_fb_pkg) = unk_fb_pkg else { return };
    assert!(unk_fb_pkg.entries_truncated);
    assert_eq!(owner_scopes(&unk_fb_pkg), vec![OwnerContext::Fallback]);
    let unk_fb_report = validate_bytes_limited(&unk_fb_bytes, unk_fb_limits);
    assert_eq!(unk_fb_report.verdict, Verdict::Incomplete);

    for &(kind, ct, _) in roles {
        let ct_lower = ct.to_ascii_lowercase();
        let expected_owner_unk =
            format!("unknown {kind} selection for word/document.xml: source discovery was not fully examined; dependent checks were skipped");
        let expected_fb_unk =
            format!("unknown {kind} selection for the package: source discovery was not fully examined; dependent checks were skipped");

        let mut owner_acc = Acc::with_limits(Limits::default());
        assert!(
            matches!(
                supporting_part(&unk_owner_pkg, Some("word/document.xml"), kind, &ct_lower, &mut owner_acc),
                Resolution::Unknown("source discovery was not fully examined")
            ),
            "owner unknown reason kind={kind}"
        );
        assert_eq!(owner_acc.finish().coverage_notes, vec![expected_owner_unk.clone()], "owner unknown note kind={kind}");
        assert!(
            unk_owner_report.coverage_notes.iter().any(|n| n == &expected_owner_unk),
            "owner validate_bytes missing exact unknown note for kind={kind}: {:?}",
            unk_owner_report.coverage_notes
        );

        let mut fb_acc = Acc::with_limits(Limits::default());
        assert!(
            matches!(
                supporting_part(&unk_fb_pkg, None, kind, &ct_lower, &mut fb_acc),
                Resolution::Unknown("source discovery was not fully examined")
            ),
            "fallback unknown reason kind={kind}"
        );
        assert_eq!(fb_acc.finish().coverage_notes, vec![expected_fb_unk.clone()], "fallback unknown note kind={kind}");
        assert!(
            unk_fb_report.coverage_notes.iter().any(|n| n == &expected_fb_unk),
            "fallback validate_bytes_limited missing exact unknown note for kind={kind}: {:?}",
            unk_fb_report.coverage_notes
        );
    }
}

/// A2: all nine supporting roles' relationship kinds, independently specified OOXML/MS-DOCX
/// content types (not referencing production `package::*_CONTENT_TYPE` constants), real caller
/// pairings (`check_vocabulary`, `check_style_refs`, `check_numbering`, `check_note_pr`,
/// `check_custom_xml`, `check_commentex`, `check_story`, `report_unreferenced_comments`), and
/// exact full `Resolution` reasons and coverage notes across owner, fallback, and unknown paths.
#[test]
fn s0_a2_supporting_roles_kind_type_and_wording() {
    // Independently specified ECMA-376 / MS-DOCX literal strings (never referencing production constants).
    let roles: [(&str, &str, &str); 9] = [
        (
            "styles",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "fontTable",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "numbering",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "settings",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "comments",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "commentsExtended",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml",
            "http://schemas.microsoft.com/office/2011/relationships",
        ),
        (
            "commentsIds",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml",
            "http://schemas.microsoft.com/office/2016/09/relationships",
        ),
        (
            "footnotes",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
        (
            "endnotes",
            "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml",
            "http://schemas.openxmlformats.org/officeDocument/2006/relationships",
        ),
    ];

    for (kind, ct, ns) in roles {
        assert_a2_ambiguous_role(kind, ct, ns);
    }
    assert_a2_unknown_roles(&roles);
}

/// A3, E6 permission matrix, and §8.1 unsupported-root notes:
/// - Multi-glossary owner order and case-variant deduplication in both ZIP orders.
/// - Exact `checks_run` boundaries across all four `check_document` permission rows.
/// - Ordered unsupported-root notes in owner order, including under a tight note cap.
#[test]
fn s0_a3_e6_glossary_owners_permission_rows_and_unsupported_roots() {
    let gloss_xml = format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#);
    // 1. A3: main + selected glossary + case-variant extra glossaries in both ZIP orders.
    for reverse in [false, true] {
        let mut d = common::Doc::minimal();
        d.add_linked("word/glossary/sel.xml", common::CT_GLOSSARY, gloss_xml.as_bytes().to_vec());
        d.add_with_override("word/glossary/b.xml", common::CT_GLOSSARY, gloss_xml.as_bytes().to_vec());
        d.add_with_override("word/glossary/a.xml", common::CT_GLOSSARY, gloss_xml.as_bytes().to_vec());
        d.add_with_override("word/glossary/A.xml", common::CT_GLOSSARY, gloss_xml.as_bytes().to_vec());
        d.add_with_override("word/glossary/SEL.xml", common::CT_GLOSSARY, gloss_xml.as_bytes().to_vec());
        if reverse {
            d.entries.reverse();
        }
        let pkg = load_pkg(&d.build(), Limits::default());
        assert!(pkg.is_some());
        let Some(pkg) = pkg else { return };
        let expected_selected = if reverse { "word/glossary/SEL.xml" } else { "word/glossary/sel.xml" };
        assert_eq!(
            owner_scopes(&pkg),
            vec![
                OwnerContext::Main("word/document.xml".to_string()),
                OwnerContext::Glossary(expected_selected.to_string()),
                OwnerContext::Glossary("word/glossary/A.xml".to_string()),
                OwnerContext::Glossary("word/glossary/b.xml".to_string()),
            ],
            "reverse={reverse}"
        );
    }

    // 2. E6 permission rows: exact complete ordered `checks_run` vectors (including any duplicates)
    // across all four `check_document` paths.
    let stopped_checks = ["PKG-NOT-ZIP", "PKG-DUP-ENTRY", "PKG-CASE-COLLISION", "PKG-NO-CONTENT-TYPES", "PKG-NO-MAIN", "XML-DOCTYPE"];

    let pre_story_checks = [
        "PKG-NOT-ZIP",
        "PKG-DUP-ENTRY",
        "PKG-CASE-COLLISION",
        "PKG-NO-CONTENT-TYPES",
        "PKG-NO-MAIN",
        "XML-DOCTYPE",
        "CT-UNDECLARED",
        "CT-MAIN-TYPE",
        "CT-DUP-MAIN",
        "CT-DUP-DEFAULT",
        "CT-DUP-OVERRIDE",
        "XML-MALFORMED",
        "XML-UNDECLARED-PREFIX",
        "XML-INVALID-CHAR",
        "STRUCT-END-P",
        "MATH-PLACEMENT",
        "PROTECTION-PASSWORD",
        "HEADERSOURCE-PRESENT",
        "REL-DUP-ID",
        "REL-DANGLING",
        "REL-TYPED",
        "REL-REF-MISSING",
        "CT-MISMATCH",
        "CONTENTPART-TYPE",
    ];

    // Row 1: Strict profile stops before package/story checks; only loader rules + XML-DOCTYPE run.
    let mut strict = common::Doc::minimal();
    strict.set(
        "_rels/.rels",
        common::rels_xml(
            r#"<Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/>"#,
        ),
    );
    let strict_report = validate_bytes(&strict.build());
    assert_eq!(strict_report.verdict, Verdict::Incomplete);
    assert_eq!(strict_report.checks_run, stopped_checks);

    // Row 2: roots_ambiguous runs package/XML/rels/core/media checks, withholds story AND the 8 streaming credits.
    let mut ambig = common::Doc::minimal();
    ambig.add_with_override("word/doc2.xml", common::CT_MAIN, common::document_xml("<w:p/>"));
    ambig.set(
        "_rels/.rels",
        common::rels_xml(concat!(
            r#"<Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="r2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/doc2.xml"/>"#,
        )),
    );
    let ambig_report = validate_bytes(&ambig.build());
    let mut expected_ambig_checks: Vec<&'static str> = pre_story_checks.to_vec();
    expected_ambig_checks.push("MEDIA-MAGIC");
    assert_eq!(ambig_report.checks_run, expected_ambig_checks);

    // Row 3: directory_truncated uncertain profile withholds story checks but credits the 8 streaming rules.
    let mut unc = common::Doc::minimal();
    unc.set("_rels/.xels", common::package_rels_xml());
    let unc_bytes = common::replace_all(&unc.build(), b"_rels/.xels", b"_rels/.rels");
    let unc_report = validate_bytes_limited(&unc_bytes, Limits { entries: 4, ..Limits::default() });
    assert_eq!(unc_report.verdict, Verdict::Incomplete);
    let mut expected_unc_checks: Vec<&'static str> = pre_story_checks.to_vec();
    expected_unc_checks.extend([
        "BOOKMARK-UNPAIRED",
        "COMMENT-RANGE-UNPAIRED",
        "PARAID-DUP",
        "PARAID-VALUE",
        "FLD-UNBALANCED",
        "STRUCT-TC-NO-P",
        "STRUCT-DELTEXT",
        "STRUCT-MOVE-UNPAIRED",
        "MEDIA-MAGIC",
    ]);
    assert_eq!(unc_report.checks_run, expected_unc_checks);

    // Row 4: entry-cut row with both entries_truncated and directory_truncated set
    // (identity_incomplete = false); keeps Transitional profile and runs full story checks
    // because the uncertain branch requires directory_truncated && !entries_truncated.
    let mut trunc = common::Doc::minimal();
    trunc.set("word/extra.xml", b"<extra/>".to_vec());
    let trunc_report = validate_bytes_limited(&trunc.build(), Limits { entries: 4, ..Limits::default() });
    let mut expected_trunc_checks: Vec<&'static str> = pre_story_checks.to_vec();
    expected_trunc_checks.extend([
        "COMMENT-RANGE-COUNT",
        "BOOKMARK-COUNT",
        "PERM-COUNT",
        "MOVE-RANGE-COUNT",
        "ID-COMMENT-DUP",
        "ID-DOCPR-DUP",
        "ID-BOOKMARK-DUP",
        "BOOKMARK-UNPAIRED",
        "COMMENT-RANGE-UNPAIRED",
        "PARAID-DUP",
        "PARAID-VALUE",
        "ID-REVISION-DUP",
        "NOTE-DUP",
        "REF-HEADER",
        "REF-STYLE",
        "NUM-DANGLING",
        "COMMENTEX-LINK",
        "FLD-UNBALANCED",
        "STRUCT-TC-NO-P",
        "STRUCT-DELTEXT",
        "STRUCT-MOVE-UNPAIRED",
        "CUSTOMXML-SCHEMA",
        "NOTE-PR-LISTING",
        "NOTE-PR-DANGLING",
        "MEDIA-MAGIC",
    ]);
    assert_eq!(trunc_report.checks_run, expected_trunc_checks);

    // 3. §8.1 ordered unsupported-root notes in owner order, including under a tight note cap.
    // Link `word/glossary/a.xml` as the selected glossary so `roots_ambiguous == false` and
    // `owner_roots_supported` checks all three owners (`document.xml`, `a.xml`, `b.xml`) in order.
    let mut bad_roots = common::Doc::minimal();
    bad_roots.set_document_raw(&format!(r#"<?xml version="1.0"?><w:wrongMain xmlns:w="{NS_W}"/>"#));
    bad_roots.add_linked("word/glossary/a.xml", common::CT_GLOSSARY, format!(r#"<?xml version="1.0"?><w:wrongA xmlns:w="{NS_W}"/>"#));
    bad_roots.add_with_override("word/glossary/b.xml", common::CT_GLOSSARY, format!(r#"<?xml version="1.0"?><w:wrongB xmlns:w="{NS_W}"/>"#));
    let bad_bytes = bad_roots.build();
    let full_bad = validate_bytes(&bad_bytes);
    assert_eq!(full_bad.verdict, Verdict::Incomplete);
    assert_eq!(full_bad.checks_run, stopped_checks);
    assert_eq!(
        full_bad.coverage_notes,
        vec![
            format!("word/document.xml has root {{{NS_W}}}wrongMain; document checks require {{{NS_W}}}document"),
            format!("word/glossary/a.xml has root {{{NS_W}}}wrongA; document checks require {{{NS_W}}}glossaryDocument"),
            format!("word/glossary/b.xml has root {{{NS_W}}}wrongB; document checks require {{{NS_W}}}glossaryDocument"),
        ]
    );

    let capped_bad = validate_bytes_limited(&bad_bytes, Limits { notes: 2, ..Limits::default() });
    assert_eq!(capped_bad.verdict, Verdict::Incomplete);
    assert_eq!(capped_bad.checks_run, stopped_checks);
    assert_eq!(
        capped_bad.coverage_notes,
        vec![
            format!("word/document.xml has root {{{NS_W}}}wrongMain; document checks require {{{NS_W}}}document"),
            "coverage-note budget exhausted; additional explanations omitted".to_string(),
        ]
    );
}

/// A4: probing (`owner_rel_selection`) records nothing; selecting (`supporting_part`) always marks
/// the run incomplete across note limits 0, 1, full, and when a slot is freed by coreprop
/// abstention compaction (`compact_coreprop_abstains`).
#[test]
fn s0_a4_probe_vs_select_and_note_limits_compaction() {
    let mut d = common::Doc::minimal();
    let ext_xml = br#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"/>"#.to_vec();
    d.add_with_override("word/ext1.xml", common::CT_COMMENTS_EXT, ext_xml.clone());
    d.add_with_override("word/ext2.xml", common::CT_COMMENTS_EXT, ext_xml);
    d.set_doc_rels(concat!(
        r#"<Relationship Id="r1" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="ext1.xml"/>"#,
        r#"<Relationship Id="r2" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="ext2.xml"/>"#,
    ));
    let bytes = d.build();
    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };

    // Probe only: returns Ambiguous without touching any accumulator.
    assert!(matches!(
        owner_rel_selection(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE),
        Resolution::Ambiguous("distinct official targets compete")
    ));

    let expected_note =
        "ambiguous commentsExtended selection for word/document.xml: distinct official targets compete; dependent checks were skipped";

    // Limit 0: no note slots exist, yet selection still marks the run incomplete.
    let mut acc0 = Acc::with_limits(Limits { notes: 0, ..Limits::default() });
    let _ = supporting_part(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE, &mut acc0);
    let r0 = acc0.finish();
    assert_eq!(r0.verdict, Verdict::Incomplete);
    assert!(r0.coverage_notes.is_empty());

    // Limit 1 (empty): fits the single note; calling supporting_part a second time deduplicates via note_once.
    let mut acc1 = Acc::with_limits(Limits { notes: 1, ..Limits::default() });
    let _ = supporting_part(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE, &mut acc1);
    let _ = supporting_part(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE, &mut acc1);
    let r1 = acc1.finish();
    assert_eq!(r1.verdict, Verdict::Incomplete);
    assert_eq!(r1.coverage_notes, vec![expected_note]);

    // Full (1 of 1 slot already taken): selection triggers the exhaustion marker and stays incomplete.
    let mut acc_full = Acc::with_limits(Limits { notes: 1, ..Limits::default() });
    acc_full.note("earlier note".to_string());
    let _ = supporting_part(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE, &mut acc_full);
    let r_full = acc_full.finish();
    assert_eq!(r_full.verdict, Verdict::Incomplete);
    assert_eq!(r_full.coverage_notes, vec!["coverage-note budget exhausted; additional explanations omitted"]);

    // Freed by compaction: 2 coreprop abstention bucket notes fill 2 of 2 slots, then
    // `supporting_part` triggers `compact_coreprop_abstains()`, collapsing them into the summary
    // so the ambiguity note survives in slot 2.
    let mut acc_compact = Acc::with_limits(Limits { notes: 2, ..Limits::default() });
    let mut buckets = vec!["abstain bucket 1".to_string(), "abstain bucket 2".to_string()];
    acc_compact.note_coreprop_abstains(&mut buckets, "coreprop summary".to_string());
    let _ = supporting_part(&pkg, Some("word/document.xml"), "commentsExtended", package::COMMENTS_EXTENDED_CONTENT_TYPE, &mut acc_compact);
    let r_compact = acc_compact.finish();
    assert_eq!(r_compact.verdict, Verdict::Incomplete);
    assert_eq!(r_compact.coverage_notes, vec!["coreprop summary", expected_note]);

    // End-to-end report with compaction under `validate_bytes_limited` (notes: 2): core.xml has
    // two distinct abstention buckets (nested child on created + capture budget on modified)
    // filling 2 of 2 slots, then check_commentex triggers compaction into 1 summary slot so the
    // ambiguous commentsExtended note survives in slot 2.
    let mut e2e = d;
    let long_val = "a".repeat(2048);
    let core_xml = format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-01-01T00:00:00Z<child/></dcterms:created>"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{long}</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        ),
        long = long_val
    );
    e2e.add_with_override("docProps/core.xml", common::CT_CORE_PROPS, core_xml);
    e2e.set(
        "_rels/.rels",
        common::rels_xml(&format!(
            concat!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"<Relationship Id="rId2" Type="{}" Target="docProps/core.xml"/>"#,
            ),
            common::REL_CORE_PROPS
        )),
    );
    let e2e_report = validate_bytes_limited(&e2e.build(), Limits { notes: 2, ..Limits::default() });
    assert_eq!(e2e_report.verdict, Verdict::Incomplete);
    assert_eq!(e2e_report.coverage_notes.len(), 2, "{:?}", e2e_report.coverage_notes);
    assert!(e2e_report.coverage_notes[0].contains("COREPROP-TIMESTAMP"), "{:?}", e2e_report.coverage_notes);
    assert_eq!(e2e_report.coverage_notes[1], expected_note, "{:?}", e2e_report.coverage_notes);
}

/// A5: a retained `Resolution::One` hit under incomplete discovery (`directory_truncated` or
/// truncated owner `.rels`) still runs positive vocabulary checks (`STYLE-DUP-ID`), while
/// suppressing missing-definition absence findings (`REF-STYLE`).
#[test]
fn s0_a5_retained_hit_with_incomplete_discovery() {
    let styles_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="Dup"/><w:style w:type="paragraph" w:styleId="Dup"/></w:styles>"#
    );
    let doc_body = r#"<w:p><w:pPr><w:pStyle w:val="MissingStyle"/></w:pPr><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    let mut d = common::Doc::minimal();
    d.set_document(doc_body);
    d.add_with_override("word/styles.xml", common::CT_STYLES, styles_xml.as_bytes().to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rSt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );

    // Complete-discovery control: both STYLE-DUP-ID and REF-STYLE fire.
    let ctrl_report = validate_bytes(&d.build());
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID"), "{ctrl_report:?}");
    assert!(ctrl_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{ctrl_report:?}");

    // Truncated owner `.rels` (valid styles edge before malformed tail): hit stays One so
    // STYLE-DUP-ID still fires, while REF-STYLE is withheld.
    let mut cut_rels = d;
    cut_rels.set(
        "word/_rels/document.xml.rels",
        b"<?xml version=\"1.0\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rSt\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/><Broken".to_vec(),
    );
    let cut_bytes = cut_rels.build();
    let pkg = load_pkg(&cut_bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(discovery_unavailable(&pkg, Some("word/document.xml")));
    let mut acc = Acc::with_limits(Limits::default());
    assert!(matches!(
        supporting_part(&pkg, Some("word/document.xml"), "styles", package::STYLES_CONTENT_TYPE, &mut acc),
        Resolution::One(e) if e.name == "word/styles.xml"
    ));
    let cut_report = validate_bytes(&cut_bytes);
    assert!(cut_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID"), "retained hit must still check vocabulary: {cut_report:?}");
    assert!(!cut_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "incomplete discovery must withhold REF-STYLE: {cut_report:?}");

    assert_a5_directory_truncated_retained_hit(&styles_xml, doc_body);
}

fn assert_a5_directory_truncated_retained_hit(styles_xml: &str, doc_body: &str) {
    // Raw central-directory truncation (`directory_truncated && !entries_truncated`): link a
    // glossary owner directly from `_rels/.rels` (with no `officeDocument` entry point) so
    // `word/glossary/document.xml` is reachable as a story part while `entry_point_profile`
    // does not hit `ENTRY_POINT_PROFILE_UNCERTAIN` and skip `check_story`. The glossary owner
    // stays established in `owner_scopes` and `PartGraph` with a valid, non-truncated owner
    // `.rels`, so `REF-STYLE` is withheld solely by `directory_truncated` while the retained
    // styles hit still emits `STYLE-DUP-ID`.
    let glossary_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts><w:docPart><w:docPartBody>{doc_body}</w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#
    );
    let mut dir_doc = common::Doc::minimal();
    dir_doc.set(
        "_rels/.rels",
        common::rels_xml(
            r#"<Relationship Id="rGl" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="word/glossary/document.xml"/>"#,
        ),
    );
    dir_doc.remove("word/document.xml");
    dir_doc.remove("word/_rels/document.xml.rels");
    dir_doc.add_with_override("word/glossary/document.xml", common::CT_GLOSSARY, glossary_xml);
    dir_doc.add_with_override("word/glossary/styles.xml", common::CT_STYLES, styles_xml.as_bytes().to_vec());
    dir_doc.set(
        "word/glossary/_rels/document.xml.rels",
        common::rels_xml(
            r#"<Relationship Id="rSt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        ),
    );
    dir_doc.set("word/pad.xml", b"<pad/>".to_vec());
    dir_doc.set("word/xad.xml", b"<pad/>".to_vec());
    let dir_bytes = common::replace_all(&dir_doc.build(), b"word/xad.xml", b"word/pad.xml");

    // Complete-discovery control on the same bytes: both STYLE-DUP-ID and REF-STYLE fire.
    let ctrl_pkg = load_pkg(&dir_bytes, Limits::default());
    assert!(ctrl_pkg.is_some());
    let Some(ctrl_pkg) = ctrl_pkg else { return };
    assert!(!ctrl_pkg.directory_truncated && !ctrl_pkg.entries_truncated && !ctrl_pkg.identity_incomplete);
    assert!(!discovery_unavailable(&ctrl_pkg, Some("word/glossary/document.xml")));
    let ctrl_report = validate_bytes_limited(&dir_bytes, Limits::default());
    assert!(
        ctrl_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some("word/glossary/styles.xml")),
        "complete-discovery control must check vocabulary: {ctrl_report:?}"
    );
    assert!(
        ctrl_report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.part.as_deref() == Some("word/glossary/document.xml")),
        "complete-discovery control must check missing styles: {ctrl_report:?}"
    );

    // Raw central-directory cap (`entries: 6` on 6 unique entries / 7 raw directory records):
    // `directory_truncated` is set while `entries_truncated` and owner `.rels` stay clean.
    let dir_limits = Limits { entries: 6, ..Limits::default() };
    let dir_pkg = load_pkg(&dir_bytes, dir_limits);
    assert!(dir_pkg.is_some());
    let Some(dir_pkg) = dir_pkg else { return };
    assert!(dir_pkg.directory_truncated && !dir_pkg.entries_truncated && !dir_pkg.identity_incomplete);
    assert!(!package::relationships_incomplete(&dir_pkg, "word/glossary/document.xml"));
    assert_eq!(owner_scopes(&dir_pkg), vec![OwnerContext::Glossary("word/glossary/document.xml".to_string())]);
    assert_eq!(PartGraph::new(&dir_pkg).owners("word/glossary/document.xml"), &[OwnerId(0)]);
    assert!(discovery_unavailable(&dir_pkg, Some("word/glossary/document.xml")));
    let mut dir_acc = Acc::with_limits(dir_limits);
    assert!(matches!(
        supporting_part(&dir_pkg, Some("word/glossary/document.xml"), "styles", package::STYLES_CONTENT_TYPE, &mut dir_acc),
        Resolution::One(e) if e.name == "word/glossary/styles.xml"
    ));

    let dir_report = validate_bytes_limited(&dir_bytes, dir_limits);
    assert!(dir_report.checks_run.contains(&"STYLE-DUP-ID"), "vocabulary check must run: {dir_report:?}");
    assert!(dir_report.checks_run.contains(&"REF-STYLE"), "style-ref check must run: {dir_report:?}");
    assert!(
        dir_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some("word/glossary/styles.xml")),
        "retained hit must still check vocabulary under directory_truncated: {dir_report:?}"
    );
    assert!(!dir_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "directory_truncated must withhold REF-STYLE: {dir_report:?}");
    assert!(
        dir_report.coverage_notes.iter().any(|n| n.contains("duplicate entry checking stopped early")),
        "expected central-directory truncation note: {:?}",
        dir_report.coverage_notes
    );
}

// ---------- S0-T4: A6 core-properties selection precedence truth matrix ----------

#[derive(Clone, Copy)]
enum RootScanState {
    Clean,
    Unscanned,
    Malformed,
}

fn core_props_xml() -> Vec<u8> {
    concat!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
        r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
        r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
        r#"<dcterms:created xsi:type="dcterms:W3CDTF">2026-01-01T00:00:00Z</dcterms:created>"#,
        r#"</cp:coreProperties>"#,
    )
    .as_bytes()
    .to_vec()
}

fn build_core_props_case(shape: &str) -> Vec<u8> {
    let mut d = common::Doc::minimal();
    let office_rel = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
    let core_rel_1 = format!(r#"<Relationship Id="rCp1" Type="{}" Target="docProps/core.xml"/>"#, common::REL_CORE_PROPS);
    let core_rel_2 = format!(r#"<Relationship Id="rCp2" Type="{}" Target="docProps/core2.xml"/>"#, common::REL_CORE_PROPS);
    let core_rel_bad_mode =
        format!(r#"<Relationship Id="rCpBad" Type="{}" Target="docProps/core.xml" TargetMode="external"/>"#, common::REL_CORE_PROPS);
    d.add_with_override("docProps/core.xml", common::CT_CORE_PROPS, core_props_xml());
    match shape {
        "one" => {
            d.set("_rels/.rels", common::rels_xml(&format!("{office_rel}{core_rel_1}")));
        }
        "two_targets" => {
            d.add_with_override("docProps/core2.xml", common::CT_CORE_PROPS, core_props_xml());
            d.set("_rels/.rels", common::rels_xml(&format!("{office_rel}{core_rel_1}{core_rel_2}")));
        }
        "two_roots" => {
            d.set("_rels/.rels", common::rels_xml(&format!("{office_rel}{core_rel_1}")));
            d.set("_RELS/.rels", common::rels_xml(&format!("{office_rel}{core_rel_1}")));
        }
        "invalid_mode" => {
            d.set("_rels/.rels", common::rels_xml(&format!("{office_rel}{core_rel_bad_mode}")));
        }
        _ => {
            d.set("_rels/.rels", common::rels_xml(office_rel));
        }
    }
    d.build()
}

fn run_core_matrix_cell(shape: &str, scan_state: RootScanState) -> (String, Report) {
    let bytes = build_core_props_case(shape);
    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else {
        return (String::new(), Acc::default().finish());
    };
    let mut scan_acc = Acc::with_limits(Limits::default());
    let mut xml = check_xml(&pkg, &mut scan_acc);
    match scan_state {
        RootScanState::Clean => {}
        RootScanState::Unscanned => {
            xml.parts.remove(&PartId::new("_rels/.rels"));
        }
        RootScanState::Malformed => {
            if let Some(row) = xml.parts.get_mut(&PartId::new("_rels/.rels")) {
                row.malformed = true;
                row.syntax = Completeness::Incomplete("forced malformed root");
            }
        }
    }
    let summary = match find_core_properties(&pkg, &xml) {
        Resolution::One(e) => format!("One({})", e.name),
        Resolution::Absent => "Absent".to_string(),
        Resolution::Ambiguous(r) => format!("Ambiguous({r})"),
        Resolution::Unknown(r) => format!("Unknown({r})"),
    };
    let mut check_acc = Acc::with_limits(Limits::default());
    check_core_properties(&pkg, &xml, &mut check_acc);
    (summary, check_acc.finish())
}

fn assert_core_loss_cell(shape: &str, scan_state: RootScanState, expected_sel: &str, expected_note: &str) {
    let (sel, rep) = run_core_matrix_cell(shape, scan_state);
    assert_eq!(sel, expected_sel);
    assert_eq!(rep.verdict, Verdict::Incomplete);
    assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert_eq!(rep.coverage_notes, vec![expected_note]);
}

/// A6: core-properties selection matrix pinning exact precedence: `directory_truncated` and
/// collapsed `_rels/.rels` first; then competing roots, competing targets, and invalid
/// `TargetMode` BEFORE `_rels/.rels` scan status (clean, unscanned, malformed).
#[test]
fn s0_a6_core_properties_selection_precedence_matrix() {
    for scan_state in [RootScanState::Clean, RootScanState::Unscanned, RootScanState::Malformed] {
        match scan_state {
            RootScanState::Clean => {
                let (one_sel, one_rep) = run_core_matrix_cell("one", scan_state);
                assert_eq!(one_sel, "One(docProps/core.xml)");
                assert_eq!(one_rep.verdict, Verdict::Pass);
                assert!(one_rep.checks_run.contains(&"COREPROP-TIMESTAMP"));
                assert!(one_rep.coverage_notes.is_empty());
            }
            RootScanState::Unscanned | RootScanState::Malformed => {
                assert_core_loss_cell(
                    "one",
                    scan_state,
                    "Unknown(package relationships were malformed or not fully examined)",
                    "core-properties selection is unknown (package relationships were malformed or not fully examined); COREPROP-TIMESTAMP was not checked",
                );
            }
        }
        assert_core_loss_cell(
            "two_targets",
            scan_state,
            "Ambiguous(distinct core-properties targets compete)",
            "core-properties selection is ambiguous (distinct core-properties targets compete); COREPROP-TIMESTAMP was not checked",
        );
        assert_core_loss_cell(
            "two_roots",
            scan_state,
            "Ambiguous(case-colliding _rels/.rels entries compete)",
            "core-properties selection is ambiguous (case-colliding _rels/.rels entries compete); COREPROP-TIMESTAMP was not checked",
        );
        assert_core_loss_cell(
            "invalid_mode",
            scan_state,
            "Unknown(core-properties relationship has an unrecognized TargetMode)",
            "core-properties selection is unknown (core-properties relationship has an unrecognized TargetMode); COREPROP-TIMESTAMP was not checked",
        );
    }

    let (abs_sel, abs_rep) = run_core_matrix_cell("absent", RootScanState::Clean);
    assert_eq!(abs_sel, "Absent");
    assert_eq!(abs_rep.verdict, Verdict::Pass);
    assert!(!abs_rep.checks_run.contains(&"COREPROP-TIMESTAMP"));
    assert!(abs_rep.coverage_notes.is_empty());

    let two_targets_bytes = build_core_props_case("two_targets");
    let pkg = load_pkg(&two_targets_bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(mut pkg) = pkg else { return };
    pkg.directory_truncated = true;
    let xml = check_xml(&pkg, &mut Acc::with_limits(Limits::default()));
    assert!(matches!(find_core_properties(&pkg, &xml), Resolution::Unknown("archive central directory was not fully examined")));

    pkg.directory_truncated = false;
    pkg.collapsed_names.insert("_rels/.rels".to_string());
    assert!(matches!(find_core_properties(&pkg, &xml), Resolution::Unknown("_rels/.rels is duplicated")));
}

// ---------- S0-T5a: A8/D6 case-twin fold, A10/D1 .rels twins, and D2-D5 disagreements ----------

fn assert_a8_styles_clean_and_malformed_order(first: &str, second: &str) {
    let styles_defining = |id: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="{id}"/></w:styles>"#
        )
    };
    let clean_styles = styles_defining("Defined");
    let malformed_styles = format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{NS_W}"><broken"#);
    let doc_body = r#"<w:p><w:pPr><w:pStyle w:val="MissingStyle"/></w:pPr><w:r><w:t>Hello</w:t></w:r></w:p>"#;
    let both_styles_body = concat!(
        r#"<w:p><w:pPr><w:pStyle w:val="StyleFirst"/></w:pPr><w:r><w:t>A</w:t></w:r></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="StyleSecond"/></w:pPr><w:r><w:t>B</w:t></w:r></w:p>"#,
    );

    // 0. Clean + clean with distinct definitions: first twin supplies definitions.
    let mut distinct_clean = common::Doc::minimal();
    distinct_clean.set_document(both_styles_body);
    distinct_clean.add_with_override(first, common::CT_STYLES, styles_defining("StyleFirst").into_bytes());
    distinct_clean.add_with_override(second, common::CT_STYLES, styles_defining("StyleSecond").into_bytes());
    distinct_clean.link_main("styles", "styles.xml");
    let dc_report = validate_bytes(&distinct_clean.build());
    let dc_ref_findings: Vec<_> = dc_report
        .findings
        .iter()
        .filter(|f| f.rule == "REF-STYLE")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        dc_ref_findings,
        vec![(
            Severity::Warning,
            Evidence::Observed,
            Some("word/document.xml"),
            "style id StyleSecond in word/document.xml has no definition in the package",
        )],
        "first={first} second={second}"
    );
    assert!(dc_report.coverage_notes.is_empty(), "{:?}", dc_report.coverage_notes);
    assert!(dc_report.checks_run.contains(&"REF-STYLE"));
    assert!(dc_report.checks_run.contains(&"STYLE-DUP-ID"));

    // 1. Clean first + malformed second.
    let mut clean_then_bad = common::Doc::minimal();
    clean_then_bad.set_document(doc_body);
    clean_then_bad.add_with_override(first, common::CT_STYLES, clean_styles.as_bytes().to_vec());
    clean_then_bad.add_with_override(second, common::CT_STYLES, malformed_styles.as_bytes().to_vec());
    clean_then_bad.link_main("styles", "styles.xml");
    let ctb_bytes = clean_then_bad.build();
    let ctb_pkg = load_pkg(&ctb_bytes, Limits::default());
    assert!(ctb_pkg.is_some());
    let Some(ctb_pkg) = ctb_pkg else { return };
    let ctb_xml = check_xml(&ctb_pkg, &mut Acc::with_limits(Limits::default()));
    let ctb_sel = package::entry_by_name(&ctb_pkg, "word/styles.xml");
    assert!(matches!(ctb_sel, Resolution::One(e) if e.name == first && !xml_source_complete(&ctb_xml, e)));
    let ctb_report = validate_bytes(&ctb_bytes);
    assert!(!ctb_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{ctb_report:?}");
    let ctb_mal: Vec<_> = ctb_report
        .findings
        .iter()
        .filter(|f| f.rule == "XML-MALFORMED")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_ctb_mal = format!("{second} is not well-formed XML: syntax error: tag not closed: `>` not found before end of input");
    assert_eq!(ctb_mal, vec![(Severity::Error, Evidence::Inferred, Some(second), expected_ctb_mal.as_str())], "first={first} second={second}");
    assert_eq!(
        ctb_report.coverage_notes,
        vec![
            format!("{first} was not fully examined; style-reference absence was not checked"),
            "a styles part is present but does not parse; w:pStyle/w:rStyle references were not checked".to_string(),
        ],
        "first={first} second={second}"
    );
    assert!(ctb_report.checks_run.contains(&"REF-STYLE"));
    assert!(ctb_report.checks_run.contains(&"STYLE-DUP-ID"));

    // 2. Malformed first + clean second.
    let mut bad_then_clean = common::Doc::minimal();
    bad_then_clean.set_document(doc_body);
    bad_then_clean.add_with_override(first, common::CT_STYLES, malformed_styles.as_bytes().to_vec());
    bad_then_clean.add_with_override(second, common::CT_STYLES, clean_styles.as_bytes().to_vec());
    bad_then_clean.link_main("styles", "styles.xml");
    let btc_bytes = bad_then_clean.build();
    let btc_pkg = load_pkg(&btc_bytes, Limits::default());
    assert!(btc_pkg.is_some());
    let Some(btc_pkg) = btc_pkg else { return };
    let btc_xml = check_xml(&btc_pkg, &mut Acc::with_limits(Limits::default()));
    let btc_sel = package::entry_by_name(&btc_pkg, "word/styles.xml");
    assert!(matches!(btc_sel, Resolution::One(e) if e.name == first && xml_source_complete(&btc_xml, e)));
    let btc_report = validate_bytes(&btc_bytes);
    assert!(!btc_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{btc_report:?}");
    let btc_mal: Vec<_> = btc_report
        .findings
        .iter()
        .filter(|f| f.rule == "XML-MALFORMED")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_btc_mal = format!("{first} is not well-formed XML: syntax error: tag not closed: `>` not found before end of input");
    assert_eq!(btc_mal, vec![(Severity::Error, Evidence::Inferred, Some(first), expected_btc_mal.as_str())], "first={first} second={second}");
    assert_eq!(
        btc_report.coverage_notes,
        vec![
            "a styles part is present but does not parse; w:pStyle/w:rStyle references were not checked".to_string(),
            format!("{first} is present but does not parse; style vocabulary was not checked"),
            format!("{first} does not parse; style numbering references were not checked"),
        ],
        "first={first} second={second}"
    );
    assert!(btc_report.checks_run.contains(&"REF-STYLE"));
    assert!(!btc_report.checks_run.contains(&"STYLE-DUP-ID"));
}

fn assert_a8_styles_undecodable_order(first: &str, second: &str) {
    let clean_styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="Defined"/></w:styles>"#
    );
    let undecodable_styles = format!(r#"<?xml version="1.0" encoding="EBCDIC-CP-US"?><w:styles xmlns:w="{NS_W}"/>"#);
    let doc_body = r#"<w:p><w:pPr><w:pStyle w:val="MissingStyle"/></w:pPr><w:r><w:t>Hello</w:t></w:r></w:p>"#;

    // 3a. Clean first + later undecodable twin.
    let mut clean_then_undecodable = common::Doc::minimal();
    clean_then_undecodable.set_document(doc_body);
    clean_then_undecodable.add_with_override(first, common::CT_STYLES, clean_styles.as_bytes().to_vec());
    clean_then_undecodable.add_with_override(second, common::CT_STYLES, undecodable_styles.as_bytes().to_vec());
    clean_then_undecodable.link_main("styles", "styles.xml");
    let ctu_report = validate_bytes(&clean_then_undecodable.build());
    let ctu_ref: Vec<_> = ctu_report
        .findings
        .iter()
        .filter(|f| f.rule == "REF-STYLE")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        ctu_ref,
        vec![(
            Severity::Warning,
            Evidence::Observed,
            Some("word/document.xml"),
            "style id MissingStyle in word/document.xml has no definition in the package",
        )],
        "first={first} second={second}"
    );
    assert_eq!(
        ctu_report.coverage_notes,
        vec![format!("{second} declares the unsupported encoding ebcdic-cp-us; its checks were skipped")],
        "first={first} second={second}"
    );
    assert!(ctu_report.checks_run.contains(&"REF-STYLE"));
    assert!(ctu_report.checks_run.contains(&"STYLE-DUP-ID"));

    // 3b. Reversed undecodable pair (undecodable first + clean second).
    let mut undecodable_then_clean = common::Doc::minimal();
    undecodable_then_clean.set_document(doc_body);
    undecodable_then_clean.add_with_override(first, common::CT_STYLES, undecodable_styles.as_bytes().to_vec());
    undecodable_then_clean.add_with_override(second, common::CT_STYLES, clean_styles.as_bytes().to_vec());
    undecodable_then_clean.link_main("styles", "styles.xml");
    let utc_bytes = undecodable_then_clean.build();
    let utc_pkg = load_pkg(&utc_bytes, Limits::default());
    assert!(utc_pkg.is_some());
    let Some(utc_pkg) = utc_pkg else { return };
    let utc_xml = check_xml(&utc_pkg, &mut Acc::with_limits(Limits::default()));
    let utc_sel = package::entry_by_name(&utc_pkg, "word/styles.xml");
    assert!(matches!(
        utc_sel,
        Resolution::One(e) if e.name == first && e.content_unavailable && e.decoded.is_none() && !xml_source_complete(&utc_xml, e)
    ));
    assert!(utc_xml.parts.get(&PartId::new(first)).is_some_and(|p| p.name == second && p.syntax == Completeness::Complete));
    let utc_report = validate_bytes(&utc_bytes);
    assert!(!utc_report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{utc_report:?}");
    assert_eq!(
        utc_report.coverage_notes,
        vec![
            format!("{first} declares the unsupported encoding ebcdic-cp-us; its checks were skipped"),
            format!("{first} was not fully examined; style-reference absence was not checked"),
            "a styles part is present but does not parse; w:pStyle/w:rStyle references were not checked".to_string(),
            format!("{first} is present but does not parse; style vocabulary was not checked"),
            format!("{first} could not be read; style numbering references were not checked"),
        ],
        "first={first} second={second}"
    );
    assert!(utc_report.checks_run.contains(&"REF-STYLE"));
    assert!(!utc_report.checks_run.contains(&"STYLE-DUP-ID"));
}

fn assert_a8_header_refs_order(first: &str, second: &str) {
    let hdr_with_ref = |rid: &str| {
        format!(
            r#"<?xml version="1.0"?><w:hdr xmlns:w="{NS_W}" xmlns:r="{NS_R}"><w:p><w:hyperlink r:id="{rid}"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p></w:hdr>"#
        )
    };
    let hdr_empty = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{NS_W}"><w:p/></w:hdr>"#);
    let build_hdr_pair = |body1: &str, body2: &str| {
        let mut d = common::Doc::minimal();
        d.add_with_override(first, common::CT_HEADER, body1.as_bytes().to_vec());
        d.add_with_override(second, common::CT_HEADER, body2.as_bytes().to_vec());
        d.link_main("header", "header1.xml");
        d.set("word/_rels/header1.xml.rels", common::rels_xml(""));
        d.build()
    };

    // 4a. First-only: `rMiss1` survives empty `second`, attributed to `second`.
    let fo_report = validate_bytes(&build_hdr_pair(&hdr_with_ref("rMiss1"), &hdr_empty));
    let fo_refs: Vec<_> = fo_report
        .findings
        .iter()
        .filter(|f| f.rule == "REL-REF-MISSING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_fo_msg = format!("the r:id value rMiss1 in {second} does not resolve to a relationship in that part's .rels");
    assert_eq!(
        fo_refs,
        vec![(Severity::Error, Evidence::Inferred, Some(second), expected_fo_msg.as_str())],
        "first-only: first={first} second={second}"
    );
    assert!(fo_report.coverage_notes.is_empty(), "{:?}", fo_report.coverage_notes);
    assert!(fo_report.checks_run.contains(&"REL-REF-MISSING"));

    // 4b. Second-only: `rMiss2` from `second` is attributed to `second`.
    let so_report = validate_bytes(&build_hdr_pair(&hdr_empty, &hdr_with_ref("rMiss2")));
    let so_refs: Vec<_> = so_report
        .findings
        .iter()
        .filter(|f| f.rule == "REL-REF-MISSING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_so_msg = format!("the r:id value rMiss2 in {second} does not resolve to a relationship in that part's .rels");
    assert_eq!(
        so_refs,
        vec![(Severity::Error, Evidence::Inferred, Some(second), expected_so_msg.as_str())],
        "second-only: first={first} second={second}"
    );
    assert!(so_report.coverage_notes.is_empty(), "{:?}", so_report.coverage_notes);
    assert!(so_report.checks_run.contains(&"REL-REF-MISSING"));

    // 4c. Both twins carry distinct refs at sufficient (`facts: 2`) and tight (`facts: 1`) limits.
    let both_bytes = build_hdr_pair(&hdr_with_ref("rMiss1"), &hdr_with_ref("rMiss2"));
    let br_report = validate_bytes_limited(&both_bytes, Limits { facts: 2, ..Limits::default() });
    let br_refs: Vec<_> = br_report
        .findings
        .iter()
        .filter(|f| f.rule == "REL-REF-MISSING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        br_refs,
        vec![(Severity::Error, Evidence::Inferred, Some(second), expected_so_msg.as_str())],
        "both sufficient: first={first} second={second}"
    );
    assert!(br_report.coverage_notes.is_empty(), "{:?}", br_report.coverage_notes);
    assert!(br_report.checks_run.contains(&"REL-REF-MISSING"));

    let br_tight = validate_bytes_limited(&both_bytes, Limits { facts: 1, ..Limits::default() });
    assert!(!br_tight.findings.iter().any(|f| f.rule == "REL-REF-MISSING"), "tight pooled ref limit must suppress REL-REF-MISSING: {br_tight:?}");
    assert_eq!(
        br_tight.coverage_notes,
        vec![format!("the package's relationship references exceeded 1 entries at {second}; later ones were not recorded")],
        "both tight: first={first} second={second}"
    );
    assert!(br_tight.checks_run.contains(&"REL-REF-MISSING"));
}

/// A8 / D6 (part 1): case-variant XML twins in both physical spelling orders pin main's exact
/// mixed-winner fold for styles and relationship references:
/// - `entry_by_name` supplies the first entry's text while `xml.parts` stores the last scanned
///   entry's name and syntax status (`xml_source_complete` follows the last successfully scanned twin).
/// - Clean/malformed and clean/undecodable pairs in both body orders and both spelling orders.
/// - References across first-only, second-only, both-distinct, and tight pooled fact limit (`facts: 1`),
///   asserting exact affected findings (rule, severity, evidence, part, message), ordered notes, and credits.
#[test]
fn s0_a8_d6_case_twin_xml_fold_in_both_orders() {
    for (first, second) in [("word/styles.xml", "word/STYLES.xml"), ("word/STYLES.xml", "word/styles.xml")] {
        assert_a8_styles_clean_and_malformed_order(first, second);
        assert_a8_styles_undecodable_order(first, second);
    }
    for (first, second) in [("word/header1.xml", "word/HEADER1.xml"), ("word/HEADER1.xml", "word/header1.xml")] {
        assert_a8_header_refs_order(first, second);
    }
}

fn s0_settings_listing_xml(ids: &[u32]) -> String {
    let items: String = ids.iter().map(|id| format!(r#"<w:footnote w:id="{id}"/>"#)).collect();
    format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"><w:footnotePr>{items}</w:footnotePr></w:settings>"#)
}

fn s0_footnotes_xml(entries: &[(u32, &str)]) -> String {
    let items: String = entries.iter().map(|(id, ty)| format!(r#"<w:footnote w:type="{ty}" w:id="{id}"><w:p/></w:footnote>"#)).collect();
    format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{NS_W}">{items}</w:footnotes>"#)
}

fn assert_a8_merged_exemptions_order(first: &str, second: &str) {
    let hdr_with_exemption = |rid: &str| {
        format!(
            r#"<?xml version="1.0"?><w:hdr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><w:p><mc:AlternateContent><mc:Fallback><w:contentPart r:id="{rid}"/></mc:Fallback></mc:AlternateContent></w:p></w:hdr>"#
        )
    };
    let mut d = common::Doc::minimal();
    d.add_with_override(first, common::CT_HEADER, hdr_with_exemption("rEx1").into_bytes());
    d.add_with_override(second, common::CT_HEADER, hdr_with_exemption("rEx2").into_bytes());
    d.link_main("header", "header1.xml");
    d.add_with_override("word/data1.xml", "text/xml", b"<root/>".to_vec());
    d.add_with_override("word/data2.xml", "text/xml", b"<root/>".to_vec());
    d.add_with_override("word/data_bad.xml", "text/xml", b"<root/>".to_vec());
    d.set(
        "word/_rels/header1.xml.rels",
        common::rels_xml(concat!(
            r#"<Relationship Id="rEx1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data1.xml"/>"#,
            r#"<Relationship Id="rEx2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data2.xml"/>"#,
            r#"<Relationship Id="rBad" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data_bad.xml"/>"#,
        )),
    );
    let bytes = d.build();

    let suff = validate_bytes_limited(&bytes, Limits { facts: 2, ..Limits::default() });
    let suff_ct: Vec<_> =
        suff.findings.iter().filter(|f| f.rule == "CT-MISMATCH").map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str())).collect();
    assert_eq!(
        suff_ct,
        vec![(
            Severity::Error,
            Evidence::MsDocumented,
            Some("word/data_bad.xml"),
            "relationship rBad (customXml) in word/_rels/header1.xml.rels targets word/data_bad.xml, whose content type text/xml is not the required application/xml",
        )],
        "merged exemptions sufficient: first={first} second={second}"
    );
    let mc_note = |part: &str| {
        format!(
            "{part} contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing"
        )
    };
    assert_eq!(suff.coverage_notes, vec![mc_note(first), mc_note(second)], "first={first} second={second}");
    assert!(suff.checks_run.contains(&"CT-MISMATCH"));

    let tight = validate_bytes_limited(&bytes, Limits { facts: 1, ..Limits::default() });
    assert!(!tight.findings.iter().any(|f| f.rule == "CT-MISMATCH"), "tight exemption cap must skip customXml pairing: {tight:?}");
    assert_eq!(
        tight.coverage_notes,
        vec![
            mc_note(first),
            mc_note(second),
            format!("the fact budget stopped collection of contentPart pairing exemptions in {second}; its customXml pairing was not checked"),
            "word/header1.xml was not fully examined as XML; contentPart pairing absence was not checked".to_string(),
        ],
        "merged exemptions tight: first={first} second={second}"
    );
    assert!(tight.checks_run.contains(&"CT-MISMATCH"));
}

fn assert_a8_settings_listings_order(first: &str, second: &str) {
    // 2a. Appended listings from both twins (`0, 98` in `first` + `1, 99` in `second`).
    let mut d = common::Doc::minimal();
    d.add_with_override(first, common::CT_SETTINGS, s0_settings_listing_xml(&[0, 98]).into_bytes());
    d.add_with_override(second, common::CT_SETTINGS, s0_settings_listing_xml(&[1, 99]).into_bytes());
    d.link_main("settings", "settings.xml");
    d.add_linked(
        "word/footnotes.xml",
        common::CT_FOOTNOTES,
        s0_footnotes_xml(&[(0, "separator"), (1, "continuationSeparator"), (2, "continuationNotice")]).into_bytes(),
    );
    let rep = validate_bytes(&d.build());
    let listing_f: Vec<_> = rep
        .findings
        .iter()
        .filter(|f| f.rule == "NOTE-PR-LISTING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        listing_f,
        vec![(
            Severity::Error,
            Evidence::ByConstruction,
            Some("word/footnotes.xml"),
            "the footnote with id 2 in word/footnotes.xml has type continuationNotice but is not listed in its owner's footnotePr; ECMA-376 says such a note shall not be loaded",
        )],
        "appended listings: first={first} second={second}"
    );
    let dangling_f: Vec<_> = rep
        .findings
        .iter()
        .filter(|f| f.rule == "NOTE-PR-DANGLING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        dangling_f,
        vec![
            (Severity::Warning, Evidence::Inferred, None, "a footnotePr lists footnote id 98, but no footnote with that id is defined for its owner",),
            (Severity::Warning, Evidence::Inferred, None, "a footnotePr lists footnote id 99, but no footnote with that id is defined for its owner",),
        ],
        "appended dangling listings: first={first} second={second}"
    );
    assert!(rep.coverage_notes.is_empty(), "{:?}", rep.coverage_notes);
    assert!(rep.checks_run.contains(&"NOTE-PR-LISTING"));
    assert!(rep.checks_run.contains(&"NOTE-PR-DANGLING"));

    // 2b. Tight pooled listing limit (`facts: 1` vs `facts: 2`).
    let mut pooled_list = common::Doc::minimal();
    pooled_list.add_with_override(first, common::CT_SETTINGS, s0_settings_listing_xml(&[98]).into_bytes());
    pooled_list.add_with_override(second, common::CT_SETTINGS, s0_settings_listing_xml(&[99]).into_bytes());
    pooled_list.link_main("settings", "settings.xml");
    pooled_list.add_linked("word/footnotes.xml", common::CT_FOOTNOTES, s0_footnotes_xml(&[(0, "separator")]).into_bytes());
    let pl_bytes = pooled_list.build();

    let pl_suff = validate_bytes_limited(&pl_bytes, Limits { facts: 2, ..Limits::default() });
    assert_eq!(pl_suff.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 1);
    assert_eq!(pl_suff.findings.iter().filter(|f| f.rule == "NOTE-PR-DANGLING").count(), 2);
    assert!(pl_suff.coverage_notes.is_empty(), "{:?}", pl_suff.coverage_notes);

    let pl_tight = validate_bytes_limited(&pl_bytes, Limits { facts: 1, ..Limits::default() });
    assert!(!pl_tight.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING" || f.rule == "NOTE-PR-DANGLING"), "{pl_tight:?}");
    assert_eq!(
        pl_tight.coverage_notes,
        vec![
            "the footnotePr/endnotePr listings for word/document.xml could not be fully joined (ownership, declarations, or source facts were not fully examined)"
        ],
        "tight settings listing cap: first={first} second={second}"
    );
    assert!(pl_tight.checks_run.contains(&"NOTE-PR-LISTING"));
    assert!(pl_tight.checks_run.contains(&"NOTE-PR-DANGLING"));

    // 2c. Undecodable second settings twin pools `NOTE_ALL` loss onto the lowercased key.
    let mut undec_settings = common::Doc::minimal();
    undec_settings.add_with_override(first, common::CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"/>"#).into_bytes());
    undec_settings.add_with_override(
        second,
        common::CT_SETTINGS,
        format!(r#"<?xml version="1.0" encoding="EBCDIC-CP-US"?><w:settings xmlns:w="{NS_W}"/>"#).into_bytes(),
    );
    undec_settings.link_main("settings", "settings.xml");
    undec_settings.add_linked("word/footnotes.xml", common::CT_FOOTNOTES, s0_footnotes_xml(&[(0, "separator")]).into_bytes());
    let us_report = validate_bytes(&undec_settings.build());
    assert!(!us_report.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING"), "{us_report:?}");
    assert_eq!(
        us_report.coverage_notes,
        vec![
            format!("{second} declares the unsupported encoding ebcdic-cp-us; its checks were skipped"),
            "a settings part could not be read, so the Word 97-2003 compatibility limits on bookmarks, range permissions, and move ranges could not be applied".to_string(),
            "the footnotePr/endnotePr listings for word/document.xml could not be fully joined (ownership, declarations, or source facts were not fully examined)".to_string(),
        ],
        "undecodable settings pooled note loss: first={first} second={second}"
    );
}

fn assert_a8_special_notes_order(first: &str, second: &str) {
    let mut d = common::Doc::minimal();
    d.add_linked("word/settings.xml", common::CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"/>"#).into_bytes());
    d.add_with_override(first, common::CT_FOOTNOTES, s0_footnotes_xml(&[(0, "separator")]).into_bytes());
    d.add_with_override(second, common::CT_FOOTNOTES, s0_footnotes_xml(&[(1, "continuationSeparator")]).into_bytes());
    d.link_main("footnotes", "footnotes.xml");
    let bytes = d.build();

    let suff = validate_bytes_limited(&bytes, Limits { facts: 2, ..Limits::default() });
    let suff_listings: Vec<_> = suff
        .findings
        .iter()
        .filter(|f| f.rule == "NOTE-PR-LISTING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let msg_first = format!(
        "the footnote with id 0 in {first} has type separator but is not listed in its owner's footnotePr; ECMA-376 says such a note shall not be loaded"
    );
    let msg_second = format!(
        "the footnote with id 1 in {second} has type continuationSeparator but is not listed in its owner's footnotePr; ECMA-376 says such a note shall not be loaded"
    );
    let mut expected_both = vec![
        (Severity::Error, Evidence::ByConstruction, Some(first), msg_first.as_str()),
        (Severity::Error, Evidence::ByConstruction, Some(second), msg_second.as_str()),
    ];
    expected_both.sort_by_key(|&(_, _, part, msg)| (part.unwrap_or(""), msg));
    assert_eq!(suff_listings, expected_both, "appended special notes sufficient: first={first} second={second}");
    assert!(suff.coverage_notes.is_empty(), "{:?}", suff.coverage_notes);
    assert!(suff.checks_run.contains(&"NOTE-PR-LISTING"));

    let tight = validate_bytes_limited(&bytes, Limits { facts: 1, ..Limits::default() });
    let tight_listings: Vec<_> = tight
        .findings
        .iter()
        .filter(|f| f.rule == "NOTE-PR-LISTING")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    assert_eq!(
        tight_listings,
        vec![(Severity::Error, Evidence::ByConstruction, Some(first), msg_first.as_str())],
        "appended special notes tight: first={first} second={second}"
    );
    assert_eq!(
        tight.coverage_notes,
        vec![
            format!("the pooled story facts exceeded 1 entries at {second}; later facts were not recorded"),
            "the footnotePr/endnotePr listings for word/document.xml could not be fully joined (ownership, declarations, or source facts were not fully examined)".to_string(),
        ],
        "appended special notes tight notes: first={first} second={second}"
    );
    assert!(tight.checks_run.contains(&"NOTE-PR-LISTING"));
    assert!(tight.checks_run.contains(&"NOTE-PR-DANGLING"));
}

/// A8 / D6 (part 2): case-variant XML twin fold for merged `contentPart` exemptions, appended
/// note listings (`settings.xml` twins), appended special notes (`footnotes.xml` twins), and
/// tight pooled fact limits & pooled undecodable note loss in both physical spelling orders.
#[test]
fn s0_a8_d6_case_twin_exemptions_notes_and_fact_limits() {
    for (first, second) in [("word/header1.xml", "word/HEADER1.xml"), ("word/HEADER1.xml", "word/header1.xml")] {
        assert_a8_merged_exemptions_order(first, second);
    }
    for (first, second) in [("word/settings.xml", "word/SETTINGS.xml"), ("word/SETTINGS.xml", "word/settings.xml")] {
        assert_a8_settings_listings_order(first, second);
    }
    for (first, second) in [("word/footnotes.xml", "word/FOOTNOTES.xml"), ("word/FOOTNOTES.xml", "word/footnotes.xml")] {
        assert_a8_special_notes_order(first, second);
    }
}

fn assert_a8_positive_content_part_order(first: &str, second: &str) {
    let hdr_with_content_part = |rid: &str| {
        format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{NS_W}" xmlns:r="{NS_R}"><w:p><w:r><w:contentPart r:id="{rid}"/></w:r></w:p></w:hdr>"#)
    };
    let hdr_empty = format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{NS_W}"><w:p/></w:hdr>"#);
    let build_pair = |body1: &str, body2: &str| {
        let mut d = common::Doc::minimal();
        d.add_with_override(first, common::CT_HEADER, body1.as_bytes().to_vec());
        d.add_with_override(second, common::CT_HEADER, body2.as_bytes().to_vec());
        d.link_main("header", "header1.xml");
        d.add_with_override("word/data.xml", "application/xml", b"<root/>".to_vec());
        d.set(
            "word/_rels/header1.xml.rels",
            common::rels_xml(concat!(
                r#"<Relationship Id="rA" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
                r#"<Relationship Id="rB" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
            )),
        );
        d.build()
    };

    // Both twins carry active `w:contentPart` IDs (`rA` in `first`, `rB` in `second`):
    // last nonempty list wins, so `CONTENTPART-TYPE` names `second` and cites `rB`.
    let both = validate_bytes(&build_pair(&hdr_with_content_part("rA"), &hdr_with_content_part("rB")));
    let both_cp: Vec<_> = both
        .findings
        .iter()
        .filter(|f| f.rule == "CONTENTPART-TYPE")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_rb =
        format!("w:contentPart in {second} references word/data.xml (relationship rB), whose content type is application/xml, not text/xml");
    assert_eq!(
        both_cp,
        vec![(Severity::Error, Evidence::ByConstruction, Some(second), expected_rb.as_str())],
        "both active: first={first} second={second}"
    );
    assert!(both.coverage_notes.is_empty(), "both active: first={first} second={second}: {:?}", both.coverage_notes);
    assert!(both.checks_run.contains(&"CONTENTPART-TYPE"));

    // First-only active `w:contentPart` (`rA` in `first`, empty `second`):
    // empty `second` does not clear `rA`, still attributed to `second`'s spelling.
    let first_only = validate_bytes(&build_pair(&hdr_with_content_part("rA"), &hdr_empty));
    let fo_cp: Vec<_> = first_only
        .findings
        .iter()
        .filter(|f| f.rule == "CONTENTPART-TYPE")
        .map(|f| (f.severity, f.evidence, f.part.as_deref(), f.message.as_str()))
        .collect();
    let expected_ra =
        format!("w:contentPart in {second} references word/data.xml (relationship rA), whose content type is application/xml, not text/xml");
    assert_eq!(
        fo_cp,
        vec![(Severity::Error, Evidence::ByConstruction, Some(second), expected_ra.as_str())],
        "first-only active: first={first} second={second}"
    );
    assert!(first_only.coverage_notes.is_empty(), "first-only active: first={first} second={second}: {:?}", first_only.coverage_notes);
    assert!(first_only.checks_run.contains(&"CONTENTPART-TYPE"));
}

/// A8 / D6 (part 3): positive `w:contentPart` IDs across case-variant header twins in both
/// physical spelling orders keep the last nonempty list (`store_relationship_observations`),
/// so `CONTENTPART-TYPE` names the second header and cites its `r:id`.
#[test]
fn s0_a8_d6_case_twin_positive_content_part_ids() {
    for (first, second) in [("word/header1.xml", "word/HEADER1.xml"), ("word/HEADER1.xml", "word/header1.xml")] {
        assert_a8_positive_content_part_order(first, second);
    }
}

fn assert_a10_doc_rels_order(first_name: &str, second_name: &str) {
    let styles_xml = format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{NS_W}"/>"#);
    let hdr_xml = header_xml("<w:p/>");
    let edges_a = common::rels_xml(concat!(
        r#"<Relationship Id="rSt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        r#"<Relationship Id="rHd" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    ));
    let edges_b = common::rels_xml(concat!(
        r#"<Relationship Id="rSt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles2.xml"/>"#,
        r#"<Relationship Id="rHd" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header2.xml"/>"#,
    ));
    let empty_rels = common::rels_xml("");

    // 1. Populated vs empty in both edge placements.
    for edge_in_first in [true, false] {
        let mut d = common::Doc::minimal();
        d.remove("word/_rels/document.xml.rels");
        d.add_with_override("word/styles.xml", common::CT_STYLES, styles_xml.as_bytes().to_vec());
        d.add_with_override("word/header1.xml", common::CT_HEADER, hdr_xml.clone());
        let (first_body, second_body) = if edge_in_first { (&edges_a, &empty_rels) } else { (&empty_rels, &edges_a) };
        d.set(first_name, first_body.clone());
        d.set(second_name, second_body.clone());
        let bytes = d.build();

        let pkg = load_pkg(&bytes, Limits::default());
        assert!(pkg.is_some());
        let Some(pkg) = pkg else { return };
        let rels_order: Vec<&str> =
            pkg.rels.iter().filter(|rp| rp.name.eq_ignore_ascii_case("word/_rels/document.xml.rels")).map(|rp| rp.name.as_str()).collect();
        assert_eq!(rels_order, vec![first_name, second_name]);

        assert_eq!(
            package::rels_part(&pkg, "word/_rels/document.xml.rels").map(|rp| rp.name.as_str()),
            Some(first_name),
            "first={first_name} edge_in_first={edge_in_first}"
        );
        if edge_in_first {
            assert!(
                matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::One(e) if e.name == "word/styles.xml"),
                "first={first_name}"
            );
        } else {
            assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::Absent), "first={first_name}");
        }
        assert_eq!(part_reached(&pkg, "word/header1.xml"), !edge_in_first, "first={first_name} edge_in_first={edge_in_first}");
        assert_eq!(part_reached(&pkg, "word/styles.xml"), !edge_in_first, "first={first_name} edge_in_first={edge_in_first}");

        let graph = PartGraph::new(&pkg);
        assert!(!graph.unknown("word/header1.xml"));
        assert!(!graph.unknown("word/styles.xml"));
        let expected_owners: &[OwnerId] = if edge_in_first { &[] } else { &[OwnerId(0)] };
        assert_eq!(graph.owners("word/header1.xml"), expected_owners, "first={first_name}");
        assert_eq!(graph.owners("word/styles.xml"), expected_owners, "first={first_name}");

        let report = validate_bytes(&bytes);
        assert!(report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "first={first_name} edge_in_first={edge_in_first}: {report:?}");
    }

    // 2. Distinct edges in BOTH twins.
    assert_a10_distinct_doc_rels_order(first_name, second_name, &styles_xml, &hdr_xml, edges_a, edges_b);
}

fn assert_a10_distinct_doc_rels_order(first_name: &str, second_name: &str, styles_xml: &str, hdr_xml: &[u8], edges_a: Vec<u8>, edges_b: Vec<u8>) {
    let mut distinct = common::Doc::minimal();
    distinct.remove("word/_rels/document.xml.rels");
    distinct.add_with_override("word/styles.xml", common::CT_STYLES, styles_xml.as_bytes().to_vec());
    distinct.add_with_override("word/styles2.xml", common::CT_STYLES, styles_xml.as_bytes().to_vec());
    distinct.add_with_override("word/header1.xml", common::CT_HEADER, hdr_xml.to_vec());
    distinct.add_with_override("word/header2.xml", common::CT_HEADER, hdr_xml.to_vec());
    distinct.set(first_name, edges_a);
    distinct.set(second_name, edges_b);
    let d_pkg = load_pkg(&distinct.build(), Limits::default());
    assert!(d_pkg.is_some());
    let Some(d_pkg) = d_pkg else { return };
    let d_graph = PartGraph::new(&d_pkg);
    assert_eq!(package::rels_part(&d_pkg, "word/_rels/document.xml.rels").map(|rp| rp.name.as_str()), Some(first_name));
    assert!(matches!(owner_rel_part(&d_pkg, "word/document.xml", "styles"), Resolution::One(e) if e.name == "word/styles.xml"));
    assert!(!part_reached(&d_pkg, "word/header1.xml"));
    assert!(part_reached(&d_pkg, "word/header2.xml"));
    assert!(!part_reached(&d_pkg, "word/styles.xml"));
    assert!(part_reached(&d_pkg, "word/styles2.xml"));
    assert!(d_graph.owners("word/header1.xml").is_empty());
    assert_eq!(d_graph.owners("word/header2.xml"), &[OwnerId(0)]);
    assert!(d_graph.owners("word/styles.xml").is_empty());
    assert_eq!(d_graph.owners("word/styles2.xml"), &[OwnerId(0)]);
}

fn assert_a10_root_rels_twins(first_root: &str, second_root: &str) {
    let extra_rel = common::rels_xml(r#"<Relationship Id="rExtra" Type="urn:custom/root" Target="word/extra.xml"/>"#);
    for main_first in [true, false] {
        let mut d = common::Doc::minimal();
        d.remove("_rels/.rels");
        d.add_with_override("word/extra.xml", "application/xml", b"<x/>".to_vec());
        if main_first {
            d.set(first_root, common::package_rels_xml());
            d.set(second_root, extra_rel.clone());
        } else {
            d.set(first_root, extra_rel.clone());
            d.set(second_root, common::package_rels_xml());
        }
        let pkg = load_pkg(&d.build(), Limits::default());
        assert!(pkg.is_some());
        let Some(pkg) = pkg else { return };
        let root_order: Vec<&str> = pkg.rels.iter().filter(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels")).map(|rp| rp.name.as_str()).collect();
        assert_eq!(root_order, vec![first_root, second_root]);
        assert!(part_reached(&pkg, "word/document.xml"), "first_root={first_root} main_first={main_first}");
        assert!(part_reached(&pkg, "word/extra.xml"), "first_root={first_root} main_first={main_first}");
    }
}

/// A10 / D1: case-variant `.rels` twins crossing edge placement with actual ZIP entry order.
/// `package::rels_part` / `owner_rel_part` always selects the FIRST physical twin regardless of
/// case spelling, while `reachability` and `PartGraph` follow the LAST physical twin; `_rels/.rels`
/// seeds reachability from ALL twins in every spelling/body order.
#[test]
fn s0_a10_d1_case_variant_rels_twins_and_sidecar() {
    for (first_name, second_name) in
        [("word/_rels/document.xml.rels", "WORD/_RELS/document.xml.rels"), ("WORD/_RELS/document.xml.rels", "word/_rels/document.xml.rels")]
    {
        assert_a10_doc_rels_order(first_name, second_name);
    }
    for (first_root, second_root) in [("_rels/.rels", "_RELS/.rels"), ("_RELS/.rels", "_rels/.rels")] {
        assert_a10_root_rels_twins(first_root, second_root);
    }
}

/// §8.1 sidecar note regression (`360bdc63e`): a valid `word/_rels/document.xml.rels` followed
/// by an unreadable `word/_rels/DOCUMENT.XML.RELS` emits the exact `"declarations could not be
/// read"` note (`package.rs:1874-1879`) and MUST NOT emit an extra `"declarations were not fully
/// examined"` note (`package.rs:1895-1899`), while marking `relationships_incomplete == true`.
/// Contrast: a decodable-but-malformed XML sidecar twin takes the distinct `"declarations were
/// not fully examined"` path with no `"declarations could not be read"` note.
#[test]
fn s0_sidecar_note_unreadable_case_twin_regression() {
    let expected_unreadable = "word/_rels/DOCUMENT.XML.RELS declarations could not be read; dependent absence checks were skipped";
    let expected_malformed = "word/_rels/DOCUMENT.XML.RELS declarations were not fully examined; dependent absence checks were skipped";
    let expected_glossary_unknown = "unknown glossaryDocument selection: glossaryDocument relationships were not fully examined; no owner was established by selection; independently typed roots remain checkable";

    // 1. Valid lowercase sidecar followed by invalid-UTF-8 uppercase sidecar (`vec![0xffu8]`).
    let mut undec = common::Doc::minimal();
    undec.set("word/_rels/document.xml.rels", common::rels_xml(""));
    undec.set("word/_rels/DOCUMENT.XML.RELS", vec![0xffu8]);
    let undec_bytes = undec.build();

    let mut load_acc = Acc::with_limits(Limits::default());
    let pkg = package::load(&undec_bytes, &mut load_acc);
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(package::relationships_incomplete(&pkg, "word/document.xml"));
    let load_report = load_acc.finish();
    assert_eq!(load_report.coverage_notes, vec![expected_unreadable, expected_glossary_unknown]);
    assert!(!load_report.coverage_notes.iter().any(|n| n.contains("declarations were not fully examined")));

    let full_report = validate_bytes(&undec_bytes);
    assert_eq!(full_report.coverage_notes.first().map(String::as_str), Some(expected_unreadable));
    assert_eq!(full_report.coverage_notes.iter().filter(|n| n.as_str() == expected_unreadable).count(), 1);
    assert!(
        !full_report.coverage_notes.iter().any(|n| n.contains("declarations were not fully examined")),
        "unreadable sidecar must not also emit not-fully-examined note: {:?}",
        full_report.coverage_notes
    );
    assert!(full_report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"), "{full_report:?}");
    assert!(
        full_report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/_rels/DOCUMENT.XML.RELS")),
        "{full_report:?}"
    );

    // 2. Valid lowercase sidecar followed by corrupt-deflate uppercase sidecar (`blank_entry`,
    // `decoded == None`).
    let mut corrupt_doc = common::Doc::minimal();
    corrupt_doc.set("word/_rels/document.xml.rels", common::rels_xml(""));
    corrupt_doc.set("word/_rels/DOCUMENT.XML.RELS", common::rels_xml(""));
    let corrupt_bytes = common::corrupt_entry_data(&corrupt_doc.build(), "word/_rels/DOCUMENT.XML.RELS");
    let mut corrupt_acc = Acc::with_limits(Limits::default());
    let corrupt_pkg = package::load(&corrupt_bytes, &mut corrupt_acc);
    assert!(corrupt_pkg.is_some());
    let Some(corrupt_pkg) = corrupt_pkg else { return };
    assert!(package::relationships_incomplete(&corrupt_pkg, "word/document.xml"));
    let corrupt_load_report = corrupt_acc.finish();
    assert_eq!(
        corrupt_load_report.coverage_notes,
        vec!["part word/_rels/DOCUMENT.XML.RELS could not be decompressed and was not checked", expected_unreadable, expected_glossary_unknown,]
    );
    let corrupt_full = validate_bytes(&corrupt_bytes);
    assert!(!corrupt_full.coverage_notes.iter().any(|n| n.contains("declarations were not fully examined")), "{:?}", corrupt_full.coverage_notes);

    // 3. Contrast: decodable-but-malformed XML uppercase sidecar hits the distinct
    // `declarations were not fully examined` path (`package.rs:1895-1899`) with no
    // `declarations could not be read` note.
    let mut malformed_doc = common::Doc::minimal();
    malformed_doc.set("word/_rels/document.xml.rels", common::rels_xml(""));
    malformed_doc.set(
        "word/_rels/DOCUMENT.XML.RELS",
        br#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><broken"#.to_vec(),
    );
    let malformed_bytes = malformed_doc.build();
    let mut mal_acc = Acc::with_limits(Limits::default());
    let mal_pkg = package::load(&malformed_bytes, &mut mal_acc);
    assert!(mal_pkg.is_some());
    let Some(mal_pkg) = mal_pkg else { return };
    assert!(package::relationships_incomplete(&mal_pkg, "word/document.xml"));
    let mal_load_report = mal_acc.finish();
    assert_eq!(mal_load_report.coverage_notes, vec![expected_malformed, expected_glossary_unknown]);
    assert!(!mal_load_report.coverage_notes.iter().any(|n| n.contains("declarations could not be read")));
    let mal_full = validate_bytes(&malformed_bytes);
    assert_eq!(mal_full.coverage_notes.first().map(String::as_str), Some(expected_malformed));
    assert!(!mal_full.coverage_notes.iter().any(|n| n.contains("declarations could not be read")));
}

/// D2, D3, D4: pin main's leading-slash reachability, conflicting content-type, and
/// parameterized main content-type disagreements unchanged (D5 lives in its own test below).
#[test]
fn s0_d2_d3_d4_existing_disagreements_pins() {
    // D2: leading-slash target (`/%2Fword/custom.xml` -> `/word/custom.xml`) is seen by
    // `part_reached` (`reachable_trimmed`), yet NOT in raw `pkg.reachable`, so `report_malformed`
    // grades a malformed non-role XML part there as Warning (`XML_MALFORMED_UNUSED`) instead of Error.
    let mut d2 = common::Doc::minimal();
    d2.add_with_override("word/custom.xml", "application/xml", b"<broken".to_vec());
    d2.set_doc_rels(r#"<Relationship Id="rC" Type="urn:custom/link" Target="/%2Fword/custom.xml"/>"#);
    let d2_bytes = d2.build();
    let d2_pkg = load_pkg(&d2_bytes, Limits::default());
    assert!(d2_pkg.is_some());
    let Some(d2_pkg) = d2_pkg else { return };
    assert!(part_reached(&d2_pkg, "word/custom.xml"), "part_reached ignores leading slash");
    assert!(!d2_pkg.reachable.contains("word/custom.xml"), "raw pkg.reachable keeps leading slash");
    assert!(d2_pkg.reachable.contains("/word/custom.xml"));
    let d2_report = validate_bytes(&d2_bytes);
    let mal = d2_report.findings.iter().find(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/custom.xml"));
    assert!(mal.is_some(), "{d2_report:?}");
    let Some(mal) = mal else { return };
    assert_eq!(mal.severity, Severity::Warning, "raw pkg.reachable miss keeps XML_MALFORMED_UNUSED Warning");

    // D3: conflicting content types — `ContentTypes::of` takes the last declaration (so
    // `owner_scopes` treats the part as a glossary root), while `established` returns false and
    // `find_by_type` returns `Resolution::Unknown`.
    let mut d3 = common::Doc::minimal();
    let conflict_ct = format!(
        concat!(
            r#"<?xml version="1.0"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
            r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
            r#"<Default Extension="xml" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/document.xml" ContentType="{main}"/>"#,
            r#"<Override PartName="/word/glossary/conflict.xml" ContentType="application/xml"/>"#,
            r#"<Override PartName="/word/glossary/conflict.xml" ContentType="{gloss}"/>"#,
            r#"</Types>"#,
        ),
        main = common::CT_MAIN,
        gloss = common::CT_GLOSSARY
    );
    d3.set("[Content_Types].xml", conflict_ct);
    d3.set("word/glossary/conflict.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{NS_W}"><w:docParts/></w:glossaryDocument>"#));
    let d3_pkg = load_pkg(&d3.build(), Limits::default());
    assert!(d3_pkg.is_some());
    let Some(d3_pkg) = d3_pkg else { return };
    assert_eq!(d3_pkg.content_types.of("word/glossary/conflict.xml"), Some(package::GLOSSARY_CONTENT_TYPE));
    assert!(!d3_pkg.content_types.established("word/glossary/conflict.xml", package::GLOSSARY_CONTENT_TYPE));
    assert!(d3_pkg.content_types.could_be("word/glossary/conflict.xml", package::GLOSSARY_CONTENT_TYPE));
    assert!(owner_scopes(&d3_pkg).contains(&OwnerContext::Glossary("word/glossary/conflict.xml".to_string())));
    assert!(matches!(find_by_type(&d3_pkg, package::GLOSSARY_CONTENT_TYPE), Resolution::Unknown(_)));

    // D4: main content type with parameters (`...main+xml; charset=utf-8`) counts as XML
    // (`of_is_xml == true`, `is_xml_part == true`), yet fails `is_main_typed` (`CT-MAIN-TYPE`).
    let mut d4 = common::Doc::minimal();
    let param_ct = format!("{}; charset=utf-8", common::CT_MAIN);
    d4.set("[Content_Types].xml", common::content_types_xml(&[], &[("/word/document.xml", &param_ct)]));
    let d4_bytes = d4.build();
    let d4_pkg = load_pkg(&d4_bytes, Limits::default());
    assert!(d4_pkg.is_some());
    let Some(d4_pkg) = d4_pkg else { return };
    assert!(d4_pkg.content_types.of_is_xml("word/document.xml"));
    assert!(package::is_xml_part(&d4_pkg, "word/document.xml"));
    assert!(!is_main_typed(&d4_pkg, "word/document.xml"));
    let d4_report = validate_bytes(&d4_bytes);
    assert!(d4_report.findings.iter().any(|f| f.rule == "CT-MAIN-TYPE" && f.part.as_deref() == Some("word/document.xml")), "{d4_report:?}");
}

fn assert_d5_definition_source(fn_xml: &str, dup_first: bool) {
    let mut d5_def = common::Doc::minimal();
    d5_def.set_document(r#"<w:p><w:r><w:footnoteReference w:id="99"/></w:r></w:p>"#);
    if dup_first {
        d5_def.add_with_override("word/FOOTNOTES.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
        d5_def.set("word/XOOTNOTES.xml", fn_xml.as_bytes().to_vec());
        d5_def.add_with_override("word/footnotes.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
    } else {
        d5_def.add_with_override("word/footnotes.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
        d5_def.add_with_override("word/FOOTNOTES.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
        d5_def.set("word/XOOTNOTES.xml", fn_xml.as_bytes().to_vec());
    }
    d5_def.link_main("footnotes", "footnotes.xml");
    let bytes = common::replace_all(&d5_def.build(), b"word/XOOTNOTES.xml", b"word/FOOTNOTES.xml");
    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(pkg.collapsed_names.contains("word/FOOTNOTES.xml"));
    assert!(!pkg.collapsed_names.contains("word/footnotes.xml"));
    assert!(package::has_collapsed_name(&pkg, "word/footnotes.xml"));
    let expected_selected = if dup_first { "word/FOOTNOTES.xml" } else { "word/footnotes.xml" };
    assert!(matches!(package::entry_by_name(&pkg, "word/footnotes.xml"), Resolution::One(e) if e.name == expected_selected));

    let xml = check_xml(&pkg, &mut Acc::with_limits(Limits::default()));
    let mut join_acc = Acc::with_limits(Limits::default());
    let completion =
        check_owned_ids(&pkg, &xml, "footnotes", package::FOOTNOTES_CONTENT_TYPE, |f| &f.footnote_defs, |f| &f.footnote_refs, &mut join_acc);
    let join_report = join_acc.finish();
    let full_report = validate_bytes(&bytes);
    assert!(full_report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
    assert!(full_report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"));

    assert_eq!(completion.active, !dup_first, "dup_first={dup_first}");
    assert!(completion.skipped, "dup_first={dup_first}");
    assert_eq!(completion.ran(), !dup_first, "dup_first={dup_first}");
    assert_eq!(join_report.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")), !dup_first);
    assert_eq!(full_report.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")), !dup_first);
    assert_eq!(full_report.checks_run.contains(&"REF-NOTE"), !dup_first);
}

fn assert_d5_reference_source(fn_xml: &str, with_positive_ref: bool, dup_last: bool) {
    let hdr_plain = header_xml("<w:p/>");
    let hdr_with_fn_ref = header_xml(r#"<w:p><w:r><w:footnoteReference w:id="99"/></w:r></w:p>"#);
    let mut d5_ref = common::Doc::minimal();
    if with_positive_ref {
        d5_ref.add_linked("word/footnotes.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
    }
    let last_body = if with_positive_ref { hdr_with_fn_ref } else { hdr_plain.clone() };
    if dup_last {
        d5_ref.add_with_override("word/header1.xml", common::CT_HEADER, hdr_plain);
        d5_ref.add_with_override("word/HEADER1.xml", common::CT_HEADER, last_body.clone());
        d5_ref.set("word/XEADER1.xml", last_body);
    } else {
        d5_ref.add_with_override("word/HEADER1.xml", common::CT_HEADER, hdr_plain.clone());
        d5_ref.set("word/XEADER1.xml", hdr_plain);
        d5_ref.add_with_override("word/header1.xml", common::CT_HEADER, last_body);
    }
    d5_ref.link_main("header", "header1.xml");
    let bytes = common::replace_all(&d5_ref.build(), b"word/XEADER1.xml", b"word/HEADER1.xml");
    let pkg = load_pkg(&bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(pkg.collapsed_names.contains("word/HEADER1.xml"));
    assert!(!pkg.collapsed_names.contains("word/header1.xml"));
    assert!(package::has_collapsed_name(&pkg, "word/header1.xml"));

    let xml = check_xml(&pkg, &mut Acc::with_limits(Limits::default()));
    let expected_facts_name = if dup_last { "word/HEADER1.xml" } else { "word/header1.xml" };
    assert_eq!(xml.parts.get(&PartId::new("word/header1.xml")).map(|p| p.name.as_str()), Some(expected_facts_name));

    let mut join_acc = Acc::with_limits(Limits::default());
    let completion =
        check_owned_ids(&pkg, &xml, "footnotes", package::FOOTNOTES_CONTENT_TYPE, |f| &f.footnote_defs, |f| &f.footnote_refs, &mut join_acc);
    let join_report = join_acc.finish();
    let full_report = validate_bytes(&bytes);
    assert!(full_report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
    assert!(full_report.findings.iter().any(|f| f.rule == "PKG-CASE-COLLISION"));

    assert_eq!(completion.skipped, dup_last, "with_positive_ref={with_positive_ref} dup_last={dup_last}");
    assert_eq!(completion.active, with_positive_ref, "with_positive_ref={with_positive_ref} dup_last={dup_last}");
    assert_eq!(completion.ran(), with_positive_ref || !dup_last, "with_positive_ref={with_positive_ref} dup_last={dup_last}");
    assert_eq!(join_report.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some(expected_facts_name)), with_positive_ref);
    assert_eq!(full_report.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some(expected_facts_name)), with_positive_ref);
    assert_eq!(full_report.checks_run.contains(&"REF-NOTE"), with_positive_ref || !dup_last);
    assert_eq!(full_report.checks_run.contains(&"ID-COMMENT-REF"), !dup_last);
}

/// D5: `check_owned_ids` checks `pkg.collapsed_names.contains(...)` using EXACT case on BOTH
/// the definition source (`&entry.name`) and the reference source (`&facts.name`), whereas
/// `has_unique_rels_owner` checks ASCII case-insensitive `has_collapsed_name`. Every case uses
/// a real ZIP duplicate + case twin so `package::load` populates both `collapsed_names` sets.
#[test]
fn s0_d5_collapsed_name_exact_vs_case_insensitive_pins() {
    let fn_xml = format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{NS_W}"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#);
    for dup_first in [false, true] {
        assert_d5_definition_source(&fn_xml, dup_first);
    }

    // D5(a2) Definition source with a non-duplicated third spelling last (`word/Footnotes.xml`) so
    // neither `entry.name` nor `facts.name` exact-matches `collapsed_names = {"word/FOOTNOTES.xml"}`.
    let mut d5_def3 = common::Doc::minimal();
    d5_def3.set_document(r#"<w:p><w:r><w:footnoteReference w:id="99"/></w:r></w:p>"#);
    d5_def3.add_with_override("word/footnotes.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
    d5_def3.add_with_override("word/FOOTNOTES.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
    d5_def3.set("word/XOOTNOTES.xml", fn_xml.as_bytes().to_vec());
    d5_def3.add_with_override("word/Footnotes.xml", common::CT_FOOTNOTES, fn_xml.as_bytes().to_vec());
    d5_def3.link_main("footnotes", "footnotes.xml");
    let def3_bytes = common::replace_all(&d5_def3.build(), b"word/XOOTNOTES.xml", b"word/FOOTNOTES.xml");
    let def3_pkg = load_pkg(&def3_bytes, Limits::default());
    assert!(def3_pkg.is_some());
    let Some(def3_pkg) = def3_pkg else { return };
    assert!(def3_pkg.collapsed_names.contains("word/FOOTNOTES.xml"));
    assert!(package::has_collapsed_name(&def3_pkg, "word/footnotes.xml"));
    let def3_xml = check_xml(&def3_pkg, &mut Acc::with_limits(Limits::default()));
    let mut def3_acc = Acc::with_limits(Limits::default());
    let def3_comp = check_owned_ids(
        &def3_pkg,
        &def3_xml,
        "footnotes",
        package::FOOTNOTES_CONTENT_TYPE,
        |f| &f.footnote_defs,
        |f| &f.footnote_refs,
        &mut def3_acc,
    );
    assert!(def3_comp.active && !def3_comp.skipped && def3_comp.ran());
    assert!(def3_acc.finish().findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")));
    let def3_full = validate_bytes(&def3_bytes);
    assert!(def3_full.findings.iter().any(|f| f.rule == "REF-NOTE" && f.part.as_deref() == Some("word/document.xml")));
    assert!(def3_full.checks_run.contains(&"REF-NOTE"));

    for (with_positive_ref, dup_last) in [(false, false), (false, true), (true, false), (true, true)] {
        assert_d5_reference_source(&fn_xml, with_positive_ref, dup_last);
    }

    // Contrast: `has_collapsed_name` (used by `has_unique_rels_owner`) is ASCII case-insensitive.
    let dup_bytes = build_unique_owner_fixture(true, false);
    let dup_pkg = load_pkg(&dup_bytes, Limits::default());
    assert!(dup_pkg.is_some());
    let Some(dup_pkg) = dup_pkg else { return };
    assert!(package::has_collapsed_name(&dup_pkg, "WORD/HEADER1.XML"));
    assert!(!has_unique_rels_owner(&dup_pkg, "WORD/HEADER1.XML"));
}

// ---------- S0-T5b: A11-A13, A15-A16 competing mains, fallback, overlapping roles, and media ----------

/// A11: when only the selected main's spelling changes beside an inert extra main, the
/// `CT-DUP-MAIN` coverage note changes with that exact spelling; targeted extra mains and
/// no-main packages keep their distinct finding messages.
#[test]
fn s0_a11_competing_main_anchor_spelling_and_messages() {
    for main_spelling in ["word/document.xml", "word/Document.xml"] {
        let mut d = common::Doc::minimal();
        d.remove("word/document.xml");
        d.remove("word/_rels/document.xml.rels");
        let ct_xml = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                r#"<Override PartName="/{main_spelling}" ContentType="{main_ct}"/>"#,
                r#"<Override PartName="/word/extra.xml" ContentType="{main_ct}"/>"#,
                r#"</Types>"#,
            ),
            main_spelling = main_spelling,
            main_ct = common::CT_MAIN,
        );
        d.set("[Content_Types].xml", ct_xml);
        d.set(
            "_rels/.rels",
            common::rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{main_spelling}"/>"#
            )),
        );
        d.set(main_spelling, common::document_xml("<w:p/>"));
        d.set(&package::rels_part_name(main_spelling), common::rels_xml(""));
        d.set("word/extra.xml", common::document_xml("<w:p/>"));

        let report = validate_bytes(&d.build());
        assert_eq!(report.verdict, Verdict::Pass, "main={main_spelling}: {report:?}");
        assert!(!report.findings.iter().any(|f| f.rule == "CT-DUP-MAIN"), "{report:?}");
        assert_eq!(
            report.coverage_notes,
            vec![format!(
                "CT-DUP-MAIN: word/extra.xml also carries the main document content type; the package officeDocument relationship selects {main_spelling}"
            )]
        );
    }

    // Targeted extra main beside an established main emits the "reaches a different part" finding.
    let mut targeted = common::Doc::minimal();
    targeted.add_with_override("word/extra.xml", common::CT_MAIN, common::document_xml("<w:p/>"));
    targeted.set_doc_rels(r#"<Relationship Id="rX" Type="urn:custom/link" Target="extra.xml"/>"#);
    let t_report = validate_bytes(&targeted.build());
    assert!(
        t_report.findings.iter().any(|f| {
            f.rule == "CT-DUP-MAIN"
                && f.part.as_deref() == Some("word/extra.xml")
                && f.message
                    == "word/extra.xml carries the main document content type, but the package's officeDocument relationship reaches a different part; a package may have only one main document"
        }),
        "{t_report:?}"
    );

    // No selected main with two main-typed parts emits the "alongside another part" finding.
    let mut no_main = common::Doc::minimal();
    no_main.set("_rels/.rels", common::rels_xml(""));
    no_main.add_with_override("word/extra.xml", common::CT_MAIN, common::document_xml("<w:p/>"));
    let nm_report = validate_bytes(&no_main.build());
    assert!(
        nm_report.findings.iter().any(|f| {
            f.rule == "CT-DUP-MAIN"
                && f.part.as_deref() == Some("word/extra.xml")
                && f.message
                    == "word/extra.xml carries a main document content type alongside another part; a package may have only one main document"
        }),
        "{nm_report:?}"
    );
}

/// A12: fallback-scope edge cases — unreadable settings twin triggers the exact NOTE-PR loss note;
/// comments-typed part with no story role triggers exact comment-threading loss notes; a
/// non-comments part with no story role does not.
#[test]
fn s0_a12_fallback_scope_settings_and_commentex_notes() {
    // 1. Unreadable settings twin in fallback scope (no main/glossary root, reachable via `_rels/.rels`)
    // causes `note_sources_complete` to fail on the physical unreadable twin `word/SETTINGS.xml`,
    // withholding NOTE-PR-LISTING and emitting the exact NOTE-PR loss note.
    let mut settings_fb = common::Doc::minimal();
    settings_fb.remove("word/document.xml");
    settings_fb.remove("word/_rels/document.xml.rels");
    settings_fb.set(
        "_rels/.rels",
        common::rels_xml(concat!(
            r#"<Relationship Id="rS" Type="urn:custom/settings" Target="word/settings.xml"/>"#,
            r#"<Relationship Id="rF" Type="urn:custom/footnotes" Target="word/footnotes.xml"/>"#,
        )),
    );
    settings_fb.add_with_override("word/settings.xml", common::CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"/>"#));
    settings_fb.add_with_override("word/SETTINGS.xml", common::CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{NS_W}"/>"#));
    settings_fb.add_with_override(
        "word/footnotes.xml",
        common::CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{NS_W}"><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote></w:footnotes>"#),
    );
    let corrupt_settings = common::corrupt_entry_data(&settings_fb.build(), "word/SETTINGS.xml");
    let sf_pkg = load_pkg(&corrupt_settings, Limits::default());
    assert!(sf_pkg.is_some());
    let Some(sf_pkg) = sf_pkg else { return };
    assert_eq!(owner_scopes(&sf_pkg), vec![OwnerContext::Fallback]);
    let sf_report = validate_bytes(&corrupt_settings);
    assert!(!sf_report.findings.iter().any(|f| f.rule == "NOTE-PR-LISTING"), "{sf_report:?}");
    assert!(
        sf_report.coverage_notes.iter().any(|n| {
            n == "the footnotePr/endnotePr listings for the package could not be fully joined (ownership, declarations, or source facts were not fully examined)"
        }),
        "{:?}",
        sf_report.coverage_notes
    );

    let comment_ex_xml = concat!(
        r#"<?xml version="1.0"?>"#,
        r#"<w15:commentsEx xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml">"#,
        r#"<w15:commentEx w15:paraId="00000001"/>"#,
        r#"</w15:commentsEx>"#,
    );

    // 2. Comments-typed part with no story role in fallback scope emits both exact notes and withholds COMMENTEX-LINK.
    let mut comments_no_role = common::Doc::minimal();
    comments_no_role.remove("_rels/.rels");
    comments_no_role.remove("word/document.xml");
    comments_no_role.remove("word/_rels/document.xml.rels");
    comments_no_role.add_with_override("word/commentsExtended.xml", common::CT_COMMENTS_EXT, comment_ex_xml);
    comments_no_role.add_with_override("word/comments.xml", common::CT_COMMENTS, format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{NS_W}"/>"#));
    let cnr_report = validate_bytes(&comments_no_role.build());
    assert!(!cnr_report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "{cnr_report:?}");
    assert!(
        cnr_report.coverage_notes.iter().any(|n| {
            n == "comment-threading paragraphs for the package could not be fully checked: contributing source word/comments.xml had unresolved ownership or was not fully examined"
        }),
        "{:?}",
        cnr_report.coverage_notes
    );
    assert!(
        cnr_report.coverage_notes.iter().any(|n| {
            n == "comment-threading paragraphs for the package could not be fully checked (comments ownership or source facts were not fully examined)"
        }),
        "{:?}",
        cnr_report.coverage_notes
    );

    // 3. Non-comments part with no story role in fallback scope emits no comment-threading loss notes and fires COMMENTEX-LINK.
    let mut other_no_role = common::Doc::minimal();
    other_no_role.remove("_rels/.rels");
    other_no_role.remove("word/document.xml");
    other_no_role.remove("word/_rels/document.xml.rels");
    other_no_role.add_with_override("word/commentsExtended.xml", common::CT_COMMENTS_EXT, comment_ex_xml);
    other_no_role.add_with_override("word/other.xml", "application/xml", b"<other/>".to_vec());
    let onr_report = validate_bytes(&other_no_role.build());
    assert!(onr_report.findings.iter().any(|f| f.rule == "COMMENTEX-LINK"), "{onr_report:?}");
    assert!(!onr_report.coverage_notes.iter().any(|n| n.starts_with("comment-threading paragraphs for")), "{:?}", onr_report.coverage_notes);
}

/// A13 (X8 documentation pin): a part with overlapping roles (styles targeting `word/media/x.png`
/// holding UTF-8 XML, or styles targeting `[Content_Types].xml`) is decoded and checked in full by
/// the styles check while keeping media / manifest checks intact.
#[test]
fn s0_a13_overlapping_roles_styles_on_media_and_manifest() {
    let dup_styles = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:styles xmlns:w="{NS_W}"><w:style w:type="paragraph" w:styleId="Dup"/><w:style w:type="paragraph" w:styleId="Dup"/></w:styles>"#
    );

    // 1. Styles relationship to `word/media/x.png` holding UTF-8 styles XML.
    let mut media_styles = common::Doc::minimal();
    media_styles.set("[Content_Types].xml", common::content_types_xml(&[("png", "image/png")], &[]));
    media_styles.set("word/media/x.png", dup_styles.as_bytes().to_vec());
    media_styles.link_main("styles", "media/x.png");
    let ms_report = validate_bytes(&media_styles.build());
    assert_eq!(ms_report.verdict, Verdict::Fail, "{ms_report:?}");
    assert!(
        ms_report.findings.iter().any(|f| f.rule == "STYLE-DUP-ID" && f.part.as_deref() == Some("word/media/x.png")),
        "styles check must read word/media/x.png XML: {ms_report:?}"
    );
    assert!(
        ms_report.findings.iter().any(|f| f.rule == "MEDIA-MAGIC" && f.part.as_deref() == Some("word/media/x.png")),
        "MEDIA-MAGIC must also report word/media/x.png: {ms_report:?}"
    );

    // 2. Styles relationship to `[Content_Types].xml`: the manifest is selected as styles and
    // yields empty style definitions, so a referenced style triggers REF-STYLE.
    let mut ct_styles = common::Doc::minimal();
    ct_styles.set_document(r#"<w:p><w:pPr><w:pStyle w:val="MissingStyle"/></w:pPr><w:r><w:t>Hi</w:t></w:r></w:p>"#);
    ct_styles.link_main("styles", "/[Content_Types].xml");
    let ct_bytes = ct_styles.build();
    let pkg = load_pkg(&ct_bytes, Limits::default());
    assert!(pkg.is_some());
    let Some(pkg) = pkg else { return };
    assert!(matches!(owner_rel_part(&pkg, "word/document.xml", "styles"), Resolution::One(e) if e.name == "[Content_Types].xml"));
    let ct_report = validate_bytes(&ct_bytes);
    assert!(ct_report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.message.contains("MissingStyle")), "{ct_report:?}");
}

fn s0_test_jpeg(side: u32) -> Option<Vec<u8>> {
    let pixels = vec![128u8; (side * side * 3) as usize];
    let image = codecs::Image::from_u8(side, side, codecs::ChannelLayout::Rgb, pixels).ok()?;
    codecs::encode(&image, Format::Jpeg, &codecs::EncodeOptions::default()).ok()
}

fn s0_drawing_para(rel_id: &str, doc_pr_id: u32) -> String {
    format!(
        concat!(
            r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="4000" cy="4000"/>"#,
            r#"<wp:docPr id="{doc_pr_id}" name="Drawing"/>"#,
            r#"<a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">"#,
            r#"<a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
            r#"<pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture">"#,
            r#"<pic:blipFill><a:blip r:embed="{rel_id}"/></pic:blipFill>"#,
            r#"</pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
        ),
        doc_pr_id = doc_pr_id,
        rel_id = rel_id
    )
}

/// A15: a proven-unused mismatched media part skips alternate-image assessment and consumes ZERO
/// decode budget, leaving the full allowance for a neighbouring in-use mismatched image. (Pins
/// observable assessment and budget effects only; `codecs::detect` call count on unused parts is
/// not observable without production instrumentation.)
#[test]
fn s0_a15_unused_media_mismatch_spends_no_decode_budget() {
    let jpeg = s0_test_jpeg(16);
    assert!(jpeg.is_some(), "JPEG fixture must encode");
    let Some(jpeg) = jpeg else { return };

    let mut rem = 1u64 << 24;
    let measured = decode_alternate_image(Format::Jpeg, &jpeg, 1 << 24, &mut rem);
    assert!(matches!(measured, Ok(AlternateAssessment::Usable)));
    let jpeg_cost = (1u64 << 24) - rem;
    assert!(jpeg_cost > 0);

    let build_pkg = |draw_first: bool| {
        let mut d = common::Doc::minimal();
        d.set("[Content_Types].xml", common::content_types_xml(&[("png", "image/png")], &[]));
        let mut body = String::new();
        let mut rels = String::new();
        if draw_first {
            body.push_str(&s0_drawing_para("rImg1", 1));
            rels.push_str(
                r#"<Relationship Id="rImg1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/first.png"/>"#,
            );
        }
        body.push_str(&s0_drawing_para("rImg2", 2));
        rels.push_str(
            r#"<Relationship Id="rImg2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/drawn.png"/>"#,
        );
        d.set_document(&body);
        d.set_doc_rels(&rels);
        d.set("word/media/first.png", jpeg.clone());
        d.set("word/media/drawn.png", jpeg.clone());
        d.build()
    };

    fn all_findings(r: &Report) -> Vec<(&'static str, Severity, Evidence, Option<&str>, &str)> {
        r.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.as_deref(), f.message.as_str())).collect()
    }

    // Unused `first.png` spends 0 decode bytes, so `drawn.png` gets the exact `jpeg_cost` budget.
    let unused_report = validate_bytes_limited(&build_pkg(false), Limits { total_bytes: jpeg_cost, ..Limits::default() });
    assert_eq!(unused_report.verdict, Verdict::Pass, "{unused_report:?}");
    assert!(unused_report.coverage_notes.is_empty(), "{:?}", unused_report.coverage_notes);
    assert_eq!(
        all_findings(&unused_report),
        vec![
            (
                "MEDIA-MAGIC",
                Severity::Warning,
                Evidence::Inferred,
                Some("word/media/drawn.png"),
                "word/media/drawn.png does not have the magic bytes of a png file",
            ),
            (
                "MEDIA-MAGIC",
                Severity::Warning,
                Evidence::Inferred,
                Some("word/media/first.png"),
                "word/media/first.png does not have the magic bytes of a png file",
            ),
        ]
    );

    // Control: when `first.png` IS drawn under the exact same `jpeg_cost` budget, assessing it
    // exhausts the budget and stops assessment of `drawn.png`.
    let both_drawn = validate_bytes_limited(&build_pkg(true), Limits { total_bytes: jpeg_cost, ..Limits::default() });
    assert_eq!(both_drawn.verdict, Verdict::Incomplete, "{both_drawn:?}");
    assert_eq!(
        all_findings(&both_drawn),
        vec![(
            "MEDIA-MAGIC",
            Severity::Warning,
            Evidence::Inferred,
            Some("word/media/first.png"),
            "word/media/first.png does not have the magic bytes of a png file",
        )]
    );
    assert_eq!(
        both_drawn.coverage_notes,
        vec![
            "MEDIA-MAGIC: alternate image assessment stopped at word/media/drawn.png at a validator bound (alternate image decode budget); the pixels there were not assessed, so the signature mismatch was not graded",
        ]
    );
}

fn s0_multi_graph_tiff(nodes: &[(Vec<usize>, Option<(u16, usize)>, Option<usize>, Vec<(u16, u16, u32, u32)>)]) -> Vec<u8> {
    let mut dir_offsets = Vec::with_capacity(nodes.len());
    let mut at = 8u32;
    for (subs, ptr, _, extras) in nodes {
        dir_offsets.push(at);
        let count = 9 + usize::from(!subs.is_empty()) + usize::from(ptr.is_some()) + extras.len();
        at += 6 + 12 * count as u32;
    }
    let mut sub_array_offsets = vec![0u32; nodes.len()];
    for (idx, (subs, _, _, _)) in nodes.iter().enumerate() {
        if subs.len() > 1 {
            sub_array_offsets[idx] = at;
            at += 4 * subs.len() as u32;
        }
    }
    let strip_offset = at;
    let mut bytes = b"II*\0\x08\0\0\0".to_vec();
    for (idx, (subs, ptr, next, extras)) in nodes.iter().enumerate() {
        let mut entries: Vec<(u16, u16, u32, u32)> = vec![
            (256, 4, 1, 1),
            (257, 4, 1, 1),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (273, 4, 1, strip_offset),
            (277, 3, 1, 1),
            (278, 4, 1, 1),
            (279, 4, 1, 1),
        ];
        if subs.len() == 1 {
            entries.push((330, 4, 1, dir_offsets[subs[0]]));
        } else if subs.len() > 1 {
            entries.push((330, 4, subs.len() as u32, sub_array_offsets[idx]));
        }
        if let Some((tag, target)) = *ptr {
            entries.push((tag, 4, 1, dir_offsets[target]));
        }
        entries.extend_from_slice(extras);
        bytes.extend((entries.len() as u16).to_le_bytes());
        for (tag, ty, count, val) in entries {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(ty.to_le_bytes());
            bytes.extend(count.to_le_bytes());
            bytes.extend(val.to_le_bytes());
        }
        bytes.extend(next.map_or(0, |target| dir_offsets[target]).to_le_bytes());
    }
    for (subs, _, _, _) in nodes {
        if subs.len() > 1 {
            for &target in subs {
                bytes.extend(dir_offsets[target].to_le_bytes());
            }
        }
    }
    assert_eq!(bytes.len() as u32, strip_offset);
    bytes.push(0x7f);
    bytes
}

/// A16: paused TIFF walk beside a JPEG neighbour in both entry orders — under a tight allowance
/// insufficient for both initial steps, exact per-order results diverge by ZIP entry order; once
/// the initial allowance covers both, both entry orders produce identical findings and notes.
#[test]
fn s0_a16_paused_tiff_walks_tight_vs_sufficient_budget_both_orders() {
    type Node = (Vec<usize>, Option<(u16, usize)>, Option<usize>, Vec<(u16, u16, u32, u32)>);
    let plain = |subs: Vec<usize>| -> Node { (subs, None, None, Vec::new()) };
    let malformed_dir: Node = (vec![], None, None, vec![(40000, 4, 1, 1), (40000, 4, 1, 2)]);
    let mut nodes = vec![plain(vec![1]), malformed_dir.clone()];
    let b1 = nodes.len();
    for step in 0..11 {
        let child = if step + 1 < 11 { vec![b1 + step + 1] } else { Vec::new() };
        nodes.push(plain(child));
    }
    nodes[0].0.push(b1);
    let paused_tiff = s0_multi_graph_tiff(&nodes);
    let base_tiff = s0_multi_graph_tiff(&[plain(vec![1, 1]), malformed_dir]);

    let jpeg = s0_test_jpeg(16);
    assert!(jpeg.is_some());
    let Some(jpeg) = jpeg else { return };

    let mut tiff_rem = 1u64 << 24;
    assert!(matches!(
        decode_alternate_image(Format::Tiff, &base_tiff, 1 << 24, &mut tiff_rem),
        Ok(AlternateAssessment::IncompleteTiffDirectory(None))
    ));
    let base_tiff_cost = (1u64 << 24) - tiff_rem;
    let mut jpeg_rem = 1u64 << 24;
    assert!(matches!(decode_alternate_image(Format::Jpeg, &jpeg, 1 << 24, &mut jpeg_rem), Ok(AlternateAssessment::Usable)));
    let jpeg_cost = (1u64 << 24) - jpeg_rem;

    let build_pair = |tiff_first: bool| {
        let mut d = common::Doc::minimal();
        d.set("[Content_Types].xml", common::content_types_xml(&[("png", "image/png")], &[]));
        let body = format!("{}{}", s0_drawing_para("rTiff", 1), s0_drawing_para("rJpeg", 2));
        d.set_document(&body);
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rTiff" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/tiff.png"/>"#,
            r#"<Relationship Id="rJpeg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/jpeg.png"/>"#,
        ));
        if tiff_first {
            d.set("word/media/tiff.png", paused_tiff.clone());
            d.set("word/media/jpeg.png", jpeg.clone());
        } else {
            d.set("word/media/jpeg.png", jpeg.clone());
            d.set("word/media/tiff.png", paused_tiff.clone());
        }
        d.build()
    };

    let tiff_first_pkg = build_pair(true);
    let jpeg_first_pkg = build_pair(false);
    fn all_findings(r: &Report) -> Vec<(&'static str, Severity, Evidence, Option<&str>, &str)> {
        r.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.as_deref(), f.message.as_str())).collect()
    }

    let tiff_finding = (
        "MEDIA-MAGIC",
        Severity::Error,
        Evidence::Inferred,
        Some("word/media/tiff.png"),
        "word/media/tiff.png does not have the magic bytes of a png file",
    );
    let jpeg_finding = (
        "MEDIA-MAGIC",
        Severity::Warning,
        Evidence::Inferred,
        Some("word/media/jpeg.png"),
        "word/media/jpeg.png does not have the magic bytes of a png file",
    );
    let tiff_malformed_note = "MEDIA-MAGIC: TIFF directory assessment stopped at word/media/tiff.png because its directories are malformed or cyclic; affected signature mismatches kept their Error grade";
    let tiff_depth_bound_note = "MEDIA-MAGIC: TIFF directory traversal at word/media/tiff.png also reached a validator bound (TIFF directory depth bound); unexplored branches were not examined";
    let tiff_budget_bound_note = "MEDIA-MAGIC: TIFF directory traversal at word/media/tiff.png also reached a validator bound (alternate image decode budget); unexplored branches were not examined";
    let jpeg_budget_note = "MEDIA-MAGIC: alternate image assessment stopped at word/media/jpeg.png at a validator bound (alternate image decode budget); the pixels there were not assessed, so the signature mismatch was not graded";
    let tiff_budget_note = "MEDIA-MAGIC: alternate image assessment stopped at word/media/tiff.png at a validator bound (alternate image decode budget); the pixels there were not assessed, so the signature mismatch was not graded";

    // 1. Tight allowance (`base_tiff_cost.max(jpeg_cost)`, strictly below their sum): pin each
    // entry order's complete verdict, findings, and exact coverage notes separately.
    let one_only_budget = base_tiff_cost.max(jpeg_cost);
    assert!(one_only_budget < base_tiff_cost + jpeg_cost);
    let tight_tf = validate_bytes_limited(&tiff_first_pkg, Limits { total_bytes: one_only_budget, ..Limits::default() });
    let tight_jf = validate_bytes_limited(&jpeg_first_pkg, Limits { total_bytes: one_only_budget, ..Limits::default() });

    assert_eq!(tight_tf.verdict, Verdict::Fail, "{tight_tf:?}");
    assert_eq!(all_findings(&tight_tf), vec![tiff_finding]);
    assert_eq!(tight_tf.coverage_notes, vec![jpeg_budget_note, tiff_malformed_note, tiff_depth_bound_note]);

    assert_eq!(tight_jf.verdict, Verdict::Incomplete, "{tight_jf:?}");
    assert_eq!(all_findings(&tight_jf), vec![jpeg_finding]);
    assert_eq!(tight_jf.coverage_notes, vec![tiff_budget_note]);

    let tight_tf_json = serde_json::to_vec(&tight_tf);
    let tight_jf_json = serde_json::to_vec(&tight_jf);
    assert!(tight_tf_json.is_ok() && tight_jf_json.is_ok());
    assert_ne!(tight_tf_json.ok(), tight_jf_json.ok(), "tight-budget serialized reports must diverge by ZIP order");

    // 2. Sufficient initial allowance (`base_tiff_cost + jpeg_cost`): compare COMPLETE serialized
    // reports byte-for-byte across both ZIP entry orders, plus pin exact findings and notes.
    let suff_tf = validate_bytes_limited(&tiff_first_pkg, Limits { total_bytes: base_tiff_cost + jpeg_cost, ..Limits::default() });
    let suff_jf = validate_bytes_limited(&jpeg_first_pkg, Limits { total_bytes: base_tiff_cost + jpeg_cost, ..Limits::default() });
    let suff_tf_json = serde_json::to_vec(&suff_tf);
    let suff_jf_json = serde_json::to_vec(&suff_jf);
    assert!(suff_tf_json.is_ok() && suff_jf_json.is_ok());
    assert_eq!(suff_tf_json.ok(), suff_jf_json.ok(), "sufficient-budget serialized reports must be byte-for-byte identical");
    assert_eq!(suff_tf, suff_jf);
    assert_eq!(suff_tf.verdict, Verdict::Fail);
    assert_eq!(all_findings(&suff_tf), vec![jpeg_finding, tiff_finding]);
    assert_eq!(suff_tf.coverage_notes, vec![tiff_malformed_note, tiff_budget_bound_note]);
}
