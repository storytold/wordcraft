//! Regression tests for #8181 case 3 (ported from PR #8244): an `AlternateContent` wrapper whose
//! namespace binding is spelled through an internal-subset entity with a definite plain-text
//! expansion is established by that expansion, not promoted to markup-compatibility.
//! Genuinely unresolvable bindings (external, recursive, chained, or parameter-entity subsets)
//! keep the unresolved treatment: the wrapper may be the MC one, so its contents are skipped.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::{Doc, NS};
use wordcraft_validate::validate_bytes;

const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

fn has_rule(r: &wordcraft_validate::Report, rule: &str) -> bool {
    r.findings.iter().any(|f| f.rule == rule)
}

fn has_mc_note(r: &wordcraft_validate::Report) -> bool {
    r.coverage_notes.iter().any(|n| n.contains("contains mc:AlternateContent"))
}

#[test]
fn case3_foreign_entity_alternate_content_does_not_suppress_cell_or_hyperlink_checks() {
    let dtd = format!(r#"<!DOCTYPE w:document [<!ENTITY other "urn:other"><!ENTITY mcns "{MC_NS}">]>"#);
    let build = |body: &str| {
        let mut doc = Doc::minimal();
        doc.set("word/document.xml", format!(r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body>{body}</w:body></w:document>"#));
        validate_bytes(&doc.build())
    };

    // Literal foreign wrapper lets STRUCT-TC-NO-P run and emits no MC note.
    let lit_cell = build(r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="urn:other"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl>"#);
    assert!(has_rule(&lit_cell, "STRUCT-TC-NO-P"), "{lit_cell:?}");
    assert!(!has_mc_note(&lit_cell), "{lit_cell:?}");

    // Entity-spelled foreign wrapper (expanding to urn:other) must NOT be promoted to MC:
    // no MC note, and STRUCT-TC-NO-P must NOT be silently suppressed.
    let ent_cell = build(r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&other;"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl>"#);
    assert!(!has_mc_note(&ent_cell), "foreign entity wrapper must not claim mc:AlternateContent: {ent_cell:?}");
    assert!(has_rule(&ent_cell, "STRUCT-TC-NO-P"), "foreign entity wrapper must not suppress STRUCT-TC-NO-P: {ent_cell:?}");

    // Same for a dangling hyperlink wrapped by a foreign AlternateContent.
    let ent_link = build(r#"<x:AlternateContent xmlns:x="&other;"><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:AlternateContent>"#);
    assert!(!has_mc_note(&ent_link), "foreign entity wrapper must not claim mc:AlternateContent: {ent_link:?}");
    assert!(has_rule(&ent_link, "REL-REF-MISSING"), "foreign entity wrapper must not suppress REL-REF-MISSING: {ent_link:?}");

    // Positive control: genuine MC wrapper (entity-spelled) still suppresses both and emits MC note.
    let mc_cell = build(
        r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&mcns;"><x:Choice Requires="w"><w:p/></x:Choice></x:AlternateContent></w:tc></w:tr></w:tbl>"#,
    );
    assert!(has_mc_note(&mc_cell), "{mc_cell:?}");
    assert!(!has_rule(&mc_cell, "STRUCT-TC-NO-P"), "{mc_cell:?}");

    let mc_link =
        build(r#"<x:AlternateContent xmlns:x="&mcns;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent>"#);
    assert!(has_mc_note(&mc_link), "{mc_link:?}");
    assert!(!has_rule(&mc_link, "REL-REF-MISSING"), "{mc_link:?}");
}

#[test]
fn case3_unresolvable_entity_bindings_keep_the_unresolved_wrapper_treatment() {
    // Each DOCTYPE below leaves the binding genuinely unresolvable, so the wrapper may be the
    // markup-compatibility one: its contents are skipped and the MC note is emitted, exactly as
    // for a binding that cannot be expanded at all.
    let build = |dtd: &str, binding: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="{binding}"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    let cases: [(&str, &str); 5] = [
        // External general entity: no internal replacement text exists to establish the binding.
        (r#"<!DOCTYPE w:document [<!ENTITY ext SYSTEM "urn:external">]>"#, "&ext;"),
        // Recursive entity: the replacement is the reference itself, never plain text.
        (r#"<!DOCTYPE w:document [<!ENTITY loop "&loop;">]>"#, "&loop;"),
        // Chained entities: the nearest replacement is another reference, not plain text.
        (r#"<!DOCTYPE w:document [<!ENTITY inner "urn:other"><!ENTITY outer "&inner;">]>"#, "&outer;"),
        // A parameter-entity declaration leaves the subset unresolved, so even a plain general
        // entity declared beside it does not establish the binding.
        (r#"<!DOCTYPE w:document [<!ENTITY % pe "x"><!ENTITY other "urn:other">]>"#, "&other;"),
        // Undeclared entity: nothing to expand.
        (r#"<!DOCTYPE w:document [<!ENTITY other "urn:other">]>"#, "&missing;"),
    ];
    for (dtd, binding) in cases {
        let report = build(dtd, binding);
        assert!(has_mc_note(&report), "binding {binding} under {dtd} must keep the MC note: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "binding {binding} under {dtd} must keep STRUCT-TC-NO-P suppressed: {report:?}");
    }
}
