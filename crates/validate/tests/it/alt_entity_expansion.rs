//! Regression tests for #8181 case 3 (ported from PR #8244): an `AlternateContent` wrapper whose
//! namespace binding is spelled through an internal-subset entity with a definite plain-text
//! expansion is not promoted to markup-compatibility: the expansion only refutes the promotion
//! (it never establishes the binding), so the wrapped checks run.
//! Bindings the scanner leaves unresolved (external, chained, or parameter-entity subsets)
//! keep the unresolved treatment: the wrapper may be the MC one, so its contents are skipped.
//! (An external reference is itself not permitted in an attribute value - XML 1.0 section 3.1 -
//! but this scanner stops at the unsupported declaration and treats the binding as unresolved.)
//! Malformed entity references in the binding attribute (recursive or undefined in a complete
//! subset) fail the part as `XML-MALFORMED` before the wrapper is entered, so wrapped checks
//! still do not run.

use crate::common::{Doc, NS};
use wordcraft_validate::validate_bytes;

const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";

fn has_rule(r: &wordcraft_validate::Report, rule: &str) -> bool {
    r.findings.iter().any(|f| f.rule == rule)
}

fn has_mc_note(r: &wordcraft_validate::Report) -> bool {
    r.coverage_notes.iter().any(|n| n.contains("contains an element treated as mc:AlternateContent"))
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
    // Each DOCTYPE below leaves the binding unresolvable, so the wrapper must never be
    // treated as a refuted foreign element and STRUCT-TC-NO-P must never run.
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
    // Unresolvable bindings keep the unresolved wrapper treatment: the MC note is emitted,
    // STRUCT-TC-NO-P stays suppressed, and the scanner does not grade the part XML-MALFORMED.
    // (The external entity is not actually well-formed in an attribute value; the scanner
    // simply stops at the unsupported declaration and leaves the binding unresolved.)
    let unresolved_cases: [(&str, &str); 4] = [
        // External general entity: no internal replacement text exists to establish the binding.
        (r#"<!DOCTYPE w:document [<!ENTITY ext SYSTEM "urn:external">]>"#, "&ext;"),
        // Chained entities: the nearest replacement is another reference, not plain text.
        (r#"<!DOCTYPE w:document [<!ENTITY inner "urn:other"><!ENTITY outer "&inner;">]>"#, "&outer;"),
        // A parameter-entity declaration leaves the subset unresolved, so even a plain general
        // entity declared beside it does not establish the binding.
        (r#"<!DOCTYPE w:document [<!ENTITY % pe "x"><!ENTITY other "urn:other">]>"#, "&other;"),
        // The same poison declared AFTER the usable entity: `other` is recorded in the
        // retained declaration map in this order, so this case pins that an incomplete
        // subset's retained declarations stay unusable -- the completeness gate, not
        // the accident of declaration order, is what withholds the binding.
        (r#"<!DOCTYPE w:document [<!ENTITY other "urn:other"><!ENTITY % pe "x">]>"#, "&other;"),
    ];
    for (dtd, binding) in unresolved_cases {
        let report = build(dtd, binding);
        assert!(!has_rule(&report, "XML-MALFORMED"), "unresolved binding {binding} under {dtd} must not be XML-MALFORMED: {report:?}");
        assert!(has_mc_note(&report), "binding {binding} under {dtd} must keep the MC note: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "binding {binding} under {dtd} must keep STRUCT-TC-NO-P suppressed: {report:?}");
    }

    // Recursive and undefined entity references in an attribute value are XML 1.0
    // well-formedness errors (XML 1.0 §4.1 WFC: Entity Declared / No Recursion). Upstream
    // `check_attr_general_refs` (54af9afc6) grades the part XML-MALFORMED and stops scanning
    // before the wrapper is entered, so no MC note is emitted and STRUCT-TC-NO-P still does
    // not run.
    let malformed_cases: [(&str, &str); 2] = [
        // Recursive entity: self-referential replacement is a well-formedness error.
        (r#"<!DOCTYPE w:document [<!ENTITY loop "&loop;">]>"#, "&loop;"),
        // Undeclared entity in a complete internal subset: well-formedness error.
        (r#"<!DOCTYPE w:document [<!ENTITY other "urn:other">]>"#, "&missing;"),
    ];
    for (dtd, binding) in malformed_cases {
        let report = build(dtd, binding);
        assert!(has_rule(&report, "XML-MALFORMED"), "malformed binding {binding} under {dtd} must report XML-MALFORMED: {report:?}");
        assert!(!has_mc_note(&report), "malformed binding {binding} under {dtd} aborts before entering AlternateContent: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "malformed binding {binding} under {dtd} must not run STRUCT-TC-NO-P: {report:?}");
    }
}

#[test]
fn case3_entity_names_are_exact_not_unicode_trimmed() {
    // U+1680 OGHAM SPACE MARK is a legal XML name-start character but not XML whitespace.
    // A declaration spelled with it declares a DIFFERENT entity from the same spelling
    // without it; the two names must not merge into one key in the entity table.
    let ogham = '\u{1680}';
    let build = |dtd: &str, body: &str| {
        let mut doc = Doc::minimal();
        doc.set("word/document.xml", format!(r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body>{body}</w:body></w:document>"#));
        validate_bytes(&doc.build())
    };
    let link_body = r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent></w:tc></w:tr></w:tbl>"#;
    let dtd = format!("<!DOCTYPE w:document [<!ENTITY {ogham}n 'urn:other'><!ENTITY n '{MC_NS}'>]>");

    // The wrapper binds through `n`, whose own expansion is the MC namespace: the wrapper
    // IS the markup-compatibility one and keeps the unresolved treatment.
    let mc = build(&dtd, link_body);
    assert!(!has_rule(&mc, "XML-MALFORMED"), "{mc:?}");
    assert!(has_mc_note(&mc), "{mc:?}");
    assert!(!has_rule(&mc, "STRUCT-TC-NO-P"), "{mc:?}");
    assert!(!has_rule(&mc, "REL-REF-MISSING"), "{mc:?}");

    // With the MC declaration removed, `n` is undeclared in a complete internal subset
    // (proving U+1680 was not trimmed into `n`): upstream `check_attr_general_refs`
    // (54af9afc6) grades `&n;` as XML-MALFORMED and stops scanning before the wrapper is
    // entered, so no MC note is emitted and neither wrapped check runs.
    let undeclared = build(&format!("<!DOCTYPE w:document [<!ENTITY {ogham}n 'urn:other'>]>"), link_body);
    assert!(has_rule(&undeclared, "XML-MALFORMED"), "{undeclared:?}");
    assert!(!has_mc_note(&undeclared), "{undeclared:?}");
    assert!(!has_rule(&undeclared, "STRUCT-TC-NO-P"), "{undeclared:?}");
    assert!(!has_rule(&undeclared, "REL-REF-MISSING"), "{undeclared:?}");

    // The mirror: the U+1680-prefixed name is the foreign one, and a wrapper bound
    // through IT is refuted by its own expansion.
    let foreign_body = format!(r#"<w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&{ogham}n;"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl>"#);
    let foreign = build(&dtd, &foreign_body);
    assert!(!has_rule(&foreign, "XML-MALFORMED"), "{foreign:?}");
    assert!(!has_mc_note(&foreign), "{foreign:?}");
    assert!(has_rule(&foreign, "STRUCT-TC-NO-P"), "{foreign:?}");
}

#[test]
fn case3_malformed_doctype_envelopes_do_not_establish_the_binding() {
    // The refutation may only draw on a subset delivered inside a recognized DOCTYPE
    // envelope: the exact uppercase keyword the prolog check requires, and nothing
    // after the internal subset's closing bracket. Completeness of the declaration
    // inventory alone does not establish the envelope.
    let build = |dtd: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><w:p/></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    for dtd in [
        // The reader accepts a case-insensitive keyword; XML requires the exact one.
        r#"<!doctype w:document [<!ENTITY n "urn:other">]>"#,
        // A suffix after the subset's closing bracket is not part of the declaration.
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other">] extra>"#,
    ] {
        let report = build(dtd);
        assert!(has_mc_note(&report), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "{dtd}: {report:?}");
    }
}

#[test]
fn case3_doctype_header_must_carry_a_single_root_name() {
    // XML 1.0 production 28: a DOCTYPE declaration carries one root-element Name, an
    // optional external identifier, and then the internal subset. A header with no
    // name, a non-name, or junk after the name is not the declaration it appears to
    // be, so its subset establishes nothing and the wrapper keeps the unresolved
    // treatment (MC note present, both wrapped checks suppressed).
    let build = |dtd: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    for dtd in [
        // No root name at all.
        r#"<!DOCTYPE [<!ENTITY n "urn:other">]>"#,
        // Junk between the root name and the subset.
        r#"<!DOCTYPE w:document extra [<!ENTITY n "urn:other">]>"#,
        // A root "name" that is not an XML Name.
        r#"<!DOCTYPE 123 [<!ENTITY n "urn:other">]>"#,
    ] {
        let report = build(dtd);
        assert!(has_mc_note(&report), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "REL-REF-MISSING"), "{dtd}: {report:?}");
    }
}

#[test]
fn case3_recognized_doctype_envelopes_still_establish_the_binding() {
    // The envelope gate must not over-tighten: legitimate declarations keep supplying
    // the subset's expansions, so a foreign entity-spelled wrapper is still refuted
    // (no MC note, both wrapped checks fire).
    let build = |dtd: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    for dtd in [
        // The plain internal-subset form.
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other">]>"#,
        // A quoted `]` inside the entity literal is not the subset's close.
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:]other">]>"#,
        // Brackets inside a subset comment are not envelope brackets.
        r#"<!DOCTYPE w:document [<!-- [ ] --><!ENTITY n "urn:other">]>"#,
        // Brackets inside a subset processing instruction are not envelope brackets.
        r#"<!DOCTYPE w:document [<?pi [ ] ?><!ENTITY n "urn:other">]>"#,
        // XML whitespace may sit between the subset's close and the declaration's end.
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other">] >"#,
        // A prolog comment after the declaration does not disturb the envelope.
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other">]><!-- prolog -->"#,
    ] {
        let report = build(dtd);
        assert!(!has_mc_note(&report), "{dtd}: {report:?}");
        assert!(has_rule(&report, "STRUCT-TC-NO-P"), "{dtd}: {report:?}");
        assert!(has_rule(&report, "REL-REF-MISSING"), "{dtd}: {report:?}");
    }
}

#[test]
fn case3_unclosed_subset_and_invalid_entity_names_establish_nothing() {
    // Two ways a malformed subset was made to look complete. In the first two, an
    // entity "named" `[` opens a bracket the envelope scan never sees closed, so
    // the scan fell through without ever testing the suffix after the real close.
    // In the third the brackets balance, but the subset only parses because a
    // non-name token was accepted as an entity name; an invalid declaration cannot
    // make a subset look complete. All three keep the unresolved treatment.
    let build = |dtd: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    for dtd in [
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other"><!ENTITY [ "x">] extra>"#,
        r#"<!DOCTYPE w:document [<!ENTITY n "urn:other"><!ENTITY [ "x">] "junk">"#,
        r#"<!DOCTYPE w:document [<!ENTITY [] "x"><!ENTITY n "urn:other">]>"#,
    ] {
        let report = build(dtd);
        assert!(has_mc_note(&report), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "REL-REF-MISSING"), "{dtd}: {report:?}");
    }
}

#[test]
fn case3_form_feed_is_not_a_declaration_separator() {
    // XML 1.0 productions 3 and 71: the only separators in a declaration are the
    // four XML whitespace characters. Form feed (U+000C) is ASCII whitespace but
    // not XML whitespace, so it cannot separate an entity name from its value, nor
    // two declarations from each other; a subset using it as a separator is not
    // resolved, and the wrapper keeps the unresolved treatment. (The document
    // itself still fails for the illegal character -- a separate finding.)
    let build = |dtd: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc><x:AlternateContent xmlns:x="&n;"><x:Fallback><w:p><w:hyperlink r:id="rAbsent"/></w:p></x:Fallback></x:AlternateContent></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        validate_bytes(&doc.build())
    };
    for dtd in [
        // Form feed between the entity name and its value.
        "<!DOCTYPE w:document [<!ENTITY n\u{000C}'urn:other'>]>",
        // Form feed between two declarations.
        "<!DOCTYPE w:document [<!ENTITY n \"urn:other\">\u{000C}<!ENTITY m \"urn:unused\">]>",
    ] {
        let report = build(dtd);
        assert!(has_mc_note(&report), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "{dtd}: {report:?}");
        assert!(!has_rule(&report, "REL-REF-MISSING"), "{dtd}: {report:?}");
    }
}

#[test]
fn case3_malformed_prefixes_do_not_borrow_the_default_declaration() {
    // The resolver spells an unresolved default namespace and a malformed explicit
    // prefix with the same empty string. Only a genuinely unprefixed name may borrow
    // the default declaration's expansion; a supplied prefix must be a valid name
    // before the lookup may proceed on it.
    let dtd = r#"<!DOCTYPE w:document [<!ENTITY n "urn:other">]>"#;
    let build = |body: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            format!(r#"<?xml version="1.0"?>{dtd}<w:document {NS}><w:body><w:tbl><w:tr><w:tc>{body}</w:tc></w:tr></w:tbl></w:body></w:document>"#),
        );
        validate_bytes(&doc.build())
    };
    for body in [r#"<:AlternateContent xmlns="&n;"/>"#, r#"<123:AlternateContent xmlns:123="&n;"/>"#] {
        let report = build(body);
        assert!(has_mc_note(&report), "{body}: {report:?}");
        assert!(!has_rule(&report, "STRUCT-TC-NO-P"), "{body}: {report:?}");
    }

    // Positive control: a genuinely unprefixed wrapper whose default binding is
    // entity-spelled still refutes on that expansion.
    let control = build(r#"<AlternateContent xmlns="&n;"><w:p/></AlternateContent>"#);
    assert!(!has_mc_note(&control), "{control:?}");
    assert!(has_rule(&control, "STRUCT-TC-NO-P"), "{control:?}");
}
