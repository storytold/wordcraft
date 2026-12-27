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
    discovery_unavailable, has_unique_rels_owner, ownership_discovery_complete, validate_bytes_limited,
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
