//! #10967 slice 1: byte-identical duplicate records are one source. A package whose repeated
//! names are all exact twin groups reports as the package that holds each record once, plus the
//! identity finding (`PKG-DUP-ENTRY`) and one note. A record that differs in any byte is not a
//! twin and keeps the path it always took.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common::*;
use serde_json::Value;
use wordcraft_validate::{Report, Severity, Verdict, validate_bytes};

const R: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

fn json(report: &Report) -> Value {
    serde_json::to_value(report).expect("serialize report")
}

fn edge(id: &str, kind: &str, target: &str) -> String {
    format!(r#"<Relationship Id="{id}" Type="{R}/{kind}" Target="{target}"/>"#)
}

fn identity(name: &str) -> Value {
    serde_json::json!({
        "rule": "PKG-DUP-ENTRY", "severity": "Error", "evidence": "ByConstruction", "part": null,
        "message": format!("the entry {name} appears more than once in the archive"),
    })
}

fn twin_note(name: &str) -> String {
    format!("duplicate records for {name}: both records were examined and are byte-identical")
}

/// `d` with one more record that repeats `name` byte for byte, at the end or at the front.
fn with_twin(d: &Doc, name: &str, front: bool) -> Vec<u8> {
    let mut d = Doc { entries: d.entries.clone() };
    let mut alias = name.to_string();
    alias.replace_range(0..1, "~");
    let bytes = d.get(name).to_vec();
    if front {
        d.entries.insert(0, (alias.clone(), bytes));
    } else {
        d.entries.push((alias.clone(), bytes));
    }
    replace_all(&d.build(), alias.as_bytes(), name.as_bytes())
}

// ---- The generator: every record of every calibration archive, twinned in three places ----------

struct Rec {
    central: Vec<u8>,
    /// Local header, name, extra field, payload and any data descriptor.
    local: Vec<u8>,
}

fn u16_at(b: &[u8], at: usize) -> usize {
    usize::from(u16::from_le_bytes([b[at], b[at + 1]]))
}
fn u32_at(b: &[u8], at: usize) -> usize {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

/// Split a plain archive (no prefix, no ZIP64, no archive comment) into its records.
fn split(zip: &[u8]) -> Option<(Vec<Rec>, Vec<usize>)> {
    let eocd = zip.len().checked_sub(22).filter(|at| zip[*at..].starts_with(&0x0605_4b50u32.to_le_bytes()))?;
    let (total, cd_start) = (u16_at(zip, eocd + 10), u32_at(zip, eocd + 16));
    let mut centrals = Vec::new();
    let mut at = cd_start;
    for _ in 0..total {
        if !zip.get(at..)?.starts_with(&0x0201_4b50u32.to_le_bytes()) {
            return None;
        }
        let len = 46 + u16_at(zip, at + 28) + u16_at(zip, at + 30) + u16_at(zip, at + 32);
        let central = zip.get(at..at + len)?.to_vec();
        if u32_at(&central, 42) == 0xFFFF_FFFF {
            return None;
        }
        centrals.push(central);
        at += len;
    }
    let mut offsets: Vec<usize> = centrals.iter().map(|c| u32_at(c, 42)).collect();
    offsets.sort_unstable();
    if offsets.first() != Some(&0) || offsets.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    let recs = centrals
        .into_iter()
        .map(|central| {
            let start = u32_at(&central, 42);
            let end = offsets.iter().copied().find(|o| *o > start).unwrap_or(cd_start);
            Rec { local: zip[start..end].to_vec(), central }
        })
        .collect();
    Some((recs, vec![]))
}

fn assemble(recs: &[&Rec]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for r in recs {
        let mut c = r.central.clone();
        c[42..46].copy_from_slice(&u32::try_from(out.len()).unwrap().to_le_bytes());
        out.extend(&r.local);
        central.extend(c);
    }
    let (start, size) = (u32::try_from(out.len()).unwrap(), u32::try_from(central.len()).unwrap());
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    let count = u16::try_from(recs.len()).unwrap();
    for v in [0, 0, count, count] {
        out.extend(v.to_le_bytes());
    }
    out.extend(size.to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn sorted(v: &Value, key: &str) -> Vec<String> {
    let mut items: Vec<String> = v[key].as_array().unwrap().iter().map(Value::to_string).collect();
    items.sort();
    items
}

/// A seed whose own directory the validator cannot establish has no provable duplicate.
fn directory_unproven(report: &Value) -> bool {
    report["coverage_notes"].as_array().unwrap().iter().filter_map(Value::as_str).any(|n| {
        n.contains("entry identities are unknown") || n.contains("could not be parsed") || n.contains("directory identities could not be established")
    })
}

/// P1-P3 on one seed archive; returns the number of twin cases checked.
fn check_seed(label: &str, zip: &[u8]) -> usize {
    let Some((recs, _)) = split(zip) else { return 0 };
    let names: Vec<String> =
        recs.iter().map(|r| String::from_utf8_lossy(&r.central[46..46 + u16_at(&r.central, 28)]).trim_start_matches('/').to_lowercase()).collect();
    if names.iter().any(|n| names.iter().filter(|m| *m == n).count() > 1) {
        return 0; // not a singleton archive
    }
    let all: Vec<&Rec> = recs.iter().collect();
    let single = json(&validate_bytes(&assemble(&all)));
    if directory_unproven(&single) || single["verdict"] == "Incomplete" && single["checks_run"].as_array().unwrap().is_empty() {
        return 0;
    }
    let mut cases = 0;
    for (k, rec) in recs.iter().enumerate() {
        let name = String::from_utf8_lossy(&rec.central[46..46 + u16_at(&rec.central, 28)]).trim_start_matches('/').to_string();
        let placements = [[&all[..=k], &[rec], &all[k + 1..]].concat(), [&all[..], &[rec]].concat(), [&[rec], &all[..]].concat()];
        let reports: Vec<Value> = placements.iter().map(|p| json(&validate_bytes(&assemble(p)))).collect();
        cases += reports.len();
        // P1: the whole serialized report is the same wherever the twin sits.
        assert_eq!(reports[0], reports[1], "{label} record {k} {name}: after vs tail");
        assert_eq!(reports[0], reports[2], "{label} record {k} {name}: after vs front");
        // P2/P3: the singleton's findings plus the identity finding, nothing lost and nothing added.
        let twin = &reports[0];
        let mut want = sorted(&single, "findings");
        want.push(identity(&name).to_string());
        want.sort();
        assert_eq!(sorted(twin, "findings"), want, "{label} record {k} {name}");
        assert_eq!(twin["checks_run"], single["checks_run"], "{label} record {k} {name}: checks_run");
        let mut notes = sorted(&single, "coverage_notes");
        notes.push(Value::from(twin_note(&name)).to_string());
        notes.sort();
        assert_eq!(sorted(twin, "coverage_notes"), notes, "{label} record {k} {name}: notes");
        assert_eq!(twin["verdict"], "Fail", "{label} record {k} {name}");
    }
    cases
}

#[test]
fn every_record_of_every_calibration_archive_twins_cleanly() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    let mut seeds: Vec<_> = std::fs::read_dir(&dir).expect("calibration dir").map(|e| e.unwrap().path()).collect();
    if let Some(extra) = std::env::var_os("WORDCRAFT_TWIN_SEEDS") {
        seeds.extend(std::fs::read_dir(extra).expect("seed dir").map(|e| e.unwrap().path()));
    }
    seeds.retain(|p| p.extension().is_some_and(|e| e == "docx"));
    seeds.sort();
    let (mut archives, mut cases) = (0, 0);
    for path in &seeds {
        let bytes = std::fs::read(path).unwrap();
        // The harness itself must not change a singleton: rebuilding it keeps its report.
        if let Some((recs, _)) = split(&bytes) {
            let all: Vec<&Rec> = recs.iter().collect();
            assert_eq!(json(&validate_bytes(&assemble(&all))), json(&validate_bytes(&bytes)), "{path:?}: rebuild");
        }
        let n = check_seed(&path.display().to_string(), &bytes);
        archives += usize::from(n > 0);
        cases += n;
    }
    assert!(archives >= 20 && cases >= 300, "generator reached {archives} archives and {cases} cases");
}

// ---- The B set: full reports against independently written expected files ----------------------

/// The singleton archive of an arm, the name its twin repeats, and its file stem.
fn arms() -> Vec<(&'static str, Doc, &'static str)> {
    let manifest = Doc::minimal();
    let rels = Doc::minimal();
    let mut media = Doc::minimal();
    media.set("[Content_Types].xml", content_types_xml(&[], &[("/word/aux.xml", "image/png")]));
    media.set("word/aux.xml", b"<x/>".to_vec());
    media.set_doc_rels(&edge("z", "image", "aux.xml"));
    let mut settings = Doc::minimal();
    settings.add_linked("word/settings.xml", CT_SETTINGS, format!(r#"<w:settings {NS}/>"#));
    // Past the 20,000-entry cap: the singleton fills the cap and the twin is the 20,001st raw record.
    let mut entry_cap = Doc { entries: media.entries.clone() };
    for i in 0..19_995 {
        entry_cap.entries.push((format!("pad{i}/"), Vec::new()));
    }
    let mut header = Doc::minimal();
    header.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="z"/></w:sectPr>"#);
    header.add_with_override("word/im.raw", "application/octet-stream", b"abc".to_vec());
    header.add_with_override("word/hd.xml", CT_HEADER, format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    header.set_doc_rels(&edge("z", "header", "hd.xml"));
    let mut content_part = Doc::minimal();
    content_part.set_document(r#"<w:p><w:r><w:contentPart r:id="z"/></w:r></w:p>"#);
    content_part.add_with_override("word/im.raw", "application/xml", b"abc".to_vec());
    content_part.add_with_override("word/hd.xml", "text/xml", format!(r#"<w:hdr {NS}><w:p/></w:hdr>"#));
    content_part.set_doc_rels(&edge("z", "customXml", "hd.xml"));
    for d in [&mut header, &mut content_part] {
        for i in 0..19_994 {
            d.entries.push((format!("pad{i}/"), Vec::new()));
        }
    }
    vec![
        ("manifest", manifest, "[Content_Types].xml"),
        ("relationships", rels, "word/_rels/document.xml.rels"),
        ("media", media, "word/_rels/document.xml.rels"),
        ("settings", settings, "word/settings.xml"),
        ("entry_cap", entry_cap, "[Content_Types].xml"),
        ("raw_cap_header", header, "word/_rels/document.xml.rels"),
        ("raw_cap_contentpart", content_part, "word/_rels/document.xml.rels"),
    ]
}

fn expected(stem: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/data/exact_twins/{stem}.json"));
    serde_json::from_slice(&std::fs::read(&path).unwrap_or_else(|e| panic!("{path:?}: {e}"))).expect("expected file is JSON")
}

#[test]
fn exact_twin_arms_report_as_the_singleton_plus_identity() {
    for (stem, doc, name) in arms() {
        let want = expected(stem);
        let (after, front) = (with_twin(&doc, name, false), with_twin(&doc, name, true));
        assert_eq!(json(&validate_bytes(&after)), want, "{stem}: twin at the end");
        assert_eq!(json(&validate_bytes(&front)), want, "{stem}: twin at the front");
    }
}

// ---- Suffix scan --------------------------------------------------------------------------------

/// The same package as `entry_cap`, but the repeated record differs by one byte.
fn disputed_past_the_cap() -> Vec<u8> {
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "entry_cap").unwrap();
    let mut d = Doc { entries: doc.entries.clone() };
    let mut alias = name.to_string();
    alias.replace_range(0..1, "~");
    d.entries.push((alias.clone(), [d.get(name).to_vec(), b" ".to_vec()].concat()));
    replace_all(&d.build(), alias.as_bytes(), name.as_bytes())
}

#[test]
fn exact_twin_past_the_entry_cap_is_found_and_collapses() {
    let (_, doc, name) = arms().into_iter().find(|(s, _, _)| *s == "raw_cap_header").unwrap();
    let report = validate_bytes(&with_twin(&doc, name, false));
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"), "{report:?}");
    assert!(report.coverage_notes.contains(&twin_note(name)), "{:?}", report.coverage_notes);
    // The same package with the twin removed is the singleton: the twin adds the identity and its
    // note and removes nothing.
    let single = validate_bytes(&doc.build());
    assert_eq!(report.checks_run, single.checks_run);
    assert_eq!(report.findings.len(), single.findings.len() + 1);
    assert_eq!(single.coverage_notes.len() + 1, report.coverage_notes.len());
}

#[test]
fn disputed_record_past_the_entry_cap_is_not_collapsed() {
    let report = validate_bytes(&disputed_past_the_cap());
    assert!(report.coverage_notes.iter().all(|n| !n.contains("byte-identical")), "{:?}", report.coverage_notes);
    let exact = validate_bytes(&with_twin(&arms().into_iter().find(|(s, _, _)| *s == "entry_cap").unwrap().1, "[Content_Types].xml", false));
    assert_ne!(json(&report), json(&exact), "a differing record must not take the exact-twin path");
}

// ---- Behaviour the pre-existing pins used to hold for exact twins -------------------------------

#[test]
fn exact_twin_notes_say_every_record_was_examined() {
    let doc = Doc::minimal();
    let two = validate_bytes(&with_twin(&doc, "word/document.xml", false));
    assert!(two.coverage_notes.contains(&twin_note("word/document.xml")), "{:?}", two.coverage_notes);
    assert!(two.coverage_notes.iter().all(|n| !n.contains("not examined")), "{:?}", two.coverage_notes);
    // A third record of the same bytes: the note counts all of them, and the identity is reported once.
    let mut d = Doc { entries: doc.entries.clone() };
    for alias in ["~ord/document.xml", "!ord/document.xml"] {
        d.entries.push((alias.to_string(), doc.get("word/document.xml").to_vec()));
    }
    let three = validate_bytes(&replace_all(
        &replace_all(&d.build(), b"~ord/document.xml", b"word/document.xml"),
        b"!ord/document.xml",
        b"word/document.xml",
    ));
    assert!(three.coverage_notes.iter().any(|n| n.contains("all 3 records were examined and are byte-identical")), "{:?}", three.coverage_notes);
    assert_eq!(three.findings.iter().filter(|f| f.rule == "PKG-DUP-ENTRY").count(), 1);
}

#[test]
fn exact_twin_owner_is_uniquely_resolved() {
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let build = |header2: String| {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/header2.xml", header2);
        let rels = String::from_utf8(rels_xml("")).unwrap().replacen("?>", &format!("?>\n{attlist}\n"), 1);
        doc.set("word/_rels/header1.xml.rels", rels);
        validate_bytes(&replace_all(&doc.build(), b"word/header2.xml", b"word/header1.xml"))
    };
    let exact = build(header_xml.clone());
    let disputed = build(format!("{header_xml} "));
    let grade = |r: &Report| r.findings.iter().find(|f| f.rule == "XML-DOCTYPE").map(|f| f.severity);
    // Two copies of the same bytes are one owner; two different ones are an ambiguous owner, and an
    // ambiguous owner grades lower.
    assert_eq!((grade(&exact), grade(&disputed)), (Some(Severity::Error), Some(Severity::Warning)));
}

#[test]
fn exact_directory_twins_report_only_the_identity() {
    let mut d = Doc::minimal();
    d.entries.push(("word/x/".to_string(), Vec::new()));
    let single = validate_bytes(&d.build());
    let twin = validate_bytes(&with_twin(&d, "word/x/", false));
    assert_eq!(twin.findings.len(), single.findings.len() + 1, "{twin:?}");
    assert!(twin.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"));
}
