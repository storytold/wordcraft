//! Unit tests for the shared MCE namespace classification tables and streaming projector (#8848).

use std::collections::HashSet;

use quick_xml::{
    Error as XmlError,
    events::{Event, attributes::AttrError},
    name::{Namespace, NamespaceError, QName, ResolveResult},
};

use crate::{
    NS_MC, NS_R, NS_W,
    mce::{
        BudgetLimit, IGNORABLE_KEPT, IGNORABLE_STRIP_MEASURED, IgnorableAction, IgnorableScopeStatus, MceProjector, ProjectedEvent,
        REQUIRES_SUPPORTED, REQUIRES_UNSUPPORTED_MEASURED, RequiresSupport, ScopeMatchWork, UnresolvedReason, classify_ignorable, classify_requires,
    },
    xml::{AttrNamespaceWork, AttributeNamespace, XmlReader, resolve_element},
};

/// All 35 measured `mc:Choice/@Requires` census rows from 2026-12-04
/// (`verdicts2-run-20261204-133051.jsonl` + refusal re-probe `verdicts2-run-20261204-133709.jsonl`),
/// pairing `(row_number, uri, supported)`.
const CENSUS_ROWS: &[(u8, &str, bool)] = &[
    (1, "http://schemas.openxmlformats.org/drawingml/2006/main", true),
    (2, "http://schemas.openxmlformats.org/drawingml/2006/picture", true),
    (3, "http://schemas.openxmlformats.org/drawingml/2006/wordprocessingDrawing", true),
    (4, "http://schemas.openxmlformats.org/wordprocessingml/2006/main", true),
    (5, "http://schemas.microsoft.com/office/word/2010/wordprocessingCanvas", true),
    (6, "http://schemas.microsoft.com/office/word/2010/wordprocessingShape", true),
    (7, "http://schemas.microsoft.com/office/word/2010/wordprocessingGroup", true),
    (8, "http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing", true),
    (9, "http://schemas.microsoft.com/office/word/2010/wordml", true),
    (10, "http://schemas.microsoft.com/office/word/2012/wordml", true),
    (11, "http://schemas.microsoft.com/office/word/2015/wordml/symex", true),
    (12, "http://schemas.microsoft.com/office/word/2016/wordml/cid", true),
    (13, "http://schemas.microsoft.com/office/drawing/2010/slicer", true),
    (14, "http://schemas.microsoft.com/office/drawing/2012/chartStyle", true),
    (15, "http://schemas.microsoft.com/office/drawing/2013/main/command", true),
    (16, "http://schemas.microsoft.com/office/drawing/2014/chartex", true),
    (17, "http://schemas.microsoft.com/office/drawing/2015/9/8/chartex", true),
    (18, "http://schemas.microsoft.com/office/drawing/2016/5/9/chartex", true),
    (19, "http://schemas.microsoft.com/office/drawing/2016/5/10/chartex", true),
    (20, "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex", false),
    (21, "http://schemas.microsoft.com/office/drawing/2016/5/12/chartex", true),
    (22, "http://schemas.microsoft.com/office/drawing/2016/5/13/chartex", true),
    (23, "http://schemas.microsoft.com/office/drawing/2017/3/21/chartex", false),
    (24, "http://schemas.microsoft.com/office/drawing/2008/1/11/chartex", false),
    (25, "http://schemas.microsoft.com/office/word/2006/wordml12", false),
    (26, "http://schemas.openxmlformats.org/drawingml/2006/chart", true),
    (27, "http://schemas.openxmlformats.org/drawingml/2006/chartDrawing", true),
    (28, "http://schemas.openxmlformats.org/drawingml/2006/diagram", true),
    (29, "http://schemas.openxmlformats.org/drawingml/2006/spreadsheetDrawing", true),
    (30, "http://schemas.openxmlformats.org/officeDocument/2006/relationships", true),
    (31, "http://schemas.microsoft.com/office/mac/word/2011/1", false),
    (32, "http://schemas.microsoft.com/office/mac/word/2012/1", false),
    (33, "http://schemas.microsoft.com/office/powerpoint/2010/main", true),
    (34, "http://schemas.microsoft.com/office/excel/2010/spreadsheetDrawing", true),
    (35, "urn:example.com/definitely-not-a-word-namespace", false),
];

const CHARTEX_2016_5_11: &str = "http://schemas.microsoft.com/office/drawing/2016/5/11/chartex";
const NS_W14: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const NS_W15: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const NS_WPS: &str = "http://schemas.microsoft.com/office/word/2010/wordprocessingShape";
const NS_MAC11: &str = "http://schemas.microsoft.com/office/mac/word/2011/1";

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Start(String, String),
    Empty(String, String),
    End(String, String),
    Text(String),
    Unresolved(&'static str),
    Budget(&'static str),
}

fn ns_label(res: ResolveResult<'_>) -> String {
    match res {
        ResolveResult::Bound(Namespace(uri)) => String::from_utf8_lossy(uri).into_owned(),
        ResolveResult::Unbound => String::new(),
        ResolveResult::Unknown(_) => "<unknown>".to_string(),
    }
}

fn reason_label(reason: UnresolvedReason) -> &'static str {
    match reason {
        UnresolvedReason::ChoiceRequires => "ChoiceRequires",
        UnresolvedReason::UnresolvedAlternateContent => "UnresolvedAlternateContent",
        UnresolvedReason::UnresolvedBranch => "UnresolvedBranch",
        UnresolvedReason::FallbackOrder => "FallbackOrder",
        UnresolvedReason::IgnorableScope => "IgnorableScope",
        UnresolvedReason::ProcessContentScope => "ProcessContentScope",
        UnresolvedReason::NamespaceBinding => "NamespaceBinding",
    }
}

fn budget_label(limit: BudgetLimit) -> &'static str {
    match limit {
        BudgetLimit::Events => "Events",
        BudgetLimit::Depth => "Depth",
        BudgetLimit::Scope => "Scope",
    }
}

fn project_with_ref(projector: &mut MceProjector<'_>) -> Result<Vec<Step>, String> {
    let mut out = Vec::new();
    loop {
        match projector.next_event() {
            Err(err) => return Err(err.to_string()),
            Ok(ProjectedEvent::Event(Event::Eof)) => break,
            Ok(ProjectedEvent::Event(Event::Start(e))) => {
                let (ns, local) = resolve_element(projector.resolver(), e.name());
                out.push(Step::Start(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            Ok(ProjectedEvent::Event(Event::Empty(e))) => {
                let (ns, local) = resolve_element(projector.resolver(), e.name());
                out.push(Step::Empty(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            Ok(ProjectedEvent::Event(Event::End(e))) => {
                let (ns, local) = resolve_element(projector.resolver(), e.name());
                out.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            Ok(ProjectedEvent::Event(Event::Text(e))) => {
                let text = String::from_utf8_lossy(e.as_ref()).into_owned();
                if !text.is_empty() {
                    out.push(Step::Text(text));
                }
            }
            Ok(ProjectedEvent::Unresolved(reason)) => out.push(Step::Unresolved(reason_label(reason))),
            Ok(ProjectedEvent::BudgetExceeded(limit)) => {
                out.push(Step::Budget(budget_label(limit)));
                break;
            }
            Ok(ProjectedEvent::Event(_)) => {}
        }
    }
    Ok(out)
}

fn project_with(mut projector: MceProjector<'_>) -> Result<Vec<Step>, String> {
    project_with_ref(&mut projector)
}

fn project(xml: &str) -> Result<Vec<Step>, String> {
    project_with(MceProjector::new(xml))
}

#[test]
fn requires_census_all_35_rows_match_measured_verdicts() {
    assert_eq!(CENSUS_ROWS.len(), 35);
    assert_eq!(REQUIRES_SUPPORTED.len(), 28);
    assert_eq!(REQUIRES_UNSUPPORTED_MEASURED.len(), 7);

    let supported_set: HashSet<&str> = REQUIRES_SUPPORTED.iter().copied().collect();
    let unsupported_set: HashSet<&str> = REQUIRES_UNSUPPORTED_MEASURED.iter().copied().collect();
    assert_eq!(supported_set.len(), 28, "REQUIRES_SUPPORTED must have no duplicates");
    assert_eq!(unsupported_set.len(), 7, "REQUIRES_UNSUPPORTED_MEASURED must have no duplicates");
    assert!(supported_set.is_disjoint(&unsupported_set), "supported and unsupported tables must be disjoint");

    let mut supported_count = 0usize;
    let mut unsupported_count = 0usize;
    for &(row, uri, expected_supported) in CENSUS_ROWS {
        let got = classify_requires(uri.as_bytes());
        if expected_supported {
            supported_count += 1;
            assert!(got == RequiresSupport::Supported, "census row #{row} ({uri}) must be Supported");
            assert!(supported_set.contains(uri), "census row #{row} ({uri}) missing from REQUIRES_SUPPORTED");
        } else {
            unsupported_count += 1;
            assert!(got == RequiresSupport::Unsupported, "census row #{row} ({uri}) must be Unsupported");
            assert!(unsupported_set.contains(uri), "census row #{row} ({uri}) missing from REQUIRES_UNSUPPORTED_MEASURED");
        }
    }
    assert_eq!(supported_count, 28);
    assert_eq!(unsupported_count, 7);
}

#[test]
fn unlisted_uris_are_definite_unsupported_for_requires_and_strip_for_ignorable() {
    for uri in [
        "urn:example:unknown",
        "urn:example:invented-namespace",
        "http://example.com/custom/ns",
        // Case-mismatched variant of a supported URI must not match.
        "http://schemas.openxmlformats.org/wordprocessingml/2006/MAIN",
        // Prefix-extended variant of a supported URI must not match.
        "http://schemas.openxmlformats.org/wordprocessingml/2006/main/extra",
        // Empty URI.
        "",
    ] {
        assert!(classify_requires(uri.as_bytes()) == RequiresSupport::Unsupported, "unlisted URI {uri:?} must be Unsupported for Requires");
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Strip, "unlisted URI {uri:?} must Strip under mc:Ignorable");
    }
}

#[test]
fn ignorable_table_splits_from_requires_on_chartex_2016_5_11_only() {
    let kept_set: HashSet<&str> = IGNORABLE_KEPT.iter().copied().collect();
    let strip_set: HashSet<&str> = IGNORABLE_STRIP_MEASURED.iter().copied().collect();
    assert_eq!(IGNORABLE_KEPT.len(), 29);
    assert_eq!(kept_set.len(), 29, "IGNORABLE_KEPT must have no duplicates");
    assert_eq!(IGNORABLE_STRIP_MEASURED.len(), 6);
    assert_eq!(strip_set.len(), 6, "IGNORABLE_STRIP_MEASURED must have no duplicates");
    assert!(kept_set.is_disjoint(&strip_set), "IGNORABLE_KEPT and IGNORABLE_STRIP_MEASURED must be disjoint");

    // Critic-probe P2/P2c exception: unsupported in Requires, KEPT in Ignorable.
    assert!(classify_requires(CHARTEX_2016_5_11.as_bytes()) == RequiresSupport::Unsupported);
    assert!(classify_ignorable(CHARTEX_2016_5_11.as_bytes()) == IgnorableAction::Keep);

    // Every Requires-supported URI is also kept under mc:Ignorable.
    for &uri in REQUIRES_SUPPORTED {
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Keep, "supported URI {uri} must be Keep under mc:Ignorable");
    }

    // All 6 other census-unsupported URIs (N1-N6) strip under mc:Ignorable.
    for &uri in IGNORABLE_STRIP_MEASURED {
        assert!(classify_requires(uri.as_bytes()) == RequiresSupport::Unsupported, "N1-N6 URI {uri} must be Unsupported for Requires");
        assert!(classify_ignorable(uri.as_bytes()) == IgnorableAction::Strip, "N1-N6 URI {uri} must Strip under mc:Ignorable");
    }

    // The 7 measured unsupported URIs partition into {chartex 2016/5/11} and the 6 N1-N6 strip URIs.
    let mut partition = strip_set;
    partition.insert(CHARTEX_2016_5_11);
    let req_unsup: HashSet<&str> = REQUIRES_UNSUPPORTED_MEASURED.iter().copied().collect();
    assert_eq!(partition, req_unsup);
}

#[test]
fn projector_selects_every_one_of_the_35_census_rows_accurately() {
    for &(row, uri, expected_supported) in CENSUS_ROWS {
        let xml = format!(
            r#"<?xml version="1.0"?><w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:cand="{uri}" mc:Ignorable="cand"><w:body><mc:AlternateContent><mc:Choice Requires="cand"><w:fromChoice/></mc:Choice><mc:Fallback><w:fromFallback/></mc:Fallback></mc:AlternateContent></w:body></w:document>"#
        );
        let steps = project(&xml).expect("valid census fixture must project");
        let expected_leaf = if expected_supported { "fromChoice" } else { "fromFallback" };
        assert_eq!(
            steps,
            vec![
                Step::Start(NS_W.to_string(), "document".to_string()),
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Empty(NS_W.to_string(), expected_leaf.to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
                Step::End(NS_W.to_string(), "document".to_string()),
            ],
            "census row #{row} ({uri}) projected wrong branch"
        );
    }
}

#[test]
fn projector_unlisted_requires_takes_fallback_without_unresolved() {
    // Critic-probe U1: Choice Requires="urn:example:unknown", Fallback operative.
    let xml = format!(
        r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:u="urn:example:unknown"><w:body><mc:AlternateContent><mc:Choice Requires="u"><w:choice/></mc:Choice><mc:Fallback><w:fallback/></mc:Fallback></mc:AlternateContent></w:body></w:document>"#
    );
    let steps = project(&xml).expect("U1 must project");
    assert_eq!(
        steps,
        vec![
            Step::Start(NS_W.to_string(), "document".to_string()),
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "fallback".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
            Step::End(NS_W.to_string(), "document".to_string()),
        ]
    );
}

#[test]
fn projector_fallback_header_reference_toggles_with_requires_support() {
    // Paired carrier test (#8869/#8984 shape): identical w:headerReference inside mc:Fallback
    // under w:sectPr, toggling only the Choice @Requires namespace URI between unsupported and
    // supported to pin emission vs suppression.
    let doc = |cand_uri: &str| {
        format!(
            r#"<w:document xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}" xmlns:cand="{cand_uri}"><w:body><w:sectPr><mc:AlternateContent><mc:Choice Requires="cand"><w:pgSz/></mc:Choice><mc:Fallback><w:headerReference w:type="default" r:id="rId1"/></mc:Fallback></mc:AlternateContent></w:sectPr></w:body></w:document>"#
        )
    };

    // Unsupported Requires URIs -> Choice skipped, Fallback w:headerReference emitted with
    // resolvable w:type and r:id attributes and no unresolved notice.
    for uri in [NS_MAC11, CHARTEX_2016_5_11, "urn:example:unknown"] {
        let xml = doc(uri);
        let mut proj = MceProjector::new(&xml);
        let mut saw_header_ref_attrs = false;
        let mut steps = Vec::new();
        loop {
            match proj.next_event().expect("fallback carrier projection") {
                ProjectedEvent::Event(Event::Eof) => break,
                ProjectedEvent::Event(Event::Start(e)) => {
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    steps.push(Step::Start(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Event(Event::Empty(e)) => {
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    if matches!(ns, ResolveResult::Bound(Namespace(u)) if u == NS_W.as_bytes()) && local.as_ref() == b"headerReference" {
                        let mut found_type = false;
                        let mut found_rid = false;
                        for attr in e.attributes() {
                            let attr = attr.expect("headerReference attr");
                            let (ans, alocal) = proj.resolver().resolve_attribute(attr.key);
                            if matches!(ans, ResolveResult::Bound(Namespace(u)) if u == NS_W.as_bytes())
                                && alocal.as_ref() == b"type"
                                && attr.value.as_ref() == b"default"
                            {
                                found_type = true;
                            }
                            if matches!(ans, ResolveResult::Bound(Namespace(u)) if u == NS_R.as_bytes())
                                && alocal.as_ref() == b"id"
                                && attr.value.as_ref() == b"rId1"
                            {
                                found_rid = true;
                            }
                        }
                        assert!(found_type && found_rid, "headerReference attributes must remain intact for {uri}");
                        saw_header_ref_attrs = true;
                    }
                    steps.push(Step::Empty(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Event(Event::End(e)) => {
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    steps.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Unresolved(reason) => steps.push(Step::Unresolved(reason_label(reason))),
                ProjectedEvent::BudgetExceeded(limit) => steps.push(Step::Budget(budget_label(limit))),
                ProjectedEvent::Event(_) => {}
            }
        }
        assert!(saw_header_ref_attrs, "unsupported {uri} must emit Fallback w:headerReference");
        assert!(!proj.saw_unresolved());
        assert_eq!(
            steps,
            vec![
                Step::Start(NS_W.to_string(), "document".to_string()),
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Start(NS_W.to_string(), "sectPr".to_string()),
                Step::Empty(NS_W.to_string(), "headerReference".to_string()),
                Step::End(NS_W.to_string(), "sectPr".to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
                Step::End(NS_W.to_string(), "document".to_string()),
            ],
            "unsupported {uri} must project Fallback w:headerReference under w:sectPr"
        );
    }

    // Supported Requires URIs -> Choice selected, Fallback w:headerReference suppressed cleanly.
    for uri in [NS_WPS, NS_W] {
        let xml = doc(uri);
        let mut proj = MceProjector::new(&xml);
        let steps = project_with_ref(&mut proj).expect("supported carrier projection");
        assert!(!proj.saw_unresolved());
        assert_eq!(
            steps,
            vec![
                Step::Start(NS_W.to_string(), "document".to_string()),
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Start(NS_W.to_string(), "sectPr".to_string()),
                Step::Empty(NS_W.to_string(), "pgSz".to_string()),
                Step::End(NS_W.to_string(), "sectPr".to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
                Step::End(NS_W.to_string(), "document".to_string()),
            ],
            "supported {uri} must suppress Fallback w:headerReference"
        );
    }
}

#[test]
fn projector_multi_prefix_requires_requires_all_supported() {
    let doc = |req: &str| {
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:w14="{NS_W14}" xmlns:w15="{NS_W15}" xmlns:mac="{NS_MAC11}" xmlns:bad="&ent;"><mc:AlternateContent><mc:Choice Requires="{req}"><w:choice/></mc:Choice><mc:Fallback><w:fallback/></mc:Fallback></mc:AlternateContent></w:p>"#
        )
    };

    // All listed prefixes supported -> Choice selected.
    assert_eq!(
        project(&doc("w14 w15")).expect("all supported"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "choice".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // One supported + one unsupported -> Choice rejected, Fallback selected.
    for req in ["w14 mac", "mac w14"] {
        assert_eq!(
            project(&doc(req)).expect("mixed supported/unsupported"),
            vec![
                Step::Start(NS_W.to_string(), "p".to_string()),
                Step::Empty(NS_W.to_string(), "fallback".to_string()),
                Step::End(NS_W.to_string(), "p".to_string()),
            ],
            "Requires={req:?} should select Fallback"
        );
    }

    // Any tainted/entity-obscured prefix -> Unresolved, neither branch projected.
    for req in ["w14 bad", "mac bad"] {
        assert_eq!(
            project(&doc(req)).expect("tainted prefix"),
            vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(NS_W.to_string(), "p".to_string()),],
            "Requires={req:?} must surface Unresolved"
        );
    }
}

#[test]
fn projector_multiple_choices_fallback_and_self_declared_xmlns() {
    // First supported Choice wins; later Choice (even if entity-obscured!) and Fallback are skipped.
    let xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:c1/></mc:Choice><mc:Choice Requires="wps" xmlns:wps="{NS_WPS}"><w:c2/></mc:Choice><mc:Choice Requires="&ent;"><w:c3/></mc:Choice><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&xml).expect("second choice wins"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "c2".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // All Choices unsupported with no Fallback -> nothing projected, no Unresolved.
    let no_fb = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:c1/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&no_fb).expect("no fallback"),
        vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::End(NS_W.to_string(), "p".to_string())]
    );

    // Choice-less Fallback -> Fallback projected cleanly once established as the only branch.
    let fb_only =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#);
    let mut fb_only_proj = MceProjector::new(&fb_only);
    let fb_only_steps = project_with_ref(&mut fb_only_proj).expect("fallback only");
    assert!(!fb_only_proj.saw_unresolved());
    assert_eq!(
        fb_only_steps,
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "fb".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Empty supported Choice still counts as selected, suppressing Fallback.
    let empty_choice = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:wps="{NS_WPS}"><mc:AlternateContent><mc:Choice Requires="wps"/><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&empty_choice).expect("empty supported choice"),
        vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::End(NS_W.to_string(), "p".to_string())]
    );
}

#[test]
fn projector_leading_or_non_final_fallback_is_withheld_as_unresolved() {
    // Review shape: leading mc:Fallback carrying w:headerReference under w:sectPr followed by a
    // supported Choice (Requires="w"). Word's branch activation for Fallback-first order is
    // unestablished (Mac s2/s2-int refused), so neither branch may be exposed as selected.
    let leading_fb_sectpr = format!(
        r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:headerReference w:type="default" r:id="rId1"/></mc:Fallback><mc:Choice Requires="w"><w:headerReference w:type="default" r:id="rId2"/></mc:Choice></mc:AlternateContent><w:pgSz/></w:sectPr>"#
    );
    let mut proj = MceProjector::new(&leading_fb_sectpr);
    let steps = project_with_ref(&mut proj).expect("leading fallback under sectPr");
    assert!(proj.saw_unresolved(), "leading Fallback before Choice must set saw_unresolved()");
    assert_eq!(
        steps,
        vec![
            Step::Start(NS_W.to_string(), "sectPr".to_string()),
            Step::Unresolved("FallbackOrder"),
            Step::Empty(NS_W.to_string(), "pgSz".to_string()),
            Step::End(NS_W.to_string(), "sectPr".to_string()),
        ]
    );

    // Additional ambiguous Fallback-order shapes: empty leading Fallback + Choice,
    // leading Fallback + unsupported Choice, unsupported Choice + Fallback + supported Choice,
    // duplicate Fallback, and leading Fallback + unresolved-namespace Choice.
    let ambiguous_cases = [
        format!(
            r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback/><mc:Choice Requires="w"><w:headerReference r:id="rId2"/></mc:Choice></mc:AlternateContent></w:sectPr>"#
        ),
        format!(
            r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback><mc:Choice Requires="mac"><w:headerReference r:id="rId2"/></mc:Choice></mc:AlternateContent></w:sectPr>"#
        ),
        format!(
            r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:c1/></mc:Choice><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback><mc:Choice Requires="w"><w:headerReference r:id="rId2"/></mc:Choice></mc:AlternateContent></w:sectPr>"#
        ),
        format!(
            r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback><mc:Fallback><w:headerReference r:id="rId2"/></mc:Fallback></mc:AlternateContent></w:sectPr>"#
        ),
        format!(
            r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}" xmlns:u="&mcns;"><mc:AlternateContent><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback><u:Choice Requires="w"><w:headerReference r:id="rId2"/></u:Choice></mc:AlternateContent></w:sectPr>"#
        ),
    ];

    for (idx, xml) in ambiguous_cases.iter().enumerate() {
        let mut p = MceProjector::new(xml);
        let got = project_with_ref(&mut p).expect("ambiguous fallback order");
        assert!(p.saw_unresolved(), "case #{idx} must set saw_unresolved()");
        assert_eq!(
            got,
            vec![
                Step::Start(NS_W.to_string(), "sectPr".to_string()),
                Step::Unresolved("FallbackOrder"),
                Step::End(NS_W.to_string(), "sectPr".to_string()),
            ],
            "case #{idx} must withhold Fallback and trailing branches"
        );
    }

    // Unclosed AlternateContent after leading Fallback -> FallbackOrder first (never emitted as
    // selected), then a read error once replayed EOF is reached with elements still open.
    let unclosed = format!(
        r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback>"#
    );
    let mut unclosed_proj = MceProjector::new(&unclosed);
    match unclosed_proj.next_event().expect("unclosed sectPr") {
        ProjectedEvent::Event(Event::Start(e)) => {
            let (ns, local) = resolve_element(unclosed_proj.resolver(), e.name());
            assert_eq!(ns, ResolveResult::Bound(Namespace(NS_W.as_bytes())));
            assert_eq!(local.as_ref(), b"sectPr");
        }
        _ => panic!("expected Start(w:sectPr)"),
    }
    assert!(matches!(unclosed_proj.next_event().expect("unclosed fallback order"), ProjectedEvent::Unresolved(UnresolvedReason::FallbackOrder)));
    assert!(unclosed_proj.saw_unresolved());
    assert!(unclosed_proj.next_event().is_err(), "replayed EOF with unclosed elements must return Err");

    // Fallback-only AlternateContent (closed, sole branch) still emits cleanly.
    let fb_only_sectpr = format!(
        r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:headerReference w:type="default" r:id="rId1"/></mc:Fallback></mc:AlternateContent></w:sectPr>"#
    );
    let mut only_proj = MceProjector::new(&fb_only_sectpr);
    let only_steps = project_with_ref(&mut only_proj).expect("fallback-only under sectPr");
    assert!(!only_proj.saw_unresolved());
    assert_eq!(
        only_steps,
        vec![
            Step::Start(NS_W.to_string(), "sectPr".to_string()),
            Step::Empty(NS_W.to_string(), "headerReference".to_string()),
            Step::End(NS_W.to_string(), "sectPr".to_string()),
        ]
    );
}

#[test]
fn projector_nested_alternate_content_evaluates_selected_and_skips_unselected() {
    // Inner AC inside unselected outer Choice (even with entity-obscured Requires) must NOT emit Unresolved.
    let xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:wps="{NS_WPS}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><mc:AlternateContent><mc:Choice Requires="&ent;"><w:never/></mc:Choice><mc:Fallback><w:never2/></mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="wps"><w:winner/></mc:Choice><mc:Fallback><w:loser/></mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&xml).expect("nested AC"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "winner".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Inner unresolved AC inside a selected outer Choice DOES surface Unresolved while surrounding outer siblings survive.
    let inner_unresolved = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:wps="{NS_WPS}"><mc:AlternateContent><mc:Choice Requires="wps"><w:before/><mc:AlternateContent><mc:Choice Requires="&ent;"><w:hidden/></mc:Choice><mc:Fallback><w:hiddenFb/></mc:Fallback></mc:AlternateContent><w:after/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&inner_unresolved).expect("inner unresolved AC"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "before".to_string()),
            Step::Unresolved("ChoiceRequires"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_ignorable_keeps_chartex_2016_5_11_and_strips_n1_to_n6_and_unlisted() {
    // Critic-probe P2/P2c: chartex 2016/5/11 under mc:Ignorable KEEPS wrapper and content.
    let p2 = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:cx="{CHARTEX_2016_5_11}" mc:Ignorable="cx"><cx:wrap><w:sdt/></cx:wrap></w:body>"#
    );
    assert_eq!(
        project(&p2).expect("P2 chartex 2016/5/11"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start(CHARTEX_2016_5_11.to_string(), "wrap".to_string()),
            Step::Empty(NS_W.to_string(), "sdt".to_string()),
            Step::End(CHARTEX_2016_5_11.to_string(), "wrap".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Critic-probes N1-N6 and U2: all 6 other unsupported census URIs + unlisted URI STRIP subtree.
    for uri in IGNORABLE_STRIP_MEASURED.iter().copied().chain(std::iter::once("urn:example:invented")) {
        let xml = format!(
            r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="{uri}" mc:Ignorable="zz"><zz:wrap><w:sdt/></zz:wrap><w:kept/></w:body>"#
        );
        assert_eq!(
            project(&xml).expect("strip ignorable"),
            vec![
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Empty(NS_W.to_string(), "kept".to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
            ],
            "URI {uri} under mc:Ignorable must strip its subtree"
        );
    }

    // Supported namespace (w14) in mc:Ignorable KEEPS wrapper and content.
    let w14_xml =
        format!(r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:w14="{NS_W14}" mc:Ignorable="w14"><w14:wrap><w:p/></w14:wrap></w:body>"#);
    assert_eq!(
        project(&w14_xml).expect("w14 ignorable kept"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start(NS_W14.to_string(), "wrap".to_string()),
            Step::Empty(NS_W.to_string(), "p".to_string()),
            Step::End(NS_W14.to_string(), "wrap".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Unsupported URI NOT listed in mc:Ignorable is NOT stripped.
    let not_ignorable = format!(r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:invented"><zz:wrap><w:p/></zz:wrap></w:body>"#);
    assert_eq!(
        project(&not_ignorable).expect("not ignorable"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start("urn:example:invented".to_string(), "wrap".to_string()),
            Step::Empty(NS_W.to_string(), "p".to_string()),
            Step::End("urn:example:invented".to_string(), "wrap".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

#[test]
fn projector_ignorable_scoping_and_uri_matching_across_prefix_rebinding() {
    // 1) Scope exit: zz is ignorable inside <w:r>, not after </w:r>.
    // 2) Rebinding: inside <w:r>, prefix zz rebound to NS_W is kept, while alias yy bound to urn:example:zz is stripped.
    let xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><w:r mc:Ignorable="zz"><zz:gone/><w:inner xmlns:zz="{NS_W}" xmlns:yy="urn:example:zz"><zz:keptW/><yy:goneAlias/></w:inner></w:r><zz:afterScope/></w:p>"#
    );
    assert_eq!(
        project(&xml).expect("scoping and rebinding"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Start(NS_W.to_string(), "r".to_string()),
            Step::Start(NS_W.to_string(), "inner".to_string()),
            Step::Empty(NS_W.to_string(), "keptW".to_string()),
            Step::End(NS_W.to_string(), "inner".to_string()),
            Step::End(NS_W.to_string(), "r".to_string()),
            Step::Empty("urn:example:zz".to_string(), "afterScope".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_process_content_unwraps_exact_qname_and_wildcard() {
    // Critic-probe P1z: exact QName mc:ProcessContent="zz:wrap" keeps children, drops wrapper;
    // non-matching sibling <zz:other> is stripped.
    let p1z = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="zz:wrap"><zz:wrap><w:sdt/></zz:wrap><zz:other><w:stripped/></zz:other></w:body>"#
    );
    assert_eq!(
        project(&p1z).expect("P1z exact ProcessContent"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "sdt".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Critic-probe P3z: wildcard mc:ProcessContent="zz:*" unwraps any element in zz.
    let p3z = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="zz:*"><zz:a><zz:b><w:sdt/></zz:b></zz:a><zz:empty/></w:body>"#
    );
    assert_eq!(
        project(&p3z).expect("P3z wildcard ProcessContent"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "sdt".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Self-declared mc:Ignorable + mc:ProcessContent on the wrapper element itself, and scope exit.
    let self_decl = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><zz:wrap mc:Ignorable="zz" mc:ProcessContent="zz:wrap"><w:kept/></zz:wrap><w:p mc:Ignorable="zz"><w:r mc:ProcessContent="zz:wrap"><zz:wrap><w:inner/></zz:wrap></w:r><zz:wrap><w:strippedAfterScope/></zz:wrap></w:p></w:body>"#
    );
    assert_eq!(
        project(&self_decl).expect("self-declared and scoped ProcessContent"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "kept".to_string()),
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Start(NS_W.to_string(), "r".to_string()),
            Step::Empty(NS_W.to_string(), "inner".to_string()),
            Step::End(NS_W.to_string(), "r".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // ProcessContent does NOT unwrap a kept namespace (e.g. chartex 2016/5/11 or w14).
    let kept_not_unwrapped = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:cx="{CHARTEX_2016_5_11}" mc:Ignorable="cx" mc:ProcessContent="cx:wrap"><cx:wrap><w:p/></cx:wrap></w:body>"#
    );
    assert_eq!(
        project(&kept_not_unwrapped).expect("kept namespace not unwrapped"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start(CHARTEX_2016_5_11.to_string(), "wrap".to_string()),
            Step::Empty(NS_W.to_string(), "p".to_string()),
            Step::End(CHARTEX_2016_5_11.to_string(), "wrap".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

#[test]
fn projector_must_understand_is_not_enforced() {
    // Critic-probe M1/M2: MustUnderstand naming an unsupported or unlisted namespace must NOT fail
    // or emit Unresolved; the unsupported Choice is dropped and the surrounding part projects cleanly.
    for uri in [CHARTEX_2016_5_11, NS_MAC11, "urn:example:unknown"] {
        let xml = format!(
            r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:cx="{uri}" mc:MustUnderstand="cx"><w:body><mc:AlternateContent><mc:Choice Requires="cx"><w:headerReference/></mc:Choice></mc:AlternateContent><w:p/></w:body></w:document>"#
        );
        assert_eq!(
            project(&xml).expect("MustUnderstand negative"),
            vec![
                Step::Start(NS_W.to_string(), "document".to_string()),
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Empty(NS_W.to_string(), "p".to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
                Step::End(NS_W.to_string(), "document".to_string()),
            ],
            "mc:MustUnderstand for {uri} must neither fail nor withhold"
        );
    }
}

#[test]
fn projector_unresolved_choice_never_leaks_branch_content() {
    // Regression owed from #8984: an unresolved mc:Choice must emit Unresolved and skip both the
    // Choice and any following Choices/Fallback rather than silently passing content through.
    let cases = [
        // General entity in @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="&req;"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // General entity in xmlns:p declaration referenced by @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="&ns;"><mc:AlternateContent><mc:Choice Requires="p"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Undeclared prefix in @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="ghost"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Empty @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires=""><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Whitespace-only @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="  &#9; "><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Missing @Requires
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Malformed prefix containing ':' and reserved 'xmlns'
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="a:b"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="xmlns"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
        // Unsupported first Choice followed by unresolved second Choice: Fallback must also be withheld.
        format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:leak0/></mc:Choice><mc:Choice Requires="&req;"><w:leak1/></mc:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
        ),
    ];

    for (idx, xml) in cases.iter().enumerate() {
        assert_eq!(
            project(xml).expect("unresolved case must return Ok with Unresolved event"),
            vec![
                Step::Start(NS_W.to_string(), "p".to_string()),
                Step::Unresolved("ChoiceRequires"),
                Step::Empty(NS_W.to_string(), "after".to_string()),
                Step::End(NS_W.to_string(), "p".to_string()),
            ],
            "case #{idx} leaked branch content or failed to emit ChoiceRequires"
        );
    }
}

#[test]
fn projector_unresolved_mc_element_and_scope_attributes_surface_explicitly() {
    // Unresolved namespace on AlternateContent itself -> skip subtree and surface UnresolvedAlternateContent.
    let ac_unknown = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:u="&mcns;"><u:AlternateContent><w:leak/></u:AlternateContent><w:after/></w:p>"#);
    assert_eq!(
        project(&ac_unknown).expect("unresolved AlternateContent"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Unresolved("UnresolvedAlternateContent"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Unresolved namespace on direct Choice/Fallback child of mc:AlternateContent -> UnresolvedBranch.
    let branch_unknown = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:u="&mcns;"><mc:AlternateContent><u:Choice Requires="w"><w:leak1/></u:Choice><mc:Fallback><w:leak2/></mc:Fallback></mc:AlternateContent><w:after/></w:p>"#
    );
    assert_eq!(
        project(&branch_unknown).expect("unresolved branch"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Unresolved("UnresolvedBranch"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Entity-obscured mc:Ignorable: kept NS_W elements still project; strip-eligible element surfaces IgnorableScope.
    let ignorable_obscured = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="&ign;"><w:before/><zz:wrap><w:leak/></zz:wrap><w:after/></w:body>"#
    );
    assert_eq!(
        project(&ignorable_obscured).expect("obscured mc:Ignorable"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "before".to_string()),
            Step::Unresolved("IgnorableScope"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Entity-obscured mc:ProcessContent affecting an ignorable-strip element -> ProcessContentScope.
    let pc_obscured = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="&pc;"><zz:wrap><w:leak/></zz:wrap><w:after/></w:body>"#
    );
    assert_eq!(
        project(&pc_obscured).expect("obscured mc:ProcessContent"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("ProcessContentScope"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

#[test]
fn projector_unknown_namespace_element_is_withheld_under_known_ignorable_strip_scope() {
    // Review shape: known mc:Ignorable="z" strip rule in scope + entity-obscured prefix u whose
    // URI could expand to urn:other -> must withhold <u:wrapper> and its <w:sdt/> child.
    let known_strip_prefixed = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" xmlns:u="&uri;" mc:Ignorable="z"><u:wrapper><w:sdt/></u:wrapper><w:after/></w:body>"#
    );
    let mut p1 = MceProjector::new(&known_strip_prefixed);
    let steps1 = project_with_ref(&mut p1).expect("unknown prefix under known Ignorable strip");
    assert!(p1.saw_unresolved());
    assert_eq!(
        steps1,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("IgnorableScope"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Same under an entity-obscured default namespace declaration (xmlns="&uri;").
    let known_strip_default = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" mc:Ignorable="z"><wrapper xmlns="&uri;"><w:sdt/></wrapper><w:after/></w:body>"#
    );
    let mut p2 = MceProjector::new(&known_strip_default);
    let steps2 = project_with_ref(&mut p2).expect("unknown default ns under known Ignorable strip");
    assert!(p2.saw_unresolved());
    assert_eq!(
        steps2,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("IgnorableScope"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // When only a KEPT namespace (w14) is in mc:Ignorable, no strip rule is active, so an
    // unknown-namespace element is not withheld for IgnorableScope.
    let kept_only_ignorable = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:w14="{NS_W14}" xmlns:u="&uri;" mc:Ignorable="w14"><u:wrapper><w:sdt/></u:wrapper></w:body>"#
    );
    let mut p3 = MceProjector::new(&kept_only_ignorable);
    let steps3 = project_with_ref(&mut p3).expect("unknown prefix under kept-only Ignorable");
    assert!(!p3.saw_unresolved());
    assert_eq!(
        steps3,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start("<unknown>".to_string(), "wrapper".to_string()),
            Step::Empty(NS_W.to_string(), "sdt".to_string()),
            Step::End("<unknown>".to_string(), "wrapper".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

#[test]
fn projector_malformed_ncname_prefix_never_drives_definite_mce_decisions() {
    // Review shape 1: malformed xmlns:p&x bound to NS_W with Requires="p&amp;x" (normalizes to
    // "p&x", not a valid XML 1.0 NCName) must surface ChoiceRequires rather than selecting Choice.
    let malformed_requires = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p&x="{NS_W}"><mc:AlternateContent><mc:Choice Requires="p&amp;x"><w:choice/></mc:Choice><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_req = MceProjector::new(&malformed_requires);
    assert_eq!(
        project_with_ref(&mut p_req).expect("malformed Requires prefix"),
        vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(NS_W.to_string(), "p".to_string()),]
    );
    assert!(p_req.saw_unresolved());

    // Leading-digit prefix (xmlns:1p) is also not a valid XML 1.0 NCName.
    let digit_requires = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:1p="{NS_W}"><mc:AlternateContent><mc:Choice Requires="1p"><w:choice/></mc:Choice><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&digit_requires).expect("leading-digit Requires prefix"),
        vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(NS_W.to_string(), "p".to_string()),]
    );

    // Legal character reference normalizing to a valid NCName ("w") still selects the Choice cleanly.
    let valid_char_ref = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="&#119;"><w:choice/></mc:Choice><mc:Fallback><w:fb/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_ok = MceProjector::new(&valid_char_ref);
    assert_eq!(
        project_with_ref(&mut p_ok).expect("valid char ref Requires"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "choice".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
    assert!(!p_ok.saw_unresolved());

    // Review shape 2: malformed xmlns:p&x bound to an unsupported URI with mc:Ignorable="p&amp;x"
    // must NOT install a definite strip rule; strip-eligible elements surface IgnorableScope instead.
    let malformed_ignorable = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p&x="urn:example:zz" xmlns:zz="urn:example:zz" mc:Ignorable="p&amp;x"><zz:wrap><w:sdt/></zz:wrap><w:after/></w:body>"#
    );
    let mut p_ign = MceProjector::new(&malformed_ignorable);
    assert_eq!(
        project_with_ref(&mut p_ign).expect("malformed Ignorable prefix"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("IgnorableScope"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
    assert!(p_ign.saw_unresolved());

    // Malformed prefix or local name in mc:ProcessContent marks ProcessContent scope unresolved.
    let malformed_pc_prefix = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p&x="urn:example:zz" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="p&amp;x:wrap"><zz:wrap><w:sdt/></zz:wrap><w:after/></w:body>"#
    );
    let malformed_pc_local = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="zz:1bad"><zz:wrap><w:sdt/></zz:wrap><w:after/></w:body>"#
    );
    for xml in [malformed_pc_prefix, malformed_pc_local] {
        assert_eq!(
            project(&xml).expect("malformed ProcessContent token"),
            vec![
                Step::Start(NS_W.to_string(), "body".to_string()),
                Step::Unresolved("ProcessContentScope"),
                Step::Empty(NS_W.to_string(), "after".to_string()),
                Step::End(NS_W.to_string(), "body".to_string()),
            ]
        );
    }
}

#[test]
fn projector_text_empty_ignorable_query_malformed_and_budgets() {
    // Text inside selected branch projects; text between AlternateContent branches and inside skipped subtrees drops.
    let text_xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:wps="{NS_WPS}" xmlns:zz="urn:example:zz" mc:Ignorable="zz"><mc:AlternateContent>  <mc:Choice Requires="wps"><w:t>kept</w:t><zz:drop>dropped</zz:drop></mc:Choice>  <mc:Fallback><w:t>fallback</w:t></mc:Fallback>  </mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&text_xml).expect("text projection"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Start(NS_W.to_string(), "t".to_string()),
            Step::Text("kept".to_string()),
            Step::End(NS_W.to_string(), "t".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Empty element's own mc:Ignorable stays active for ignorable_attr_status() and literal probe until the next call.
    let empty_ign =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><w:r mc:Ignorable="zz" zz:a="1"/><w:after/></w:p>"#);
    let mut proj = MceProjector::new(&empty_ign);
    assert!(matches!(proj.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(proj.ignorable_attr_status(QName(b"zz:a")) == IgnorableScopeStatus::Kept);
    assert!(proj.probe_ignorable_uri_literal(b"urn:example:zz") == IgnorableScopeStatus::Kept);
    assert!(matches!(proj.next_event().expect("r"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(
        proj.ignorable_attr_status(QName(b"zz:a")) == IgnorableScopeStatus::Stripped,
        "empty element's own mc:Ignorable must remain visible while inspecting it"
    );
    assert!(
        proj.probe_ignorable_uri_literal(b"urn:example:zz") == IgnorableScopeStatus::Stripped,
        "empty element's own mc:Ignorable must remain visible to literal probe"
    );
    assert!(matches!(proj.next_event().expect("after"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(proj.ignorable_attr_status(QName(b"zz:a")) == IgnorableScopeStatus::Kept, "empty element's mc:Ignorable must pop on the next event");
    assert!(
        proj.probe_ignorable_uri_literal(b"urn:example:zz") == IgnorableScopeStatus::Kept,
        "empty element's mc:Ignorable must pop on the next event"
    );

    // Malformed XML inside a skipped branch still reports an XML error.
    let malformed_skipped = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:a></w:b></mc:Choice></mc:AlternateContent></w:p>"#
    );
    assert!(project(&malformed_skipped).is_err(), "malformed XML inside skipped branch must return Err");

    // Event budget stops even inside a skipped subtree.
    let skipped_many = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:a/><w:b/><w:c/><w:d/><w:e/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let steps = project_with(MceProjector::with_limits(&skipped_many, 4, 64)).expect("event budget");
    assert_eq!(steps, vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::Budget("Events")]);

    // Depth budget stops even inside a skipped subtree.
    let deep_skipped = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:a><w:b><w:c/></w:b></w:a></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let steps = project_with(MceProjector::with_limits(&deep_skipped, 100, 4)).expect("depth budget");
    assert_eq!(steps, vec![Step::Start(NS_W.to_string(), "p".to_string()), Step::Budget("Depth")]);
}

#[test]
fn projector_state_accessors_and_scope_budget_work_cleanly() {
    let xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="&req;"><w:x/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let mut proj = MceProjector::new(&xml);
    assert!(!proj.saw_unresolved());
    assert!(proj.budget_exceeded().is_none());
    assert_eq!(proj.depth(), 0);
    assert!(matches!(proj.next_event().expect("start"), ProjectedEvent::Event(Event::Start(_))));
    assert_eq!(proj.depth(), 1);
    match proj.next_event().expect("unresolved") {
        ProjectedEvent::Unresolved(reason) => assert!(!reason.description().is_empty()),
        _ => panic!("expected Unresolved"),
    }
    assert!(proj.saw_unresolved());
    assert!(matches!(proj.next_event().expect("end"), ProjectedEvent::Event(Event::End(_))));
    assert_eq!(proj.depth(), 0);
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert!(proj.raw_events() > 4);

    // Scope-table budget triggers BudgetLimit::Scope and subsequent calls terminate with Eof.
    let many_rules: String = (0..4_100).map(|i| format!("zz:e{i}")).collect::<Vec<_>>().join(" ");
    let scope_xml =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz" mc:ProcessContent="{many_rules}"/>"#);
    let mut bounded = MceProjector::new(&scope_xml);
    match bounded.next_event().expect("scope budget") {
        ProjectedEvent::BudgetExceeded(limit) => {
            assert!(limit == BudgetLimit::Scope);
            assert_eq!(limit.description(), "MCE scope");
        }
        _ => panic!("expected BudgetExceeded(Scope)"),
    }
    assert!(bounded.budget_exceeded() == Some(BudgetLimit::Scope));
    assert!(matches!(bounded.next_event().expect("post-budget eof"), ProjectedEvent::Event(Event::Eof)));
}

#[test]
fn projector_ignorable_scope_accessor_reports_uncertainty_without_discarding_element() {
    // Review shape: <w:p mc:Ignorable="&ign;" z:val="x"/> keeps the element itself (NS_W is kept)
    // and leaves saw_unresolved() false, while the scope query reports Unresolved for strip-eligible
    // and unknown-namespace attributes, and Kept for kept namespaces and unbound attributes.
    let xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" xmlns:u="&uri;"><w:p mc:Ignorable="&ign;" z:val="x" u:val="y" plain="1"/><w:after/></w:body>"#
    );
    let mut proj = MceProjector::new(&xml);
    assert!(matches!(proj.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert!(proj.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Kept);

    let p_elem = match proj.next_event().expect("p") {
        ProjectedEvent::Event(Event::Empty(e)) => e,
        _ => panic!("kept <w:p> must still be emitted even when its mc:Ignorable cannot be read"),
    };
    assert!(!proj.saw_unresolved(), "element itself was not discarded or undecided");
    assert!(proj.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Unresolved);
    assert!(proj.probe_ignorable_uri_literal(NS_W.as_bytes()) == IgnorableScopeStatus::Kept);
    assert!(proj.probe_ignorable_uri_literal(CHARTEX_2016_5_11.as_bytes()) == IgnorableScopeStatus::Kept);
    assert!(proj.probe_ignorable_uri_literal(NS_MC.as_bytes()) == IgnorableScopeStatus::Kept);

    let mut saw_z = false;
    let mut saw_u = false;
    let mut saw_plain = false;
    for attr in p_elem.attributes() {
        let attr = attr.expect("well-formed attribute");
        if attr.key.as_namespace_binding().is_some() {
            continue;
        }
        let (ns, local) = proj.resolver().resolve_attribute(attr.key);
        match attr.key.as_ref() {
            b"z:val" => {
                saw_z = true;
                assert_eq!(local.as_ref(), b"val");
                assert!(matches!(ns, ResolveResult::Bound(Namespace(b"urn:other"))));
                assert!(proj.ignorable_attr_status(attr.key) == IgnorableScopeStatus::Unresolved);
            }
            b"u:val" => {
                saw_u = true;
                assert_eq!(local.as_ref(), b"val");
                assert!(matches!(ns, ResolveResult::Unknown(_)));
                assert!(proj.ignorable_attr_status(attr.key) == IgnorableScopeStatus::Unresolved);
            }
            b"plain" => {
                saw_plain = true;
                assert_eq!(local.as_ref(), b"plain");
                assert!(matches!(ns, ResolveResult::Unbound));
                assert!(proj.ignorable_attr_status(attr.key) == IgnorableScopeStatus::Kept);
            }
            _ => {}
        }
    }
    assert!(saw_z && saw_u && saw_plain);
    assert!(!proj.saw_unresolved(), "attribute queries must not mutate saw_unresolved()");

    // After the empty <w:p/> scope pops on the next event, the scope returns to Kept.
    assert!(matches!(proj.next_event().expect("after"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(proj.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Kept);
}

#[test]
fn projector_ignorable_scope_accessor_mixed_and_known_strip_scopes() {
    // Mixed valid + unresolved tokens in mc:Ignorable (resolved z + undeclared ghost): resolved
    // strip URI stays Stripped while other strip-eligible URIs and absent/empty prefixes report Unresolved.
    let mixed = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" mc:Ignorable="z ghost"/>"#);
    let mut p_mixed = MceProjector::new(&mixed);
    assert!(matches!(p_mixed.next_event().expect("mixed p"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(p_mixed.ignorable_attr_status(QName(b"z:a")) == IgnorableScopeStatus::Stripped);
    assert!(p_mixed.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Stripped);
    assert!(p_mixed.probe_ignorable_uri_literal(b"urn:another") == IgnorableScopeStatus::Unresolved);
    assert!(p_mixed.ignorable_attr_status(QName(b"absent:a")) == IgnorableScopeStatus::Unresolved);
    assert!(p_mixed.ignorable_attr_status(QName(b":a")) == IgnorableScopeStatus::Unresolved);

    // Outer known mc:Ignorable="z" + inner entity-obscured mc:Ignorable="&ign;": inherited known
    // strip URI stays Stripped while other strip-eligible URIs report Unresolved.
    let nested_mixed =
        format!(r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" mc:Ignorable="z"><w:p mc:Ignorable="&ign;"/></w:body>"#);
    let mut p_nested = MceProjector::new(&nested_mixed);
    assert!(matches!(p_nested.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p_nested.next_event().expect("p"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(p_nested.ignorable_attr_status(QName(b"z:a")) == IgnorableScopeStatus::Stripped);
    assert!(p_nested.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Stripped);
    assert!(p_nested.probe_ignorable_uri_literal(b"urn:another") == IgnorableScopeStatus::Unresolved);

    // Known mc:Ignorable="z" (fully readable) also makes an unknown-namespace attribute Unresolved,
    // while an independently supplied unbound literal remains Kept (distinct from an unknown prefix).
    let known = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:other" xmlns:u="&uri;" mc:Ignorable="z" u:val="y"/>"#);
    let mut p_known = MceProjector::new(&known);
    let known_p = match p_known.next_event().expect("known p") {
        ProjectedEvent::Event(Event::Empty(e)) => e,
        _ => panic!("expected <w:p/>"),
    };
    let mut checked_u = false;
    for attr in known_p.attributes() {
        let attr = attr.expect("attr");
        if attr.key.as_namespace_binding().is_some() {
            continue;
        }
        if attr.key.as_ref() == b"u:val" {
            checked_u = true;
            assert!(p_known.ignorable_attr_status(attr.key) == IgnorableScopeStatus::Unresolved);
        }
    }
    assert!(checked_u);
    assert!(p_known.probe_ignorable_uri_literal(b"urn:another") == IgnorableScopeStatus::Kept);
}

#[test]
fn projector_nested_final_fallbacks_use_linear_single_pass_event_budget() {
    // Reviewer's exact reproducer: 3 nested AlternateContent blocks each containing an unsupported
    // Choice followed by a final Fallback, carrying an inner element and a following outer sibling.
    // Raw XML event count including EOF is exactly 20:
    //   1:<w:body>  2..4:AC1/Choice1/FB1  5..7:AC2/Choice2/FB2  8..10:AC3/Choice3/FB3
    //   11:<w:inner/>  12..13:/FB3,/AC3  14..15:/FB2,/AC2  16..17:/FB1,/AC1
    //   18:<w:after/>  19:</w:body>  20:Eof
    let build_nested = |depth: usize| {
        let mut xml = format!(r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}">"#);
        for _ in 0..depth {
            xml.push_str(r#"<mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback>"#);
        }
        xml.push_str("<w:inner/>");
        for _ in 0..depth {
            xml.push_str("</mc:Fallback></mc:AlternateContent>");
        }
        xml.push_str("<w:after/></w:body>");
        xml
    };

    // Exact 20-event budget must project both <w:inner/> and <w:after/> cleanly (round-0 parity).
    let nested_3 = build_nested(3);
    let mut p20 = MceProjector::with_limits(&nested_3, 20, 64);
    let steps20 = project_with_ref(&mut p20).expect("nested 3 at max_events=20");
    assert_eq!(p20.raw_events(), 20);
    assert!(!p20.saw_unresolved());
    assert!(p20.budget_exceeded().is_none());
    assert_eq!(
        steps20,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "inner".to_string()),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Tighter budget (16 < 17 closing outer AC) must withhold outer Fallback and stop with BudgetExceeded(Events).
    let mut p16 = MceProjector::with_limits(&nested_3, 16, 64);
    let steps16 = project_with_ref(&mut p16).expect("nested 3 at max_events=16");
    assert!(p16.budget_exceeded() == Some(BudgetLimit::Events));
    assert_eq!(steps16, vec![Step::Start(NS_W.to_string(), "body".to_string()), Step::Budget("Events")]);

    // Deep nesting (40 nested blocks = 40*5 + 5 = 205 raw events incl. EOF) proves strictly linear work.
    let nested_40 = build_nested(40);
    let expected_events = 40 * 5 + 5;
    let mut p_deep = MceProjector::with_limits(&nested_40, expected_events, 128);
    let steps_deep = project_with_ref(&mut p_deep).expect("nested 40 linear budget");
    assert_eq!(p_deep.raw_events(), expected_events);
    assert!(!p_deep.saw_unresolved());
    assert!(p_deep.budget_exceeded().is_none());
    assert_eq!(
        steps_deep,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "inner".to_string()),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Depth exhaustion inside nested Fallback still withholds outer Fallback rather than selecting it.
    let mut p_depth = MceProjector::with_limits(&nested_3, 100, 6);
    let steps_depth = project_with_ref(&mut p_depth).expect("nested 3 depth budget");
    assert!(p_depth.budget_exceeded() == Some(BudgetLimit::Depth));
    assert_eq!(steps_depth, vec![Step::Start(NS_W.to_string(), "body".to_string()), Step::Budget("Depth")]);
}

#[test]
fn projector_nested_fallback_withhold_semantics_preserved() {
    // Outer leading Fallback containing an inner AC + later supported outer Choice -> withhold both outer branches.
    let outer_ambig = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback><w:inner/></mc:Fallback></mc:AlternateContent></mc:Fallback><mc:Choice Requires="w"><w:outerChoice/></mc:Choice></mc:AlternateContent><w:after/></w:body>"#
    );
    let mut p_outer = MceProjector::new(&outer_ambig);
    let steps_outer = project_with_ref(&mut p_outer).expect("outer ambiguous with inner AC");
    assert!(p_outer.saw_unresolved());
    assert_eq!(
        steps_outer,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("FallbackOrder"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // Final outer Fallback containing an inner ambiguous leading Fallback + Choice -> inner withholds, siblings survive.
    let inner_ambig = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback><w:before/><mc:AlternateContent><mc:Fallback><w:leak1/></mc:Fallback><mc:Choice Requires="w"><w:leak2/></mc:Choice></mc:AlternateContent><mc:AlternateContent><mc:Fallback/><mc:Choice Requires="w"><w:leak3/></mc:Choice></mc:AlternateContent><mc:AlternateContent><mc:Fallback><w:soleOk/></mc:Fallback></mc:AlternateContent><w:after/></mc:Fallback></mc:AlternateContent></w:body>"#
    );
    let mut p_inner = MceProjector::new(&inner_ambig);
    let steps_inner = project_with_ref(&mut p_inner).expect("inner ambiguous inside final outer Fallback");
    assert!(p_inner.saw_unresolved());
    assert_eq!(
        steps_inner,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "before".to_string()),
            Step::Unresolved("FallbackOrder"),
            Step::Unresolved("FallbackOrder"),
            Step::Empty(NS_W.to_string(), "soleOk".to_string()),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

#[test]
fn projector_many_sibling_fallbacks_under_large_inherited_namespaces_share_resolver_without_cloning() {
    // Finding 2 regression: F sibling AlternateContent blocks with final/empty/ambiguous Fallbacks
    // under an ancestor carrying B bytes (~64 KiB) of inherited namespace declarations. Lookahead
    // reuses XmlReader's NamespaceResolver in place (XmlReader does not derive Clone), so no
    // Θ(F × B) ancestor buffer copying occurs, inherited bindings stay intact, and Fallback-local
    // xmlns bindings are accurately restored during replay and popped on exit.
    let pad = "a".repeat(4096);
    let big_uri = format!("urn:example:big:{pad}");
    let mut xml = format!(r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}""#);
    for i in 0..16 {
        xml.push_str(&format!(r#" xmlns:big{i}="urn:example:big:{pad}""#));
    }
    xml.push('>');

    // 100 groups of 3 sibling AlternateContent blocks = 300 sibling Fallbacks under ~64 KiB xmlns.
    let groups = 100usize;
    for _ in 0..groups {
        // 1) Final Fallback with its own local xmlns:fb declaration + inherited big0 element.
        xml.push_str(
            r#"<mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback xmlns:fb="urn:fb-local"><fb:local/><big0:inh/></mc:Fallback></mc:AlternateContent>"#,
        );
        // 2) Empty final Fallback (tests immediate pending_pop + restore without cloning ancestors).
        xml.push_str(r#"<mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback/></mc:AlternateContent>"#);
        // 3) Ambiguous leading Fallback + Choice (tests early-exit unwind without leaking bindings).
        xml.push_str(
            r#"<mc:AlternateContent><mc:Fallback><w:drop/></mc:Fallback><mc:Choice Requires="w"><w:drop2/></mc:Choice></mc:AlternateContent>"#,
        );
    }
    // Verify fb did NOT leak out of any Fallback and big0 is still bound after all 300 Fallbacks.
    xml.push_str("<fb:leaked/><big0:tail/></w:body>");

    // Exact linear raw event count:
    //   1 (<w:body>)
    // + groups * (7 [AC,Choice,FB,fb:local,big0:inh,/FB,/AC] + 4 [AC,Choice,FB/,/AC] + 8 [AC,FB,drop,/FB,Choice,drop2,/Choice,/AC])
    // + 1 (<fb:leaked/>) + 1 (<big0:tail/>) + 1 (</w:body>) + 1 (Eof)
    let expected_raw_events = 1 + groups * (7 + 4 + 8) + 4;
    let mut proj = MceProjector::with_limits(&xml, expected_raw_events, 64);
    let steps = project_with_ref(&mut proj).expect("many sibling Fallbacks under large inherited xmlns");
    assert_eq!(proj.raw_events(), expected_raw_events);
    assert!(proj.saw_unresolved());
    assert!(proj.budget_exceeded().is_none());

    let mut expected = Vec::with_capacity(groups * 3 + 4);
    expected.push(Step::Start(NS_W.to_string(), "body".to_string()));
    for _ in 0..groups {
        expected.push(Step::Empty("urn:fb-local".to_string(), "local".to_string()));
        expected.push(Step::Empty(big_uri.clone(), "inh".to_string()));
        expected.push(Step::Unresolved("FallbackOrder"));
    }
    expected.push(Step::Empty("<unknown>".to_string(), "leaked".to_string()));
    expected.push(Step::Empty(big_uri, "tail".to_string()));
    expected.push(Step::End(NS_W.to_string(), "body".to_string()));
    assert_eq!(steps, expected);
}

fn assert_fallback_pre_probe_state(p: &MceProjector<'_>) {
    assert_eq!(p.depth(), 2);
    assert_eq!(p.resolver().level(), 2);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:sibling")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert_eq!(resolve_element(p.resolver(), QName(b"w:body")).0, ResolveResult::Bound(Namespace(NS_W.as_bytes())));
    assert!(matches!(resolve_element(p.resolver(), QName(b"z:elem")).0, ResolveResult::Unknown(_)));
    assert!(p.probe_ignorable_uri_literal(b"urn:strip") == IgnorableScopeStatus::Kept);
}

#[test]
fn projector_mid_probe_err_restores_scope_resolver_and_fuses() {
    // REVIEW-FIX2 reproducer: invalid xmlns:xml binding inside a probed Fallback that rebinds
    // xmlns:p and declares mc:Ignorable="z" xmlns:z="urn:strip", followed by <p:sibling/> outside.
    let bad_xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner xmlns:p="urn:inner"><bad xmlns:xml="urn:wrong"></bad></inner></mc:Fallback></mc:AlternateContent><p:sibling/></w:body>"#
    );
    let mut proj = MceProjector::new(&bad_xml);
    assert!(matches!(proj.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert_eq!(proj.depth(), 1);
    assert_eq!(proj.resolver().level(), 1);
    assert_eq!(resolve_element(proj.resolver(), QName(b"p:sibling")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(proj.probe_ignorable_uri_literal(b"urn:strip") == IgnorableScopeStatus::Kept);

    // (a) Mid-probe Err(InvalidXmlPrefixBind) is returned, with budget_exceeded() still None.
    let err = match proj.next_event() {
        Err(err) => err,
        Ok(_) => panic!("expected InvalidXmlPrefixBind error during Fallback probe"),
    };
    assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidXmlPrefixBind(_))), "unexpected error: {err}");
    assert!(proj.budget_exceeded().is_none());

    // (d) Immediately after the Err (before any further next_event call), resolver depth/bindings
    // and MCE scope equal the pre-probe state (enclosing AlternateContent at level 2, no leaked
    // Fallback-local p="urn:fb" or z="urn:strip", no underflow).
    assert_fallback_pre_probe_state(&proj);

    // (b) After the Err, continued iteration is fused to Event::Eof — no raw </mc:Fallback> or
    // </mc:AlternateContent> end events leak and NamespaceResolver never underflows.
    for _ in 0..4 {
        assert!(matches!(proj.next_event().expect("fused eof after err"), ProjectedEvent::Event(Event::Eof)));
        assert_fallback_pre_probe_state(&proj);
    }

    // (c) Control: fresh projector over the exact same document without the bad binding resolves
    // <p:sibling/> to the outer binding "urn:outer" and restores scope cleanly after </mc:Fallback>.
    let control_xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner xmlns:p="urn:inner"></inner></mc:Fallback></mc:AlternateContent><p:sibling/></w:body>"#
    );
    let mut control = MceProjector::new(&control_xml);
    let control_steps = project_with_ref(&mut control).expect("control document without bad binding");
    assert!(!control.saw_unresolved());
    assert!(control.budget_exceeded().is_none());
    assert_eq!(
        control_steps,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Start(String::new(), "inner".to_string()),
            Step::End(String::new(), "inner".to_string()),
            Step::Empty("urn:outer".to_string(), "sibling".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

fn assert_fallback_budget_state(p: &MceProjector<'_>) {
    assert_eq!(p.depth(), 2);
    assert_eq!(p.resolver().level(), 3);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:sibling")).0, ResolveResult::Bound(Namespace(b"urn:fb")));
    assert_eq!(resolve_element(p.resolver(), QName(b"w:body")).0, ResolveResult::Bound(Namespace(NS_W.as_bytes())));
    assert_eq!(resolve_element(p.resolver(), QName(b"z:elem")).0, ResolveResult::Bound(Namespace(b"urn:strip")));
    assert!(p.probe_ignorable_uri_literal(b"urn:strip") == IgnorableScopeStatus::Kept);
    assert!(p.ignorable_attr_status(QName(b"z:elem")) == IgnorableScopeStatus::Kept);
}

#[test]
fn projector_mid_probe_err_and_budget_exits_match_state_discipline() {
    let control_xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner xmlns:p="urn:inner"></inner></mc:Fallback></mc:AlternateContent><p:sibling/></w:body>"#
    );

    // BudgetExceeded on the same Fallback (both Events and Depth budgets) retains fix-2
    // observable state: Fallback-level resolver bindings (level 3, p="urn:fb", z="urn:strip")
    // with restored MCE scope (Kept) and fused EOF on subsequent reads.
    for (max_events, max_depth, expected_limit) in [(4usize, 64usize, BudgetLimit::Events), (64, 3, BudgetLimit::Depth)] {
        let mut bounded = MceProjector::with_limits(&control_xml, max_events, max_depth);
        assert!(matches!(bounded.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
        match bounded.next_event().expect("budget stop") {
            ProjectedEvent::BudgetExceeded(limit) => assert!(limit == expected_limit),
            _ => panic!("expected BudgetExceeded"),
        }
        assert!(bounded.budget_exceeded() == Some(expected_limit));
        assert_fallback_budget_state(&bounded);
        assert!(matches!(bounded.next_event().expect("fused eof after budget"), ProjectedEvent::Event(Event::Eof)));
        assert_fallback_budget_state(&bounded);
    }

    // Additional mid-probe Err shapes: malformed closing tag inside Fallback, post-</mc:Fallback>
    // sibling bad xmlns (exercises popped_fallback_level == true), and empty <mc:Fallback/>
    // followed by a sibling bad xmlns. Err exits restore to pre-probe level 2 and fuse.
    let malformed_inside = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner xmlns:p="urn:inner"></wrong></mc:Fallback></mc:AlternateContent><p:sibling/></w:body>"#
    );
    let bad_after_fallback = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner/></mc:Fallback><bad xmlns:xml="urn:wrong"/></mc:AlternateContent><p:sibling/></w:body>"#
    );
    let bad_after_empty_fallback = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"/><bad xmlns:xml="urn:wrong"></bad></mc:AlternateContent><p:sibling/></w:body>"#
    );
    for xml in [malformed_inside, bad_after_fallback, bad_after_empty_fallback] {
        let mut p = MceProjector::new(&xml);
        assert!(matches!(p.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
        assert!(p.next_event().is_err(), "expected mid-probe Err");
        assert!(p.budget_exceeded().is_none());
        assert_fallback_pre_probe_state(&p);
        assert!(matches!(p.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));
        assert_fallback_pre_probe_state(&p);
    }
}

fn assert_fallback_order_notice_case(xml: &str, expected_depth: usize, expected_status: IgnorableScopeStatus) {
    let mut p = MceProjector::new(xml);
    assert!(matches!(p.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p.next_event().expect("fallback order"), ProjectedEvent::Unresolved(UnresolvedReason::FallbackOrder)));
    assert!(p.saw_unresolved());
    assert_eq!(p.depth(), expected_depth);
    assert_eq!(p.resolver().level(), 3);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:fb")));
    assert_eq!(resolve_element(p.resolver(), QName(b"z:x")).0, ResolveResult::Bound(Namespace(b"urn:strip")));
    assert!(p.probe_ignorable_uri_literal(b"urn:strip") == expected_status);
    assert!(p.ignorable_attr_status(QName(b"z:x")) == expected_status);

    match p.next_event().expect("sibling") {
        ProjectedEvent::Event(Event::Empty(e)) => {
            let (ns, local) = resolve_element(p.resolver(), e.name());
            assert_eq!(local.as_ref(), b"sibling");
            assert_eq!(ns, ResolveResult::Bound(Namespace(b"urn:outer")));
            assert!(matches!(resolve_element(p.resolver(), QName(b"z:x")).0, ResolveResult::Unknown(_)));
            assert!(p.probe_ignorable_uri_literal(b"urn:strip") == IgnorableScopeStatus::Kept);
        }
        _ => panic!("expected Empty(p:sibling)"),
    }
    assert!(matches!(p.next_event().expect("end body"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(p.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
}

#[test]
fn projector_fallback_order_notice_preserves_fix2_observable_state() {
    // Empty <mc:Fallback/> followed by <mc:Choice/>: at Unresolved(FallbackOrder), resolver
    // stays at Fallback level 3 (p="urn:fb", z="urn:strip") with pending pop and Kept MCE scope.
    let empty_fb = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"/><mc:Choice Requires="w"><w:p/></mc:Choice></mc:AlternateContent><p:sibling/></w:body>"#
    );
    assert_fallback_order_notice_case(&empty_fb, 2, IgnorableScopeStatus::Kept);

    // Non-empty <mc:Fallback>...</mc:Fallback> followed by <mc:Choice/>: at the notice,
    // Fallback's frame is active on the skip stack so level is 3 (p="urn:fb", z="urn:strip"),
    // while its MCE scope is not installed because skipped/withheld branches do not install scope.
    let non_empty_fb = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback xmlns:p="urn:fb" mc:Ignorable="z" xmlns:z="urn:strip"><inner/></mc:Fallback><mc:Choice Requires="w"><w:p/></mc:Choice></mc:AlternateContent><p:sibling/></w:body>"#
    );
    assert_fallback_order_notice_case(&non_empty_fb, 3, IgnorableScopeStatus::Kept);
}

#[test]
fn projector_non_mce_budget_stop_preserves_prefix_resolution() {
    // Ordinary non-MCE XML with max_events = 2: after emitting <root> and <child/>, hitting
    // BudgetExceeded(Events) must not pop <child/>'s pending resolver scope.
    let xml = r#"<root xmlns:p="urn:outer"><child xmlns:p="urn:inner"/><after/></root>"#;
    let mut p = MceProjector::with_limits(xml, 2, 64);
    assert!(matches!(p.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    assert_eq!(p.resolver().level(), 1);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));

    assert!(matches!(p.next_event().expect("child"), ProjectedEvent::Event(Event::Empty(_))));
    assert_eq!(p.resolver().level(), 2);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:inner")));

    match p.next_event().expect("budget stop") {
        ProjectedEvent::BudgetExceeded(limit) => assert!(limit == BudgetLimit::Events),
        _ => panic!("expected BudgetExceeded(Events)"),
    }
    assert!(p.budget_exceeded() == Some(BudgetLimit::Events));
    assert_eq!(p.resolver().level(), 2);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:inner")));

    // Fused EOF preserves the same post-budget resolver state.
    assert!(matches!(p.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eq!(p.resolver().level(), 2);
    assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:inner")));

    // Depth budget on ordinary non-MCE XML similarly retains fix-2 resolver state.
    let depth_xml = r#"<root xmlns:p="urn:outer"><child xmlns:p="urn:inner"></child></root>"#;
    let mut dp = MceProjector::with_limits(depth_xml, 64, 1);
    assert!(matches!(dp.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    match dp.next_event().expect("depth budget stop") {
        ProjectedEvent::BudgetExceeded(limit) => assert!(limit == BudgetLimit::Depth),
        _ => panic!("expected BudgetExceeded(Depth)"),
    }
    assert!(dp.budget_exceeded() == Some(BudgetLimit::Depth));
    assert_eq!(dp.depth(), 1);
    assert_eq!(dp.resolver().level(), 2);
    assert_eq!(resolve_element(dp.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:inner")));
    assert!(matches!(dp.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eq!(dp.resolver().level(), 2);
    assert_eq!(resolve_element(dp.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:inner")));
}

fn assert_invalid_xml_prefix_bind_unwinds_and_fuses(proj: &mut MceProjector<'_>, expected_level: u16, expected_p: Option<&[u8]>) {
    let err = match proj.next_event() {
        Err(err) => err,
        Ok(_) => panic!("expected InvalidXmlPrefixBind error"),
    };
    assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidXmlPrefixBind(_))), "unexpected error: {err}");
    assert!(proj.budget_exceeded().is_none());
    let check_state = |p: &MceProjector<'_>| {
        assert_eq!(p.resolver().level(), expected_level);
        match expected_p {
            Some(uri) => assert_eq!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(uri))),
            None => assert!(matches!(resolve_element(p.resolver(), QName(b"p:x")).0, ResolveResult::Unknown(_))),
        }
    };
    check_state(proj);
    for _ in 0..3 {
        assert!(matches!(proj.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));
        check_state(proj);
    }
}

fn assert_from_reader_rejects_open_ancestor(reader: XmlReader<'_>, max_depth: usize, label: &str) {
    let err = match MceProjector::from_reader(reader, 64, max_depth) {
        Err(err) => err,
        Ok(_) => panic!("{label}: adopting XmlReader inside an open element must fail closed"),
    };
    assert!(
        matches!(err, XmlError::Io(ref io) if io.kind() == std::io::ErrorKind::InvalidInput),
        "{label}: expected InvalidInput adoption error, got {err}"
    );
}

#[test]
fn projector_from_reader_pending_pop_err_does_not_leak_partial_binding() {
    // Pending pop from a closed top-level Event::Empty before MceProjector::from_reader:
    // resolver_level() flushes from 1 to 0 (empty MCE scope), adoption succeeds, and the
    // failed element's partial xmlns:p="urn:leak" binding unwinds cleanly to level 0.
    let xml_after_empty = r#"<empty xmlns:p="urn:empty"/><bad xmlns:p="urn:leak" xmlns:xml="urn:wrong"/>"#;
    let mut reader = XmlReader::new(xml_after_empty);
    assert!(matches!(reader.read_event().expect("empty"), Event::Empty(_)));
    assert_eq!(reader.resolver_level(), 1);
    let mut proj = MceProjector::from_reader(reader, 64, 64).expect("depth-0 adoption after empty pending pop");
    assert_invalid_xml_prefix_bind_unwinds_and_fuses(&mut proj, 0, None);

    // Pending pop from a closed top-level Event::End before MceProjector::from_reader: same guarantee.
    let xml_after_end = r#"<child xmlns:p="urn:child"></child><bad xmlns:p="urn:leak" xmlns:xml="urn:wrong"/>"#;
    let mut reader_end = XmlReader::new(xml_after_end);
    assert!(matches!(reader_end.read_event().expect("child start"), Event::Start(_)));
    assert!(matches!(reader_end.read_event().expect("child end"), Event::End(_)));
    assert_eq!(reader_end.resolver_level(), 1);
    let mut proj_end = MceProjector::from_reader(reader_end, 64, 64).expect("depth-0 adoption after end pending pop");
    assert_invalid_xml_prefix_bind_unwinds_and_fuses(&mut proj_end, 0, None);

    // Pending pop from Event::Empty / Event::End while an outer <root> remains open leaves
    // resolver_level() == 1 after flushing, so from_reader fails closed.
    let nested_empty = r#"<root xmlns:p="urn:outer"><empty xmlns:p="urn:empty"/><bad/></root>"#;
    let mut reader_nested = XmlReader::new(nested_empty);
    assert!(matches!(reader_nested.read_event().expect("root"), Event::Start(_)));
    assert!(matches!(reader_nested.read_event().expect("empty"), Event::Empty(_)));
    assert_eq!(reader_nested.resolver_level(), 2);
    assert_from_reader_rejects_open_ancestor(reader_nested, 64, "nested pending pop from empty");

    let mut reader_root = XmlReader::new(r#"<root xmlns:p="urn:outer"></root>"#);
    assert!(matches!(reader_root.read_event().expect("root"), Event::Start(_)));
    assert_from_reader_rejects_open_ancestor(reader_root, 64, "open root before end");
}

fn assert_depth0_adopted_depth_budget(xml: &str, max_depth: usize) {
    let prolog_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>{xml}"#);
    let mut full = MceProjector::with_limits(&prolog_xml, 64, max_depth);
    assert!(matches!(full.next_event().expect("full decl"), ProjectedEvent::Event(Event::Decl(_))));
    assert!(matches!(full.next_event().expect("full root"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(full.next_event().expect("full depth budget"), ProjectedEvent::BudgetExceeded(BudgetLimit::Depth)));

    let mut reader = XmlReader::new(&prolog_xml);
    assert!(matches!(reader.read_event().expect("reader decl"), Event::Decl(_)));
    let mut adopted = MceProjector::from_reader(reader, 64, max_depth).expect("depth-0 adoption after XML decl");
    assert_eq!(adopted.depth(), 0);
    assert!(matches!(adopted.next_event().expect("adopted root"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(adopted.next_event().expect("adopted depth budget"), ProjectedEvent::BudgetExceeded(BudgetLimit::Depth)));
    assert!(adopted.budget_exceeded() == Some(BudgetLimit::Depth));
}

#[test]
fn projector_from_reader_depth_budget_counts_pre_adoption_ancestors() {
    // Adopting inside an open ancestor (<root> or <w:body>) fails closed so pre-adoption
    // ancestors can never bypass depth limits or drop ancestor MCE scope.
    let mut open_root = XmlReader::new("<root><child></child></root>");
    assert!(matches!(open_root.read_event().expect("root"), Event::Start(_)));
    assert_from_reader_rejects_open_ancestor(open_root, 1, "open root with max_depth=1");

    // Adopting at depth 0 after XML declaration matches full-text depth enforcement.
    assert_depth0_adopted_depth_budget("<root><child></child></root>", 1);

    // Pending pop from an already-closed top-level <empty/> before from_reader must not
    // inflate depth; opening and closing <root><child></child></root> respects max_depth = 2.
    let mut reader_empty = XmlReader::new("<empty/><root><child></child></root>");
    assert!(matches!(reader_empty.read_event().expect("empty"), Event::Empty(_)));
    let mut proj_empty = MceProjector::from_reader(reader_empty, 64, 2).expect("depth-0 adoption after empty");
    assert_eq!(proj_empty.depth(), 0);
    assert!(matches!(proj_empty.next_event().expect("root start"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(proj_empty.next_event().expect("child start"), ProjectedEvent::Event(Event::Start(_))));
    assert_eq!(proj_empty.depth(), 2);
    assert!(matches!(proj_empty.next_event().expect("child end"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj_empty.next_event().expect("root end"), ProjectedEvent::Event(Event::End(_))));
    assert_eq!(proj_empty.depth(), 0);
    assert!(matches!(proj_empty.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));

    // Fallback lookahead depth bound matches full-text projection after depth-0 prolog adoption.
    let fb_xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><inner></inner></mc:Fallback></mc:AlternateContent></w:body>"#
    );
    assert_depth0_adopted_depth_budget(&fb_xml, 3);
    let mut open_body = XmlReader::new(&fb_xml);
    assert!(matches!(open_body.read_event().expect("body"), Event::Start(_)));
    assert_from_reader_rejects_open_ancestor(open_body, 3, "open w:body before fallback");
}

#[test]
fn projector_eof_with_unclosed_elements_returns_read_error() {
    // Plain unclosed root element: <root><child/> must return Err at EOF, never clean Event::Eof.
    let mut p = MceProjector::new("<root><child/>");
    assert!(matches!(p.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p.next_event().expect("child"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(p.next_event().is_err(), "EOF with open <root> must return a read error");
    assert!(p.budget_exceeded().is_none());
    assert!(matches!(p.next_event().expect("fused eof after err"), ProjectedEvent::Event(Event::Eof)));

    // Unclosed element inside a skipped Choice branch still returns a read error at EOF.
    let skipped_unclosed =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><w:unclosed>"#);
    assert!(project(&skipped_unclosed).is_err(), "EOF inside unclosed skipped branch must return Err");

    // Adopting a reader positioned inside an unclosed <root> fails closed at construction time.
    let mut reader = XmlReader::new("<root><child/>");
    assert!(matches!(reader.read_event().expect("root"), Event::Start(_)));
    assert_from_reader_rejects_open_ancestor(reader, 64, "unclosed pre-adoption root");

    // EOF during a Fallback probe preserves Unresolved(FallbackOrder) first, then returns a read
    // error when replayed EOF is reached with elements still open.
    let unclosed_fb = format!(
        r#"<w:sectPr xmlns:w="{NS_W}" xmlns:r="{NS_R}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback><w:headerReference r:id="rId1"/></mc:Fallback>"#
    );
    let mut fb_proj = MceProjector::new(&unclosed_fb);
    assert!(matches!(fb_proj.next_event().expect("sectPr"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(fb_proj.next_event().expect("fallback order"), ProjectedEvent::Unresolved(UnresolvedReason::FallbackOrder)));
    assert!(fb_proj.saw_unresolved());
    assert!(fb_proj.next_event().is_err(), "replayed EOF with unclosed AlternateContent/sectPr must return Err");
    assert!(matches!(fb_proj.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));
}

fn assert_latched_eof(proj: &mut MceProjector<'_>, expected_raw_events: usize) {
    for _ in 0..4 {
        assert!(matches!(proj.next_event().expect("latched eof"), ProjectedEvent::Event(Event::Eof)));
        assert_eq!(proj.raw_events(), expected_raw_events);
        assert!(proj.budget_exceeded().is_none());
    }
}

#[test]
fn projector_eof_is_latched_without_charging_extra_events() {
    // Tight budget: <root/> + Eof uses exactly 2 raw events. Calls after Eof must keep returning
    // Eof without surfacing BudgetExceeded(Events) or incrementing raw_events.
    let mut tight = MceProjector::with_limits("<root/>", 2, 64);
    assert!(matches!(tight.next_event().expect("root"), ProjectedEvent::Event(Event::Empty(_))));
    assert_eq!(tight.raw_events(), 1);
    assert!(matches!(tight.next_event().expect("first eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eq!(tight.raw_events(), 2);
    assert_latched_eof(&mut tight, 2);

    // Generous budget: repeated calls after Eof must not increment raw_events.
    let mut generous = MceProjector::with_limits("<root/>", 64, 64);
    assert!(matches!(generous.next_event().expect("root"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(matches!(generous.next_event().expect("first eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eq!(generous.raw_events(), 2);
    assert_latched_eof(&mut generous, 2);

    // Replayed EOF from Fallback lookahead (exact max_events = 3: <mc:AlternateContent>,
    // <mc:Fallback/>, buffered Eof) charges EOF once and latches completion afterward.
    let unclosed_fb = format!(r#"<mc:AlternateContent xmlns:mc="{NS_MC}"><mc:Fallback/>"#);
    let mut replayed = MceProjector::with_limits(&unclosed_fb, 3, 64);
    assert!(matches!(replayed.next_event().expect("fallback order"), ProjectedEvent::Unresolved(UnresolvedReason::FallbackOrder)));
    assert_eq!(replayed.raw_events(), 3);
    assert!(replayed.next_event().is_err(), "replayed EOF with unclosed AlternateContent must return Err");
    assert_eq!(replayed.raw_events(), 3);
    assert_latched_eof(&mut replayed, 3);
}

#[test]
fn projector_skipped_descendants_reject_malformed_and_duplicate_attributes() {
    // Baseline: selected Choice rejects duplicate attributes with InvalidAttr.
    let selected_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="w"><x a="1" a="2"/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let mut p_sel = MceProjector::new(&selected_dup);
    assert!(matches!(p_sel.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p_sel.next_event(), Err(XmlError::InvalidAttr(_))), "selected Choice must reject duplicate attributes");

    // Rejected Choice with duplicate attribute on Empty descendant (and local xmlns that must not leak).
    let rejected_empty_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:leak" a="1" a="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_rej = MceProjector::new(&rejected_empty_dup);
    assert!(matches!(p_rej.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p_rej.next_event(), Err(XmlError::InvalidAttr(_))), "rejected Choice must reject duplicate attributes");
    assert_eq!(resolve_element(p_rej.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(matches!(p_rej.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // Rejected Choice with malformed attribute on Start descendant, skipped Fallback after
    // selected Choice, and stripped mc:Ignorable descendant must all return Err(InvalidAttr).
    let rejected_start_bad = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a="1" b><y/></x></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let skipped_fb_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="w"><w:ok/></mc:Choice><mc:Fallback><x a="1" a="2"/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let stripped_ign_dup =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz" mc:Ignorable="zz"><zz:wrap><x a="1" a="2"/></zz:wrap></w:p>"#);
    for (label, xml) in [("rejected start", rejected_start_bad), ("skipped fallback", skipped_fb_dup), ("stripped ignorable", stripped_ign_dup)] {
        let mut p = MceProjector::new(&xml);
        let mut saw_invalid_attr = false;
        loop {
            match p.next_event() {
                Err(XmlError::InvalidAttr(_)) => {
                    saw_invalid_attr = true;
                    break;
                }
                Err(other) => panic!("{label}: expected InvalidAttr, got {other}"),
                Ok(ProjectedEvent::Event(Event::Eof)) => break,
                Ok(_) => {}
            }
        }
        assert!(saw_invalid_attr, "{label} must reject malformed/duplicate attributes");
    }
}

#[test]
fn projector_skipped_branches_do_not_charge_scope_budget() {
    let oversized_pc: String = (0..4_100).map(|i| format!("zz:e{i}")).collect::<Vec<_>>().join(" ");

    // 1) Skipped mc:Fallback after selected mc:Choice with >4,096 ProcessContent tokens must NOT
    //    abort with BudgetExceeded(Scope); selected Choice and following sibling project cleanly.
    let skipped_fb = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><mc:AlternateContent><mc:Choice Requires="w"><w:fromChoice/></mc:Choice><mc:Fallback mc:ProcessContent="{oversized_pc}"><w:dropped/></mc:Fallback></mc:AlternateContent><w:after/></w:body>"#
    );
    let mut p_fb = MceProjector::new(&skipped_fb);
    let steps_fb = project_with_ref(&mut p_fb).expect("skipped fallback with oversized scope");
    assert!(p_fb.budget_exceeded().is_none());
    assert!(!p_fb.saw_unresolved());
    assert_eq!(
        steps_fb,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "fromChoice".to_string()),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // 2) Unsupported (skipped) mc:Choice with >4,096 ProcessContent tokens must NOT abort;
    //    final mc:Fallback and following sibling project cleanly.
    let skipped_choice = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:zz="urn:example:zz"><mc:AlternateContent><mc:Choice Requires="mac" mc:ProcessContent="{oversized_pc}"><w:dropped/></mc:Choice><mc:Fallback><w:fromFallback/></mc:Fallback></mc:AlternateContent><w:after/></w:body>"#
    );
    let mut p_ch = MceProjector::new(&skipped_choice);
    let steps_ch = project_with_ref(&mut p_ch).expect("skipped choice with oversized scope");
    assert!(p_ch.budget_exceeded().is_none());
    assert!(!p_ch.saw_unresolved());
    assert_eq!(
        steps_ch,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "fromFallback".to_string()),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // 3) Selected branch still installs its mc:Ignorable / mc:ProcessContent scope cleanly.
    let selected_scope = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><mc:AlternateContent><mc:Choice Requires="w" mc:Ignorable="zz" mc:ProcessContent="zz:wrap"><zz:wrap><w:kept/></zz:wrap><zz:gone/></mc:Choice></mc:AlternateContent><zz:afterScope/></w:body>"#
    );
    assert_eq!(
        project(&selected_scope).expect("selected branch scope"),
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Empty(NS_W.to_string(), "kept".to_string()),
            Step::Empty("urn:example:zz".to_string(), "afterScope".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );

    // 4) Selected mc:Fallback with >4,096 ProcessContent tokens still enforces BudgetExceeded(Scope).
    let selected_fb_oversized = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:zz="urn:example:zz"><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback mc:ProcessContent="{oversized_pc}"><w:inner/></mc:Fallback></mc:AlternateContent></w:body>"#
    );
    let mut p_sel_fb = MceProjector::new(&selected_fb_oversized);
    let steps_sel_fb = project_with_ref(&mut p_sel_fb).expect("selected oversized fallback");
    assert!(p_sel_fb.budget_exceeded() == Some(BudgetLimit::Scope));
    assert_eq!(steps_sel_fb, vec![Step::Start(NS_W.to_string(), "body".to_string()), Step::Budget("Scope")]);

    // 5) Skipped branch with duplicate attributes still returns a read error.
    let skipped_fb_dup_attr = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="w"><w:ok/></mc:Choice><mc:Fallback a="1" a="2"><w:drop/></mc:Fallback></mc:AlternateContent></w:body>"#
    );
    let mut p_dup = MceProjector::new(&skipped_fb_dup_attr);
    assert!(matches!(p_dup.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p_dup.next_event().expect("ok"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(matches!(p_dup.next_event(), Err(XmlError::InvalidAttr(_))), "skipped Fallback tag must still reject duplicate attributes");

    // 6) Withheld/ambiguous leading mc:Fallback with >4,096 ProcessContent tokens yields
    //    Unresolved(FallbackOrder) and continues to <w:after/> rather than BudgetExceeded(Scope).
    let ambig_fb_oversized = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="urn:example:zz"><mc:AlternateContent><mc:Fallback mc:ProcessContent="{oversized_pc}"><w:drop/></mc:Fallback><mc:Choice Requires="w"><w:drop2/></mc:Choice></mc:AlternateContent><w:after/></w:body>"#
    );
    let mut p_ambig = MceProjector::new(&ambig_fb_oversized);
    let steps_ambig = project_with_ref(&mut p_ambig).expect("ambiguous fallback with oversized scope");
    assert!(p_ambig.budget_exceeded().is_none());
    assert!(p_ambig.saw_unresolved());
    assert_eq!(
        steps_ambig,
        vec![
            Step::Start(NS_W.to_string(), "body".to_string()),
            Step::Unresolved("FallbackOrder"),
            Step::Empty(NS_W.to_string(), "after".to_string()),
            Step::End(NS_W.to_string(), "body".to_string()),
        ]
    );
}

fn assert_retention_checkpoint(
    proj: &MceProjector<'_>,
    expected_entries: usize,
    expected_local_bytes: usize,
    expected_uri_bytes: usize,
    label: &str,
) {
    let r = proj.retention_stats();
    assert_eq!(r.live_pc_local_entries, expected_entries, "{label}: local entry count");
    assert_eq!(r.live_pc_local_payload_bytes, expected_local_bytes, "{label}: local payload bytes");
    assert_eq!(r.table.live_uri_payload_bytes, expected_uri_bytes, "{label}: table URI bytes");
    assert!(proj.verify_scope_invariants().is_ok(), "{label}: scope invariants");
}

fn assert_eof_retention_clean(proj: &MceProjector<'_>) {
    let r_eof = proj.retention_stats();
    assert_eq!(r_eof.total_live_payload_bytes(), 0, "closing root scope must release all interned URI, prefix, and rule payloads");
    assert_eq!(r_eof.table.live_uri_slot_count, 0);
    assert_eq!(r_eof.table.live_prefix_slot_count, 0);
    assert_eq!(r_eof.table.uri_payload_alloc.alloc_bytes, r_eof.table.uri_payload_alloc.drop_bytes);
    assert_eq!(r_eof.table.prefix_payload_alloc.alloc_bytes, r_eof.table.prefix_payload_alloc.drop_bytes);
    assert_eq!(r_eof.pc_local_payload_alloc.alloc_bytes, r_eof.pc_local_payload_alloc.drop_bytes);
    assert_eq!(proj.retained_uri_bytes(), 0, "closing root scope must release all interned URI slots");
    assert!(proj.verify_scope_invariants().is_ok());
}

#[test]
fn projector_process_content_interns_namespace_uris_and_matches_aliases_by_uri_bytes() {
    // One 16 KiB namespace URI referenced by 512 mc:ProcessContent rules plus a namespace alias
    // must retain only a single copy of the URI (never 513 copies), still match aliased elements
    // by URI bytes, and release interned URIs on scope exit.
    let pad = "u".repeat(16 * 1024);
    let big_uri = format!("urn:example:big:{pad}");
    let second_uri = "urn:example:second";
    let mut rules: Vec<String> = (0..512).map(|i| format!("zz:e{i}")).collect();
    rules.push("yy:viaAlias".to_string());
    let pc_attr = rules.join(" ");

    let xml = format!(
        r#"<w:body xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:zz="{big_uri}" xmlns:yy="{big_uri}" xmlns:q="{second_uri}"><w:p mc:Ignorable="zz q" mc:ProcessContent="{pc_attr}"><yy:e0><w:unwrappedByUriBytes/></yy:e0><zz:viaAlias><w:unwrappedReverseAlias/></zz:viaAlias><w:inner mc:ProcessContent="zz:extra q:item"><q:item><w:fromSecond/></q:item></w:inner></w:p><w:after/></w:body>"#
    );

    let assert_empty_local = |proj: &mut MceProjector<'_>, expected: &[u8]| match proj.next_event().expect("expected empty element") {
        ProjectedEvent::Event(Event::Empty(e)) => assert_eq!(resolve_element(proj.resolver(), e.name()).1.as_ref(), expected),
        _ => panic!("expected empty element {}", String::from_utf8_lossy(expected)),
    };

    let expected_513_local_bytes: usize = (0..512).map(|i| format!("e{i}").len()).sum::<usize>() + "viaAlias".len();
    let expected_inner_local_bytes = expected_513_local_bytes + "extra".len() + "item".len();
    let body_uri_bytes = NS_W.len() + NS_MC.len() + big_uri.len() + second_uri.len();
    let body_prefix_bytes = b"w".len() + b"mc".len() + b"zz".len() + b"yy".len() + b"q".len();

    let mut proj = MceProjector::new(&xml);
    assert!(matches!(proj.next_event().expect("body"), ProjectedEvent::Event(Event::Start(_))));
    assert_retention_checkpoint(&proj, 0, 0, body_uri_bytes, "body");
    let r_body = proj.retention_stats();
    assert_eq!(r_body.table.live_uri_slot_count, 4);
    assert_eq!(r_body.table.live_prefix_payload_bytes, body_prefix_bytes);
    assert_eq!(proj.retained_uri_bytes(), body_uri_bytes);

    assert!(matches!(proj.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert_retention_checkpoint(&proj, 513, expected_513_local_bytes, body_uri_bytes, "513-rule child");
    let r_p = proj.retention_stats();
    assert_eq!(r_p.pc_local_payload_alloc.alloc_count, 513);
    assert_eq!(r_p.pc_local_payload_alloc.alloc_bytes, expected_513_local_bytes);
    assert_eq!(r_p.table.uri_payload_alloc.alloc_count, 4);
    assert!(r_p.total_pc_metadata_capacity_bytes() > 0);
    assert!(r_p.total_metadata_capacity_bytes() >= r_p.total_pc_metadata_capacity_bytes());

    assert_empty_local(&mut proj, b"unwrappedByUriBytes");
    assert_empty_local(&mut proj, b"unwrappedReverseAlias");

    assert!(matches!(proj.next_event().expect("inner"), ProjectedEvent::Event(Event::Start(_))));
    assert_retention_checkpoint(&proj, 515, expected_inner_local_bytes, body_uri_bytes, "nested child");
    assert_empty_local(&mut proj, b"fromSecond");

    assert!(matches!(proj.next_event().expect("end inner"), ProjectedEvent::Event(Event::End(_))));
    assert_retention_checkpoint(&proj, 513, expected_513_local_bytes, body_uri_bytes, "after inner");
    assert_eq!(proj.retention_stats().pc_local_payload_alloc.drop_count, 2);

    assert!(matches!(proj.next_event().expect("end p"), ProjectedEvent::Event(Event::End(_))));
    assert_retention_checkpoint(&proj, 0, 0, body_uri_bytes, "after p");
    assert_eq!(proj.retention_stats().pc_local_payload_alloc.drop_count, 515);
    assert_eq!(proj.retention_stats().pc_local_payload_alloc.drop_bytes, expected_inner_local_bytes);

    assert_empty_local(&mut proj, b"after");
    assert!(matches!(proj.next_event().expect("end body"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eof_retention_clean(&proj);
}

#[test]
fn projector_rejects_missing_whitespace_between_attributes() {
    // Rejected Choice containing adjacent attributes with no separating whitespace must error
    // instead of yielding the later Fallback and clean EOF, without leaking local xmlns bindings.
    let rejected_choice = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:leak" a="1"b="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_rej = MceProjector::new(&rejected_choice);
    assert!(matches!(p_rej.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(p_rej.next_event().is_err(), "malformed skipped tag <x a=\"1\"b=\"2\"/> must error projection");
    assert!(p_rej.budget_exceeded().is_none());
    assert_eq!(resolve_element(p_rej.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(matches!(p_rej.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // Single quotes and empty attribute values in skipped tags must all error. (Projected
    // tags with adjacent attributes keep base behaviour; see
    // `projector_projected_attribute_behaviour_matches_base`.)
    let single_quoted = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a='1'b='2'/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let empty_val_adjacent = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a=""b="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [("single quoted skipped", single_quoted), ("empty value skipped", empty_val_adjacent)] {
        assert!(project(&xml).is_err(), "{label} must reject missing whitespace between attributes");
    }

    // Controls: XML 1.0 whitespace (SP, HTAB, LF, CR), empty values, and tight closing tags stay valid.
    let control = format!(
        "<w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x a=\"1\" b='2'\tc=\"\"\nd=\"4\"\re=\"5\"/><y a=\"1\" ></y></mc:Choice><mc:Fallback><w:ok a=\"1\" b=\"2\"/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    assert_eq!(
        project(&control).expect("whitespace-separated attributes control"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_rejects_duplicate_attributes_by_expanded_name() {
    // (i) Skipped tag inside a rejected Choice binding p and q to the same URI with both p:id and
    // q:id must error with InvalidAttr(Duplicated) instead of projecting Fallback + clean EOF,
    // without leaking local xmlns bindings.
    let skipped_same_uri = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:outer="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:outer="urn:leak" xmlns:p="urn:a" xmlns:q="urn:a" p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_skip = MceProjector::new(&skipped_same_uri);
    assert!(matches!(p_skip.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(
        matches!(p_skip.next_event(), Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _)))),
        "skipped tag with p:id and q:id bound to same URI must reject expanded-name duplicate"
    );
    assert!(p_skip.budget_exceeded().is_none());
    assert_eq!(resolve_element(p_skip.resolver(), QName(b"outer:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(matches!(p_skip.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // Additional same-URI duplicate shapes in skipped tags: 3+ prefixed attrs (HashMap
    // path), trailing xmlns declarations after the attrs, and inherited + local alias
    // binding. (A projected tag with the same shape keeps base behaviour; see
    // `projector_projected_attribute_behaviour_matches_base`.)
    let skipped_third_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:a" xmlns:q="urn:a" p:other="0" p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let trailing_xmlns = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2" xmlns:p="urn:a" xmlns:q="urn:a"/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let inherited_alias = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:a"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:q="urn:a" p:id="1" q:id="2"/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [("skipped 3+ attrs", skipped_third_dup), ("trailing xmlns", trailing_xmlns), ("inherited alias", inherited_alias)] {
        let mut p = MceProjector::new(&xml);
        let mut saw_dup = false;
        loop {
            match p.next_event() {
                Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _))) => {
                    saw_dup = true;
                    break;
                }
                Err(other) => panic!("{label}: expected InvalidAttr(Duplicated), got {other}"),
                Ok(ProjectedEvent::Event(Event::Eof)) => break,
                Ok(_) => {}
            }
        }
        assert!(saw_dup, "{label} must reject duplicate ordinary attributes by expanded name");
    }

    // (ii) Control: equal local names under DIFFERENT URIs, unprefixed + prefixed under matching
    // default namespace, and same-URI aliases with distinct local names all remain legal.
    let control = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:a" xmlns:q="urn:b" p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok xmlns="urn:a" xmlns:p="urn:a" xmlns:q="urn:b" xmlns:r="urn:a" id="0" p:id="1" q:id="2" r:other="3"/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&control).expect("distinct-URI and non-duplicate controls"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_projected_attribute_behaviour_matches_base() {
    // The whitespace-separation and expanded-name checks apply to skipped subtrees only.
    // Projected elements keep base behaviour: adjacent attributes and expanded-name
    // duplicates on a projected tag are emitted, not rejected. These shapes are also
    // verified against the pre-round-3 base (27222f5e9), where they project identically.
    let projected_adjacent = format!(r#"<w:p xmlns:w="{NS_W}" a="1"b="2"/>"#);
    let projected_same_uri = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:p="urn:a" xmlns:q="urn:a" p:id="1" q:id="2"/>"#);
    for (label, xml) in [("projected adjacent attributes", projected_adjacent), ("projected expanded-name duplicate", projected_same_uri)] {
        assert_eq!(
            project(&xml).unwrap_or_else(|err| panic!("{label} must project as at base: {err}")),
            vec![Step::Empty(NS_W.to_string(), "p".to_string())],
            "{label} must emit the projected element"
        );
    }

    // Error precedence on projected elements is base order too: `push_scope_attrs`
    // charges the scope budget while iterating attributes in document order, so a
    // `mc:ProcessContent` budget exhaustion surfaces before a later duplicate attribute
    // is even examined (the round-3 hoisted check reported the duplicate instead).
    let mut rules = String::new();
    for i in 1..=4_100 {
        if i > 1 {
            rules.push(' ');
        }
        rules.push_str("p:e");
        rules.push_str(&i.to_string());
    }
    let budget_first = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:rules" mc:ProcessContent="{rules}" a="1" a="2"/>"#);
    assert_eq!(
        project(&budget_first).expect("scope budget precedence"),
        vec![Step::Budget("Scope")],
        "projected ProcessContent budget exhaustion must precede duplicate-attribute errors"
    );
}

#[test]
fn projector_entity_obscured_namespace_binding_in_skipped_tag_is_unresolved() {
    // The internal entity `ns` makes `xmlns:q="&ns;"` mean `urn:a` after attribute-value
    // normalisation, aliasing prefix `p` — but the reader cannot expand a general entity
    // in a namespace declaration, so the skipped tag's expanded-name uniqueness cannot be
    // established. The tag must be withheld as Unresolved instead of passing clean and
    // projecting the Fallback as if no duplicate existed. (Pre-fix, this projected
    // Start/Empty/End with no Unresolved step.)
    let xml = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x xmlns:p=\"urn:a\" xmlns:q=\"&ns;\" p:id=\"1\" q:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    assert_eq!(
        project(&xml).expect("entity-obscured skipped tag"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Unresolved("NamespaceBinding"),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    // Control: the same tag with `q` bound to a genuinely different URI resolves
    // cleanly — no Unresolved step, and the Fallback projects as usual.
    let control = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:a" xmlns:q="urn:b" p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&control).expect("distinct-URI control"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_applies_strict_attribute_checks_to_skipped_opening_tags() {
    // 1. Skipped Choice opening tag (Start) with missing whitespace between attributes must
    // error instead of projecting Fallback cleanly, without leaking local xmlns bindings.
    let skipped_choice_ws = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:u="urn:unsupported" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="u" xmlns:p="urn:leak" a="1"b="2"><x/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_choice = MceProjector::new(&skipped_choice_ws);
    assert!(matches!(p_choice.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(p_choice.next_event().is_err(), "skipped <mc:Choice Requires=\"u\" a=\"1\"b=\"2\"> must error projection");
    assert!(p_choice.budget_exceeded().is_none());
    assert_eq!(resolve_element(p_choice.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(matches!(p_choice.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // 2. Skipped empty Fallback after a selected Choice with alias-duplicate attributes must
    // error with InvalidAttr(Duplicated) instead of passing cleanly.
    let skipped_empty_fb_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:a" xmlns:q="urn:a"><mc:AlternateContent><mc:Choice Requires="w"><w:ok/></mc:Choice><mc:Fallback p:id="1" q:id="2"/></mc:AlternateContent></w:p>"#
    );
    let mut p_fb = MceProjector::new(&skipped_empty_fb_dup);
    assert!(matches!(p_fb.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(p_fb.next_event().expect("ok"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(
        matches!(p_fb.next_event(), Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _)))),
        "skipped empty <mc:Fallback p:id=\"1\" q:id=\"2\"/> must reject expanded-name duplicate"
    );
    assert!(matches!(p_fb.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // 3. Ignorable skip root (both Empty and Start, no AlternateContent or entities involved)
    // must reject missing-whitespace and alias-duplicate attributes.
    let ignorable_empty_ws =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:q="urn:unsupported" mc:Ignorable="q"><q:x a="1"b="2"/></w:p>"#);
    assert!(project(&ignorable_empty_ws).is_err(), "ignorable empty skip root <q:x a=\"1\"b=\"2\"/> must error");

    let ignorable_start_ws =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:q="urn:unsupported" mc:Ignorable="q"><q:x a="1"b="2"></q:x></w:p>"#);
    assert!(project(&ignorable_start_ws).is_err(), "ignorable start skip root <q:x a=\"1\"b=\"2\"> must error");

    let ignorable_empty_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:q="urn:unsupported" xmlns:p="urn:a" xmlns:r="urn:a" mc:Ignorable="q"><q:x p:id="1" r:id="2"/></w:p>"#
    );
    let mut p_ign = MceProjector::new(&ignorable_empty_dup);
    assert!(matches!(p_ign.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(
        matches!(p_ign.next_event(), Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _)))),
        "ignorable skip root with alias-duplicate attributes must reject expanded-name duplicate"
    );

    // 4. Withheld opening tags (Unresolved outcome, Start and Empty) also run the strict check
    // so definitive XML errors take precedence over Unresolved.
    let withheld_choice_ws =
        format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice a="1"b="2"/></mc:AlternateContent></w:p>"#);
    assert!(project(&withheld_choice_ws).is_err(), "withheld <mc:Choice a=\"1\"b=\"2\"/> must error");

    let withheld_fallback_ws = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback a="1"b="2"/><mc:Choice Requires="w"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    assert!(project(&withheld_fallback_ws).is_err(), "withheld <mc:Fallback a=\"1\"b=\"2\"/> must error");

    // 5. Controls: selected branch wrappers keep iterator-only (quick-xml) base behaviour.
    let selected_choice_ws = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:a" xmlns:q="urn:a"><mc:AlternateContent><mc:Choice Requires="w" a="1"b="2" p:id="1" q:id="2"><w:ok/></mc:Choice><mc:Fallback><w:no/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let selected_fallback_ws = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:u="urn:unsupported" xmlns:p="urn:a" xmlns:q="urn:a"><mc:AlternateContent><mc:Choice Requires="u"><w:no/></mc:Choice><mc:Fallback a="1"b="2" p:id="1" q:id="2"><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [("selected Choice wrapper", selected_choice_ws), ("selected Fallback wrapper", selected_fallback_ws)] {
        assert_eq!(
            project(&xml).unwrap_or_else(|err| panic!("{label} must keep iterator-only base behaviour: {err}")),
            vec![
                Step::Start(NS_W.to_string(), "p".to_string()),
                Step::Empty(NS_W.to_string(), "ok".to_string()),
                Step::End(NS_W.to_string(), "p".to_string()),
            ]
        );
    }
}

fn assert_doctype_unresolved_namespace_binding(xml: &str, expected_raw_events: Option<usize>, msg: &str) {
    let mut projector = MceProjector::new(xml);
    assert!(matches!(projector.next_event().expect("doctype"), ProjectedEvent::Event(Event::DocType(_))));
    assert!(matches!(projector.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(projector.next_event().expect("unresolved"), ProjectedEvent::Unresolved(UnresolvedReason::NamespaceBinding)), "{msg}");
    if let Some(expected) = expected_raw_events {
        assert_eq!(projector.raw_events(), expected, "Unresolved must trigger on <x p:id q:id/>, not on <mc:Choice>");
    }
    assert!(projector.saw_unresolved());
    assert!(matches!(projector.next_event().expect("ok"), ProjectedEvent::Event(Event::Empty(_))));
    assert!(matches!(projector.next_event().expect("end p"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(projector.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
}

fn assert_projects_single_unresolved_namespace_binding(label: &str, xml: &str) {
    assert_eq!(
        project(xml).unwrap_or_else(|err| panic!("{label}: unexpected error {err}")),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Unresolved("NamespaceBinding"),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ],
        "{label} must emit exactly one Unresolved(NamespaceBinding)"
    );
}

#[test]
fn projector_inherited_obscured_namespace_binding_in_skipped_tag_is_unresolved() {
    // 1. Entity-obscured prefix inherited from the document element: `<x p:id="1" q:id="2"/>`
    // inside an unsupported Choice cannot establish expanded-name uniqueness and must emit
    // Unresolved(NamespaceBinding) with saw_unresolved() == true.
    let inherited_doc_entity = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x p:id=\"1\" q:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    assert_doctype_unresolved_namespace_binding(
        &inherited_doc_entity,
        None,
        "inherited entity-obscured prefix must yield Unresolved(NamespaceBinding)",
    );

    // 2. Entity-obscured prefix declared on the skipped Choice wrapper: `<mc:Choice>` itself
    // has no colliding prefixed attributes, while its child `<x p:id="1" q:id="2"/>` inherits
    // the obscured `q` binding and reports Unresolved(NamespaceBinding) at `<x/>` (raw event 5:
    // DocType=1, w:p=2, mc:AlternateContent=3, mc:Choice=4, x=5).
    let choice_wrapper_entity = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\"><mc:AlternateContent><mc:Choice Requires=\"mac\" xmlns:q=\"&ns;\"><x p:id=\"1\" q:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    assert_doctype_unresolved_namespace_binding(
        &choice_wrapper_entity,
        Some(5),
        "Choice-wrapper entity-obscured prefix must yield Unresolved(NamespaceBinding) at <x/>",
    );
}

#[test]
fn projector_inherited_numeric_ref_namespace_binding_in_skipped_tag() {
    // 3. Inherited malformed numeric character reference (`&#x110000;` is outside Unicode) fails
    // normalization just like an unexpanded general entity and must withhold `<x p:id q:id/>`.
    let inherited_malformed_numref = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:a" xmlns:q="urn:&#x110000;"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_projects_single_unresolved_namespace_binding("inherited malformed numeric ref", &inherited_malformed_numref);

    // 4. Valid numeric character reference (`urn:&#x61;` -> `urn:a`) resolves cleanly and
    // catches the expanded-name duplicate as a definitive error.
    let valid_numref_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:a" xmlns:q="urn:&#x61;"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_num = MceProjector::new(&valid_numref_dup);
    assert!(matches!(p_num.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(
        matches!(p_num.next_event(), Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _)))),
        "valid numeric reference urn:&#x61; must resolve to urn:a and catch the duplicate"
    );
}

#[test]
fn projector_obscured_namespace_binding_additional_shapes_are_unresolved() {
    // 5. Additional shapes: obscured-before-bound order, two obscured prefixes sharing a local
    // name, obscured prefix used directly on a skipped opening tag, and shadowing + pop restore.
    let reversed_order = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x q:id=\"1\" p:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    let both_obscured = format!(
        "<!DOCTYPE w:p [<!ENTITY ns1 \"urn:a\"><!ENTITY ns2 \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:q=\"&ns1;\" xmlns:r=\"&ns2;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x q:id=\"1\" r:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    let on_skipped_open = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\" p:id=\"1\" q:id=\"2\"/><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    let shadow_then_restore = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x xmlns:q=\"urn:b\" p:id=\"1\" q:id=\"2\"/><y p:id=\"1\" q:id=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    for (label, xml) in [
        ("reversed order", reversed_order),
        ("two obscured prefixes", both_obscured),
        ("skipped opening tag", on_skipped_open),
        ("inner rebind then restore", shadow_then_restore),
    ] {
        assert_projects_single_unresolved_namespace_binding(label, &xml);
    }
}

#[test]
fn projector_definitive_duplicate_takes_precedence_over_obscured_binding() {
    // 6. Definitive duplicate takes precedence over obscured-prefix Unresolved.
    let def_dup_wins = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:r=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x q:id=\"1\" p:id=\"2\" r:id=\"3\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    let mut p_dup = MceProjector::new(&def_dup_wins);
    assert!(matches!(p_dup.next_event().expect("doctype"), ProjectedEvent::Event(Event::DocType(_))));
    assert!(matches!(p_dup.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    assert!(
        matches!(p_dup.next_event(), Err(XmlError::InvalidAttr(AttrError::Duplicated(_, _)))),
        "definitive duplicate must take precedence over obscured-prefix Unresolved"
    );
}

#[test]
fn projector_non_colliding_obscured_namespace_binding_projects_cleanly() {
    // 7. Controls: an obscured binding that does NOT prevent an expanded-name comparison
    // (unused prefix or distinct local names) projects cleanly without Unresolved.
    let unused_obscured = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\"><mc:AlternateContent><mc:Choice Requires=\"mac\" xmlns:q=\"&ns;\"><x a=\"1\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    let distinct_locals = format!(
        "<!DOCTYPE w:p [<!ENTITY ns \"urn:a\">]><w:p xmlns:w=\"{NS_W}\" xmlns:mc=\"{NS_MC}\" xmlns:mac=\"{NS_MAC11}\" xmlns:p=\"urn:a\" xmlns:q=\"&ns;\"><mc:AlternateContent><mc:Choice Requires=\"mac\"><x p:id=\"1\" q:other=\"2\"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"
    );
    for (label, xml) in [("unused obscured prefix", unused_obscured), ("distinct local names", distinct_locals)] {
        assert_eq!(
            project(&xml).unwrap_or_else(|err| panic!("{label}: unexpected error {err}")),
            vec![
                Step::Start(NS_W.to_string(), "p".to_string()),
                Step::Empty(NS_W.to_string(), "ok".to_string()),
                Step::End(NS_W.to_string(), "p".to_string()),
            ],
            "{label} must project cleanly without Unresolved"
        );
    }
}

fn assert_prolog_adoption_matches_full_and_nested_rejects(label: &str, body_xml: &str, expected: &[Step]) {
    let full_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><!-- prolog -->{body_xml}"#);
    let full = project(&full_xml).unwrap_or_else(|err| panic!("{label}: full projection failed: {err}"));
    assert_eq!(full, expected, "{label}: baseline full-document projection mismatch");

    // Depth-0 adoption after XML prolog has a provably empty MCE scope and must project
    // identically to reading the document without adoption.
    let mut prolog_reader = XmlReader::new(&full_xml);
    assert!(matches!(prolog_reader.read_event().expect("decl"), Event::Decl(_)));
    assert!(matches!(prolog_reader.read_event().expect("comment"), Event::Comment(_)));
    let adopted = MceProjector::from_reader(prolog_reader, 64, 64).unwrap_or_else(|err| panic!("{label}: depth-0 adoption failed: {err}"));
    assert_eq!(project_with(adopted).expect("adopted projection"), full, "{label}: depth-0 adoption must match full projection");

    // Nested adoption part-way through the ancestor's subtree (depth 1 and depth 2) must fail
    // closed instead of silently discarding ancestor mc:Ignorable / mc:ProcessContent scope.
    for open_count in [1usize, 2usize] {
        let mut nested_reader = XmlReader::new(body_xml);
        for _ in 0..open_count {
            assert!(matches!(nested_reader.read_event().expect("open ancestor"), Event::Start(_)));
        }
        assert_from_reader_rejects_open_ancestor(nested_reader, 64, label);
    }
}

#[test]
fn projector_from_reader_rejects_nested_adoption_under_mce_scope() {
    let expected = vec![
        Step::Start(NS_W.to_string(), "document".to_string()),
        Step::Start(NS_W.to_string(), "body".to_string()),
        Step::Empty(NS_W.to_string(), "p".to_string()),
        Step::End(NS_W.to_string(), "body".to_string()),
        Step::End(NS_W.to_string(), "document".to_string()),
    ];

    // 1. Ancestor declares mc:Ignorable="z"; nested adoption inside <w:document> / <w:body>
    //    must fail closed rather than emitting <z:ext> as non-ignorable.
    let ignorable_xml = format!(
        r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z"><w:body><z:ext><w:p/></z:ext><w:p/></w:body></w:document>"#
    );
    assert_prolog_adoption_matches_full_and_nested_rejects("ancestor mc:Ignorable", &ignorable_xml, &expected);

    // 2. Ancestor declares mc:Ignorable="z" + mc:ProcessContent="z:wrap"; nested adoption
    //    must fail closed rather than emitting <z:wrap> instead of unwrapping it.
    let process_content_xml = format!(
        r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z" mc:ProcessContent="z:wrap"><w:body><z:wrap><w:p/></z:wrap></w:body></w:document>"#
    );
    assert_prolog_adoption_matches_full_and_nested_rejects("ancestor mc:ProcessContent", &process_content_xml, &expected);

    // 3. Ancestor <mc:AlternateContent> after a closed selected <mc:Choice Requires="w"/>
    //    (pending pop leaves depth 2) must fail closed rather than selecting <mc:Fallback>.
    let alt_xml = format!(
        r#"<w:document xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="w"/><mc:Fallback><w:wrong/></mc:Fallback></mc:AlternateContent></w:document>"#
    );
    let mut alt_reader = XmlReader::new(&alt_xml);
    assert!(matches!(alt_reader.read_event().expect("doc"), Event::Start(_)));
    assert!(matches!(alt_reader.read_event().expect("alt"), Event::Start(_)));
    assert!(matches!(alt_reader.read_event().expect("choice"), Event::Empty(_)));
    assert_from_reader_rejects_open_ancestor(alt_reader, 64, "inside AlternateContent after closed Choice");

    // 4. Closed top-level element with mc:Ignorable flushes pending pop to depth 0 (empty MCE
    //    scope), so subsequent adoption projects a following element without stale strip rules.
    let closed_ign_xml = format!(
        r#"<ignored xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z"/><w:document xmlns:w="{NS_W}" xmlns:z="urn:strip"><z:item/></w:document>"#
    );
    let mut closed_reader = XmlReader::new(&closed_ign_xml);
    assert!(matches!(closed_reader.read_event().expect("closed ignored"), Event::Empty(_)));
    let adopted = MceProjector::from_reader(closed_reader, 64, 64).expect("depth-0 adoption after closed mc:Ignorable element");
    assert_eq!(
        project_with(adopted).expect("projection after closed element"),
        vec![
            Step::Start(NS_W.to_string(), "document".to_string()),
            Step::Empty("urn:strip".to_string(), "item".to_string()),
            Step::End(NS_W.to_string(), "document".to_string()),
        ]
    );
}

#[test]
fn projector_from_reader_rejects_unsynchronized_raw_advance() {
    // Astra reproducer: reading only the root start via read_raw_event() advances the cursor
    // past an ancestor declaring mc:Ignorable="z" while leaving resolver_level() at 0.
    // Full projection strips <z:ext/>; adoption MUST fail closed with InvalidInput rather
    // than emitting <z:ext/> unstripped with no unresolved notice.
    let xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z"><z:ext xmlns:z="urn:strip"/></r>"#);
    assert_eq!(
        project(&xml).expect("full projection baseline must strip z:ext"),
        vec![Step::Start(String::new(), "r".to_string()), Step::End(String::new(), "r".to_string())]
    );

    // 1. Raw start read without apply_event -> must reject with InvalidInput.
    let mut raw_reader = XmlReader::new(&xml);
    assert!(matches!(raw_reader.read_raw_event().expect("raw root start"), Event::Start(_)));
    assert_from_reader_rejects_open_ancestor(raw_reader, 64, "unapplied read_raw_event on root start");

    // 2. Raw start read followed by synthetic apply_event(&Event::Eof) -> must still reject.
    let mut synthetic_apply = XmlReader::new(&xml);
    assert!(matches!(synthetic_apply.read_raw_event().expect("raw root start"), Event::Start(_)));
    synthetic_apply.apply_event(&Event::Eof).expect("synthetic eof apply");
    assert_from_reader_rejects_open_ancestor(synthetic_apply, 64, "read_raw_event followed by synthetic apply_event(Eof)");

    // 3. Synchronized open read followed by manual pop_resolver_to(0) -> must still reject.
    let mut manual_pop = XmlReader::new(&xml);
    assert!(matches!(manual_pop.read_event().expect("root start"), Event::Start(_)));
    manual_pop.pop_resolver_to(0);
    assert_from_reader_rejects_open_ancestor(manual_pop, 64, "read_event followed by manual pop_resolver_to(0)");

    // 4. Raw prolog read -> must still reject (raw lookahead reader is ineligible for adoption).
    let prolog_xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?>{xml}"#);
    let mut raw_prolog = XmlReader::new(&prolog_xml);
    assert!(matches!(raw_prolog.read_raw_event().expect("raw decl"), Event::Decl(_)));
    assert_from_reader_rejects_open_ancestor(raw_prolog, 64, "read_raw_event on prolog decl");

    // 5. Failed read_event (invalid xmlns:xml) -> must clear synchronized flag directly (not rely
    //    only on positive resolver depth) and reject adoption.
    let bad_xml = r#"<r xmlns:xml="urn:wrong"><z/></r>"#;
    let mut failed_reader = XmlReader::new(bad_xml);
    assert!(failed_reader.read_event().is_err());
    assert!(!failed_reader.is_synchronized(), "binding error in read_event must clear synchronized flag");
    assert_from_reader_rejects_open_ancestor(failed_reader, 64, "reader after failed read_event");

    // 6. Depth-zero cursor error (`</r>`) -> isolates failed-read rejection from the depth guard.
    let mut cursor_err = XmlReader::new("</r>");
    assert!(cursor_err.read_event().is_err());
    assert_eq!(cursor_err.resolver_level(), 0, "depth-zero cursor error must leave resolver at depth 0");
    assert!(!cursor_err.is_synchronized(), "cursor error in read_event must clear synchronized flag");
    assert_from_reader_rejects_open_ancestor(cursor_err, 64, "depth-zero cursor error </r>");
}

fn assert_failed_read_clears_sync(label: &str, reader: XmlReader<'_>, expect_depth_zero: bool) {
    if expect_depth_zero {
        assert_eq!(reader.resolver_level(), 0, "{label}: cursor error must leave resolver at depth 0");
    }
    assert!(!reader.is_synchronized(), "{label}: failed read must clear synchronized flag");
    assert_from_reader_rejects_open_ancestor(reader, 64, label);
}

#[test]
fn projector_from_reader_failed_reads_clear_sync_across_all_ordinary_entry_points() {
    let cursor_err_xml = "</r>";
    let bad_bind_xml = r#"<r xmlns:xml="urn:wrong"><z/></r>"#;
    let mut buf = Vec::new();

    let mut r_ev = XmlReader::new(cursor_err_xml);
    assert!(r_ev.read_event().is_err());
    assert_failed_read_clears_sync("depth-zero cursor error via read_event", r_ev, true);

    let mut r_into = XmlReader::new(cursor_err_xml);
    assert!(r_into.read_event_into(&mut buf).is_err());
    assert_failed_read_clears_sync("depth-zero cursor error via read_event_into", r_into, true);

    let mut r_res = XmlReader::new(cursor_err_xml);
    assert!(r_res.read_resolved_event_into(&mut buf).is_err());
    assert_failed_read_clears_sync("depth-zero cursor error via read_resolved_event_into", r_res, true);

    let mut b_ev = XmlReader::new(bad_bind_xml);
    assert!(b_ev.read_event().is_err());
    assert_failed_read_clears_sync("binding error via read_event", b_ev, false);

    let mut b_into = XmlReader::new(bad_bind_xml);
    assert!(b_into.read_event_into(&mut buf).is_err());
    assert_failed_read_clears_sync("binding error via read_event_into", b_into, false);

    let mut b_res = XmlReader::new(bad_bind_xml);
    assert!(b_res.read_resolved_event_into(&mut buf).is_err());
    assert_failed_read_clears_sync("binding error via read_resolved_event_into", b_res, false);
}

#[test]
fn projector_rejects_literal_lt_in_skipped_attribute_values() {
    // 1. Skipped element carrying a literal `<` in an attribute value must fail with InvalidData,
    //    without leaking local xmlns bindings, and fuse to EOF.
    let skipped_literal_lt = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="urn:leak" a="<"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut p_lt = MceProjector::new(&skipped_literal_lt);
    assert!(matches!(p_lt.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    match p_lt.next_event() {
        Err(XmlError::Io(err)) => assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "expected InvalidData for literal '<'"),
        Err(other) => panic!("skipped tag <x a=\"<\"/> must error with InvalidData, got {other}"),
        Ok(_) => panic!("skipped tag <x a=\"<\"/> must error with InvalidData, got Ok"),
    }
    assert!(p_lt.budget_exceeded().is_none());
    assert_eq!(resolve_element(p_lt.resolver(), QName(b"p:x")).0, ResolveResult::Bound(Namespace(b"urn:outer")));
    assert!(matches!(p_lt.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // 2. Single-quoted, embedded `<`, skipped opening tags, and namespace-binding declarations
    //    (`xmlns:p="<"` / `xmlns="<"`) in skipped subtrees must all error with InvalidData.
    let single_quoted = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a='<'/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let embedded_lt = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a="foo<bar"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let skipped_open_lt = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac" a="<"><x/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let binding_prefixed_lt = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns:p="<"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let binding_default_lt = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xmlns="<"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [
        ("single-quoted '<'", single_quoted),
        ("embedded '<'", embedded_lt),
        ("skipped opening tag '<'", skipped_open_lt),
        ("xmlns:p=\"<\"", binding_prefixed_lt),
        ("xmlns=\"<\"", binding_default_lt),
    ] {
        let mut proj = MceProjector::new(&xml);
        let mut saw_invalid_data = false;
        loop {
            match proj.next_event() {
                Err(XmlError::Io(err)) => {
                    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{label}: expected InvalidData");
                    saw_invalid_data = true;
                    break;
                }
                Err(other) => panic!("{label} must error with InvalidData, got {other}"),
                Ok(ProjectedEvent::Event(Event::Eof)) => break,
                Ok(_) => {}
            }
        }
        assert!(saw_invalid_data, "{label} must error with InvalidData");
    }

    // 3. Controls: escaped `<` forms (`&lt;`, `&#60;`, `&#x3C;`) in ordinary and xmlns attributes
    //    inside skipped subtrees stay Clean and project the Fallback cleanly.
    let escaped_control = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x a="&lt;" b="&#60;" c="&#x3C;" xmlns:p="urn:&lt;"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&escaped_control).expect("escaped &lt; attributes in skipped tag must stay Clean"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

fn assert_literal_lt_error_and_clean_state(label: &str, xml: &str) {
    let mut proj = MceProjector::new(xml);
    assert!(matches!(proj.next_event().expect("root start"), ProjectedEvent::Event(Event::Start(_))), "{label}: expected root Start");
    match proj.next_event() {
        Err(XmlError::Io(err)) => assert_eq!(err.kind(), std::io::ErrorKind::InvalidData, "{label}: expected InvalidData for literal '<'"),
        Err(other) => panic!("{label}: must error with InvalidData, got {other}"),
        Ok(_) => panic!("{label}: must error with InvalidData, got Ok"),
    }
    assert!(proj.budget_exceeded().is_none(), "{label}: literal '<' must not set budget_exceeded");
    assert_eq!(
        resolve_element(proj.resolver(), QName(b"p:x")).0,
        ResolveResult::Bound(Namespace(b"urn:outer")),
        "{label}: local xmlns:p binding must not leak"
    );
    assert!(matches!(proj.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)), "{label}: projector must fuse to EOF");
}

#[test]
fn projector_rejects_literal_lt_on_selected_choice_and_fallback_wrappers() {
    let selected_choice = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="w" xmlns:p="urn:leak" a="<"><w:ok/></mc:Choice><mc:Fallback><w:bad/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let selected_choice_empty = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="w" a='<'/><mc:Fallback><w:bad/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let selected_choice_xmlns = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="w" xmlns:q="<"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let selected_fallback = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"><w:bad/></mc:Choice><mc:Fallback xmlns:p="urn:leak" a="<"><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let selected_fallback_only = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback a="foo<bar"><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let selected_fallback_empty = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback a="<"/></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [
        ("selected Choice a=\"<\"", selected_choice),
        ("selected empty Choice a='<'", selected_choice_empty),
        ("selected Choice xmlns:q=\"<\"", selected_choice_xmlns),
        ("selected Fallback a=\"<\"", selected_fallback),
        ("selected Fallback-only embedded '<'", selected_fallback_only),
        ("selected empty Fallback a=\"<\"", selected_fallback_empty),
    ] {
        assert_literal_lt_error_and_clean_state(label, &xml);
    }

    // Control: escaped `<` on selected Choice and selected Fallback stay Clean.
    let escaped_choice = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="w" a="&lt;" b="&#60;" xmlns:q="urn:&lt;"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let escaped_fallback = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback a="&lt;" b="&#x3C;"><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let expected = vec![
        Step::Start(NS_W.to_string(), "p".to_string()),
        Step::Empty(NS_W.to_string(), "ok".to_string()),
        Step::End(NS_W.to_string(), "p".to_string()),
    ];
    assert_eq!(project(&escaped_choice).expect("escaped Choice must stay Clean"), expected);
    assert_eq!(project(&escaped_fallback).expect("escaped Fallback must stay Clean"), expected);
}

#[test]
fn projector_rejects_literal_lt_on_alternate_content_wrapper() {
    let ac_attr = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent xmlns:p="urn:leak" a="<"><mc:Choice Requires="w"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let ac_empty = format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent a='<'/></w:p>"#);
    let ac_xmlns = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent xmlns:q="<"><mc:Choice Requires="w"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    let ac_nested_in_fallback = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:p="urn:outer"><mc:AlternateContent><mc:Fallback><mc:AlternateContent xmlns:p="urn:leak" a="<"><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    for (label, xml) in [
        ("AlternateContent a=\"<\"", ac_attr),
        ("empty AlternateContent a='<'", ac_empty),
        ("AlternateContent xmlns:q=\"<\"", ac_xmlns),
        ("nested AlternateContent replayed from Fallback lookahead", ac_nested_in_fallback),
    ] {
        assert_literal_lt_error_and_clean_state(label, &xml);
    }

    // Control: escaped `<` on AlternateContent stays Clean.
    let escaped_ac = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}"><mc:AlternateContent a="&lt;" b="&#60;" xmlns:q="urn:&lt;"><mc:Choice Requires="w"><w:ok/></mc:Choice></mc:AlternateContent></w:p>"#
    );
    assert_eq!(
        project(&escaped_ac).expect("escaped AlternateContent must stay Clean"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

#[test]
fn projector_rejects_literal_lt_on_process_content_unwrapped_wrapper() {
    let pc_exact = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:p="urn:outer" mc:Ignorable="z" mc:ProcessContent="z:wrap"><z:wrap xmlns:p="urn:leak" a="<"><w:ok/></z:wrap></w:p>"#
    );
    let pc_empty_wildcard = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:p="urn:outer" mc:Ignorable="z" mc:ProcessContent="z:*"><z:wrap a='<'/></w:p>"#
    );
    let pc_xmlns = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:p="urn:outer" mc:Ignorable="z" mc:ProcessContent="z:wrap"><z:wrap xmlns:q="<"><w:ok/></z:wrap></w:p>"#
    );
    for (label, xml) in [
        ("ProcessContent unwrapped exact QName a=\"<\"", pc_exact),
        ("ProcessContent unwrapped empty wildcard a='<'", pc_empty_wildcard),
        ("ProcessContent unwrapped xmlns:q=\"<\"", pc_xmlns),
    ] {
        assert_literal_lt_error_and_clean_state(label, &xml);
    }

    // Scope restoration check: mc:Ignorable declared on the rejected unwrapped wrapper must not persist.
    let pc_scope_restore = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:y="urn:other" mc:Ignorable="z" mc:ProcessContent="z:wrap"><z:wrap mc:Ignorable="y" a="<"><w:ok/></z:wrap></w:p>"#
    );
    let mut proj = MceProjector::new(&pc_scope_restore);
    assert!(matches!(proj.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    match proj.next_event() {
        Err(XmlError::Io(err)) => assert_eq!(err.kind(), std::io::ErrorKind::InvalidData),
        Err(other) => panic!("expected InvalidData, got {other}"),
        Ok(_) => panic!("expected InvalidData, got Ok"),
    }
    assert!(proj.probe_ignorable_uri_literal(b"urn:other") == IgnorableScopeStatus::Kept);
    assert!(proj.ignorable_attr_status(QName(b"y:a")) == IgnorableScopeStatus::Kept);
    assert!(matches!(proj.next_event().expect("fused eof"), ProjectedEvent::Event(Event::Eof)));

    // Control: escaped `<` on ProcessContent unwrapped wrapper stays Clean and unwraps <w:ok/>.
    let escaped_pc = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z" mc:ProcessContent="z:wrap"><z:wrap a="&lt;" b="&#x3C;" xmlns:q="urn:&lt;"><w:ok/></z:wrap></w:p>"#
    );
    assert_eq!(
        project(&escaped_pc).expect("escaped ProcessContent wrapper must stay Clean"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );
}

fn project_and_measure_attr_work(xml: &str) -> (Vec<Step>, AttrNamespaceWork) {
    let mut proj = MceProjector::new(xml);
    let mut steps = Vec::new();
    loop {
        match proj.next_event().expect("projection must stay Clean") {
            ProjectedEvent::Event(Event::Eof) => break,
            ProjectedEvent::Event(Event::Start(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::Start(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Event(Event::Empty(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::Empty(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Event(Event::End(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            _ => panic!("unexpected non-element projected event"),
        }
    }
    (steps, proj.attr_namespace_work())
}

#[test]
fn projector_duplicate_expanded_name_interns_long_inherited_uris() {
    // Long inherited URIs (64 KiB) across many skipped elements and many bound attributes per
    // element must assign canonical URI IDs at binding time instead of scanning or hashing URI
    // bytes per skipped element, while preserving exact duplicate-expanded-name offsets.
    let pad = "u".repeat(64 * 1024);
    let uri_a = format!("urn:example:a:{pad}");
    let uri_b = format!("urn:example:b:{pad}");
    let total_declared_uri_bytes = uri_a.len() * 2 + uri_b.len() * 2;
    let expected_ok = vec![
        Step::Start(NS_W.to_string(), "p".to_string()),
        Step::Empty(NS_W.to_string(), "ok".to_string()),
        Step::End(NS_W.to_string(), "p".to_string()),
    ];

    // 1. Repeated/aliased binding shape: 100 vs 200 skipped elements x 201 bound attrs under
    //    64 KiB aliased URIs (`p`/`q` -> uri_a, `r`/`s` -> uri_b) must project cleanly with
    //    bounded linear URI work and zero additional URI work per skipped element.
    let mut attrs = String::new();
    for j in 0..100 {
        attrs.push_str(&format!(r#" p:a{j}="1" q:b{j}="2""#));
    }
    attrs.push_str(r#" r:a0="3""#);
    let build_repeated = |count: usize| {
        let mut xml = format!(
            r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}" xmlns:q="{uri_a}" xmlns:r="{uri_b}" xmlns:s="{uri_b}"><mc:AlternateContent><mc:Choice Requires="mac">"#
        );
        for _ in 0..count {
            xml.push_str("<x");
            xml.push_str(&attrs);
            xml.push_str("/>");
        }
        xml.push_str("</mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>");
        xml
    };
    let (steps_100, work_100) = project_and_measure_attr_work(&build_repeated(100));
    let (steps_200, work_200) = project_and_measure_attr_work(&build_repeated(200));
    assert_eq!(steps_100, expected_ok, "100 skipped elements must stay Clean");
    assert_eq!(steps_200, expected_ok, "200 skipped elements must stay Clean");
    assert_eq!(work_200.long_uri_hash_calls, 4, "each of the 4 declared long URIs must be hashed once");
    assert_eq!(work_200.long_uri_hash_bytes, total_declared_uri_bytes, "long URI hash bytes must equal declared bytes once");
    assert_eq!(work_200.uri_eq_bytes, uri_a.len() + uri_b.len(), "only the 2 alias bindings should compare long URI bytes");
    assert_eq!(work_200.uri_hash_bytes, work_100.uri_hash_bytes, "adding 100 skipped elements must add zero URI hash work");
    assert_eq!(work_200.uri_eq_bytes, work_100.uri_eq_bytes, "adding 100 skipped elements must add zero URI compare work");
    assert_eq!(
        work_200.raw_resolver_accesses, work_100.raw_resolver_accesses,
        "skipped attributes must not fall back to raw NamespaceResolver lookups"
    );
    assert_eq!(
        work_200.attr_resolve_calls - work_100.attr_resolve_calls,
        100 * 201,
        "every added skipped attribute must resolve through AttributeNamespaceTable"
    );

    // 2. Exact duplicate-detection offsets (no wildcards) under long inherited URIs, char-ref
    //    normalized aliases, and built-in `xml:` prefix.
    let same_prefix_twice = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" p:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let alias_two_attr = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}" xmlns:q="{uri_a}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let alias_charref = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:same" xmlns:q="urn:&#115;ame"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let alias_hashmap_path = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}" xmlns:q="{uri_a}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:a0="1" q:b0="2" q:a0="3"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let second_uri_alias_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}" xmlns:q="{uri_a}" xmlns:r="{uri_b}" xmlns:s="{uri_b}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:other="2" r:id="3" s:id="4"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let xml_prefix_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"><x xml:lang="en" xml:lang="fr"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    for (label, xml, expected_cur, expected_prev) in [
        ("same prefix twice", same_prefix_twice, 11usize, 2usize),
        ("alias 2-attr fast path", alias_two_attr, 11, 2),
        ("char-ref normalized alias", alias_charref, 11, 2),
        ("alias HashMap path", alias_hashmap_path, 20, 2),
        ("second distinct URI alias duplicate", second_uri_alias_dup, 32, 23),
        ("xml prefix duplicate", xml_prefix_dup, 16, 2),
    ] {
        let mut p = MceProjector::new(&xml);
        assert!(matches!(p.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
        match p.next_event() {
            Err(XmlError::InvalidAttr(AttrError::Duplicated(cur, prev))) => {
                assert_eq!((cur, prev), (expected_cur, expected_prev), "{label}: exact duplicate offsets mismatch");
            }
            Err(other) => panic!("{label}: expected AttrError::Duplicated({expected_cur}, {expected_prev}), got {other}"),
            Ok(_) => panic!("{label}: expected AttrError::Duplicated({expected_cur}, {expected_prev}), got Ok"),
        }
    }

    // 3. Distinct long URIs with identical local names (`p:id`, `r:id`) are NOT flagged.
    let distinct_uris = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="{uri_a}" xmlns:r="{uri_b}"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" r:id="2" p:other="3" r:other="4" xml:lang="en"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    assert_eq!(project(&distinct_uris).expect("distinct long URIs must not be flagged"), expected_ok);
}

#[test]
fn projector_distinct_long_common_prefix_uris_have_linear_uri_work() {
    // Astra counter-probe shape: 200 inherited prefixes bound to distinct 16 KiB URIs sharing
    // a long common prefix, across 20 and 40 skipped elements each carrying one bound attribute
    // per prefix with distinct local names. Fails against any quadratic-comparison or
    // per-element-rehashing interner (and against any fallback to raw NamespaceResolver lookups).
    let prefix_pad = "p".repeat(16 * 1024);
    let mut decls = String::new();
    let mut attrs = String::new();
    let mut total_declared_uri_bytes = 0usize;
    for i in 0..200 {
        let uri = format!("urn:example:{prefix_pad}:{i:03}");
        total_declared_uri_bytes += uri.len();
        decls.push_str(&format!(r#" xmlns:p{i}="{uri}""#));
        attrs.push_str(&format!(r#" p{i}:a{i}="1""#));
    }
    let build_xml = |skipped_elems: usize| {
        let mut xml =
            format!(r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}"{decls}><mc:AlternateContent><mc:Choice Requires="mac">"#);
        for _ in 0..skipped_elems {
            xml.push_str("<x");
            xml.push_str(&attrs);
            xml.push_str("/>");
        }
        xml.push_str("</mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>");
        xml
    };

    let expected = vec![
        Step::Start(NS_W.to_string(), "p".to_string()),
        Step::Empty(NS_W.to_string(), "ok".to_string()),
        Step::End(NS_W.to_string(), "p".to_string()),
    ];
    let (steps_20, work_20) = project_and_measure_attr_work(&build_xml(20));
    let (steps_40, work_40) = project_and_measure_attr_work(&build_xml(40));
    assert_eq!(steps_20, expected);
    assert_eq!(steps_40, expected);
    assert_eq!(work_20.long_uri_hash_calls, 200, "each distinct 16 KiB URI must be hashed once (never rehashed on map growth)");
    assert_eq!(
        work_20.long_uri_hash_bytes, total_declared_uri_bytes,
        "long URI hash bytes ({}) must equal total declared bytes ({total_declared_uri_bytes})",
        work_20.long_uri_hash_bytes
    );
    assert!(
        work_20.uri_hash_bytes <= 2 * total_declared_uri_bytes,
        "total URI hash bytes ({}) exceeded linear bound ({})",
        work_20.uri_hash_bytes,
        2 * total_declared_uri_bytes
    );
    assert_eq!(work_40.uri_hash_bytes, work_20.uri_hash_bytes, "doubling skipped elements must add zero URI hash work");
    assert_eq!(work_40.uri_eq_bytes, work_20.uri_eq_bytes, "doubling skipped elements must add zero URI compare work");
    assert_eq!(work_40.raw_resolver_accesses, work_20.raw_resolver_accesses, "doubling skipped elements must add zero raw NamespaceResolver lookups");
    assert_eq!(
        work_40.attr_resolve_calls - work_20.attr_resolve_calls,
        20 * 200,
        "every added skipped attribute must resolve through AttributeNamespaceTable"
    );
}

#[test]
fn projector_binding_churn_does_not_rehash_long_inherited_uri_or_prefix() {
    // Astra round-9 High churn reproducer: constant depth, <=56 live bindings at once,
    // many short-lived declarations churning around one long inherited URI (and separately
    // one long inherited prefix) to force repeated HashMap growth and rebuild-after-deletion.
    let expected = vec![Step::Start(String::new(), "r".to_string()), Step::End(String::new(), "r".to_string())];
    let siblings = 1_000usize;
    let short_decls_per_sibling = 53usize;

    // 1. Long inherited URI (64 KiB) under 1,000 siblings x 53 short-lived declarations.
    let long_uri = format!("urn:{}", "p".repeat(64 * 1024));
    let mut uri_churn_xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:p="{long_uri}" mc:Ignorable="z"><z:ext>"#);
    for i in 0..siblings {
        uri_churn_xml.push_str("<x");
        for j in 0..short_decls_per_sibling {
            uri_churn_xml.push_str(&format!(r#" xmlns:q{j}="urn:{}""#, short_decls_per_sibling * i + j));
        }
        uri_churn_xml.push_str(r#" p:id="1" q0:id="2"/>"#);
    }
    uri_churn_xml.push_str("</z:ext></r>");

    let (uri_steps, uri_work) = project_and_measure_attr_work(&uri_churn_xml);
    assert_eq!(uri_steps, expected, "URI churn input must project cleanly");
    assert_eq!(
        uri_work.long_uri_hash_calls, 1,
        "long inherited URI must be hashed once at binding time, never rehashed on churn/growth/rebuild/eviction (got {} calls, {} bytes)",
        uri_work.long_uri_hash_calls, uri_work.long_uri_hash_bytes
    );
    assert_eq!(
        uri_work.long_uri_hash_bytes,
        long_uri.len(),
        "long inherited URI bytes hashed ({}) must equal its length once ({})",
        uri_work.long_uri_hash_bytes,
        long_uri.len()
    );
    assert_eq!(uri_work.uri_eq_bytes, 0, "unrelated short-declaration churn must not compare long URI bytes");
    assert_eq!(uri_work.uri_bucket_byte_hash_bytes, 0, "fixed-key URI bucket map must never hash byte slices");
    assert_eq!(uri_work.control_attr_resolve_calls, 1, "root mc:Ignorable must contribute exactly one control-scan resolution");
    assert_eq!(uri_work.skipped_attr_resolve_calls, siblings * 2, "each skipped sibling must contribute exactly two skipped resolutions");
    assert_eq!(uri_work.consumer_attr_resolve_calls, 0);
    assert_eq!(uri_work.direct_attr_resolve_calls, 0);
    assert_eq!(uri_work.attr_resolve_calls, 1 + siblings * 2, "all canonical attribute resolutions must be accounted for");

    // 2. Long inherited prefix (64 KiB) under 1,000 siblings x 53 short-lived prefix declarations.
    let long_prefix = format!("p{}", "k".repeat(64 * 1024));
    let mut prefix_churn_xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:{long_prefix}="urn:long-prefix" mc:Ignorable="z"><z:ext>"#);
    for i in 0..siblings {
        prefix_churn_xml.push_str("<x");
        for j in 0..short_decls_per_sibling {
            prefix_churn_xml.push_str(&format!(r#" xmlns:q{j}="urn:{}""#, short_decls_per_sibling * i + j));
        }
        prefix_churn_xml.push_str(r#" q0:id="1" q1:id="2"/>"#);
    }
    prefix_churn_xml.push_str("</z:ext></r>");

    let (prefix_steps, prefix_work) = project_and_measure_attr_work(&prefix_churn_xml);
    assert_eq!(prefix_steps, expected, "prefix churn input must project cleanly");
    assert_eq!(
        prefix_work.long_prefix_hash_calls, 1,
        "long inherited prefix must be hashed once at binding time, never rehashed on churn/growth/rebuild/eviction (got {} calls, {} bytes)",
        prefix_work.long_prefix_hash_calls, prefix_work.long_prefix_hash_bytes
    );
    assert_eq!(
        prefix_work.long_prefix_hash_bytes,
        long_prefix.len(),
        "long inherited prefix bytes hashed ({}) must equal its length once ({})",
        prefix_work.long_prefix_hash_bytes,
        long_prefix.len()
    );
    assert_eq!(prefix_work.prefix_bucket_byte_hash_bytes, 0, "fixed-key prefix bucket map must never hash byte slices");
    assert_eq!(prefix_work.control_attr_resolve_calls, 1);
    assert_eq!(prefix_work.skipped_attr_resolve_calls, siblings * 2);
    assert_eq!(prefix_work.attr_resolve_calls, 1 + siblings * 2);
}

#[test]
fn xml_reader_forced_hash_collisions_preserve_exact_byte_equality_and_eviction() {
    // Force every URI and every prefix into the exact same 64-bit hash bucket and verify full
    // byte equality separates distinct URIs/prefixes, aliases still unify, and popping one
    // colliding entry leaves its colliding partners intact.
    let xml =
        r#"<root xmlns:p="urn:alpha" xmlns:q="urn:&#97;lpha" xmlns:r="urn:beta"><inner xmlns:s="urn:gamma" xmlns:t="urn:beta"/><after/></root>"#;
    let mut reader = XmlReader::with_forced_hash_collisions(xml);
    assert!(matches!(reader.read_event().expect("root"), Event::Start(_)));
    let p_id = reader.resolve_attribute(QName(b"p:a")).0;
    let q_id = reader.resolve_attribute(QName(b"q:a")).0;
    let r_id = reader.resolve_attribute(QName(b"r:a")).0;
    assert!(matches!(p_id, AttributeNamespace::Bound(_)));
    assert!(p_id == q_id, "colliding aliases must still share one canonical URI ID");
    assert!(p_id != r_id, "distinct URIs with colliding hashes must get distinct canonical URI IDs");

    assert!(matches!(reader.read_event().expect("inner"), Event::Empty(_)));
    let s_id = reader.resolve_attribute(QName(b"s:a")).0;
    let t_id = reader.resolve_attribute(QName(b"t:a")).0;
    assert!(s_id != p_id && s_id != r_id, "third colliding distinct URI must get its own ID");
    assert!(t_id == r_id, "colliding alias of urn:beta must reuse r's canonical ID");

    // Popping <inner/> evicts `s` and `urn:gamma` and decrements `urn:beta`, while leaving
    // colliding outer prefixes (`p`, `q`, `r`) and URIs (`urn:alpha`, `urn:beta`) intact.
    assert!(matches!(reader.read_event().expect("after"), Event::Empty(_)));
    assert!(reader.resolve_attribute(QName(b"s:a")).0 == AttributeNamespace::Undeclared);
    assert!(reader.resolve_attribute(QName(b"t:a")).0 == AttributeNamespace::Undeclared);
    assert!(reader.resolve_attribute(QName(b"p:a")).0 == p_id);
    assert!(reader.resolve_attribute(QName(b"q:a")).0 == q_id);
    assert!(reader.resolve_attribute(QName(b"r:a")).0 == r_id);

    // End-to-end skipped duplicate check under forced collisions: distinct colliding URIs stay
    // Clean, while colliding alias duplicates still reject with exact offsets (11, 2).
    let distinct_xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:alpha" xmlns:r="urn:beta"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" r:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let proj_distinct = MceProjector::from_reader(XmlReader::with_forced_hash_collisions(&distinct_xml), 64, 64).expect("adopt distinct");
    assert_eq!(
        project_with(proj_distinct).expect("distinct colliding URIs must stay Clean"),
        vec![
            Step::Start(NS_W.to_string(), "p".to_string()),
            Step::Empty(NS_W.to_string(), "ok".to_string()),
            Step::End(NS_W.to_string(), "p".to_string()),
        ]
    );

    let dup_xml = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:alpha" xmlns:q="urn:alpha"><mc:AlternateContent><mc:Choice Requires="mac"><x p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut proj_dup = MceProjector::from_reader(XmlReader::with_forced_hash_collisions(&dup_xml), 64, 64).expect("adopt dup");
    assert!(matches!(proj_dup.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    match proj_dup.next_event() {
        Err(XmlError::InvalidAttr(AttrError::Duplicated(cur, prev))) => assert_eq!((cur, prev), (11, 2)),
        Err(other) => panic!("expected AttrError::Duplicated(11, 2), got {other}"),
        Ok(_) => panic!("expected AttrError::Duplicated(11, 2), got Ok"),
    }
}

#[test]
fn xml_reader_canonical_uri_ids_share_aliases_and_restore_across_scopes() {
    // Verify binding-time canonical URI IDs directly across aliases, shadowing, unbinding,
    // obscured bindings, and scope pop restoration, plus end-to-end skipped duplicate detection
    // after a shadowed binding pops.
    let xml = r#"<root xmlns:p="urn:alpha" xmlns:q="urn:&#97;lpha" xmlns:r="urn:beta"><inner xmlns:p="urn:beta" xmlns:q="" xmlns:o="&bad;"/><after/></root>"#;
    let mut reader = XmlReader::new(xml);
    assert!(matches!(reader.read_event().expect("root"), Event::Start(_)));
    let p_root = reader.resolve_attribute(QName(b"p:a")).0;
    let q_root = reader.resolve_attribute(QName(b"q:a")).0;
    let r_root = reader.resolve_attribute(QName(b"r:a")).0;
    let xml_root = reader.resolve_attribute(QName(b"xml:lang")).0;
    assert!(matches!(p_root, AttributeNamespace::Bound(_)));
    assert!(p_root == q_root, "normalized alias prefixes must share a canonical URI ID");
    assert!(p_root != r_root, "distinct URIs must have distinct canonical URI IDs");
    assert!(p_root != xml_root, "user URI IDs must not collide with built-in xml namespace");

    assert!(matches!(reader.read_event().expect("inner"), Event::Empty(_)));
    assert!(reader.resolve_attribute(QName(b"p:a")).0 == r_root, "shadowing p to urn:beta must match r's canonical ID");
    assert!(reader.resolve_attribute(QName(b"q:a")).0 == AttributeNamespace::Undeclared, "xmlns:q=\"\" must unbind q");
    assert!(reader.resolve_attribute(QName(b"o:a")).0 == AttributeNamespace::Obscured, "failed normalization must report Obscured");

    assert!(matches!(reader.read_event().expect("after"), Event::Empty(_)));
    assert!(reader.resolve_attribute(QName(b"p:a")).0 == p_root, "popping inner must restore p's outer canonical ID");
    assert!(reader.resolve_attribute(QName(b"q:a")).0 == q_root, "popping inner must restore q's outer canonical ID");
    assert!(reader.resolve_attribute(QName(b"o:a")).0 == AttributeNamespace::Undeclared, "popping inner must remove o");

    // End-to-end: inside <inner> where p is shadowed to urn:beta, p:id + q:id are distinct;
    // after </inner> pops, sibling <after p:id="1" q:id="2"/> must be rejected at exact offsets (15, 6).
    let scoped_dup = format!(
        r#"<w:p xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:mac="{NS_MAC11}" xmlns:p="urn:alpha" xmlns:q="urn:alpha"><mc:AlternateContent><mc:Choice Requires="mac"><inner xmlns:p="urn:beta" p:id="1" q:id="2"/><after p:id="1" q:id="2"/></mc:Choice><mc:Fallback><w:ok/></mc:Fallback></mc:AlternateContent></w:p>"#
    );
    let mut proj = MceProjector::new(&scoped_dup);
    assert!(matches!(proj.next_event().expect("p"), ProjectedEvent::Event(Event::Start(_))));
    match proj.next_event() {
        Err(XmlError::InvalidAttr(AttrError::Duplicated(cur, prev))) => {
            assert_eq!((cur, prev), (15, 6), "restored outer alias duplicate must report exact offsets");
        }
        Err(other) => panic!("expected AttrError::Duplicated(15, 6), got {other}"),
        Ok(_) => panic!("expected AttrError::Duplicated(15, 6), got Ok"),
    }
}

#[test]
fn projector_empty_named_prefix_failed_normalization_is_unresolved_and_scoped() {
    // Astra round-9 Medium reproducer: `xmlns:="&#xZZ;"` (and `&bad;`) with `:id="1" p:id="2"`
    // inside a skipped `<z:ext>` must yield `Unresolved(NamespaceBinding)` between root Start
    // and End, preserving scoped shadow/pop semantics while keeping ordinary unprefixed
    // attributes (`id="1"`) outside both the default namespace and the empty named prefix.
    let expected_unresolved =
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("NamespaceBinding"), Step::End(String::new(), "r".to_string())];

    let bad_charref_xml = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:p="urn:p" xmlns:z="urn:strip" mc:Ignorable="z"><z:ext><x xmlns:="&#xZZ;" :id="1" p:id="2"/></z:ext></r>"#
    );
    assert_eq!(
        project(&bad_charref_xml).expect("empty named prefix bad charref must project with Unresolved"),
        expected_unresolved,
        "skipped element with xmlns:=\"&#xZZ;\" and :id / p:id must yield Unresolved(NamespaceBinding)"
    );

    let bad_entity_xml = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:p="urn:p" xmlns:z="urn:strip" mc:Ignorable="z"><z:ext><x xmlns:="&bad;" :id="1" p:id="2"/></z:ext></r>"#
    );
    assert_eq!(
        project(&bad_entity_xml).expect("empty named prefix bad entity must project with Unresolved"),
        expected_unresolved,
        "skipped element with xmlns:=\"&bad;\" and :id / p:id must yield Unresolved(NamespaceBinding)"
    );

    // Scope shadow and pop semantics directly on XmlReader:
    // - `xmlns:="&#xZZ;"` marks empty named prefix `Obscured` (while unprefixed `id` stays `Unbound`).
    // - Inner `xmlns:=""` shadows empty named prefix back to `Undeclared`.
    // - Popping `<inner/>` restores `Obscured` on `<after/>`.
    let scope_xml = r#"<r xmlns:="&#xZZ;" xmlns="urn:default"><inner xmlns:=""/><after/></r>"#;
    let mut reader = XmlReader::new(scope_xml);
    assert!(matches!(reader.read_event().expect("r"), Event::Start(_)));
    assert!(reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Obscured, "empty named prefix must be Obscured");
    assert!(reader.resolve_attribute(QName(b"id")).0 == AttributeNamespace::Unbound, "ordinary unprefixed attr must stay Unbound");

    assert!(matches!(reader.read_event().expect("inner"), Event::Empty(_)));
    assert!(reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Undeclared, "inner xmlns:=\"\" must shadow empty named prefix");
    assert!(reader.resolve_attribute(QName(b"id")).0 == AttributeNamespace::Unbound, "ordinary unprefixed attr must stay Unbound");

    assert!(matches!(reader.read_event().expect("after"), Event::Empty(_)));
    assert!(reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Obscured, "popping inner must restore Obscured empty named prefix");

    // Control: ordinary unprefixed `id="1"` with `p:id="2"` stays Clean even when `xmlns:="&#xZZ;"`
    // and `xmlns="urn:p"` are active (unprefixed attributes never inherit the default namespace
    // or the empty named prefix).
    let unprefixed_control = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns="urn:p" xmlns:p="urn:p" xmlns:z="urn:strip" mc:Ignorable="z"><z:ext><x xmlns:="&#xZZ;" id="1" p:id="2"/></z:ext></r>"#
    );
    assert_eq!(
        project(&unprefixed_control).expect("ordinary unprefixed id must stay Clean"),
        vec![Step::Start("urn:p".to_string(), "r".to_string()), Step::End("urn:p".to_string(), "r".to_string())],
        "ordinary unprefixed attribute must remain Unbound outside default and empty-named namespaces"
    );

    // End-to-end shadow + pop: shadowed inner `<x :id="1" p:id="2"/>` stays Clean, while restored
    // sibling `<after :id="1" p:id="2"/>` yields one Unresolved(NamespaceBinding).
    let shadow_pop_xml = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:p="urn:p" xmlns:z="urn:strip" xmlns:="&#xZZ;" mc:Ignorable="z"><z:ext><inner xmlns:=""><x :id="1" p:id="2"/></inner><after :id="1" p:id="2"/></z:ext></r>"#
    );
    assert_eq!(
        project(&shadow_pop_xml).expect("shadow+pop empty named prefix"),
        expected_unresolved,
        "shadowed inner must be Clean and restored outer sibling must yield exactly one Unresolved(NamespaceBinding)"
    );

    // Consistency with quick-xml's NamespaceResolver when `xmlns:="urn:p"` carries a valid URI:
    // NamespaceResolver never binds an empty named prefix (returning `Unknown(b"")`), so a valid
    // `xmlns:="urn:p"` shadows an outer `xmlns:="&#xZZ;"` back to `Undeclared` (never `Bound`)
    // and popping restores `Obscured`.
    let valid_shadow_xml = r#"<r xmlns:="&#xZZ;"><inner xmlns:="urn:p" xmlns:p="urn:p"/><after/></r>"#;
    let mut valid_reader = XmlReader::new(valid_shadow_xml);
    assert!(matches!(valid_reader.read_event().expect("r"), Event::Start(_)));
    assert!(valid_reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Obscured);
    assert!(matches!(valid_reader.read_event().expect("inner"), Event::Empty(_)));
    assert_eq!(valid_reader.resolver().resolve_attribute(QName(b":id")).0, ResolveResult::Unknown(Vec::new()));
    assert!(
        valid_reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Undeclared,
        "valid xmlns:=\"urn:p\" must shadow outer Obscured to Undeclared matching NamespaceResolver"
    );
    assert!(matches!(valid_reader.read_event().expect("after"), Event::Empty(_)));
    assert!(valid_reader.resolve_attribute(QName(b":id")).0 == AttributeNamespace::Obscured);
}

#[test]
fn projector_malformed_mixed_scope_values_fail_closed_before_installing_tokens() {
    // Astra finding 2: malformed character references (`&#1;`), literal `<`, and general
    // entities in mixed token lists must fail closed via `attr_value` / `into_operative`
    // before installing any strip URI or ProcessContent rule.
    let pc_charref = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:* &#1;"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&pc_charref).expect("malformed ProcessContent mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ProcessContentScope"), Step::End(String::new(), "r".to_string())],
        "ProcessContent=\"z:* &#1;\" must not install z:* or unwrap <marker/>"
    );

    let ign_charref = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z &#1;"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&ign_charref).expect("malformed Ignorable mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("IgnorableScope"), Step::End(String::new(), "r".to_string())],
        "Ignorable=\"z &#1;\" must not install z or silently strip <z:x>"
    );

    let pc_literal_lt = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:* <"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&pc_literal_lt).expect("literal < ProcessContent mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ProcessContentScope"), Step::End(String::new(), "r".to_string())]
    );

    let ign_literal_lt = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z <"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&ign_literal_lt).expect("literal < Ignorable mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("IgnorableScope"), Step::End(String::new(), "r".to_string())]
    );

    let pc_entity = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:* &ent;"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&pc_entity).expect("entity ProcessContent mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ProcessContentScope"), Step::End(String::new(), "r".to_string())]
    );

    let ign_entity = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z &ent;"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&ign_entity).expect("entity Ignorable mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("IgnorableScope"), Step::End(String::new(), "r".to_string())]
    );

    let req_charref = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><mc:AlternateContent><mc:Choice Requires="w &#1;"><choice/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></r>"#
    );
    assert_eq!(
        project(&req_charref).expect("malformed Requires mixed list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(String::new(), "r".to_string())]
    );

    // Legal mixed-token lists keep known tokens and still mark unresolved ones.
    let legal_ign = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:q="urn:q" mc:Ignorable="z missing"><z:x/><q:y/></r>"#);
    assert_eq!(
        project(&legal_ign).expect("legal mixed Ignorable list"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("IgnorableScope"), Step::End(String::new(), "r".to_string())]
    );
    let legal_pc = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:q="urn:q" mc:Ignorable="z q" mc:ProcessContent="z:* missing:foo"><z:x><ok/></z:x><q:y/></r>"#
    );
    assert_eq!(
        project(&legal_pc).expect("legal mixed ProcessContent list"),
        vec![
            Step::Start(String::new(), "r".to_string()),
            Step::Empty(String::new(), "ok".to_string()),
            Step::Unresolved("ProcessContentScope"),
            Step::End(String::new(), "r".to_string()),
        ]
    );
}

#[test]
fn projector_isolates_empty_named_prefix_from_default_namespace() {
    // Astra finding 3: `xmlns:=...` must never overwrite, shadow, or obscure the default
    // namespace in projector mode, including during Fallback lookahead and replay.
    let alt_hijack = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><AlternateContent xmlns="&#1;" xmlns:="MC"><mc:Choice Requires="w"><choice/></mc:Choice><mc:Fallback><fb/></mc:Fallback></AlternateContent></r>"#
    );
    assert_eq!(
        project(&alt_hijack).expect("empty named prefix must not replace unresolved default"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("UnresolvedAlternateContent"), Step::End(String::new(), "r".to_string()),]
    );

    // Unprefixed element with `xmlns:="urn:z"` stays Unbound (never stripped); unprefixed
    // element with `xmlns="urn:z" xmlns:="urn:keep"` stays `urn:z` (still stripped).
    let unprefixed_unbound = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z"><x xmlns:="urn:z"/></r>"#);
    assert_eq!(
        project(&unprefixed_unbound).expect("xmlns:= must not bind unprefixed element"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Empty(String::new(), "x".to_string()), Step::End(String::new(), "r".to_string())]
    );
    let unprefixed_kept_default = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z"><x xmlns="urn:z" xmlns:="urn:keep"/></r>"#);
    assert_eq!(
        project(&unprefixed_kept_default).expect("xmlns:= must not override default namespace"),
        vec![Step::Start(String::new(), "r".to_string()), Step::End(String::new(), "r".to_string())]
    );

    // Unreadable `xmlns:="&#1;"` under a valid default namespace leaves unprefixed elements
    // bound to the outer default namespace, and sibling restoration after `<inner>` stays exact.
    let unreadable_empty_named = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns="urn:outer"><inner xmlns:="&#1;"><a/></inner><other xmlns="urn:inner" xmlns:="urn:bogus"><b/></other><after/></r>"#
    );
    assert_eq!(
        project(&unreadable_empty_named).expect("unreadable xmlns:= and sibling restoration"),
        vec![
            Step::Start("urn:outer".to_string(), "r".to_string()),
            Step::Start("urn:outer".to_string(), "inner".to_string()),
            Step::Empty("urn:outer".to_string(), "a".to_string()),
            Step::End("urn:outer".to_string(), "inner".to_string()),
            Step::Start("urn:inner".to_string(), "other".to_string()),
            Step::Empty("urn:inner".to_string(), "b".to_string()),
            Step::End("urn:inner".to_string(), "other".to_string()),
            Step::Empty("urn:outer".to_string(), "after".to_string()),
            Step::End("urn:outer".to_string(), "r".to_string()),
        ]
    );

    // Lookahead and replay inside mc:Fallback: `xmlns:="MC"` must neither resolve an unresolved
    // inner AlternateContent nor alter outer default bindings on replay or sibling restoration.
    let fallback_lookahead = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}" xmlns:mac="{NS_MAC11}" xmlns="urn:outer"><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback><inner xmlns:="urn:bogus"><a/></inner><AlternateContent xmlns="&#1;" xmlns:="MC"><mc:Choice Requires="w"><choice/></mc:Choice><mc:Fallback><fb/></mc:Fallback></AlternateContent><after/></mc:Fallback></mc:AlternateContent><sibling/></r>"#
    );
    assert_eq!(
        project(&fallback_lookahead).expect("Fallback lookahead and replay isolate xmlns:="),
        vec![
            Step::Start("urn:outer".to_string(), "r".to_string()),
            Step::Start("urn:outer".to_string(), "inner".to_string()),
            Step::Empty("urn:outer".to_string(), "a".to_string()),
            Step::End("urn:outer".to_string(), "inner".to_string()),
            Step::Unresolved("UnresolvedAlternateContent"),
            Step::Empty("urn:outer".to_string(), "after".to_string()),
            Step::Empty("urn:outer".to_string(), "sibling".to_string()),
            Step::End("urn:outer".to_string(), "r".to_string()),
        ]
    );

    // Reserved XML URI on empty named prefix still returns NamespaceError in projector mode.
    let reserved_xml = r#"<r xmlns:="http://www.w3.org/XML/1998/namespace"/>"#;
    assert!(matches!(MceProjector::new(reserved_xml).next_event(), Err(XmlError::Namespace(NamespaceError::InvalidPrefixForXml(_)))));
    let reserved_xmlns = r#"<r xmlns:="http://www.w3.org/2000/xmlns/"/>"#;
    assert!(matches!(MceProjector::new(reserved_xmlns).next_event(), Err(XmlError::Namespace(NamespaceError::InvalidPrefixForXmlns(_)))));
}

fn run_scope_scaling_case(
    children: usize,
    rules: usize,
    uri_len: usize,
    ignorable_repeats: usize,
) -> (Vec<Step>, AttrNamespaceWork, ScopeMatchWork, usize) {
    let pad = "z".repeat(uri_len);
    let long_uri = format!("urn:example:{pad}");
    let ign_tokens = std::iter::repeat_n("z", ignorable_repeats).collect::<Vec<_>>().join(" ");
    let pc_tokens = (0..rules).map(|i| format!("z:a{i}")).collect::<Vec<_>>().join(" ");
    let mut xml = format!(
        r#"<w:r xmlns:w="{NS_W}" xmlns:mc="{NS_MC}" xmlns:z="{long_uri}" xmlns:y="{long_uri}" xmlns="{long_uri}" mc:Ignorable="{ign_tokens}" mc:ProcessContent="{pc_tokens}">"#
    );
    for _ in 0..children {
        xml.push_str("<z:b/><y:b/><b/>");
    }
    xml.push_str("<z:a0><w:k1/></z:a0><y:a0><w:k2/></y:a0><a0><w:k3/></a0></w:r>");
    let mut proj = MceProjector::with_deterministic_hashes(&xml, 100_000, 512);
    let mut steps = Vec::new();
    let mut after_root_class = None;
    loop {
        match proj.next_event().expect("project") {
            ProjectedEvent::Event(Event::Eof) => break,
            ProjectedEvent::Event(Event::Start(e)) => {
                if after_root_class.is_none() {
                    after_root_class = Some(proj.scope_match_work().uri_class);
                }
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::Start(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Event(Event::Empty(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::Empty(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Event(Event::End(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Unresolved(reason) => steps.push(Step::Unresolved(reason_label(reason))),
            ProjectedEvent::BudgetExceeded(_) => panic!("unexpected budget limit"),
            ProjectedEvent::Event(_) => {}
        }
    }
    let scope = proj.scope_match_work();
    assert!(after_root_class == Some(scope.uri_class), "descendants must add zero URI classification work");
    assert!(proj.verify_scope_invariants().is_ok());
    (steps, proj.attr_namespace_work(), scope, long_uri.len())
}

fn measure_same_len_mc_classification(count: usize) -> ScopeMatchWork {
    let same_len_uri = "x".repeat(NS_MC.len());
    let mut xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="{same_len_uri}" mc:Ignorable="missing">"#);
    for _ in 0..count {
        xml.push_str("<z:b/>");
    }
    xml.push_str("</r>");
    let mut proj = MceProjector::new(&xml);
    let mut unresolved = 0usize;
    let mut after_root = None;
    loop {
        match proj.next_event().expect("same-len project") {
            ProjectedEvent::Event(Event::Eof) => break,
            ProjectedEvent::Event(Event::Start(_)) => {
                if after_root.is_none() {
                    after_root = Some(proj.scope_match_work().uri_class);
                }
            }
            ProjectedEvent::Unresolved(UnresolvedReason::IgnorableScope) => unresolved += 1,
            ProjectedEvent::Event(_) => {}
            ProjectedEvent::Unresolved(other) => panic!("unexpected unresolved: {}", other.description()),
            ProjectedEvent::BudgetExceeded(_) => panic!("unexpected budget limit"),
        }
    }
    assert_eq!(unresolved, count);
    let work = proj.scope_match_work();
    assert!(after_root == Some(work.uri_class), "same-length descendants must add zero classification work");
    work
}

fn assert_scope_scaling_counters(attr: AttrNamespaceWork, scope: ScopeMatchWork, uri_len: usize, children: usize, rules: usize) {
    assert_eq!(attr.long_uri_hash_calls, 3);
    assert_eq!(attr.long_uri_hash_bytes, 3 * uri_len);
    assert_eq!(attr.uri_eq_bytes, 2 * uri_len);
    assert_eq!(scope.uri_class.classify_calls, 3);
    assert_eq!(scope.uri_class.long_classify_calls, 1);
    assert_eq!(scope.uri_class.long_classify_eq_bytes, 0);
    assert_eq!(scope.pc_match.wildcard_probes, 3 * children + 3);
    assert_eq!(scope.wildcard_set_hash.finish_calls, 0);
    assert_eq!(scope.pc_match.local_index_probes, 3 * children + 3);
    assert!(scope.local_index_hash.finish_calls >= scope.pc_match.local_index_probes + rules);
    assert_eq!(scope.pc_match.log_entries_visited, 3);
    assert_eq!(scope.pc_match.local_eq_bytes, 3 * b"a0".len());
    assert_eq!(scope.local_index_hash.byte_hash_bytes, 0);
}

#[test]
fn projector_scope_matching_uses_canonical_ids_independent_of_children_rules_and_uri_len() {
    // Astra finding 4: bind `z` (plus alias `y` and default namespace) to a long URI, set
    // repeated `mc:Ignorable` tokens and `R` `mc:ProcessContent` rules, and repeat `N`
    // children. Growing N, R, and L must not add per-child or per-rule URI comparisons.
    let (steps_small, attr_small, scope_small, uri_len_small) = run_scope_scaling_case(100, 32, 16 * 1024, 3);
    let (steps_large, attr_large, scope_large, uri_len_large) = run_scope_scaling_case(400, 128, 64 * 1024, 64);

    let expected_steps = vec![
        Step::Start(NS_W.to_string(), "r".to_string()),
        Step::Empty(NS_W.to_string(), "k1".to_string()),
        Step::Empty(NS_W.to_string(), "k2".to_string()),
        Step::Empty(NS_W.to_string(), "k3".to_string()),
        Step::End(NS_W.to_string(), "r".to_string()),
    ];
    assert_eq!(steps_small, expected_steps);
    assert_eq!(steps_large, expected_steps);

    assert_scope_scaling_counters(attr_small, scope_small, uri_len_small, 100, 32);
    assert_scope_scaling_counters(attr_large, scope_large, uri_len_large, 400, 128);
    assert_eq!(scope_small.uri_class.classify_eq_bytes, scope_large.uri_class.classify_eq_bytes);

    // Even when a URI matches NS_MC's exact length under an unresolved Ignorable scope,
    // repeated child elements reuse the immutable handle bits and do not re-classify.
    let same_100 = measure_same_len_mc_classification(100);
    let same_400 = measure_same_len_mc_classification(400);
    assert_eq!(same_100.uri_class.classify_calls, 2);
    assert_eq!(same_400.uri_class.classify_calls, 2);
    assert_eq!(same_400.uri_class.classify_eq_bytes, same_100.uri_class.classify_eq_bytes);
    assert!(same_100.uri_class.classify_eq_bytes <= 6 * NS_MC.len());
}

#[test]
fn projector_f6_reserved_xml_default_and_prefixed_identity_consistency() {
    // ERRATUM §1 identity-consistency tests (establish no Word behavior): admitted XML default
    // and prefixed `xml:` resolve to permanent ID 0 with no dynamic slot, so `mc:Ignorable="xml"`
    // treats both forms identically across direct and buffered (Fallback replay) paths.
    let wrap_direct_and_replay = |inner: &str| {
        [
            format!(r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xml">{inner}</r>"#),
            format!(r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xml"><mc:AlternateContent><mc:Fallback>{inner}</mc:Fallback></mc:AlternateContent></r>"#),
        ]
    };

    // 1. Without ProcessContent: both default XML (literal + char-ref) and prefixed <xml:x>
    //    strip completely with no notice; neither subtree contributes any element.
    let stripped_body = concat!(
        r#"<x xmlns="http://www.w3.org/XML/1998/namespace"><marker xmlns=""/></x>"#,
        r#"<x xmlns="http://www.w3.org/XML/1998/&#110;amespace"><marker2 xmlns=""/></x>"#,
        r#"<xml:x><other/></xml:x>"#,
        r#"<kept xml:lang="en" xml:space="preserve"/>"#,
    );
    for (idx, xml) in wrap_direct_and_replay(stripped_body).iter().enumerate() {
        let mut proj = MceProjector::new(xml);
        let mut steps = Vec::new();
        let mut saw_kept_attrs = false;
        loop {
            match proj.next_event().expect("f6 xml strip") {
                ProjectedEvent::Event(Event::Eof) => break,
                ProjectedEvent::Event(Event::Start(e)) => {
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    steps.push(Step::Start(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Event(Event::Empty(e)) => {
                    if e.local_name().as_ref() == b"kept" {
                        for attr in e.attributes() {
                            let attr = attr.expect("kept attr");
                            assert!(
                                proj.ignorable_attr_status(attr.key) == IgnorableScopeStatus::Stripped,
                                "path #{idx}: xml:lang/xml:space must report Stripped under mc:Ignorable=\"xml\""
                            );
                        }
                        saw_kept_attrs = true;
                    }
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    steps.push(Step::Empty(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Event(Event::End(e)) => {
                    let (ns, local) = resolve_element(proj.resolver(), e.name());
                    steps.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
                }
                ProjectedEvent::Unresolved(r) => steps.push(Step::Unresolved(reason_label(r))),
                ProjectedEvent::BudgetExceeded(b) => steps.push(Step::Budget(budget_label(b))),
                ProjectedEvent::Event(_) => {}
            }
        }
        assert!(saw_kept_attrs, "path #{idx}: kept element must be emitted");
        assert!(!proj.saw_unresolved(), "path #{idx}: clean XML strip must produce no notice");
        assert_eq!(proj.retention_stats().table.uri_payload_alloc.alloc_count, 1, "only NS_MC should occupy a dynamic URI slot");
        assert_eq!(
            steps,
            vec![
                Step::Start(String::new(), "r".to_string()),
                Step::Empty(String::new(), "kept".to_string()),
                Step::End(String::new(), "r".to_string()),
            ]
        );
    }

    // 2. With mc:ProcessContent="xml:x" and separately "xml:*": emit only marker and other inside r,
    //    each once, with no x wrapper and no unresolved notice, on both direct and buffered paths.
    let pc_inner = concat!(r#"<x xmlns="http://www.w3.org/XML/1998/namespace"><marker xmlns=""/></x>"#, r#"<xml:x><other/></xml:x>"#,);
    for pc_rule in ["xml:x", "xml:*"] {
        let direct = format!(r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xml" mc:ProcessContent="{pc_rule}">{pc_inner}</r>"#);
        let buffered = format!(
            r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xml" mc:ProcessContent="{pc_rule}"><mc:AlternateContent><mc:Fallback>{pc_inner}</mc:Fallback></mc:AlternateContent></r>"#
        );
        for (mode, xml) in [("direct", direct), ("buffered", buffered)] {
            let mut proj = MceProjector::new(&xml);
            let steps = project_with_ref(&mut proj).expect("f6 xml processcontent");
            assert!(!proj.saw_unresolved(), "{pc_rule}/{mode}: must not set saw_unresolved");
            assert_eq!(proj.retention_stats().total_live_payload_bytes(), 0);
            assert_eq!(
                steps,
                vec![
                    Step::Start(String::new(), "r".to_string()),
                    Step::Empty(String::new(), "marker".to_string()),
                    Step::Empty(String::new(), "other".to_string()),
                    Step::End(String::new(), "r".to_string()),
                ],
                "{pc_rule}/{mode}: both default and prefixed xml:x must unwrap marker and other once each"
            );
        }
    }
}

#[test]
fn projector_f6_reserved_xmlns_identity_and_inadmissible_tokens() {
    // Without rules: admitted XMLNS default and <xmlns:x/> are Kept and allocate no dynamic slot.
    let no_rules = r#"<r><x xmlns="http://www.w3.org/2000/xmlns/"><cleared xmlns=""/><restored/></x><xmlns:y/></r>"#;
    let mut proj = MceProjector::new(no_rules);
    let steps = project_with_ref(&mut proj).expect("xmlns no rules");
    assert!(!proj.saw_unresolved());
    assert_eq!(proj.retention_stats().table.uri_payload_alloc.alloc_count, 0, "XMLNS must never allocate a dynamic slot");
    assert_eq!(
        steps,
        vec![
            Step::Start(String::new(), "r".to_string()),
            Step::Start("http://www.w3.org/2000/xmlns/".to_string(), "x".to_string()),
            Step::Empty(String::new(), "cleared".to_string()),
            Step::Empty("http://www.w3.org/2000/xmlns/".to_string(), "restored".to_string()),
            Step::End("http://www.w3.org/2000/xmlns/".to_string(), "x".to_string()),
            Step::Empty("http://www.w3.org/2000/xmlns/".to_string(), "y".to_string()),
            Step::End(String::new(), "r".to_string()),
        ]
    );

    // mc:Ignorable="xmlns" adds uncertainty (no strip ID), so both forms withhold with IgnorableScope.
    let ign_xmlns_inner = r#"<x xmlns="http://www.w3.org/2000/xmlns/"/><xmlns:y/>"#;
    for xml in [
        format!(r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xmlns">{ign_xmlns_inner}</r>"#),
        format!(
            r#"<r xmlns:mc="{NS_MC}" mc:Ignorable="xmlns"><mc:AlternateContent><mc:Fallback>{ign_xmlns_inner}</mc:Fallback></mc:AlternateContent></r>"#
        ),
    ] {
        let mut p = MceProjector::new(&xml);
        let got = project_with_ref(&mut p).expect("ignorable xmlns");
        assert!(p.saw_unresolved());
        assert_eq!(
            got,
            vec![
                Step::Start(String::new(), "r".to_string()),
                Step::Unresolved("IgnorableScope"),
                Step::Unresolved("IgnorableScope"),
                Step::End(String::new(), "r".to_string()),
            ]
        );
    }

    // mc:ProcessContent="xmlns:x" adds uncertainty and installs no rule.
    let pc_xmlns = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:strip" mc:Ignorable="z" mc:ProcessContent="xmlns:x"><z:a/></r>"#);
    assert_eq!(
        project(&pc_xmlns).expect("processcontent xmlns"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ProcessContentScope"), Step::End(String::new(), "r".to_string())]
    );

    // Requires="xmlns" -> ChoiceRequires; Requires="xml" -> resolved Unsupported (selects Fallback).
    let req_xmlns = format!(
        r#"<r xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="xmlns"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></r>"#
    );
    assert_eq!(
        project(&req_xmlns).expect("requires xmlns"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(String::new(), "r".to_string())]
    );

    let req_xml = format!(
        r#"<r xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Choice Requires="xml"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></r>"#
    );
    let mut p_req_xml = MceProjector::new(&req_xml);
    let req_xml_steps = project_with_ref(&mut p_req_xml).expect("requires xml");
    assert!(!p_req_xml.saw_unresolved());
    assert_eq!(
        req_xml_steps,
        vec![Step::Start(String::new(), "r".to_string()), Step::Empty(String::new(), "fb".to_string()), Step::End(String::new(), "r".to_string())]
    );
}

#[test]
fn projector_f6_validation_boundary_preserves_all_reserved_errors() {
    let valid = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:xml="http://www.w3.org/XML/1998/namespace"><ok/></r>"#);
    assert_eq!(
        project(&valid).expect("valid explicit xmlns:xml"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Empty(String::new(), "ok".to_string()), Step::End(String::new(), "r".to_string())]
    );

    let err_cases: &[(&str, &str)] = &[
        ("wrong xml", r#"<x xmlns:xml="urn:wrong"/>"#),
        ("explicit xmlns", r#"<x xmlns:xmlns="http://www.w3.org/2000/xmlns/"/>"#),
        ("ordinary prefix to xml", r#"<x xmlns:p="http://www.w3.org/XML/1998/namespace"/>"#),
        ("ordinary prefix to xmlns", r#"<x xmlns:p="http://www.w3.org/2000/xmlns/"/>"#),
        ("empty prefix to xml", r#"<x xmlns:="http://www.w3.org/XML/1998/namespace"/>"#),
        ("empty prefix to xmlns", r#"<x xmlns:="http://www.w3.org/2000/xmlns/"/>"#),
    ];
    for &(label, tag) in err_cases {
        for xml in [
            format!(r#"<r xmlns:mc="{NS_MC}">{tag}</r>"#),
            format!(r#"<r xmlns:mc="{NS_MC}"><mc:AlternateContent><mc:Fallback>{tag}</mc:Fallback></mc:AlternateContent></r>"#),
        ] {
            let mut p = MceProjector::new(&xml);
            assert!(matches!(p.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
            let err = match p.next_event() {
                Err(err) => err,
                Ok(_) => panic!("{label}: expected NamespaceError"),
            };
            match label {
                "wrong xml" => assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidXmlPrefixBind(_))), "{label}: {err}"),
                "explicit xmlns" => assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidXmlnsPrefixBind(_))), "{label}: {err}"),
                "ordinary prefix to xml" | "empty prefix to xml" => {
                    assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidPrefixForXml(_))), "{label}: {err}");
                }
                "ordinary prefix to xmlns" | "empty prefix to xmlns" => {
                    assert!(matches!(err, XmlError::Namespace(NamespaceError::InvalidPrefixForXmlns(_))), "{label}: {err}");
                }
                _ => panic!("unhandled label {label}"),
            }
        }
    }
}

#[test]
fn projector_f4_attribute_filtering_eliminates_uri_length_product() {
    // DESIGN §3 F4: 2,048 attributes under exact 8 KiB and 128 KiB URIs (plus N=1,024, Kept,
    // Unresolved, and buffered Fallback replay) must do ZERO post-setup URI hashing, comparison,
    // classification, copying, or raw-resolver work.
    let run_filter = |count: usize, exact_uri_len: usize, ign_attr: &str, expected: IgnorableScopeStatus, buffered: bool| {
        let prefix_str = "urn:z:";
        let long_uri = format!("{prefix_str}{}", "x".repeat(exact_uri_len - prefix_str.len()));
        assert_eq!(long_uri.len(), exact_uri_len);
        let mut body = String::with_capacity(count * 14);
        for _ in 0..count {
            body.push_str(r#"<p z:a="1"/>"#);
        }
        let xml = if buffered {
            format!(
                r#"<r xmlns:mc="{NS_MC}" xmlns:z="{long_uri}"{ign_attr}><mc:AlternateContent><mc:Fallback>{body}</mc:Fallback></mc:AlternateContent></r>"#
            )
        } else {
            format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="{long_uri}"{ign_attr}>{body}</r>"#)
        };
        let mut proj = MceProjector::with_limits(&xml, 100_000, 64);
        assert!(matches!(proj.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
        let setup_work = proj.attr_namespace_work();
        let mut queried = 0usize;
        loop {
            match proj.next_event().expect("filter event") {
                ProjectedEvent::Event(Event::Empty(e)) => {
                    for attr in e.attributes() {
                        let attr = attr.expect("attr");
                        if attr.key.as_namespace_binding().is_some() {
                            continue;
                        }
                        let before = proj.attr_namespace_work();
                        let got = proj.ignorable_attr_status(attr.key);
                        let after = proj.attr_namespace_work();
                        assert!(got == expected, "unexpected attribute filter status");
                        assert_eq!(after.uri_hash_bytes - before.uri_hash_bytes, 0);
                        assert_eq!(after.uri_eq_bytes - before.uri_eq_bytes, 0);
                        assert_eq!(after.uri_class_work.classify_calls - before.uri_class_work.classify_calls, 0);
                        assert_eq!(after.uri_payload_alloc.alloc_bytes - before.uri_payload_alloc.alloc_bytes, 0);
                        assert_eq!(after.raw_resolver_accesses - before.raw_resolver_accesses, 0);
                        assert_eq!(after.consumer_attr_resolve_calls - before.consumer_attr_resolve_calls, 1);
                        queried += 1;
                    }
                }
                ProjectedEvent::Event(Event::End(_)) => {}
                ProjectedEvent::Event(Event::Eof) => break,
                _ => panic!("unexpected event in F4 filter fixture"),
            }
        }
        assert_eq!(queried, count);
        assert!(!proj.saw_unresolved(), "ignorable_attr_status must never set saw_unresolved()");
        let end_work = proj.attr_namespace_work();
        assert_eq!(end_work.uri_hash_bytes - setup_work.uri_hash_bytes, 0, "post-setup URI hash bytes must be 0");
        assert_eq!(end_work.uri_eq_bytes - setup_work.uri_eq_bytes, 0, "post-setup URI eq bytes must be 0");
        assert_eq!(end_work.uri_class_work.classify_calls - setup_work.uri_class_work.classify_calls, 0);
        assert_eq!(end_work.uri_payload_alloc.alloc_bytes - setup_work.uri_payload_alloc.alloc_bytes, 0);
        assert_eq!(end_work.raw_resolver_accesses, 0, "consumer filtering must never touch raw NamespaceResolver");
        assert_eq!(end_work.consumer_attr_resolve_calls, count);
        assert_eq!(end_work.control_attr_resolve_calls - setup_work.control_attr_resolve_calls, count);
        assert_eq!(proj.retention_stats().total_live_payload_bytes(), 0);
    };

    for exact_len in [8 * 1024, 128 * 1024] {
        run_filter(2_048, exact_len, r#" mc:Ignorable="z""#, IgnorableScopeStatus::Stripped, false);
        run_filter(1_024, exact_len, r#" mc:Ignorable="z""#, IgnorableScopeStatus::Stripped, false);
    }
    run_filter(512, 8 * 1024, "", IgnorableScopeStatus::Kept, false);
    run_filter(512, 8 * 1024, r#" mc:Ignorable="missing""#, IgnorableScopeStatus::Unresolved, false);
    run_filter(256, 8 * 1024, r#" mc:Ignorable="z""#, IgnorableScopeStatus::Stripped, true);
}

#[test]
fn projector_f4_qname_unknown_matrix_across_all_four_scopes() {
    // DESIGN §3 F4 unknown matrix: 11 attribute/QName forms crossed with empty, known-only (S),
    // uncertain-only (U), and mixed (S+U) scopes, plus same-element trailing declarations and
    // Empty scope expiration on advance.
    let cases = [
        ("empty", "", false, false),
        ("known_only", r#" mc:Ignorable="z""#, true, false),
        ("uncertain_only", r#" mc:Ignorable="missing""#, false, true),
        ("mixed", r#" mc:Ignorable="z missing""#, true, true),
    ];
    for (label, ign_attr, has_s, has_u) in cases {
        let xml = format!(
            r#"<w:r xmlns="urn:strip" xmlns:mc="{NS_MC}" xmlns:w="{NS_W}" xmlns:cx="{CHARTEX_2016_5_11}" xmlns:z="urn:strip" xmlns:y="urn:strip" xmlns:q="urn:other" xmlns:rst="urn:strip" xmlns:obs="&bad;" xmlns:eobs="&bad2;"{ign_attr}><w:p xmlns:rst="" a="1" absent:a="2" rst:a="3" obs:a="4" :a="5" y:a="6" w:a="7" mc:a="8" cx:a="9" q:a="10" xml:lang="en"/><w:p2 xmlns:="urn:strip" :a="1"/><w:p3 xmlns:="" :a="1"/><w:p4 xmlns:="&bad3;" :a="1"/><w:trail tr:a="1" xmlns:tr="urn:strip" mc:Ignorable="tr"/><w:after tr:a="1"/></w:r>"#
        );
        let mut proj = MceProjector::new(&xml);
        assert!(matches!(proj.next_event().expect("r"), ProjectedEvent::Event(Event::Start(_))));
        let p_elem = match proj.next_event().expect("w:p") {
            ProjectedEvent::Event(Event::Empty(e)) => e,
            _ => panic!("{label}: expected Empty(w:p)"),
        };

        let expected_unknown = if has_s || has_u { IgnorableScopeStatus::Unresolved } else { IgnorableScopeStatus::Kept };
        let expected_strip = if has_s {
            IgnorableScopeStatus::Stripped
        } else if has_u {
            IgnorableScopeStatus::Unresolved
        } else {
            IgnorableScopeStatus::Kept
        };
        let expected_other_bound = if has_u { IgnorableScopeStatus::Unresolved } else { IgnorableScopeStatus::Kept };

        for attr in p_elem.attributes() {
            let attr = attr.expect("attr");
            if attr.key.as_namespace_binding().is_some() {
                continue;
            }
            let got = proj.ignorable_attr_status(attr.key);
            let want = match attr.key.as_ref() {
                b"a" => IgnorableScopeStatus::Kept,
                b"absent:a" | b"rst:a" | b"obs:a" | b":a" => expected_unknown,
                b"y:a" => expected_strip,
                b"w:a" | b"mc:a" | b"cx:a" => IgnorableScopeStatus::Kept,
                b"q:a" | b"xml:lang" => expected_other_bound,
                other => panic!("{label}: unexpected attr {}", String::from_utf8_lossy(other)),
            };
            assert!(got == want, "{label}: attr {} mismatch", String::from_utf8_lossy(attr.key.as_ref()));
        }

        // Literal probe distinguishes unbound literal from unknown prefix.
        assert!(proj.probe_ignorable_uri_literal(b"urn:another") == expected_other_bound);
        assert!(proj.probe_ignorable_uri_literal(NS_MC.as_bytes()) == IgnorableScopeStatus::Kept);
        assert!(proj.probe_ignorable_uri_literal(NS_W.as_bytes()) == IgnorableScopeStatus::Kept);
        assert!(proj.probe_ignorable_uri_literal(CHARTEX_2016_5_11.as_bytes()) == IgnorableScopeStatus::Kept);

        // Empty-prefix forms: valid xmlns:="urn:strip", reset xmlns:="", and obscured xmlns:="&bad3;"
        // all resolve to Undeclared/Obscured (never Bound).
        for tag in ["p2", "p3", "p4"] {
            let ev = proj.next_event().expect(tag);
            let ProjectedEvent::Event(Event::Empty(_)) = ev else { panic!("{label}: expected {tag}") };
            assert!(proj.ignorable_attr_status(QName(b":a")) == expected_unknown, "{label}/{tag}: :a mismatch");
        }

        // Trailing same-element declaration on <trail/> applies immediately to tr:a, then vanishes on <after/>.
        assert!(matches!(proj.next_event().expect("trail"), ProjectedEvent::Event(Event::Empty(_))));
        assert!(proj.ignorable_attr_status(QName(b"tr:a")) == IgnorableScopeStatus::Stripped);
        assert!(matches!(proj.next_event().expect("after"), ProjectedEvent::Event(Event::Empty(_))));
        assert!(proj.ignorable_attr_status(QName(b"tr:a")) == expected_unknown);
        assert!(!proj.saw_unresolved(), "{label}: queries must never mutate saw_unresolved()");
    }
}

#[test]
fn projector_f4_repeated_alias_tokens_and_other_uri_local_rule_miss() {
    // 1 vs 5,000 `z y` Ignorable token pairs add zero URI hash, compare, or classify work.
    let run_pairs = |pairs: usize| {
        let pad = "a".repeat(16 * 1024);
        let uri = format!("urn:example:{pad}");
        let ign = std::iter::repeat_n("z y", pairs).collect::<Vec<_>>().join(" ");
        let xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="{uri}" xmlns:y="{uri}" mc:Ignorable="{ign}"><z:drop/><y:drop/></r>"#);
        let mut proj = MceProjector::with_deterministic_hashes(&xml, 10_000, 64);
        let steps = project_with_ref(&mut proj).expect("alias token pairs");
        assert_eq!(steps, vec![Step::Start(String::new(), "r".to_string()), Step::End(String::new(), "r".to_string())]);
        (proj.attr_namespace_work(), proj.scope_match_work())
    };
    let (a1, s1) = run_pairs(1);
    let (a5000, s5000) = run_pairs(5_000);
    assert_eq!(a1.long_uri_hash_calls, 2);
    assert_eq!(a5000.long_uri_hash_calls, 2);
    assert_eq!(a1.uri_eq_bytes, a5000.uri_eq_bytes);
    assert_eq!(s1.uri_class.classify_calls, 2);
    assert_eq!(s5000.uri_class.classify_calls, 2);

    // L4 isolated case: stripped URI with local ProcessContent rules only for another URI
    // hashes the incoming local once, probes local_index once, visits 0 log entries, and compares 0 bytes.
    let l4_xml = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:strip" xmlns:q="urn:other" mc:Ignorable="z" mc:ProcessContent="q:keep1 q:keep2"><z:missname/></r>"#
    );
    let mut proj = MceProjector::with_deterministic_hashes(&l4_xml, 1_000, 64);
    assert!(matches!(proj.next_event().expect("r"), ProjectedEvent::Event(Event::Start(_))));
    let after_root = proj.scope_match_work();
    assert!(matches!(proj.next_event().expect("end r"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    let end = proj.scope_match_work();
    assert_eq!(end.pc_match.wildcard_probes, 1);
    assert_eq!(end.pc_match.local_byte_hashes, 1);
    assert_eq!(end.pc_match.local_byte_hash_bytes, b"missname".len());
    assert_eq!(end.pc_match.local_index_probes, 1);
    assert_eq!(end.pc_match.local_index_hits, 0);
    assert_eq!(end.pc_match.log_entries_visited, 0);
    assert_eq!(end.pc_match.local_eq_bytes, 0);
    assert!(end.local_index_hash.finish_calls > after_root.local_index_hash.finish_calls);
    assert_eq!(end.local_index_hash.byte_hash_bytes, 0);
}

fn assert_f7_churn_end_work(proj: &MceProjector<'_>, siblings: usize, long_len: usize, seed_run: usize) {
    let end = proj.scope_match_work();
    assert_eq!(end.local_byte_hash.long_key_hash_calls, 1, "seed {seed_run}: long root local must never be rehashed");
    assert_eq!(end.local_byte_hash.long_key_hash_bytes, long_len);
    assert_eq!(end.local_index_hash.byte_hash_bytes, 0, "seed {seed_run}: local_index must hash fixed keys only");
    assert_eq!(end.local_index_hash.long_key_hash_calls, 0);
    assert_eq!(end.pc_install.long_local_eq_bytes, 0);
    assert_eq!(end.pc_match.long_local_eq_bytes, 0);
    assert_eq!(end.pc_restore.local_byte_hashes, 0, "restore must never hash local bytes");
    assert_eq!(end.pc_restore.local_eq_calls, 0, "restore must never compare local bytes");
    assert_eq!(end.pc_restore.local_eq_bytes, 0, "restore must never compare local bytes");
    assert_eq!(end.pc_restore.local_index_probes, 0, "restore must never probe find_local");
    assert_eq!(end.pc_restore.log_entries_visited, 0, "restore must never walk log chains");
    assert_eq!(end.pc_restore.local_payload_copies, 0);
    assert_eq!(end.pc_install.local_payload_copies, 1 + siblings * 27);
    assert_eq!(end.pc_restore.local_payload_drops, 1 + siblings * 27);
    assert_eq!(end.pc_restore.local_payload_dropped_bytes, end.pc_install.local_payload_copied_bytes);
    assert!(
        end.pc_restore.local_index_table_eqs >= end.pc_restore.local_payload_drops,
        "seed {seed_run}: every popped local must meter HashMap::entry PartialEq under PcPhase::Restore"
    );
    assert_eq!(end.unphased_table_eqs, 0, "seed {seed_run}: all PC table PartialEq calls must route through PcPhase");
    assert_eq!(proj.retention_stats().total_live_payload_bytes(), 0);
    assert!(proj.verify_scope_invariants().is_ok());
}

fn run_f7_churn_seed(xml: &str, siblings: usize, long_len: usize, seed_run: usize) {
    let mut proj = MceProjector::with_limits(xml, 10_000, 64);
    assert!(matches!(proj.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    let setup_scope = proj.scope_match_work();
    assert_eq!(setup_scope.pc_install.long_local_byte_hash_calls, 1, "seed {seed_run}: root long local hashed once");
    assert_eq!(setup_scope.pc_install.long_local_byte_hash_bytes, long_len);
    assert_eq!(setup_scope.pc_install.local_payload_copies, 1);
    assert_eq!(setup_scope.pc_install.local_payload_copied_bytes, long_len);
    let mut emitted_x = 0usize;
    loop {
        match proj.next_event().expect("f7 event") {
            ProjectedEvent::Event(Event::Empty(_)) => {
                emitted_x += 1;
                assert_eq!(proj.retention_stats().live_pc_local_entries, 28, "peak active local entries must be 28 at sibling {emitted_x}");
                assert!(proj.verify_scope_invariants().is_ok(), "scope invariants failed at sibling {emitted_x}");
            }
            ProjectedEvent::Event(Event::End(_)) => {
                let r = proj.retention_stats();
                assert_eq!(r.live_pc_local_entries, 0);
                assert_eq!(r.live_pc_local_payload_bytes, 0);
            }
            ProjectedEvent::Event(Event::Eof) => break,
            _ => panic!("unexpected event in F7 churn"),
        }
    }
    assert_eq!(emitted_x, siblings);
    assert_f7_churn_end_work(&proj, siblings, long_len, seed_run);
}

#[test]
fn projector_f7_27_rules_per_sibling_eliminates_survivor_rehash() {
    // DESIGN §3 F7: root installs one long local rule (L bytes), then N empty siblings each
    // install 27 distinct short rules (28 active at peak) and pop on advance. Must hash and
    // copy the long root rule ONCE at root setup with ZERO survivor reads across churn,
    // rebuilds, restores, and root close, independent of hash seed.
    let long_local = "a".repeat(32 * 1024);
    let siblings = 400usize;
    let mut xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:ProcessContent="z:{long_local}">"#);
    for i in 0..siblings {
        xml.push_str(r#"<x mc:ProcessContent=""#);
        for j in 0..27 {
            if j > 0 {
                xml.push(' ');
            }
            xml.push_str(&format!("z:x{i}_{j}"));
        }
        xml.push_str(r#""/>"#);
    }
    xml.push_str("</r>");

    for seed_run in 0..3 {
        run_f7_churn_seed(&xml, siblings, long_local.len(), seed_run);
    }
}

fn assert_forced_collision_work(work: &crate::mce::ScopeMatchWork, long_len: usize, buffered: bool) {
    // Wildcard set was non-empty inside <wrap>, proving real wildcard HashSet hashing occurred.
    assert!(work.wildcard_set_hash.finish_calls >= 3, "buffered={buffered}: real wildcard hashes expected");
    // Forced-collision chain visits must match exact bucket chains (never linear over the whole log):
    // z:aa (2), z:ab (1), y:aa (2), z:ac miss (2), z:s len-1 miss (0), q:aa (1), q:ab (1),
    // inside wrap: z:ad & z:any hit wildcard (0 local), q:any len-3 miss (0),
    // after pop: z:ad miss (2), z:any len-3 miss (0), z:long_name len-4096 hit (1) => 12 visits total.
    assert_eq!(work.pc_match.local_index_probes, 11, "buffered={buffered}: expected 11 local index probes");
    assert_eq!(work.pc_match.local_index_hits, 8, "buffered={buffered}: expected 8 local index bucket hits");
    assert_eq!(work.pc_match.log_entries_visited, 12, "buffered={buffered}: forced-collision chain visits must be exact");
    assert_eq!(work.pc_match.local_index_key_eqs, 12, "buffered={buffered}: key checks must match chain visits");
    assert_eq!(work.pc_match.local_eq_calls, 12, "buffered={buffered}: byte checks must match chain visits");
    // Long payload was only compared ONCE during match (for <z:{long_name}>), never by short probes!
    assert_eq!(work.pc_match.long_local_eq_bytes, long_len, "buffered={buffered}: short probes must never read long payload");
    assert_eq!(work.pc_match.local_eq_bytes, 11 * 2 + long_len, "buffered={buffered}: exact local comparison bytes");
    assert_eq!(work.pc_match.long_local_byte_hash_calls, 1);
    assert!(work.pc_match.wildcard_table_eqs >= work.pc_match.wildcard_hits, "buffered={buffered}: wildcard hits must meter HashSet PartialEq");
    assert!(work.pc_match.wildcard_hits >= 2, "buffered={buffered}: expected wildcard hits inside wrap");
    assert!(work.pc_match.local_index_table_eqs >= work.pc_match.local_index_hits, "buffered={buffered}: local hits must meter HashMap PartialEq");
    assert!(
        work.pc_restore.wildcard_table_eqs >= work.pc_restore.wildcard_removes,
        "buffered={buffered}: wildcard removes must meter HashSet PartialEq under PcPhase::Restore"
    );
    assert!(
        work.pc_restore.local_index_table_eqs >= work.pc_restore.local_index_updates + work.pc_restore.local_index_removes,
        "buffered={buffered}: local index restores must meter HashMap PartialEq under PcPhase::Restore"
    );
    assert_eq!(work.pc_restore.local_byte_hashes, 0);
    assert_eq!(work.pc_restore.local_eq_calls, 0);
    assert_eq!(work.pc_restore.local_eq_bytes, 0);
    assert_eq!(work.unphased_table_eqs, 0, "buffered={buffered}: no PC table PartialEq may bypass PcPhase");
}

#[test]
fn projector_f7_forced_collisions_rollback_and_broken_link_fallback() {
    // 1. Forced collisions across prefix, URI, and local byte hashes: exact byte verification
    //    separates equal-length colliding entries, distinct URIs, aliases, nested rules, and
    //    inner wildcards; short probes never read long colliding payloads; pop restores outer state.
    let long_name = "l".repeat(4 * 1024);
    let inner_body = format!(
        concat!(
            r#"<z:aa><m1/></z:aa>"#,
            r#"<z:ab><m2/></z:ab>"#,
            r#"<y:aa><m3/></y:aa>"#,
            r#"<z:ac><drop_ac/></z:ac>"#,
            r#"<z:s><drop_short/></z:s>"#,
            r#"<q:aa><m4/></q:aa>"#,
            r#"<q:ab><drop_qab/></q:ab>"#,
            r#"<wrap mc:ProcessContent="z:ad z:*">"#,
            r#"<z:ad><m5/></z:ad>"#,
            r#"<z:any><m6/></z:any>"#,
            r#"<q:any><drop_qany/></q:any>"#,
            r#"</wrap>"#,
            r#"<z:ad><drop_after_pop/></z:ad>"#,
            r#"<z:any><drop_after_pop2/></z:any>"#,
            r#"<z:{long_name}><m7/></z:{long_name}>"#,
        ),
        long_name = long_name
    );
    let expected_collision_steps = vec![
        Step::Start(String::new(), "r".to_string()),
        Step::Empty(String::new(), "m1".to_string()),
        Step::Empty(String::new(), "m2".to_string()),
        Step::Empty(String::new(), "m3".to_string()),
        Step::Empty(String::new(), "m4".to_string()),
        Step::Start(String::new(), "wrap".to_string()),
        Step::Empty(String::new(), "m5".to_string()),
        Step::Empty(String::new(), "m6".to_string()),
        Step::End(String::new(), "wrap".to_string()),
        Step::Empty(String::new(), "m7".to_string()),
        Step::End(String::new(), "r".to_string()),
    ];

    for buffered in [false, true] {
        let xml = if buffered {
            format!(
                r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:y="urn:z" xmlns:q="urn:q" mc:Ignorable="z q" mc:ProcessContent="z:aa z:ab q:aa y:aa z:{long_name}"><mc:AlternateContent><mc:Fallback>{inner_body}</mc:Fallback></mc:AlternateContent></r>"#
            )
        } else {
            format!(
                r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:y="urn:z" xmlns:q="urn:q" mc:Ignorable="z q" mc:ProcessContent="z:aa z:ab q:aa y:aa z:{long_name}">{inner_body}</r>"#
            )
        };
        let mut proj = MceProjector::with_forced_hash_collisions(&xml, 10_000, 64);
        let steps = project_with_ref(&mut proj).expect("forced collisions");
        assert_eq!(steps, expected_collision_steps, "buffered={buffered}");
        let work = proj.scope_match_work();
        assert_forced_collision_work(&work, long_name.len(), buffered);
        assert_eq!(proj.retention_stats().total_live_payload_bytes(), 0);
        assert!(proj.verify_scope_invariants().is_ok());
    }

    // 2. Controlled distinct-hash run: equal-length miss visits 0 log entries; unique hit visits 1.
    let controlled = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:aa z:ab"><z:xx/><z:aa><ok/></z:aa></r>"#);
    let mut det = MceProjector::with_deterministic_hashes(&controlled, 1_000, 64);
    assert_eq!(
        project_with_ref(&mut det).expect("controlled distinct hash"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Empty(String::new(), "ok".to_string()), Step::End(String::new(), "r".to_string())]
    );
    let det_work = det.scope_match_work();
    assert_eq!(det_work.pc_match.local_index_probes, 2);
    assert_eq!(det_work.pc_match.local_index_hits, 1);
    assert_eq!(det_work.pc_match.log_entries_visited, 1, "absent K must visit 0 entries and unique hit must visit 1");
    assert_eq!(det_work.pc_match.local_eq_bytes, 2);

    // 3. REVIEW Finding 5: broken log links (out-of-bounds, wildcard target, mismatched key,
    //    and non-decreasing cycle link) must withhold with ProcessContentScope instead of stripping.
    let broken_xml = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:q="urn:q" mc:Ignorable="z" mc:ProcessContent="q:* q:other z:aa"><z:aa><leak/></z:aa></r>"#
    );
    // Log layout: [0]=Wildcard(q), [1]=Local(q:other), [2]=Local(z:aa).
    for (label, bad_head) in [("out of bounds", 99usize), ("points to wildcard", 0usize), ("points to wrong key", 1usize)] {
        let mut p = MceProjector::new(&broken_xml);
        assert!(matches!(p.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
        let z_id = match p.probe_ignorable_uri_literal(b"urn:z") {
            IgnorableScopeStatus::Stripped => 3u64, // NS_MC=2, urn:z=3
            _ => panic!("expected z stripped"),
        };
        p.corrupt_local_index_head_for_test(z_id, b"aa", bad_head);
        assert!(p.verify_scope_invariants().is_err(), "{label}: invariant checker must detect broken head");
        assert!(
            matches!(p.next_event().expect("broken link withhold"), ProjectedEvent::Unresolved(UnresolvedReason::ProcessContentScope)),
            "{label}: broken log link must withhold with ProcessContentScope"
        );
    }

    // Cycle / non-decreasing prev link on a colliding chain: z:aa (idx 0) and z:ab (idx 1) under
    // forced collisions; corrupting idx 1's prev to 1 makes searching for z:aa hit prev_idx >= idx.
    let cycle_xml = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:aa z:ab"><z:aa><leak/></z:aa></r>"#);
    let mut p_cyc = MceProjector::with_forced_hash_collisions(&cycle_xml, 1_000, 64);
    assert!(matches!(p_cyc.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    p_cyc.corrupt_top_local_prev_for_test(1);
    assert!(p_cyc.verify_scope_invariants().is_err(), "cycle must fail invariant checker");
    assert!(
        matches!(p_cyc.next_event().expect("cycle withhold"), ProjectedEvent::Unresolved(UnresolvedReason::ProcessContentScope)),
        "non-decreasing prev link must withhold with ProcessContentScope"
    );
}

fn assert_duplicate_pc_capacity_limits(token: &str) {
    let rep_4095 = std::iter::repeat_n(token, 4_095).collect::<Vec<_>>().join(" ");
    let rep_4096 = std::iter::repeat_n(token, 4_096).collect::<Vec<_>>().join(" ");
    let expected_locals = if token == "z:*" { 0 } else { 1 };
    let xml_ok = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="{rep_4095}"><c mc:ProcessContent="{token}"><z:dup><ok/></z:dup></c></r>"#
    );
    let xml_dup_only_over = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="{rep_4096}"><c mc:ProcessContent="{token}"><z:dup><never/></z:dup></c></r>"#
    );
    let xml_partial_then_dup_over = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="{rep_4095}"><c mc:ProcessContent="z:partial {token}"><z:dup><never/></z:dup></c></r>"#
    );
    assert_eq!(
        project(&xml_ok).expect("4095+1 duplicate must succeed"),
        vec![
            Step::Start(String::new(), "r".to_string()),
            Step::Start(String::new(), "c".to_string()),
            Step::Empty(String::new(), "ok".to_string()),
            Step::End(String::new(), "c".to_string()),
            Step::End(String::new(), "r".to_string()),
        ],
        "token {token}: 4,095 + 1 duplicate must succeed"
    );

    // 2a. Duplicate alone after 4,096 must stop with Budget(Scope).
    let mut p_dup_only = MceProjector::new(&xml_dup_only_over);
    let steps_dup_only = project_with_ref(&mut p_dup_only).expect("4096+dup alone must stop");
    assert_eq!(
        steps_dup_only,
        vec![Step::Start(String::new(), "r".to_string()), Step::Budget("Scope")],
        "token {token}: duplicate alone at cap must stop"
    );
    assert!(p_dup_only.budget_exceeded() == Some(BudgetLimit::Scope));
    assert!(p_dup_only.verify_scope_invariants().is_ok());
    assert_eq!(p_dup_only.retention_stats().live_pc_local_entries, expected_locals);
    assert_eq!(p_dup_only.scope_match_work().pc_restore.local_payload_drops, 0);

    // 2b. Partial install (4,095 -> 4,096) followed by duplicate (4,097th) must stop and roll back `z:partial`.
    let mut p_partial_dup = MceProjector::new(&xml_partial_then_dup_over);
    let steps_partial = project_with_ref(&mut p_partial_dup).expect("4095+partial+dup must stop");
    assert_eq!(
        steps_partial,
        vec![Step::Start(String::new(), "r".to_string()), Step::Budget("Scope")],
        "token {token}: partial then duplicate over cap must stop"
    );
    assert!(p_partial_dup.budget_exceeded() == Some(BudgetLimit::Scope));
    assert!(p_partial_dup.verify_scope_invariants().is_ok());
    assert_eq!(p_partial_dup.retention_stats().live_pc_local_entries, expected_locals, "token {token}: z:partial must be rolled back");
    assert_eq!(
        p_partial_dup.scope_match_work().pc_restore.local_payload_drops,
        1,
        "token {token}: z:partial must actually install and then drop on rollback"
    );
}

#[test]
fn projector_capacity_limits_duplicates_and_partial_rollback() {
    // 1. Spread 4,096 distinct strip URIs across legal tags (<= 250 decls/tag): alias and
    //    protected URIs are accepted at 4,096, while the 4,097th distinct strip ID stops with
    //    BudgetExceeded(Scope), restores pre-install MCE state, and latches.
    let mut open_tags = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}" xmlns:cx="{CHARTEX_2016_5_11}">"#);
    let mut close_tags = String::from("</r>");
    let mut next_idx = 0usize;
    while next_idx < 4_096 {
        let batch = (4_096 - next_idx).min(250);
        open_tags.push_str("<b");
        let mut ign_list = String::new();
        for k in 0..batch {
            let id = next_idx + k;
            open_tags.push_str(&format!(r#" xmlns:p{id}="urn:s:{id}""#));
            if k > 0 {
                ign_list.push(' ');
            }
            ign_list.push_str(&format!("p{id}"));
        }
        open_tags.push_str(&format!(r#" mc:Ignorable="{ign_list}">"#));
        close_tags.insert_str(0, "</b>");
        next_idx += batch;
    }
    // At exactly 4,096 distinct strip IDs: alias of urn:s:0 + protected NS_W/NS_MC/cx are accepted.
    let ok_at_cap = format!(r#"{open_tags}<c xmlns:alias0="urn:s:0" mc:Ignorable="alias0 w mc cx"><alias0:gone/><w:ok/></c>{close_tags}"#);
    let mut p_ok = MceProjector::with_limits(&ok_at_cap, 10_000, 64);
    let mut saw_w_ok = false;
    loop {
        match p_ok.next_event().expect("4096 cap with alias") {
            ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"ok" => saw_w_ok = true,
            ProjectedEvent::Event(Event::Eof) => break,
            ProjectedEvent::BudgetExceeded(b) => panic!("unexpected budget limit {}", b.description()),
            _ => {}
        }
    }
    assert!(saw_w_ok);
    assert!(p_ok.budget_exceeded().is_none());

    // Adding a 4,097th distinct strip ID triggers BudgetExceeded(Scope), restores pre-install MCE
    // state (including rolling back any partial ProcessContent installed on the same tag), and latches.
    let over_cap = format!(r#"{open_tags}<c xmlns:extra="urn:s:4096" mc:ProcessContent="p0:rolled" mc:Ignorable="extra"><w:never/></c>{close_tags}"#);
    let mut p_over = MceProjector::with_limits(&over_cap, 10_000, 64);
    let mut hit_scope = false;
    loop {
        match p_over.next_event().expect("4097 strip cap") {
            ProjectedEvent::BudgetExceeded(BudgetLimit::Scope) => {
                hit_scope = true;
                break;
            }
            ProjectedEvent::Event(Event::Eof) => break,
            _ => {}
        }
    }
    assert!(hit_scope, "4,097th distinct strip ID must hit BudgetExceeded(Scope)");
    assert!(p_over.budget_exceeded() == Some(BudgetLimit::Scope));
    assert_eq!(p_over.retention_stats().live_pc_local_entries, 0, "partial ProcessContent before Scope stop must roll back");
    assert!(p_over.verify_scope_invariants().is_ok());
    assert!(matches!(p_over.next_event().expect("latched eof"), ProjectedEvent::Event(Event::Eof)));

    // 2. Duplicate ProcessContent occurrences consume capacity:
    //    - 4,095 + 1 duplicate on child succeeds;
    //    - 4,096 + duplicate ALONE on child stops (proves already-active duplicates are rejected at cap);
    //    - 4,095 + `z:partial <dup>` on child installs `z:partial` (taking count to 4,096), then
    //      `<dup>` stops and rolls back `z:partial`.
    for token in ["z:dup", "z:*"] {
        assert_duplicate_pc_capacity_limits(token);
    }

    // 3. A local rule is never elided even when a wildcard for the same URI is already active.
    let wc_and_local = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:* z:keep"><z:keep><ok/></z:keep></r>"#);
    let mut p_wl = MceProjector::new(&wc_and_local);
    assert!(matches!(p_wl.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    let r_wl = p_wl.retention_stats();
    assert_eq!(r_wl.live_pc_wildcard_entries, 1);
    assert_eq!(r_wl.live_pc_local_entries, 1, "local rule must not be elided when wildcard is present");
    assert!(p_wl.verify_scope_invariants().is_ok());
}

#[test]
fn projector_f2_malformed_control_values_and_replay() {
    // Non-char &#xFFFF; in ProcessContent, malformed Requires variants (direct and inside Fallback replay),
    // and operative char-ref mixed tokens.
    let pc_ffff = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:x &#xFFFF;"><z:x><marker/></z:x></r>"#);
    assert_eq!(
        project(&pc_ffff).expect("ProcessContent &#xFFFF;"),
        vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ProcessContentScope"), Step::End(String::new(), "r".to_string())]
    );

    for bad_req in ["&#119; &#1;", "&#119; &#xD800;", "w &ent;"] {
        let direct = format!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><mc:AlternateContent><mc:Choice Requires="{bad_req}"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></r>"#
        );
        let replay = format!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Choice Requires="{bad_req}"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent></r>"#
        );
        for xml in [direct, replay] {
            assert_eq!(
                project(&xml).expect("bad Requires"),
                vec![Step::Start(String::new(), "r".to_string()), Step::Unresolved("ChoiceRequires"), Step::End(String::new(), "r".to_string())],
                "Requires={bad_req:?} must fail closed"
            );
        }
    }
    // Raw literal `<` on a swallowed Choice wrapper remains an XML syntax error (direct and replay).
    let lt_direct = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><mc:AlternateContent><mc:Choice Requires="w <"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></r>"#
    );
    let lt_replay = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}"><mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Choice Requires="w <"><c/></mc:Choice><mc:Fallback><fb/></mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent></r>"#
    );
    for xml in [lt_direct, lt_replay] {
        let mut p = MceProjector::new(&xml);
        assert!(matches!(p.next_event().expect("r"), ProjectedEvent::Event(Event::Start(_))));
        assert!(matches!(p.next_event(), Err(XmlError::Io(ref e)) if e.kind() == std::io::ErrorKind::InvalidData));
    }

    // Operative character references in mixed valid + missing lists still unwrap known matches.
    let op_mixed = format!(
        r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="&#122; missing" mc:ProcessContent="z&#58;* missing:x"><z:x><marker/></z:x></r>"#
    );
    assert_eq!(
        project(&op_mixed).expect("operative char-ref mixed list"),
        vec![
            Step::Start(String::new(), "r".to_string()),
            Step::Empty(String::new(), "marker".to_string()),
            Step::End(String::new(), "r".to_string()),
        ]
    );
}

#[test]
fn projector_f3_real_mc_empty_prefix_both_orders_and_replay() {
    // DESIGN §3 F3: real NS_MC on `xmlns:=` must never replace an unresolved default namespace
    // on `<AlternateContent>`, in either declaration order, direct or replayed in Fallback.
    let order_a = format!(
        r#"<AlternateContent xmlns="&#1;" xmlns:="{NS_MC}"><mc:Choice Requires="w"><choice/></mc:Choice><mc:Fallback><fb/></mc:Fallback></AlternateContent>"#
    );
    let order_b = format!(
        r#"<AlternateContent xmlns:="{NS_MC}" xmlns="&#1;"><mc:Choice Requires="w"><choice/></mc:Choice><mc:Fallback><fb/></mc:Fallback></AlternateContent>"#
    );
    for (label, ac) in [("default-first", order_a), ("empty-prefix-first", order_b)] {
        let direct = format!(r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}">{ac}</r>"#);
        let replay = format!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:w="{NS_W}" xmlns:mac="{NS_MAC11}"><mc:AlternateContent><mc:Choice Requires="mac"/><mc:Fallback>{ac}</mc:Fallback></mc:AlternateContent></r>"#
        );
        for (mode, xml) in [("direct", direct), ("replay", replay)] {
            assert_eq!(
                project(&xml).expect("real MC F3"),
                vec![
                    Step::Start(String::new(), "r".to_string()),
                    Step::Unresolved("UnresolvedAlternateContent"),
                    Step::End(String::new(), "r".to_string()),
                ],
                "{label}/{mode}: real NS_MC on empty named prefix must not resolve AlternateContent"
            );
        }
    }
}

const CLASS_STRIP: (bool, bool, bool) = (false, false, false);
const CLASS_KEEP_SUPPORTED: (bool, bool, bool) = (false, true, true);
const CLASS_MC: (bool, bool, bool) = (true, false, false);
const CLASS_KEEP_ONLY: (bool, bool, bool) = (false, true, false);

fn live_uri_slots(proj: &MceProjector<'_>) -> Vec<(usize, crate::xml::UriHandle)> {
    let high_water = proj.retention_stats().table.uri_slot_high_water;
    (0..high_water).filter_map(|idx| proj.live_uri_slot(idx).map(|handle| (idx, handle))).collect()
}

fn uri_policy_bits(handle: crate::xml::UriHandle) -> (bool, bool, bool) {
    (handle.is_mc(), handle.is_ignorable_keep(), handle.is_requires_supported())
}

fn assert_recycled_slot_start(
    proj: &MceProjector<'_>,
    local_str: &str,
    steady_uri_meta_cap: Option<usize>,
    active_checks: &mut usize,
    slot0_history: &mut Vec<(u64, (bool, bool, bool))>,
    slot1_ids: &mut Vec<u64>,
) {
    let ret = proj.retention_stats();
    let slots = live_uri_slots(proj);
    let observed: Vec<(usize, (bool, bool, bool))> = slots.iter().map(|&(i, h)| (i, uri_policy_bits(h))).collect();
    match local_str {
        "r" => {
            assert_eq!(ret.table.live_uri_slot_count, 0);
            assert_eq!(ret.table.uri_slot_high_water, 0);
            assert!(slots.is_empty());
        }
        "c1" | "c2" | "c4" | "c5" => {
            *active_checks += 1;
            let expected_slot0 = match local_str {
                "c2" => CLASS_KEEP_SUPPORTED,
                "c4" => CLASS_KEEP_ONLY,
                _ => CLASS_STRIP,
            };
            assert_eq!(ret.table.live_uri_slot_count, 2, "{local_str}: expected 2 live dynamic URI slots");
            assert_eq!(ret.table.uri_slot_high_water, 2, "{local_str}: must reuse slots 0..2 without appending");
            assert_eq!(observed, vec![(0, expected_slot0), (1, CLASS_MC)], "{local_str}: unexpected slot indices/classes");
            slot0_history.push((slots[0].1.id(), uri_policy_bits(slots[0].1)));
            slot1_ids.push(slots[1].1.id());
            if let Some(cap) = steady_uri_meta_cap {
                assert_eq!(ret.table.uri_metadata_capacity_bytes, cap, "{local_str}: freed URI slots must be reused without growing uri_slots");
            }
        }
        "c3" => {
            *active_checks += 1;
            assert_eq!(ret.table.live_uri_slot_count, 1, "c3: NS_MC must occupy one freshly acquired recycled slot");
            assert_eq!(ret.table.uri_slot_high_water, 2, "c3: NS_MC must reuse freed slot 0 without appending");
            assert_eq!(observed, vec![(0, CLASS_MC)], "c3: NS_MC must reuse slot 0 previously held by NS_W");
            slot0_history.push((slots[0].1.id(), uri_policy_bits(slots[0].1)));
            let cap = steady_uri_meta_cap.expect("steady capacity established after first sep");
            assert_eq!(ret.table.uri_metadata_capacity_bytes, cap, "c3: NS_MC must reuse freed slot");
        }
        _ => {}
    }
}

fn assert_recycled_slot_sep(proj: &MceProjector<'_>, idle_checks: &mut usize, steady_uri_meta_cap: &mut Option<usize>) {
    // Deferred pop from closing c1..c5 has already run before reading <sep/>.
    *idle_checks += 1;
    let ret = proj.retention_stats();
    assert_eq!(ret.table.live_uri_slot_count, 0, "sep #{idle_checks}: all child URI slots must be freed");
    assert_eq!(ret.table.uri_slot_high_water, 2, "sep #{idle_checks}: slot vector high-water must stay at 2");
    assert!(live_uri_slots(proj).is_empty(), "sep #{idle_checks}: no slot may remain occupied");
    assert_eq!(ret.table.live_uri_payload_bytes, 0, "sep #{idle_checks}: zero live URI payload bytes");
    assert_eq!(ret.table.uri_payload_alloc.alloc_count, ret.table.uri_payload_alloc.drop_count);
    match *steady_uri_meta_cap {
        None => *steady_uri_meta_cap = Some(ret.table.uri_metadata_capacity_bytes),
        Some(cap) => assert_eq!(ret.table.uri_metadata_capacity_bytes, cap, "sep #{idle_checks}: URI table capacity must stay flat as slots recycle"),
    }
}

#[test]
fn projector_f9_recycled_uri_slot_reclassifies_for_new_bytes() {
    // DESIGN §3 F8/F9: recycle freed dynamic URI slot 0 across all 4 distinct MCE policy classes
    // over 5 child scopes (Strip -> NS_W [Keep+Supported] -> NS_MC [MC] -> chartex 2016/5/11
    // [Keep-only] -> Strip) without keeping root NS_MC alive. Ordering `xmlns:a` before `xmlns:mc`
    // places `a` in slot 0 (and `mc` in slot 1) so c3's sole `xmlns:a="{NS_MC}"` directly reuses
    // slot 0 from NS_W and c4 replaces NS_MC in slot 0 with chartex. Asserts exact occupied slot
    // indices, slot high-water mark == 2 (catching spare-capacity appends), strictly increasing
    // dynamic handle IDs per slot, and fresh classification on every acquisition.
    let xml = format!(
        concat!(
            r#"<r>"#,
            r#"<c1 xmlns:a="urn:strip-1" xmlns:mc="{NS_MC}" mc:Ignorable="a"><a:gone/></c1><sep/>"#,
            r#"<c2 xmlns:a="{NS_W}" xmlns:mc="{NS_MC}" mc:Ignorable="a"><a:kept/><mc:AlternateContent><mc:Choice Requires="a"><a:fromW/></mc:Choice><mc:Fallback><a:no/></mc:Fallback></mc:AlternateContent></c2><sep/>"#,
            r#"<c3 xmlns:a="{NS_MC}"><a:AlternateContent><a:Fallback><okMc/></a:Fallback></a:AlternateContent></c3><sep/>"#,
            r#"<c4 xmlns:a="{CHARTEX_2016_5_11}" xmlns:mc="{NS_MC}" mc:Ignorable="a"><a:keptCx/><mc:AlternateContent><mc:Choice Requires="a"><a:no/></mc:Choice><mc:Fallback><fbCx/></mc:Fallback></mc:AlternateContent></c4><sep/>"#,
            r#"<c5 xmlns:a="urn:strip-2" xmlns:mc="{NS_MC}" mc:Ignorable="a"><a:gone2/></c5><sep/>"#,
            r#"</r>"#,
        ),
        NS_MC = NS_MC,
        NS_W = NS_W,
        CHARTEX_2016_5_11 = CHARTEX_2016_5_11,
    );
    let mut proj = MceProjector::new(&xml);
    let mut steps = Vec::new();
    let mut idle_checks = 0usize;
    let mut active_checks = 0usize;
    let mut steady_uri_meta_cap: Option<usize> = None;
    let mut slot0_history: Vec<(u64, (bool, bool, bool))> = Vec::new();
    let mut slot1_ids: Vec<u64> = Vec::new();
    loop {
        match proj.next_event().expect("recycled slot") {
            ProjectedEvent::Event(Event::Eof) => break,
            ProjectedEvent::Event(Event::Start(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                let local_str = String::from_utf8_lossy(local.as_ref()).into_owned();
                assert_recycled_slot_start(&proj, &local_str, steady_uri_meta_cap, &mut active_checks, &mut slot0_history, &mut slot1_ids);
                steps.push(Step::Start(ns_label(ns), local_str));
            }
            ProjectedEvent::Event(Event::Empty(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                let local_str = String::from_utf8_lossy(local.as_ref()).into_owned();
                if local_str == "sep" {
                    assert_recycled_slot_sep(&proj, &mut idle_checks, &mut steady_uri_meta_cap);
                }
                steps.push(Step::Empty(ns_label(ns), local_str));
            }
            ProjectedEvent::Event(Event::End(e)) => {
                let (ns, local) = resolve_element(proj.resolver(), e.name());
                steps.push(Step::End(ns_label(ns), String::from_utf8_lossy(local.as_ref()).into_owned()));
            }
            ProjectedEvent::Unresolved(r) => steps.push(Step::Unresolved(reason_label(r))),
            ProjectedEvent::BudgetExceeded(b) => steps.push(Step::Budget(budget_label(b))),
            ProjectedEvent::Event(_) => {}
        }
    }
    assert_eq!(active_checks, 5);
    assert_eq!(idle_checks, 5);
    assert!(!proj.saw_unresolved());
    // Slot 0 recycled through all 4 distinct MCE policy classes across 5 children (and back to Strip)
    // with 5 strictly increasing dynamic handle IDs; slot 1 recycled across 4 MC acquisitions.
    let slot0_classes: Vec<(bool, bool, bool)> = slot0_history.iter().map(|&(_, cls)| cls).collect();
    assert_eq!(slot0_classes, vec![CLASS_STRIP, CLASS_KEEP_SUPPORTED, CLASS_MC, CLASS_KEEP_ONLY, CLASS_STRIP]);
    assert!(slot0_history.windows(2).all(|w| w[0].0 < w[1].0), "slot 0 must receive a fresh handle ID each child: {slot0_history:?}");
    assert_eq!(slot1_ids.len(), 4);
    assert!(slot1_ids.windows(2).all(|w| w[0] < w[1]), "slot 1 must receive a fresh handle ID each child: {slot1_ids:?}");
    let ret = proj.retention_stats();
    // 9 dynamic URI acquisitions across 5 children (c1: 2, c2: 2, c3: 1 fresh NS_MC, c4: 2, c5: 2),
    // all served within slot indices 0..2 via free-list reuse, each freshly classified.
    assert_eq!(ret.table.uri_slot_high_water, 2);
    assert_eq!(ret.table.uri_payload_alloc.alloc_count, 9);
    assert_eq!(ret.table.uri_payload_alloc.drop_count, 9);
    assert_eq!(proj.scope_match_work().uri_class.classify_calls, 9);
    assert_eq!(ret.total_live_payload_bytes(), 0);
    assert_eq!(
        steps,
        vec![
            Step::Start(String::new(), "r".to_string()),
            Step::Start(String::new(), "c1".to_string()),
            Step::End(String::new(), "c1".to_string()),
            Step::Empty(String::new(), "sep".to_string()),
            Step::Start(String::new(), "c2".to_string()),
            Step::Empty(NS_W.to_string(), "kept".to_string()),
            Step::Empty(NS_W.to_string(), "fromW".to_string()),
            Step::End(String::new(), "c2".to_string()),
            Step::Empty(String::new(), "sep".to_string()),
            Step::Start(String::new(), "c3".to_string()),
            Step::Empty(String::new(), "okMc".to_string()),
            Step::End(String::new(), "c3".to_string()),
            Step::Empty(String::new(), "sep".to_string()),
            Step::Start(String::new(), "c4".to_string()),
            Step::Empty(CHARTEX_2016_5_11.to_string(), "keptCx".to_string()),
            Step::Empty(String::new(), "fbCx".to_string()),
            Step::End(String::new(), "c4".to_string()),
            Step::Empty(String::new(), "sep".to_string()),
            Step::Start(String::new(), "c5".to_string()),
            Step::End(String::new(), "c5".to_string()),
            Step::Empty(String::new(), "sep".to_string()),
            Step::End(String::new(), "r".to_string()),
        ]
    );
}

#[test]
fn projector_f7_forced_collision_chain_visits_exact_per_probe() {
    // Minor 4: pin exact forced-collision chain visits for head hit, tail hit, equal-length miss,
    // different-length absent-key bypass, distinct-URI chain isolation, and long-local isolation.
    let long_name = "l".repeat(4 * 1024);
    let xml = format!(
        concat!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" xmlns:q="urn:q" mc:Ignorable="z q" "#,
            r#"mc:ProcessContent="z:aa z:ab z:ac z:{long_name} q:aa">"#,
            r#"<z:ac><m1/></z:ac>"#,
            r#"<z:aa><m2/></z:aa>"#,
            r#"<z:zz/>"#,
            r#"<z:xxx/>"#,
            r#"<q:aa><m3/></q:aa>"#,
            r#"<z:{long_name}><m4/></z:{long_name}>"#,
            r#"</r>"#,
        ),
        NS_MC = NS_MC,
        long_name = long_name,
    );
    let mut proj = MceProjector::with_forced_hash_collisions(&xml, 1_000, 64);
    assert!(matches!(proj.next_event().expect("root"), ProjectedEvent::Event(Event::Start(_))));
    let mut prev = proj.scope_match_work().pc_match;
    let delta = |cur: &crate::mce::PcPhaseCounters, old: &crate::mce::PcPhaseCounters| {
        (
            cur.local_index_probes - old.local_index_probes,
            cur.local_index_hits - old.local_index_hits,
            cur.log_entries_visited - old.log_entries_visited,
            cur.local_index_key_eqs - old.local_index_key_eqs,
            cur.local_eq_calls - old.local_eq_calls,
            cur.local_eq_bytes - old.local_eq_bytes,
            cur.long_local_eq_bytes - old.long_local_eq_bytes,
        )
    };

    // 1. Head hit on 3-entry chain [z:ac -> z:ab -> z:aa]
    assert!(matches!(proj.next_event().expect("m1"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m1"));
    let cur = proj.scope_match_work().pc_match;
    assert_eq!(delta(&cur, &prev), (1, 1, 1, 1, 1, 2, 0), "head hit must visit 1 entry");
    prev = cur;

    // 2. Tail hit on 3-entry chain [z:ac -> z:ab -> z:aa]
    assert!(matches!(proj.next_event().expect("m2"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m2"));
    let cur = proj.scope_match_work().pc_match;
    assert_eq!(delta(&cur, &prev), (1, 1, 3, 3, 3, 6, 0), "tail hit must visit all 3 chain entries");
    prev = cur;

    // 3. Equal-length miss (<z:zz/>: 3 visits) + different-length miss (<z:xxx/>: 0 visits) + q:aa (1 visit on q's isolated chain)
    assert!(matches!(proj.next_event().expect("m3"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m3"));
    let cur = proj.scope_match_work().pc_match;
    assert_eq!(delta(&cur, &prev), (3, 2, 4, 4, 4, 8, 0), "miss(3) + diff-len miss(0) + q:aa(1) = 4 visits, 0 long reads");
    prev = cur;

    // 4. Long hit (<z:long_name>: 1 visit on its length-4096 chain, never touching the 3 short entries)
    assert!(matches!(proj.next_event().expect("m4"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m4"));
    let cur = proj.scope_match_work().pc_match;
    assert_eq!(delta(&cur, &prev), (1, 1, 1, 1, 1, long_name.len(), long_name.len()), "long hit visits only its own 1-entry chain");

    assert!(matches!(proj.next_event().expect("end r"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eq!(proj.retention_stats().total_live_payload_bytes(), 0);
    assert!(proj.verify_scope_invariants().is_ok());
}

#[test]
fn projector_live_binding_cap_reaches_depth_plus_one_times_256() {
    // Low 8: the reader pushes namespace declarations before handle_open checks open_depth >= max_depth,
    // and an Event::Empty can sit beneath `max_depth` open elements, so live bindings reach
    // `(max_depth + 1) * 256` (131,328 at default depth 512, not 131,072).
    let depth = 4usize;
    let per_elem = 256usize;
    let mut xml = String::new();
    let mut id = 0usize;
    for _ in 0..depth {
        xml.push_str("<e");
        for _ in 0..per_elem {
            xml.push_str(&format!(r#" xmlns:p{id}="urn:u:{id}""#));
            id += 1;
        }
        xml.push('>');
    }
    // Empty element sitting beneath `depth` open elements adds a (depth + 1)-th active declaration level.
    xml.push_str("<leaf");
    for _ in 0..per_elem {
        xml.push_str(&format!(r#" xmlns:p{id}="urn:u:{id}""#));
        id += 1;
    }
    xml.push_str("/>");
    for _ in 0..depth {
        xml.push_str("</e>");
    }

    let mut proj = MceProjector::with_limits(&xml, 10_000, depth);
    for _ in 0..depth {
        assert!(matches!(proj.next_event().expect("open e"), ProjectedEvent::Event(Event::Start(_))));
    }
    assert!(matches!(proj.next_event().expect("leaf"), ProjectedEvent::Event(Event::Empty(_))));
    let peak = proj.retention_stats().table;
    let expected_live = (depth + 1) * per_elem;
    assert_eq!(peak.live_uri_slot_count, expected_live);
    assert_eq!(peak.live_prefix_slot_count, expected_live);
    assert_eq!((crate::Limits::default().depth + 1) * per_elem, 131_328);

    for _ in 0..depth {
        assert!(matches!(proj.next_event().expect("close e"), ProjectedEvent::Event(Event::End(_))));
    }
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    assert_eof_retention_clean(&proj);
}

fn assert_forced_table_install_work(work: &ScopeMatchWork) {
    // Installing 4 colliding wildcards costs 0+1+2+3=6 table eqs; duplicate `b:*` adds 1..=4.
    assert_eq!(work.pc_install.wildcard_inserts, 4);
    assert!((7..=10).contains(&work.pc_install.wildcard_table_eqs), "install wildcard_table_eqs={}", work.pc_install.wildcard_table_eqs);
    // Installing 4 distinct colliding LocalRuleKeys costs 2*(0+1+2+3)=12 (find_local get + insert); duplicate `e:r2` adds 1..=4.
    assert_eq!(work.pc_install.local_index_updates, 4);
    assert_eq!(work.pc_install.local_payload_copies, 4);
    assert!((13..=16).contains(&work.pc_install.local_index_table_eqs), "install local_index_table_eqs={}", work.pc_install.local_index_table_eqs);
    assert_eq!(work.unphased_table_eqs, 0);
}

fn assert_forced_table_match_work(after_m1: &ScopeMatchWork, after_m2: &ScopeMatchWork) {
    assert_eq!(after_m1.pc_match.wildcard_probes, 2);
    assert_eq!(after_m1.pc_match.wildcard_hits, 1);
    assert!((5..=8).contains(&after_m1.pc_match.wildcard_table_eqs), "miss(4)+hit(1..=4), got {}", after_m1.pc_match.wildcard_table_eqs);
    assert_eq!(after_m1.pc_match.local_index_probes, 1);
    assert_eq!(after_m1.pc_match.local_index_hits, 0);
    assert_eq!(after_m1.pc_match.log_entries_visited, 0);
    assert_eq!(after_m1.pc_match.local_index_table_eqs, 4, "forced-collision local miss must meter all 4 HashMap PartialEq checks");

    assert_eq!(after_m2.pc_match.wildcard_probes, 3);
    assert_eq!(after_m2.pc_match.wildcard_hits, 1);
    assert_eq!(after_m2.pc_match.wildcard_table_eqs - after_m1.pc_match.wildcard_table_eqs, 4);
    assert_eq!(after_m2.pc_match.local_index_probes, 2);
    assert_eq!(after_m2.pc_match.local_index_hits, 1);
    assert_eq!(after_m2.pc_match.log_entries_visited, 1);
    let r2_table_eqs = after_m2.pc_match.local_index_table_eqs - after_m1.pc_match.local_index_table_eqs;
    assert!((1..=4).contains(&r2_table_eqs), "forced-collision local hit must meter 1..=4 HashMap PartialEq checks, got {r2_table_eqs}");
    assert_eq!(after_m2.pc_restore.wildcard_table_eqs, 0);
    assert_eq!(after_m2.pc_restore.local_index_table_eqs, 0);
}

fn assert_forced_table_restore_work(work: &ScopeMatchWork) {
    assert_eq!(work.pc_restore.wildcard_removes, 4);
    assert!(work.pc_restore.wildcard_table_eqs >= 4, "restore wildcard_table_eqs={}", work.pc_restore.wildcard_table_eqs);
    assert_eq!(work.pc_restore.local_index_removes, 4);
    assert_eq!(work.pc_restore.local_index_updates, 0);
    assert!(work.pc_restore.local_index_table_eqs >= 4, "restore local_index_table_eqs={}", work.pc_restore.local_index_table_eqs);
    assert_eq!(work.pc_restore.local_payload_drops, 4);
    assert_eq!(work.pc_restore.local_payload_dropped_bytes, 8);
    assert_eq!(work.pc_restore.local_byte_hashes, 0);
    assert_eq!(work.pc_restore.local_eq_calls, 0);
    assert_eq!(work.pc_restore.local_eq_bytes, 0);
    assert_eq!(work.pc_restore.log_entries_visited, 0);
    assert_eq!(work.pc_restore.local_payload_copies, 0);
    assert_eq!(work.unphased_table_eqs, 0);
}

#[test]
fn projector_f8_pc_table_partial_eq_metered_across_install_match_and_restore() {
    // Item 4 sub-items (ii) & (iii): meter actual HashSet/HashMap PartialEq calls for
    // process_content_wildcards and LocalRuleKey across Install, Match, and Restore phases,
    // including forced bucket collisions where misses run table PartialEq with zero hits.
    let xml = format!(
        concat!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:a="urn:a" xmlns:b="urn:b" xmlns:c="urn:c" xmlns:d="urn:d" xmlns:e="urn:e" mc:Ignorable="a b c d e">"#,
            r#"<scope mc:ProcessContent="a:* b:* c:* d:* b:* e:r1 e:r2 e:r3 e:r4 e:r2">"#,
            r#"<e:miss/>"#,
            r#"<c:hit><m1/></c:hit>"#,
            r#"<e:r2><m2/></e:r2>"#,
            r#"</scope>"#,
            r#"</r>"#,
        ),
        NS_MC = NS_MC,
    );
    let mut proj = MceProjector::with_forced_pc_table_hash_collisions(&xml, 1_000, 64);
    assert!(matches!(proj.next_event().expect("r"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(proj.next_event().expect("scope"), ProjectedEvent::Event(Event::Start(_))));

    let after_install = proj.scope_match_work();
    // Test-only invariant check must not mutate PartialEq or phase counters.
    assert!(proj.verify_scope_invariants().is_ok());
    assert!(proj.scope_match_work() == after_install, "verify_scope_invariants must not pollute PartialEq counters");
    assert_forced_table_install_work(&after_install);

    assert!(matches!(proj.next_event().expect("m1"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m1"));
    let after_m1 = proj.scope_match_work();
    assert!(matches!(proj.next_event().expect("m2"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m2"));
    let after_m2 = proj.scope_match_work();
    assert_forced_table_match_work(&after_m1, &after_m2);

    assert!(matches!(proj.next_event().expect("end scope"), ProjectedEvent::Event(Event::End(_))));
    assert_forced_table_restore_work(&proj.scope_match_work());

    assert!(matches!(proj.next_event().expect("end r"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    let ret = proj.retention_stats();
    assert_eq!(ret.pc_local_payload_alloc.alloc_count, 4);
    assert_eq!(ret.pc_local_payload_alloc.drop_count, 4);
    assert_eq!(ret.pc_local_payload_alloc.alloc_bytes, 8);
    assert_eq!(ret.pc_local_payload_alloc.drop_bytes, 8);
    assert_eof_retention_clean(&proj);
}

fn assert_restore_phase_clean(work: &ScopeMatchWork, expected_updates: usize, expected_removes: usize, expected_drops: usize, expected_bytes: usize) {
    assert_eq!(work.pc_restore.wildcard_removes, 1);
    assert_eq!(work.pc_restore.wildcard_table_eqs, 1);
    assert_eq!(work.pc_restore.local_index_updates, expected_updates);
    assert_eq!(work.pc_restore.local_index_removes, expected_removes);
    assert_eq!(work.pc_restore.local_index_table_eqs, expected_updates + expected_removes);
    assert_eq!(work.pc_restore.local_payload_drops, expected_drops);
    assert_eq!(work.pc_restore.local_payload_dropped_bytes, expected_bytes);
    assert_eq!(work.pc_restore.local_byte_hashes, 0);
    assert_eq!(work.pc_restore.local_eq_calls, 0);
    assert_eq!(work.pc_restore.local_eq_bytes, 0);
    assert_eq!(work.pc_restore.log_entries_visited, 0);
    assert_eq!(work.unphased_table_eqs, 0);
}

#[test]
fn projector_f8_pc_phase_restore_routes_head_update_remove_and_wildcard_separately() {
    // Item 4 sub-item (iii): verify PcPhase::Restore routes wildcard remove, local head update
    // (prev = Some), local head remove (prev = None), and payload release into pc_restore without
    // bleeding into pc_install, pc_match, or unphased table equality.
    let xml = format!(
        concat!(
            r#"<r xmlns:mc="{NS_MC}" xmlns:z="urn:z" mc:Ignorable="z" mc:ProcessContent="z:aa">"#,
            r#"<c mc:ProcessContent="z:ab z:*"><z:any><m1/></z:any></c>"#,
            r#"<z:aa><m2/></z:aa><z:ab/>"#,
            r#"</r>"#,
        ),
        NS_MC = NS_MC,
    );
    let mut proj = MceProjector::with_forced_hash_collisions(&xml, 1_000, 64);
    assert!(matches!(proj.next_event().expect("r"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(proj.next_event().expect("c"), ProjectedEvent::Event(Event::Start(_))));
    assert!(matches!(proj.next_event().expect("m1"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m1"));
    let before_inner_restore = proj.scope_match_work();
    assert_eq!(before_inner_restore.pc_match.wildcard_hits, 1);
    assert_eq!(before_inner_restore.pc_match.wildcard_table_eqs, 1);
    assert_eq!(before_inner_restore.pc_restore.local_index_table_eqs, 0);

    // Closing `</c>` pops `z:*` (wildcard remove) and `z:ab` (colliding key head update back to `z:aa`).
    assert!(matches!(proj.next_event().expect("end c"), ProjectedEvent::Event(Event::End(_))));
    let after_inner_restore = proj.scope_match_work();
    assert_restore_phase_clean(&after_inner_restore, 1, 0, 1, 2);
    assert!(after_inner_restore.pc_match == before_inner_restore.pc_match);

    // Outer `z:aa` still unwraps `<m2/>`; popped `z:ab` is now stripped.
    assert!(matches!(proj.next_event().expect("m2"), ProjectedEvent::Event(Event::Empty(e)) if e.local_name().as_ref() == b"m2"));
    assert!(matches!(proj.next_event().expect("end r"), ProjectedEvent::Event(Event::End(_))));
    assert!(matches!(proj.next_event().expect("eof"), ProjectedEvent::Event(Event::Eof)));
    let end = proj.scope_match_work();
    assert_eq!(end.pc_match.local_index_probes, 2);
    assert_eq!(end.pc_match.local_index_hits, 2);
    assert_eq!(end.pc_match.local_index_table_eqs, 2);
    assert_restore_phase_clean(&end, 1, 1, 2, 4);
    assert_eof_retention_clean(&proj);
}
