//! Integration tests for `wordcraft-validate`, one per contractual rule id. Every negative fixture
//! asserts the rule id **and** the part it is reported against (F11), so a test can never pass on
//! the right rule reported against the wrong part.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use crate::common::{
    CT_CHART, CT_COMMENTS, CT_COMMENTS_EXT, CT_COMMENTS_IDS, CT_CORE_PROPS, CT_CUSTOM_PROPS, CT_CUSTOMXML_PROPS, CT_ENDNOTES, CT_FONT_TABLE,
    CT_FOOTER, CT_FOOTNOTES, CT_GLOSSARY, CT_HEADER, CT_MACRO_MAIN, CT_MACRO_TEMPLATE_MAIN, CT_MAIN, CT_NUMBERING, CT_PEOPLE, CT_SETTINGS, CT_STYLES,
    CT_TEMPLATE_MAIN, CT_WEB_SETTINGS, Doc, REL_CORE_PROPS, add_header, claim_entry_method, content_types_xml, corrupt_entry_data, document_xml, ns,
    rels_xml, replace_all, rich_content_types, utf16_le_with_bom,
};
use wordcraft_validate::{Evidence, Finding, Report, Severity, Verdict, validate_bytes, validate_path};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const W14_NS: &str = "http://schemas.microsoft.com/office/word/2010/wordml";
const W15_NS: &str = "http://schemas.microsoft.com/office/word/2012/wordml";
const W16CID_NS: &str = "http://schemas.microsoft.com/office/word/2016/wordml/cid";
const DS_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/customXml";

/// Every rule id a minimal, fully checkable package runs, in the documented order.
/// `COMMENTEX-LINK`, `COREPROP-TIMESTAMP`, and `DML-COORDINATE` require their respective input parts/markup.
const ALL_CHECKS: &[&str] = &[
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
    "COMMENT-RANGE-COUNT",
    "BOOKMARK-COUNT",
    "PERM-COUNT",
    "MOVE-RANGE-COUNT",
    "ID-COMMENT-DUP",
    "ID-COMMENT-REF",
    "ID-DOCPR-DUP",
    "ID-BOOKMARK-DUP",
    "BOOKMARK-UNPAIRED",
    "COMMENT-RANGE-UNPAIRED",
    "PARAID-DUP",
    "PARAID-VALUE",
    "ID-REVISION-DUP",
    "NOTE-DUP",
    "REF-NOTE",
    "REF-HEADER",
    "REF-STYLE",
    "STYLE-DUP-ID",
    "STYLE-DUP-NAME",
    "STYLE-RESERVED-NAME",
    "STYLE-RESERVED-ID",
    "STYLE-COUNT",
    "STYLE-ID-LENGTH",
    "FONT-DUP-NAME",
    "PROP-DUP-NAME",
    "NUM-DANGLING",
    "FLD-UNBALANCED",
    "STRUCT-TC-NO-P",
    "STRUCT-DELTEXT",
    "STRUCT-MOVE-UNPAIRED",
    "CUSTOMXML-SCHEMA",
    "NOTE-PR-LISTING",
    "NOTE-PR-DANGLING",
    "MEDIA-MAGIC",
];

/// Build and validate an in-memory document, returning the validation report.
fn validate(doc: &Doc) -> Report {
    validate_bytes(&doc.build())
}

/// Check whether the report contains any finding for `rule`.
fn has(report: &Report, rule: &str) -> bool {
    report.findings.iter().any(|f| f.rule == rule)
}

/// The F11 negative-fixture helper: assert the rule fired **at `part`** (`None` = package-level).
fn assert_finding<'a>(report: &'a Report, rule: &str, part: Option<&str>) -> &'a Finding {
    report
        .findings
        .iter()
        .find(|f| f.rule == rule && f.part.as_deref() == part)
        .unwrap_or_else(|| panic!("expected rule {rule} at part {part:?}; findings were {:#?}", report.findings))
}

/// Assert that the report passed with no findings of Corrupt or Error severity.
fn assert_clean(report: &Report) {
    let bad: Vec<_> = report.findings.iter().filter(|f| matches!(f.severity, Severity::Corrupt | Severity::Error)).collect();
    assert!(bad.is_empty(), "unexpected Corrupt/Error findings: {bad:?}");
}

#[test]
fn minimal_document_passes_with_every_check_run() {
    let report = validate(&Doc::minimal());
    assert_eq!(report.verdict, Verdict::Pass);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert_eq!(report.checks_run, ALL_CHECKS);
}

#[test]
fn rich_document_passes() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set(
        "word/footnotes.xml",
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p><w:r><w:t>Note</w:t></w:r></w:p></w:footnote></w:footnotes>"#),
    );
    d.set(
        "word/comments.xml",
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}"><w:comment w:id="1" w:author="A"><w:p><w:r><w:t>Hi</w:t></w:r></w:p></w:comment></w:comments>"#),
    );
    d.set(
        "word/styles.xml",
        format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#),
    );
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\nsome png bytes".to_vec());
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        r#"<Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
        r#"<Relationship Id="rIdF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rIdS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    d.set_document(concat!(
        r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#,
        r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#,
        r#"<w:p><w:bookmarkStart w:id="1" w:name="bm"/><w:bookmarkEnd w:id="1"/></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Normal"/></w:pPr><w:r><w:t>Styled</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><wp:docPr id="1" name="pic"/></w:r></w:p>"#,
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn pkg_not_zip() {
    let report = validate_bytes(b"definitely not a zip archive");
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NOT-ZIP", None);
    assert_eq!(report.checks_run, vec!["PKG-NOT-ZIP"]);
    assert_eq!(report.findings[0].severity, Severity::Corrupt);
}

/// An OLE compound file holding the given root streams, built in memory.
fn compound_file(streams: &[&str]) -> Vec<u8> {
    use std::io::{Cursor, Write};
    let mut cf = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    for name in streams {
        cf.create_stream(format!("/{name}")).unwrap().write_all(b"opaque bytes").unwrap();
    }
    cf.flush().unwrap();
    cf.into_inner().into_inner()
}

/// An encrypted package is a compound file, not damage: the verdict is Incomplete with a note.
#[test]
fn encrypted_package_is_incomplete_not_corrupt() {
    let report = validate_bytes(&compound_file(&["EncryptionInfo", "EncryptedPackage"]));
    assert_eq!(report.verdict, Verdict::Incomplete);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("encrypted") && n.contains("not examined")), "{:?}", report.coverage_notes);
}

/// A version 3 or 4 compound file holding `streams`, `EncryptedPackage` in regular sectors.
fn encrypted_file(version: craft_cfb::Version, streams: &[&str]) -> Vec<u8> {
    let mut w = craft_cfb::Writer::new(version);
    for &name in streams {
        let len = if name == "EncryptedPackage" { 8192 } else { 12 };
        w.stream(craft_cfb::Writer::ROOT, name, vec![7; len]).unwrap();
    }
    w.finish()
}

/// Overwrite the little-endian `u32` at `at`.
fn put(f: &mut [u8], at: usize, value: u32) {
    f[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// Where the (only) FAT sector of a small compound file holds the entry of `sector`.
fn fat_at(f: &[u8], ss: usize, sector: u32) -> usize {
    (u32::from_le_bytes(f[76..80].try_into().unwrap()) as usize + 1) * ss + sector as usize * 4
}

/// Move the `nth` (0 or 1) directory sector to the end of the file, as some writers lay it out.
/// Returns where it now starts.
fn move_directory_sector_last(f: &mut Vec<u8>, ss: usize, nth: usize) -> usize {
    let read = |f: &[u8], at: usize| u32::from_le_bytes(f[at..at + 4].try_into().unwrap());
    let pointer = if nth == 0 { 48 } else { fat_at(f, ss, read(f, 48)) };
    let (old, new) = (read(f, pointer), (f.len() / ss - 1) as u32);
    let start = f.len();
    f.extend_from_within((old as usize + 1) * ss..(old as usize + 2) * ss);
    let next = read(f, fat_at(f, ss, old));
    for (at, value) in [(fat_at(f, ss, new), next), (fat_at(f, ss, old), craft_cfb::FREESECT), (pointer, new)] {
        put(f, at, value);
    }
    start
}

/// An intact encrypted package, with or without `EncryptionInfo` (rights-managed), is Incomplete.
/// Cut short, it still opens as a compound file but is damage: `PKG-NOT-ZIP` (#10723).
#[test]
fn truncated_encrypted_package_is_not_zip() {
    use craft_cfb::Version::{V3, V4};
    let both = ["EncryptedPackage", "EncryptionInfo"];
    let mut intact = vec![encrypted_file(V3, &["EncryptedPackage"])];
    let mut cut = Vec::new();
    // The `cfb` crate puts the directory ahead of the data, so it survives a cut of the data.
    let early_directory = {
        use std::io::{Cursor, Write};
        let mut cf = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
        cf.create_stream("/EncryptedPackage").unwrap().write_all(&vec![7; 64 * 1024]).unwrap();
        cf.flush().unwrap();
        cf.into_inner().into_inner()
    };
    cut.push(early_directory[..early_directory.len() * 3 / 4].to_vec());
    intact.push(early_directory);
    // Cut 64 bytes into the entry of `EncryptionInfo`, in the first then the second directory sector.
    // The padding names sort after the others, so the sibling tree still reaches `EncryptedPackage`.
    let padded = ["EncryptedPackage", "PaddingStream_001", "PaddingStream_002", "EncryptionInfo"];
    for (version, ss, streams, nth, keep) in [(V4, 4096, &both[..], 0, 2 * 128 + 64), (V3, 512, &padded[..], 1, 64)] {
        let mut f = encrypted_file(version, streams);
        let start = move_directory_sector_last(&mut f, ss, nth);
        cut.push(f[..start + keep].to_vec());
        if version == V4 {
            // Cut between two entries, before that of `EncryptionInfo`.
            cut.push(f[..start + 2 * 128].to_vec());
            // A writer that does not pad the last sector ends the file after the last entry.
            intact.push(f[..start + 3 * 128].to_vec());
        }
        intact.push(f);
    }
    for bytes in &cut {
        let cf = craft_cfb::CompoundFile::open(bytes).unwrap();
        assert!(cf.has_stream("EncryptedPackage") && !cf.has_stream("EncryptionInfo"), "only the cut may give it away");
        let report = validate_bytes(bytes);
        assert_eq!(report.verdict, Verdict::Fail);
        assert_finding(&report, "PKG-NOT-ZIP", None);
    }
    for bytes in &intact {
        let report = validate_bytes(bytes);
        assert_eq!(report.verdict, Verdict::Incomplete);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }
}

/// An `EncryptedPackage` too short for the size it starts with, and an `EncryptionInfo` that is a storage, are damage.
#[test]
fn malformed_encrypted_package_is_not_zip() {
    let file = |package: usize, info_is_stream: bool| {
        let mut w = craft_cfb::Writer::new(craft_cfb::Version::V3);
        w.stream(craft_cfb::Writer::ROOT, "EncryptedPackage", vec![7; package]).unwrap();
        if info_is_stream {
            w.stream(craft_cfb::Writer::ROOT, "EncryptionInfo", vec![7; 12]).unwrap();
        } else {
            w.storage(craft_cfb::Writer::ROOT, "EncryptionInfo", [0; 16]).unwrap();
        }
        w.finish()
    };
    for (package, info_is_stream, verdict) in [(8, true, Verdict::Incomplete), (7, true, Verdict::Fail), (8, false, Verdict::Fail)] {
        assert_eq!(validate_bytes(&file(package, info_is_stream)).verdict, verdict, "{package} bytes, stream: {info_is_stream}");
    }
}

/// Looping chains and out-of-range header or directory values are damage, never a hang or a panic.
#[test]
fn hostile_encrypted_package_is_not_zip() {
    for (version, ss) in [(craft_cfb::Version::V3, 512), (craft_cfb::Version::V4, 4096)] {
        let good = encrypted_file(version, &["EncryptedPackage", "EncryptionInfo"]);
        let dir = u32::from_le_bytes(good[48..52].try_into().unwrap());
        let entry = (dir as usize + 1) * ss + 128; // the `EncryptedPackage` directory entry
        let patches = [
            (fat_at(&good, ss, dir), dir),    // directory chain loops
            (fat_at(&good, ss, 0), 0),        // stream chain loops
            (44, u32::MAX),                   // FAT sector count
            (48, 0x00FF_FFFF),                // directory start
            (entry + 116, 0x00FF_FFFF),       // stream start
            (entry + 120, u32::MAX),          // stream size
            (entry + 128 + 116, 0x00FF_FFFF), // `EncryptionInfo` start
        ];
        for (at, value) in patches {
            let mut bytes = good.clone();
            put(&mut bytes, at, value);
            let report = validate_bytes(&bytes);
            assert_eq!(report.verdict, Verdict::Fail, "{value:#x} at {at}, {ss}-byte sectors");
        }
    }
}

/// A compound file without `EncryptedPackage` (a legacy `.doc`, say) and a truncated header stay `PKG-NOT-ZIP`.
#[test]
fn compound_file_without_encrypted_package_is_not_zip() {
    let plain = compound_file(&["WordDocument"]);
    let truncated = plain[..plain.len().min(300)].to_vec();
    for bytes in [plain, truncated] {
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Fail);
        assert_finding(&report, "PKG-NOT-ZIP", None);
    }
}

/// Only an `EncryptedPackage` stream marks an encrypted package: a root storage of that name stays `PKG-NOT-ZIP`.
#[test]
fn encrypted_package_storage_is_not_zip() {
    use std::io::Cursor;
    let mut cf = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    cf.create_storage("/EncryptedPackage").unwrap();
    cf.flush().unwrap();
    let report = validate_bytes(&cf.into_inner().into_inner());
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NOT-ZIP", None);
}

#[test]
fn pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dB.xml", b"word/dA.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-DUP-ENTRY", None);
}

/// Two byte-distinct legacy-encoded entry names that map to the same UTF-8 replacement character must not trigger `PKG-DUP-ENTRY`.
#[test]
fn legacy_encoded_distinct_names_do_not_fire_pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dA.xml", b"word/d\x80.xml");
    let zip = replace_all(&zip, b"word/dB.xml", b"word/d\x81.xml");
    let report = validate_bytes(&zip);
    assert!(
        !report.findings.iter().any(|f| f.rule == "PKG-DUP-ENTRY"),
        "distinct byte sequences must not be reported as duplicates: {:?}",
        report.findings
    );
}

/// Two identical legacy-encoded entry names must trigger `PKG-DUP-ENTRY`.
#[test]
fn legacy_encoded_duplicate_names_fire_pkg_dup_entry() {
    let mut d = Doc::minimal();
    d.set("word/dA.xml", b"<a/>".to_vec());
    d.set("word/dB.xml", b"<b/>".to_vec());
    let zip = replace_all(&d.build(), b"word/dA.xml", b"word/d\x80.xml");
    let zip = replace_all(&zip, b"word/dB.xml", b"word/d\x80.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-DUP-ENTRY", None);
}

/// Part names differing only by ASCII case trigger `PKG-CASE-COLLISION`.
#[test]
fn case_variant_duplicate_document_part() {
    let mut d = Doc::minimal();
    d.set("Word/document.xml", document_xml(r#"<w:p><w:r><w:t>Hello</w:t></w:r></w:p>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-CASE-COLLISION", None);
}

/// §2 canary: an archive the zip reader accepts but the raw central-directory parser rejects must be
/// INCOMPLETE with the coverage note, not a silent PASS. A prepended stub shifts every stored
/// offset; the zip reader adjusts for it, but the raw EOCD reader reads the central-directory
/// offset literally and so fails to parse. Removing the incomplete marking restores PASS.
#[test]
fn unparseable_central_directory_is_incomplete() {
    let mut bytes = vec![b'X'; 64];
    bytes.extend_from_slice(&Doc::minimal().build());
    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("central directory could not be parsed")),
        "the coverage note must say duplicate checking did not run: {:?}",
        report.coverage_notes
    );
}

#[test]
fn pkg_case_collision() {
    let mut d = Doc::minimal();
    d.set("word/media/Image.png", b"\x89PNG".to_vec());
    d.set("word/media/image.png", b"\x89PNG".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-CASE-COLLISION", None);
}

#[test]
fn pkg_no_content_types() {
    let mut d = Doc::minimal();
    d.remove("[Content_Types].xml");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NO-CONTENT-TYPES", None);
    assert!(!report.checks_run.contains(&"CT-UNDECLARED"), "content-type checks must not run");
}

#[test]
fn pkg_no_main() {
    let mut d = Doc::minimal();
    d.remove("_rels/.rels");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "PKG-NO-MAIN", None);
}

#[test]
fn ct_undeclared() {
    let mut d = Doc::minimal();
    d.set("word/extra.bin", b"opaque".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-UNDECLARED", Some("word/extra.bin"));
}

#[test]
fn ct_main_type() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, "application/xml");
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MAIN-TYPE", Some("word/document.xml"));
}

/// A minimal package whose main part carries `main_ct` instead of the ordinary document type.
fn main_typed_as(main_ct: &str) -> Report {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, main_ct);
    d.set("[Content_Types].xml", ct);
    validate(&d)
}

/// A template (`.dotx`) is a valid package: its main part's template content type is one of the
/// main-document types, so CT-MAIN-TYPE must not fire.
#[test]
fn ct_main_type_accepts_template() {
    let report = main_typed_as(CT_TEMPLATE_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A macro-enabled document (`.docm`) is a valid package.
#[test]
fn ct_main_type_accepts_macro_enabled_document() {
    let report = main_typed_as(CT_MACRO_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A macro-enabled template (`.dotm`) is a valid package.
#[test]
fn ct_main_type_accepts_macro_enabled_template() {
    let report = main_typed_as(CT_MACRO_TEMPLATE_MAIN);
    assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_clean(&report);
}

/// A content type that only looks like a main type still fails: here the `.docm` file's MIME
/// type, which is not a part content type.
#[test]
fn ct_main_type_rejects_bogus_main_type() {
    let report = main_typed_as("application/vnd.ms-word.document.macroEnabled.12");
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MAIN-TYPE", Some("word/document.xml"));
}

#[test]
fn ct_dup_default() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(content_types_xml(&[("png", "image/png")], &[]))
        .unwrap()
        .replace("</Types>", r#"<Default Extension="png" ContentType="image/png"/></Types>"#);
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-DUP-DEFAULT", Some("[Content_Types].xml"));
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
}

#[test]
fn ct_dup_override() {
    let mut d = Doc::minimal();
    let extra = format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#);
    let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("</Types>", &format!("{extra}</Types>"));
    d.set("[Content_Types].xml", ct);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-DUP-OVERRIDE", Some("[Content_Types].xml"));
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
}

#[test]
fn xml_malformed_in_main_is_corrupt() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

fn with_doctype(xml: Vec<u8>, declaration: &str) -> String {
    String::from_utf8(xml).unwrap().replacen("?>", &format!("?>\n{declaration}\n"), 1)
}

#[test]
fn xml_doctype_main_part_distinguishes_measured_forms() {
    let internal = r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#;
    let mut doc = Doc::minimal();
    for (declaration, text, verdict, severity, evidence) in [
        (internal, "&greeting;", Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (internal, "hello", Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE w:document [<!ENTITY ok "x">]>"#, "hello", Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE w:document [<!ATTLIST w:document probe CDATA #IMPLIED>]>"#, "hello", Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE w:document SYSTEM 'wordcraft-test.dtd'>"#, "hello", Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        ("<!DOCTYPE\tw:document>", "hello", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let body = format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>");
        doc.set("word/document.xml", with_doctype(document_xml(&body), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

fn assert_main_doctype_with_invalid_entity_name_fails(name: &str) {
    let declaration = format!(r#"<!DOCTYPE w:document [<!ENTITY {name} "x">]>"#);
    let mut doc = Doc::minimal();
    doc.set("word/document.xml", with_doctype(document_xml(""), &declaration));
    let report = validate(&doc);
    let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
    assert_eq!((finding.severity, report.verdict), (Severity::Error, Verdict::Fail), "{report:?}");
}

#[test]
fn xml_doctype_main_part_entity_name_starting_with_digit_is_error() {
    assert_main_doctype_with_invalid_entity_name_fails("1bad");
}

#[test]
fn xml_doctype_main_part_entity_name_opening_bracket_is_error() {
    assert_main_doctype_with_invalid_entity_name_fails("[");
}

#[test]
fn xml_doctype_main_part_entity_with_unicode_whitespace_around_literal_is_error() {
    for declaration in [
        "<!DOCTYPE w:document [<!ENTITY ok \"x\"\u{a0}>]>",
        "<!DOCTYPE w:document [<!ENTITY ok \u{a0}\"x\">]>",
        "<!DOCTYPE w:document [<!ENTITY ok \u{3000}\"x\">]>",
    ] {
        let mut doc = Doc::minimal();
        doc.set("word/document.xml", with_doctype(document_xml(""), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
        assert_eq!((finding.severity, report.verdict), (Severity::Error, Verdict::Fail), "{declaration:?}: {report:?}");
    }
}

#[test]
fn xml_doctype_relationships_and_other_xml_parts_distinguish_evidence() {
    let mut doc = Doc::minimal();
    let rel =
        r#"<Relationship Id="rLink" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="other.docx"/>"#;
    let part = "word/_rels/document.xml.rels";
    let unprobed_part = "customXml/data.dat";
    doc.add_with_override(unprobed_part, "application/xml", "<!DOCTYPE data><data/>");
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(unprobed_part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));

    for (declaration, severity, evidence) in [
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#, Severity::Warning, Evidence::ByConstruction),
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Severity::Error, Evidence::ByConstruction),
    ] {
        doc.set(part, with_doctype(rels_xml(rel), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(unprobed_part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_main_evidence_requires_the_selected_ordinary_document() {
    let document = r#"<!DOCTYPE w:document [<!ENTITY greeting "hello">]>"#;
    let relationships = r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#;
    for (part, rels, content_type) in [
        ("word/document.xml", "word/_rels/document.xml.rels", CT_TEMPLATE_MAIN),
        ("word/document.xml", "word/_rels/document.xml.rels", CT_MACRO_MAIN),
        ("word/document.xml", "word/_rels/document.xml.rels", CT_MACRO_TEMPLATE_MAIN),
        ("word/secondary.xml", "word/_rels/secondary.xml.rels", CT_MAIN),
    ] {
        let mut doc = Doc::minimal();
        if part == "word/document.xml" {
            let types = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, content_type);
            doc.set("[Content_Types].xml", types);
            doc.set(part, with_doctype(document_xml(""), document));
        } else {
            doc.add_with_override(part, content_type, with_doctype(document_xml(""), document));
        }
        doc.set(rels, with_doctype(rels_xml(""), relationships));
        let report = validate(&doc);
        for name in [part, rels] {
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(name));
            assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{content_type}: {name}");
        }
    }
}

#[test]
fn xml_doctype_package_relationships_evidence_uses_the_relationships_role() {
    let part = "_rels/.rels";
    let original = Doc::minimal().get(part).to_vec();
    for (declaration, severity, evidence) in [
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#, Severity::Error, Evidence::ByConstruction),
        ("<!DOCTYPE Relationships SYSTEM 'wordcraft-test.dtd'>", Severity::Error, Evidence::ByConstruction),
        ("<!DOCTYPE Relationships>", Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, CT_STYLES, with_doctype(original.clone(), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

#[test]
fn xml_doctype_in_footnotes_relationships_warns() {
    // Original synthetic packages assembled from this module's OPC markup.
    let mut doc = Doc::minimal();
    let part = "word/notes/_rels/references.xml.rels";
    doc.set_doc_rels(
        r#"<Relationship Id="rNote" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="notes/references.xml"/>"#,
    );
    doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/notes/references.xml", CT_FOOTNOTES)]));
    doc.set("word/notes/references.xml", format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
    doc.set("word/media/note.png", b"\x89PNG\r\n\x1a\n".to_vec());
    let rel =
        r#"<Relationship Id="rImage" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="../media/note.png"/>"#;
    for (declaration, verdict) in [
        (r#"<!DOCTYPE Relationships [<!ENTITY greeting "hello">]>"#, Verdict::Pass),
        (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship TargetMode CDATA "External">]>"#, Verdict::Incomplete),
    ] {
        doc.set(part, with_doctype(rels_xml(rel), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_eq!(report.findings.len(), 1, "{report:?}");
    }
}

#[test]
fn xml_doctype_internal_entity_in_diagram_definitions_warns() {
    let ns = "http://schemas.openxmlformats.org/drawingml/2006/diagram";
    for (part, root, kind) in [
        ("word/diagrams/layout1.xml", "layoutDef", "diagramLayout"),
        ("word/diagrams/colors1.xml", "colorsDef", "diagramColors"),
        ("word/diagrams/quickStyle1.xml", "styleDef", "diagramStyle"),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            &format!("application/vnd.openxmlformats-officedocument.{kind}+xml"),
            format!(r#"<!DOCTYPE dgm:{root} [<!ENTITY greeting "hello">]><dgm:{root} xmlns:dgm="{ns}"/>"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_eq!(report.findings.len(), 1, "{report:?}");
    }
}

#[test]
fn xml_doctype_in_settings_grades_the_same_whatever_the_content_type_casing() {
    // #7736 K3/K4: Windows Word refuses both packages; the grade must not depend on the Override's casing.
    let exact = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
    let varied = "application/vnd.openxmlformats-officedocument.Wordprocessingml.Settings+XML";
    let grade = |content_type: &str| {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(
            r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
        );
        doc.add_with_override(
            "word/settings.xml",
            content_type,
            r#"<!DOCTYPE w:settings [<!ENTITY greeting "hello">]><w:settings xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"/>"#,
        );
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/settings.xml"));
        (finding.severity, finding.evidence)
    };
    assert_eq!(grade(exact), (Severity::Error, Evidence::ByConstruction));
    assert_eq!(grade(varied), grade(exact));
}

#[test]
fn xml_doctype_attlist_in_diagram_layout_warns() {
    let mut doc = Doc::minimal();
    let part = "word/diagrams/layout1.xml";
    doc.add_with_override(
        part,
        "application/vnd.openxmlformats-officedocument.diagramLayout+xml",
        r#"<!DOCTYPE dgm:layoutDef [<!ATTLIST dgm:layoutDef name CDATA "sample">]><dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(report.findings.len(), 1, "{report:?}");
}

#[test]
fn xml_doctype_external_identifier_in_diagram_layout_warns() {
    let mut doc = Doc::minimal();
    let part = "word/diagrams/layout1.xml";
    doc.add_with_override(
        part,
        "application/vnd.openxmlformats-officedocument.drawingml.diagramLayout+xml",
        r#"<!DOCTYPE dgm:layoutDef SYSTEM "test.dtd"><dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(serde_json::to_value(finding).unwrap()["evidence"], "ByConstruction");
}

#[test]
fn xml_doctype_external_identifier_in_xhtml_altchunk_warns() {
    let mut doc = Doc::minimal();
    let part = "chunk.xhtml";
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    doc.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    doc.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="../{part}"/>"#));
    doc.add_with_override(part, "application/xhtml+xml", r#"<!DOCTYPE html PUBLIC "-//Example//DTD Test//EN" "test.dtd"><html><body/></html>"#);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    assert_eq!(report.findings.len(), 1, "{report:?}");
}

#[test]
fn xml_doctype_batch1_part_roles_grade_error_observed_in_attlist_and_external() {
    const CT_CORE_PROPS: &str = "application/vnd.openxmlformats-package.core-properties+xml";
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let cases = [
        ("word/header1.xml", CT_HEADER, "w:hdr", Some("header"), format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        ("word/footer1.xml", CT_FOOTER, "w:ftr", Some("footer"), format!(r#"<w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#)),
        ("word/footnotes.xml", CT_FOOTNOTES, "w:footnotes", Some("footnotes"), format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#)),
        ("word/endnotes.xml", CT_ENDNOTES, "w:endnotes", Some("endnotes"), format!(r#"<w:endnotes xmlns:w="{W_NS}"/>"#)),
        ("word/comments.xml", CT_COMMENTS, "w:comments", Some("comments"), format!(r#"<w:comments xmlns:w="{W_NS}"/>"#)),
        (
            "word/glossary/document.xml",
            CT_GLOSSARY,
            "w:glossaryDocument",
            Some("glossaryDocument"),
            format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"/>"#),
        ),
        (
            "word/charts/chart1.xml",
            CT_CHART,
            "c:chartSpace",
            Some("chart"),
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#.into(),
        ),
        (
            "docProps/core.xml",
            CT_CORE_PROPS,
            "cp:coreProperties",
            None,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#.into(),
        ),
    ];
    for (part, content_type, root, doc_rel_kind, xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (format!(r#"<!DOCTYPE {root} [<!ATTLIST {root} probe CDATA #IMPLIED>]>"#), Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            (format!(r#"<!DOCTYPE {root} SYSTEM "wordcraft-test.dtd">"#), Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            (format!("<!DOCTYPE {root}>"), Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(part, content_type, format!("{declaration}{xml}"));
            if let Some(kind) = doc_rel_kind {
                doc.link_main(kind, part.strip_prefix("word/").unwrap());
            } else {
                doc.set(
                    "_rels/.rels",
                    rels_xml(&format!(
                        r#"<Relationship Id="rId1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="{part}"/>"#
                    )),
                );
            }
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{part} ({declaration})");
        }
    }

    // Custom XML item part is identified via a customXml relationship target.
    for (declaration, verdict, severity, evidence) in [
        (r#"<!DOCTYPE item [<!ATTLIST item probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE item SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        ("<!DOCTYPE item>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.add_with_override("customXml/item1.xml", "application/xml", format!("{declaration}<item/>"));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "customXml/item1.xml ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/item1.xml"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence), "customXml/item1.xml ({declaration})");
    }
}

#[test]
fn xml_doctype_batch2a_part_roles_grade_error_observed_in_attlist_and_external() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let cases = [
        ("word/commentsExtended.xml", CT_COMMENTS_EXT, "w15:commentsEx", format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"/>"#)),
        ("word/commentsIds.xml", CT_COMMENTS_IDS, "w16cid:commentsIds", format!(r#"<w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#)),
        ("word/people.xml", CT_PEOPLE, "w15:people", format!(r#"<w15:people xmlns:w15="{W15_NS}"/>"#)),
        (
            "docMetadata/LabelInfo.xml",
            "application/vnd.ms-office.classificationlabels+xml",
            "clbl:labelList",
            r#"<clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#.into(),
        ),
        (
            "word/webextensions/webextension1.xml",
            "application/vnd.ms-office.webextension+xml",
            "we:webextension",
            r#"<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#.into(),
        ),
    ];
    for (part, content_type, root, xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (format!(r#"<!DOCTYPE {root} [<!ATTLIST {root} probe CDATA #IMPLIED>]>"#), Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            (format!(r#"<!DOCTYPE {root} SYSTEM "wordcraft-test.dtd">"#), Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            (format!("<!DOCTYPE {root}>"), Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(part, content_type, format!("{declaration}{xml}"));
            match part {
                "word/commentsExtended.xml" => doc.set_doc_rels(
                    r#"<Relationship Id="r1" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
                ),
                "word/commentsIds.xml" => doc.set_doc_rels(
                    r#"<Relationship Id="r1" Type="http://schemas.microsoft.com/office/2011/relationships/commentsIds" Target="commentsIds.xml"/>"#,
                ),
                "word/people.xml" => doc.set_doc_rels(
                    r#"<Relationship Id="r1" Type="http://schemas.microsoft.com/office/2011/relationships/people" Target="people.xml"/>"#,
                ),
                "docMetadata/LabelInfo.xml" => doc.set(
                    "_rels/.rels",
                    rels_xml(&format!(
                        r#"<Relationship Id="rId1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2020/02/relationships/classificationlabels" Target="{part}"/>"#
                    )),
                ),
                "word/webextensions/webextension1.xml" => {
                    doc.add_with_override(
                        "word/webextensions/taskpanes.xml",
                        "application/vnd.ms-office.webextensiontaskpanes+xml",
                        r#"<wetp:taskpanes xmlns:wetp="http://schemas.microsoft.com/office/webextensions/taskpanes/2010/11"/>"#,
                    );
                    doc.set(
                        "_rels/.rels",
                        rels_xml(&format!(
                            r#"<Relationship Id="rId1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2011/relationships/webextensiontaskpanes" Target="word/webextensions/taskpanes.xml"/>"#
                        )),
                    );
                    doc.set(
                        "word/webextensions/_rels/taskpanes.xml.rels",
                        rels_xml(r#"<Relationship Id="rWe" Type="http://schemas.microsoft.com/office/2011/relationships/webextension" Target="webextension1.xml"/>"#),
                    );
                }
                _ => unreachable!(),
            }
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{part} ({declaration})");
        }
    }
}

#[test]
fn xml_doctype_batch2b_diagram_data_grades_error_observed_while_definitions_warn() {
    let ns = "http://schemas.openxmlformats.org/drawingml/2006/diagram";
    let data_part = "word/diagrams/data1.xml";
    let data_ct = "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml";
    for (declaration, verdict, severity, evidence) in [
        (r#"<!DOCTYPE dgm:dataModel [<!ATTLIST dgm:dataModel probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (r#"<!DOCTYPE dgm:dataModel SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        ("<!DOCTYPE dgm:dataModel>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(data_part, data_ct, format!(r#"{declaration}<dgm:dataModel xmlns:dgm="{ns}"/>"#));
        doc.link_main("diagramData", "diagrams/data1.xml");
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "{data_part} ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(data_part));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{data_part} ({declaration})");
    }

    // Batch 2b measured external SYSTEM form tolerated on Windows and web for all three diagram definitions (external PUBLIC is unmeasured and remains Warning/ByConstruction).
    for (part, root, kind) in [
        ("word/diagrams/layout1.xml", "layoutDef", "diagramLayout"),
        ("word/diagrams/colors1.xml", "colorsDef", "diagramColors"),
        ("word/diagrams/quickStyle1.xml", "styleDef", "diagramStyle"),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            &format!("application/vnd.openxmlformats-officedocument.drawingml.{kind}+xml"),
            format!(r#"<!DOCTYPE dgm:{root} SYSTEM "wordcraft-test.dtd"><dgm:{root} xmlns:dgm="{ns}"/>"#),
        );
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part}: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{part}");
    }
}

#[test]
fn xml_doctype_batch2a_story_owner_rels_grade_error_observed_in_attlist_and_external() {
    let cases = [
        ("word/header1.xml", "word/_rels/header1.xml.rels", CT_HEADER, "header", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        ("word/footer1.xml", "word/_rels/footer1.xml.rels", CT_FOOTER, "footer", format!(r#"<w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#)),
        ("word/endnotes.xml", "word/_rels/endnotes.xml.rels", CT_ENDNOTES, "endnotes", format!(r#"<w:endnotes xmlns:w="{W_NS}"/>"#)),
        ("word/comments.xml", "word/_rels/comments.xml.rels", CT_COMMENTS, "comments", format!(r#"<w:comments xmlns:w="{W_NS}"/>"#)),
    ];
    for (owner, rels_part, owner_ct, rel_kind, owner_xml) in cases {
        for (declaration, verdict, severity, evidence) in [
            (r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            (r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
            ("<!DOCTYPE Relationships>", Verdict::Pass, Severity::Warning, Evidence::ByConstruction),
        ] {
            let mut doc = Doc::minimal();
            doc.add_with_override(owner, owner_ct, owner_xml.clone());
            doc.link_main(rel_kind, owner.strip_prefix("word/").unwrap());
            doc.set(rels_part, with_doctype(rels_xml(""), declaration));
            let report = validate(&doc);
            assert_eq!(report.verdict, verdict, "{rels_part} ({declaration}): {report:?}");
            let finding = assert_finding(&report, "XML-DOCTYPE", Some(rels_part));
            assert_eq!((finding.severity, finding.evidence), (severity, evidence), "{rels_part} ({declaration})");
        }
    }
}

#[test]
fn xml_doctype_batch2a_external_rels_grade_error_observed_and_unmoved_cells_hold() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;

    // Package rels (_rels/.rels): external moves to Error/ByConstruction.
    {
        let mut doc = Doc::minimal();
        let original = doc.get("_rels/.rels").to_vec();
        doc.set("_rels/.rels", with_doctype(original, external));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("_rels/.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }

    // Main-document rels: external moves to Error/ByConstruction; ATTLIST remains Warning/ByConstruction.
    for (declaration, verdict, severity, evidence) in [
        (external, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (attlist, Verdict::Incomplete, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.set("word/_rels/document.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "word/_rels/document.xml.rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/document.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }

    // Custom XML item rels: external moves to Error/ByConstruction.
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.add_with_override("customXml/item1.xml", "application/xml", "<item/>");
        doc.set("customXml/_rels/item1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/_rels/item1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }

    // Chart-owner rels: external moves to Error/ByConstruction; ATTLIST remains Error/ByConstruction (already measured in 2026-11-22–23).
    for declaration in [external, attlist] {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            "word/charts/chart1.xml",
            CT_CHART,
            r#"<c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#,
        );
        doc.link_main("chart", "charts/chart1.xml");
        doc.set("word/charts/_rels/chart1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "chart rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/charts/_rels/chart1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }

    // Footnotes-owner rels: external moves to Error/ByConstruction; ATTLIST stays Warning/ByConstruction (measured tolerated).
    for (declaration, verdict, severity, evidence) in [
        (external, Verdict::Fail, Severity::Error, Evidence::ByConstruction),
        (attlist, Verdict::Incomplete, Severity::Warning, Evidence::ByConstruction),
    ] {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rFn" Type="{REL_NS}/footnotes" Target="footnotes.xml"/>"#));
        doc.add_with_override("word/footnotes.xml", CT_FOOTNOTES, format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/_rels/footnotes.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        assert_eq!(report.verdict, verdict, "footnotes rels ({declaration}): {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/footnotes.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (severity, evidence));
    }
}

#[test]
fn xml_doctype_ownerless_rels_grade_warning_by_construction() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;

    // Orphan header Override without a `word/header1.xml` entry must not supply observed owner evidence.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "{declaration}");
    }

    // Orphan chart Override without a `word/charts/chart1.xml` entry must not supply observed owner evidence.
    {
        let mut doc = Doc::minimal();
        doc.set("[Content_Types].xml", content_types_xml(&[], &[("/word/charts/chart1.xml", CT_CHART)]));
        doc.set("word/charts/_rels/chart1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/charts/_rels/chart1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Dangling customXml relationship target without a `customXml/item1.xml` entry must not supply observed owner evidence.
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rCx" Type="{REL_NS}/customXml" Target="../customXml/item1.xml"/>"#));
        doc.set("customXml/_rels/item1.xml.rels", with_doctype(rels_xml(""), external));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("customXml/_rels/item1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_ambiguous_rels_owner_grades_warning_by_construction() {
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let external = r#"<!DOCTYPE Relationships SYSTEM "wordcraft-test.dtd">"#;
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);

    // Case-colliding header owner entries are not uniquely resolved.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/Header1.xml", header_xml.clone());
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let report = validate(&doc);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "case collision: {declaration}");
    }

    // Duplicate ZIP archive records for the header owner collapse its identity and are not uniquely resolved.
    for declaration in [attlist, external] {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
        doc.set("word/header2.xml", header_xml.clone());
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), declaration));
        let zip = replace_all(&doc.build(), b"word/header2.xml", b"word/header1.xml");
        let report = validate_bytes(&zip);
        assert_finding(&report, "PKG-DUP-ENTRY", None);
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction), "duplicate entry: {declaration}");
    }
}

#[test]
fn xml_doctype_incomplete_identity_rels_owner_grades_warning_by_construction() {
    let attlist = r#"<!DOCTYPE Relationships [<!ATTLIST Relationship probe CDATA #IMPLIED>]>"#;
    let header_xml = format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#);

    // An unexplained directory-record residual (triggered here by `word/pad.xml` alongside
    // `/word/pad.xml`) leaves package entry-identity discovery incomplete (`identity_incomplete`),
    // so a single visible header entry must not supply Error/ByConstruction owner evidence.
    let mut doc = Doc::minimal();
    doc.add_with_override("word/header1.xml", CT_HEADER, header_xml.clone());
    doc.link_main("header", "header1.xml");
    doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), attlist));
    doc.set("word/pad.xml", "<pad/>");
    doc.set("xword/pad.xml", "<pad/>");
    let incomplete_zip = replace_all(&doc.build(), b"xword/pad.xml", b"/word/pad.xml");
    let report = validate_bytes(&incomplete_zip);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("unaccounted records were not examined")),
        "expected unexplained directory residual note: {:?}",
        report.coverage_notes
    );
    let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
    assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));

    // Control: the same shape without the unexplained residual has complete discovery and grades Error/ByConstruction.
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
    assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
}

#[test]
fn xml_doctype_classificationlabels_external_public_warns_while_system_errors() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let part = "docMetadata/LabelInfo.xml";
    let content_type = "application/vnd.ms-office.classificationlabels+xml";
    let xml = r#"<clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#;
    let pkg_rels = rels_xml(&format!(
        r#"<Relationship Id="rId1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2020/02/relationships/classificationlabels" Target="{part}"/>"#
    ));

    // Batch 3 (#7735, 2026-11-28): PUBLIC is tolerated on both Windows and web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            content_type,
            format!(r#"<!DOCTYPE clbl:labelList PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#),
        );
        doc.set("_rels/.rels", pkg_rels.clone());
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Batch 2a (#7735, 2026-11-28): SYSTEM is refused on Word for the web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE clbl:labelList SYSTEM "wordcraft-test.dtd">{xml}"#));
        doc.set("_rels/.rels", pkg_rels);
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} SYSTEM: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_webextension_external_public_warns_while_system_errors() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let part = "word/webextensions/webextension1.xml";
    let content_type = "application/vnd.ms-office.webextension+xml";
    let xml = r#"<we:webextension xmlns:we="http://schemas.microsoft.com/office/webextensions/webextension/2010/11"/>"#;
    let link_webext = |doc: &mut Doc| {
        doc.add_with_override(
            "word/webextensions/taskpanes.xml",
            "application/vnd.ms-office.webextensiontaskpanes+xml",
            r#"<wetp:taskpanes xmlns:wetp="http://schemas.microsoft.com/office/webextensions/taskpanes/2010/11"/>"#,
        );
        doc.set(
            "_rels/.rels",
            rels_xml(&format!(
                r#"<Relationship Id="rId1" Type="{REL_NS}/officeDocument" Target="word/document.xml"/><Relationship Id="rId2" Type="http://schemas.microsoft.com/office/2011/relationships/webextensiontaskpanes" Target="word/webextensions/taskpanes.xml"/>"#
            )),
        );
        doc.set(
            "word/webextensions/_rels/taskpanes.xml.rels",
            rels_xml(
                r#"<Relationship Id="rWe" Type="http://schemas.microsoft.com/office/2011/relationships/webextension" Target="webextension1.xml"/>"#,
            ),
        );
    };

    // Batch 3 (#7735, 2026-11-28): PUBLIC is tolerated on both Windows and web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(
            part,
            content_type,
            format!(r#"<!DOCTYPE we:webextension PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#),
        );
        link_webext(&mut doc);
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Pass, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
    }

    // Batch 2a (#7735, 2026-11-28): SYSTEM is refused on Word for the web.
    {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE we:webextension SYSTEM "wordcraft-test.dtd">{xml}"#));
        link_webext(&mut doc);
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} SYSTEM: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_other_promoted_external_public_cells_grade_error_observed() {
    const REL_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let rels_public = r#"<!DOCTYPE Relationships PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">"#;

    // Other promoted part roles retain Error/ByConstruction under PUBLIC syntax (batch 3).
    for (part, content_type, root, rel_type, xml) in [
        ("word/header1.xml", CT_HEADER, "w:hdr", format!("{REL_NS}/header"), format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#)),
        (
            "word/commentsExtended.xml",
            CT_COMMENTS_EXT,
            "w15:commentsEx",
            "http://schemas.microsoft.com/office/2011/relationships/commentsExtended".to_string(),
            format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"/>"#),
        ),
        (
            "word/diagrams/data1.xml",
            "application/vnd.openxmlformats-officedocument.drawingml.diagramData+xml",
            "dgm:dataModel",
            format!("{REL_NS}/diagramData"),
            r#"<dgm:dataModel xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"/>"#.into(),
        ),
    ] {
        let mut doc = Doc::minimal();
        doc.add_with_override(part, content_type, format!(r#"<!DOCTYPE {root} PUBLIC "-//WordCraft//DTD Test//EN" "wordcraft-test.dtd">{xml}"#));
        doc.set_doc_rels(&format!(r#"<Relationship Id="r1" Type="{rel_type}" Target="{}"/>"#, part.strip_prefix("word/").unwrap()));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{part} PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some(part));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction), "{part} PUBLIC");
    }

    // Promoted relationships External PUBLIC cases retain Error/ByConstruction (batch 3).
    {
        let mut doc = Doc::minimal();
        let original = doc.get("_rels/.rels").to_vec();
        doc.set("_rels/.rels", with_doctype(original, rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "_rels/.rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("_rels/.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }
    {
        let mut doc = Doc::minimal();
        doc.add_with_override("word/header1.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
        doc.link_main("header", "header1.xml");
        doc.set("word/_rels/header1.xml.rels", with_doctype(rels_xml(""), rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "header rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/header1.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }
    {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(&format!(r#"<Relationship Id="rFn" Type="{REL_NS}/footnotes" Target="footnotes.xml"/>"#));
        doc.add_with_override("word/footnotes.xml", CT_FOOTNOTES, format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/_rels/footnotes.xml.rels", with_doctype(rels_xml(""), rels_public));
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "footnotes rels PUBLIC: {report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/footnotes.xml.rels"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Error, Evidence::ByConstruction));
    }
}

#[test]
fn xml_doctype_evidence_survives_a_document_profile_gate_or_encoding_error() {
    let mut doc = Doc::minimal();
    let strict = document_xml("<w:p/>");
    let strict = with_doctype(strict, "<!DOCTYPE w:document>").replace(W_NS, "http://purl.oclc.org/ooxml/wordprocessingml/main");
    doc.set("word/document.xml", strict);
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
    assert!(report.coverage_notes.iter().any(|note| note.contains("Strict OOXML")), "{report:?}");

    let xml = "<!DOCTYPE w:document><w:document>";
    let utf8 = [xml.as_bytes(), &[0xff]].concat();
    let utf16_le = [vec![0xff, 0xfe], xml.encode_utf16().flat_map(u16::to_le_bytes).collect(), vec![0xff]].concat();
    let utf16_be = [vec![0xfe, 0xff], xml.encode_utf16().flat_map(u16::to_be_bytes).collect(), vec![0xd8, 0x00]].concat();
    for bytes in [utf8, utf16_le, utf16_be] {
        doc.set("word/document.xml", bytes);
        let report = validate(&doc);
        assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        let finding = assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::ByConstruction));
        assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    }
}

#[test]
fn xml_doctype_behind_leading_bom_matches_plain_and_single_bom() {
    let ext_xml = format!(
        r#"<?xml version="1.0"?><!DOCTYPE w15:commentsEx [<!ENTITY e "v">]><w15:commentsEx xmlns:w15="{W15_NS}" xmlns:mc="{MC_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#
    );
    let ids_xml = format!(
        r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}" xmlns:mc="{MC_NS}"><w16cid:commentId w16cid:paraId="00000001" w16cid:durableId="00000001"/><w16cid:commentId w16cid:paraId="00000002" w16cid:durableId="00000002"/></w16cid:commentsIds>"#
    );
    let comments_xml = format!(
        r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="00000001"/><w:p w14:paraId="00000002"/></w:comment></w:comments>"#
    );
    let make_report = |ext_bytes: Vec<u8>| {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[
                    ("/word/document.xml", CT_MAIN),
                    ("/word/comments.xml", CT_COMMENTS),
                    ("/word/commentsExtended.xml", CT_COMMENTS_EXT),
                    ("/word/commentsIds.xml", CT_COMMENTS_IDS),
                ],
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
            r#"<Relationship Id="rCE" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
            r#"<Relationship Id="rCID" Type="http://schemas.microsoft.com/office/2016/09/relationships/commentsIds" Target="commentsIds.xml"/>"#,
        ));
        d.set("word/comments.xml", comments_xml.clone());
        d.set("word/commentsExtended.xml", ext_bytes);
        d.set("word/commentsIds.xml", ids_xml.clone());
        validate(&d)
    };
    let shape = |r: &Report| {
        (
            r.verdict,
            r.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.clone(), f.message.clone())).collect::<Vec<_>>(),
            r.coverage_notes.clone(),
            r.checks_run.clone(),
        )
    };

    const BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
    let plain = make_report(ext_xml.as_bytes().to_vec());
    let bom1 = make_report([BOM, ext_xml.as_bytes()].concat());
    let bom2 = make_report([BOM, BOM, ext_xml.as_bytes()].concat());
    assert_eq!(plain.verdict, Verdict::Fail, "{plain:?}");
    let doc_f = assert_finding(&plain, "XML-DOCTYPE", Some("word/commentsExtended.xml"));
    assert_eq!((doc_f.severity, doc_f.evidence), (Severity::Error, Evidence::ByConstruction));
    assert_eq!(shape(&bom1), shape(&plain));
    assert_eq!(shape(&bom2), shape(&plain));

    // Double UTF-16 BOMs also leave a leading U+FEFF after `xml_encoding` strips the first BOM.
    let utf16_le_bom2: Vec<u8> = [0xFF, 0xFE, 0xFF, 0xFE].into_iter().chain(ext_xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let utf16_be_bom2: Vec<u8> = [0xFE, 0xFF, 0xFE, 0xFF].into_iter().chain(ext_xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
    for bytes in [utf16_le_bom2, utf16_be_bom2] {
        let report = make_report(bytes);
        assert_eq!(shape(&report), shape(&plain));
    }

    // Malformed UTF-8 after a double-BOM prolog still detects the DOCTYPE via `decoded_prefix`.
    let malformed = make_report([BOM, BOM, ext_xml.as_bytes(), &[0xFF]].concat());
    let doc_f = assert_finding(&malformed, "XML-DOCTYPE", Some("word/commentsExtended.xml"));
    assert_eq!((doc_f.severity, doc_f.evidence), (Severity::Error, Evidence::ByConstruction));
    assert_finding(&malformed, "XML-MALFORMED", Some("word/commentsExtended.xml"));
}

#[test]
fn xml_doctype_requires_readable_declaration_evidence() {
    let mut doc = Doc::minimal();
    let xml = document_xml("<w:p><w:r><w:t><![CDATA[<!DOCTYPE w:document>]]></w:t></w:r></w:p>");
    let lookalikes = "<!-- <!DOCTYPE w:document> --><?test <!DOCTYPE w:document>?>";
    doc.set("word/document.xml", with_doctype(xml, lookalikes));
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.findings.is_empty(), "{report:?}");

    for declaration in [lookalikes, "<!DOCTYPE w:document>"] {
        doc.set("word/document.xml", with_doctype(document_xml("<w:p/>"), declaration));
        let unreadable = claim_entry_method(&doc.build(), "word/document.xml", 12);
        let report = validate_bytes(&unreadable);
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(report.findings.is_empty(), "{report:?}");
    }
}

#[test]
fn xml_empty_main_part_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw("");
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
    assert!(f.message.contains("document element"), "{}", f.message);
}

#[test]
fn xml_two_roots_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"/><w:document xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert!(f.message.contains("document element"), "{}", f.message);
}

#[test]
fn xml_duplicate_attribute_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" w:dup="1" w:dup="2"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn xml_unclosed_attribute_quote_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:p w:val="unclosed/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn xml_malformed_unreferenced_is_a_warning_and_verdict_stays_pass() {
    let mut d = Doc::minimal();
    d.set("word/junk.xml", b"<junk>".to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/junk.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Observed);
}

#[test]
fn xml_undeclared_prefix() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document {}><w:body><foo:bar/></w:body></w:document>"#, ns(true, false)));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn undeclared_mc_ignorable_prefix() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:body><w:p mc:Ignorable="w14"/></w:body></w:document>"#
    ));
    let report = validate(&d);
    assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/document.xml"));
}

#[test]
fn xml_invalid_char_literal() {
    let mut d = Doc::minimal();
    let body = format!("<w:p><w:r><w:t>bad{}\u{000B}char</w:t></w:r></w:p>", "");
    d.set_document(&body);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn xml_invalid_char_reference() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>bad&#xB;</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));
}

#[test]
fn utf16_document_part_is_valid() {
    let mut d = Doc::minimal();
    let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
    d.set("word/document.xml", utf16_le_with_bom(&xml));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "XML-INVALID-CHAR"));
    assert!(!has(&report, "XML-MALFORMED"), "{:?}", report.findings);
}

#[test]
fn utf8_bytes_declaring_utf16_make_the_report_incomplete() {
    for encoding in ["UTF-16", "utf-16le", "Utf-16BE"] {
        let xml = format!(r#"<?xml version="1.0" encoding="{encoding}"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
        let mut baseline = None;
        for count in 0..=2 {
            let mut d = Doc::minimal();
            let mut bytes = [0xef, 0xbb, 0xbf].repeat(count);
            bytes.extend_from_slice(xml.as_bytes());
            d.set("word/document.xml", bytes);
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Incomplete, "{encoding}, {count} BOMs: {report:?}");
            assert!(report.findings.is_empty(), "{report:?}");
            assert_eq!(report.coverage_notes.len(), 1, "{report:?}");
            let note = &report.coverage_notes[0];
            assert!(note.contains("word/document.xml") && note.contains("UTF-8") && note.contains("UTF-16"), "{note}");
            assert_eq!(&report.coverage_notes, baseline.get_or_insert_with(|| report.coverage_notes.clone()));
        }
    }
}

#[test]
fn utf16_bytes_declaring_utf8_decode_by_bom_and_report_incomplete() {
    let encode_utf16 = |xml: &str, le: bool, bom_count: usize| -> Vec<u8> {
        let bom: [u8; 2] = if le { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
        bom.repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })).collect()
    };

    for (enc_label, le) in [("UTF-16LE", true), ("UTF-16BE", false)] {
        for declared in ["UTF-8", "utf-8", "Utf-8", "utf8"] {
            let xml = format!(r#"<?xml version="1.0" encoding="{declared}"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
            let mut baseline = None;
            for count in 0..=2 {
                let mut d = Doc::minimal();
                d.set("word/document.xml", encode_utf16(&xml, le, count));
                let report = validate(&d);
                assert_eq!(report.verdict, Verdict::Incomplete, "{enc_label}, {declared}, {count} BOMs: {report:?}");
                assert!(report.findings.is_empty(), "{report:?}");
                assert_eq!(report.coverage_notes.len(), 1, "{report:?}");
                let note = &report.coverage_notes[0];
                assert!(
                    note.contains("word/document.xml")
                        && note.contains("UTF-8")
                        && note.contains(enc_label)
                        && note.contains("encoding disagreement"),
                    "{note}"
                );
                assert_eq!(&report.coverage_notes, baseline.get_or_insert_with(|| report.coverage_notes.clone()));
            }
        }

        // BOM wins: checks still run on the decoded part, so real errors still fail while keeping the note.
        let defective = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:tbl><w:tr><w:tc/></w:tr></w:tbl><w:p/></w:body></w:document>"#
        );
        for count in 0..=2 {
            let mut d = Doc::minimal();
            d.set("word/document.xml", encode_utf16(&defective, le, count));
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Fail, "{enc_label} defective, {count} BOMs: {report:?}");
            assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
            assert_eq!(report.coverage_notes.len(), 1, "{report:?}");
            assert!(
                report.coverage_notes[0].contains("word/document.xml")
                    && report.coverage_notes[0].contains("UTF-8")
                    && report.coverage_notes[0].contains(enc_label),
                "{:?}",
                report.coverage_notes
            );
        }
    }
}

#[test]
fn utf16_endianness_disagreement_decodes_by_bom_and_reports_incomplete() {
    let encode_utf16 = |xml: &str, le: bool, bom_count: usize| -> Vec<u8> {
        let bom: [u8; 2] = if le { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
        bom.repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() })).collect()
    };

    // Contradicting endianness declarations report incomplete and name both encodings.
    for (decoded_label, le, contradicting, expected_decl) in
        [("UTF-16LE", true, ["UTF-16BE", "utf-16be"], "UTF-16BE"), ("UTF-16BE", false, ["UTF-16LE", "Utf-16LE"], "UTF-16LE")]
    {
        for decl in contradicting {
            let xml = format!(r#"<?xml version="1.0" encoding="{decl}"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
            let mut baseline = None;
            for count in 0..=2 {
                let mut d = Doc::minimal();
                d.set("word/document.xml", encode_utf16(&xml, le, count));
                let report = validate(&d);
                assert_eq!(report.verdict, Verdict::Incomplete, "{decoded_label} declaring {decl}, {count} BOMs: {report:?}");
                assert!(report.findings.is_empty(), "{report:?}");
                assert_eq!(report.coverage_notes.len(), 1, "{report:?}");
                let note = &report.coverage_notes[0];
                assert!(
                    note.contains("word/document.xml")
                        && note.contains(expected_decl)
                        && note.contains(decoded_label)
                        && note.contains("encoding disagreement"),
                    "{note}"
                );
                assert_eq!(&report.coverage_notes, baseline.get_or_insert_with(|| report.coverage_notes.clone()));
            }
        }
    }

    // Matching endianness and generic UTF-16 stay clean across 0..=2 BOMs.
    for (le, matching) in [(true, ["UTF-16", "UTF-16LE"]), (false, ["UTF-16", "UTF-16BE"])] {
        for decl in matching {
            let xml = format!(r#"<?xml version="1.0" encoding="{decl}"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
            for count in 0..=2 {
                let mut d = Doc::minimal();
                d.set("word/document.xml", encode_utf16(&xml, le, count));
                let report = validate(&d);
                assert_eq!(report.verdict, Verdict::Pass, "matching le={le}, {decl}, {count} BOMs: {report:?}");
                assert!(report.findings.is_empty(), "{report:?}");
                assert!(report.coverage_notes.is_empty(), "{report:?}");
            }
        }
    }
}

#[test]
fn bom_vs_declaration_disagreement_on_manifest_and_rels_reports_incomplete() {
    for part in ["[Content_Types].xml", "_rels/.rels"] {
        let mut d = Doc::minimal();
        let original = String::from_utf8(d.get(part).to_vec()).expect("utf8");
        assert!(original.contains(r#"encoding="UTF-8""#), "{part} must declare UTF-8: {original}");
        d.set(part, utf16_le_with_bom(&original));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Incomplete, "{part}: {report:?}");
        assert!(report.findings.is_empty(), "{part}: {report:?}");
        assert_eq!(report.coverage_notes.len(), 1, "{part}: {report:?}");
        let note = &report.coverage_notes[0];
        assert!(note.contains(part) && note.contains("UTF-8") && note.contains("UTF-16LE") && note.contains("encoding disagreement"), "{note}");
    }
}

#[test]
fn encoding_disagreement_on_malformed_unused_part_reports_incomplete() {
    let encode_utf16 = |xml: &str, le: bool, bom_count: usize, suffix: &[u8]| -> Vec<u8> {
        let bom: [u8; 2] = if le { [0xFF, 0xFE] } else { [0xFE, 0xFF] };
        bom.repeat(bom_count)
            .into_iter()
            .chain(xml.encode_utf16().flat_map(|u| if le { u.to_le_bytes() } else { u.to_be_bytes() }))
            .chain(suffix.iter().copied())
            .collect()
    };

    let part = "word/orphan.xml";

    // Unused XML part with invalid UTF-8 and supported UTF-16 declaration: warning finding plus
    // Incomplete coverage and byte-identification wording across 0..=2 BOMs.
    for (decl, expected_decl) in [("UTF-16", "UTF-16"), ("utf-16le", "UTF-16LE"), ("Utf-16BE", "UTF-16BE")] {
        let xml = format!(r#"<?xml version="1.0" encoding="{decl}"?><r>"#);
        let expected_note = format!("{part} declares {expected_decl} but its bytes identify as UTF-8; the encoding disagreement could not be graded");
        for bom_count in 0..=2 {
            let mut bytes = [0xEFu8, 0xBB, 0xBF].repeat(bom_count);
            bytes.extend_from_slice(xml.as_bytes());
            bytes.push(0xFF);
            let mut d = Doc::minimal();
            d.set(part, bytes);
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Incomplete, "utf8 {decl} bom={bom_count}: {report:?}");
            let finding = assert_finding(&report, "XML-MALFORMED", Some(part));
            assert_eq!(finding.severity, Severity::Warning, "{report:?}");
            assert_eq!(report.findings.len(), 1, "{report:?}");
            assert_eq!(report.coverage_notes, [expected_note.as_str()], "utf8 {decl} bom={bom_count}");
        }
    }

    // Unused XML part with malformed UTF-16 (truncated unit or unpaired surrogate) and disagreeing
    // declaration: warning finding plus Incomplete coverage and byte-identification wording across 0..=2 BOMs.
    for (wire_label, le, decls) in
        [("UTF-16LE", true, [("UTF-8", "UTF-8"), ("UTF-16BE", "UTF-16BE")]), ("UTF-16BE", false, [("UTF-8", "UTF-8"), ("UTF-16LE", "UTF-16LE")])]
    {
        let surrogate = if le { [0x00u8, 0xD8] } else { [0xD8u8, 0x00] };
        for (decl, expected_decl) in decls {
            let xml = format!(r#"<?xml version="1.0" encoding="{decl}"?><r/>"#);
            let expected_note =
                format!("{part} declares {expected_decl} but its bytes identify as {wire_label}; the encoding disagreement could not be graded");
            for (kind, suffix) in [("truncated", [0x00u8].as_slice()), ("unpaired surrogate", surrogate.as_slice())] {
                for bom_count in 0..=2 {
                    let mut d = Doc::minimal();
                    d.set(part, encode_utf16(&xml, le, bom_count, suffix));
                    let report = validate(&d);
                    assert_eq!(report.verdict, Verdict::Incomplete, "{wire_label} {decl} {kind} bom={bom_count}: {report:?}");
                    let finding = assert_finding(&report, "XML-MALFORMED", Some(part));
                    assert_eq!(finding.severity, Severity::Warning, "{report:?}");
                    assert_eq!(report.findings.len(), 1, "{report:?}");
                    assert_eq!(report.coverage_notes, [expected_note.as_str()], "{wire_label} {decl} {kind} bom={bom_count}");
                }
            }
        }
    }

    // Matching declaration or 3 BOMs on a malformed unused part keep Warning + Pass with no disagreement note.
    for (label, bytes) in [
        ("matching utf8", [br#"<?xml version="1.0" encoding="UTF-8"?><r>"#.as_slice(), &[0xFF]].concat()),
        ("matching utf16le", encode_utf16(r#"<?xml version="1.0" encoding="UTF-16LE"?><r/>"#, true, 1, &[0x00])),
        ("disagreeing utf16le bom=3", encode_utf16(r#"<?xml version="1.0" encoding="UTF-8"?><r/>"#, true, 3, &[0x00])),
    ] {
        let mut d = Doc::minimal();
        d.set(part, bytes);
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "{label}: {report:?}");
        let finding = assert_finding(&report, "XML-MALFORMED", Some(part));
        assert_eq!(finding.severity, Severity::Warning, "{label}: {report:?}");
        assert!(report.coverage_notes.is_empty(), "{label} notes: {:?}", report.coverage_notes);
    }

    // Unsupported encoding and IncompleteDeclaration decode errors keep only their own note (no disagreement note).
    {
        let mut d = Doc::minimal();
        d.set(part, encode_utf16(r#"<?xml version="1.0" encoding="windows-1252"?><r/>"#, true, 1, &[0x00]));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Incomplete, "unsupported: {report:?}");
        assert!(report.findings.is_empty(), "unsupported findings: {:?}", report.findings);
        assert_eq!(report.coverage_notes, [format!("{part} declares the unsupported encoding windows-1252; its checks were skipped")]);
    }
    {
        let mut d = Doc::minimal();
        let over_bound = format!(r#"<?xml version="1.0" encoding="UTF-8" {}?><r/>"#, " ".repeat(1 << 20));
        d.set(part, encode_utf16(&over_bound, true, 1, &[0x00]));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Incomplete, "unterminated: {report:?}");
        assert!(report.findings.is_empty(), "unterminated findings: {:?}", report.findings);
        assert_eq!(
            report.coverage_notes,
            [format!(
                "{part} begins an XML declaration that does not terminate within the scan bound; its encoding could not be decided, so its checks were skipped"
            )]
        );
    }

    // Non-XML binary parts are never subject to XML encoding-disagreement notes even if their bytes resemble one.
    {
        let mut d = Doc::minimal();
        d.add_with_override(
            "word/media/raw.bin",
            "application/octet-stream",
            encode_utf16(r#"<?xml version="1.0" encoding="UTF-8"?><r/>"#, true, 1, &[0x00]),
        );
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "non-xml binary: {report:?}");
        assert!(report.findings.is_empty(), "non-xml binary findings: {:?}", report.findings);
        assert!(report.coverage_notes.is_empty(), "non-xml binary notes: {:?}", report.coverage_notes);
    }
}

#[test]
fn encoding_disagreement_on_malformed_main_and_reachable_parts_keeps_fail_and_wording() {
    let encode_utf16_le = |xml: &str, suffix: &[u8]| -> Vec<u8> {
        [0xFFu8, 0xFE].into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).chain(suffix.iter().copied()).collect()
    };

    // Main part with strict-decode failure + disagreement: Fail (Corrupt) plus byte-identification note.
    {
        let mut d = Doc::minimal();
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p/></w:body></w:document>"#);
        d.set("word/document.xml", encode_utf16_le(&xml, &[0x00]));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "main decode-fail: {report:?}");
        let finding = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
        assert_eq!(finding.severity, Severity::Corrupt, "{report:?}");
        assert_eq!(
            report.coverage_notes,
            ["word/document.xml declares UTF-8 but its bytes identify as UTF-16LE; the encoding disagreement could not be graded"]
        );
    }

    // Reachable header part with strict-decode failure + disagreement: Fail (Error) plus byte-identification note.
    {
        let mut d = Doc::minimal();
        let xml = format!(r#"<?xml version="1.0" encoding="UTF-16"?><w:hdr xmlns:w="{W_NS}"><w:p>"#);
        let mut bytes = xml.into_bytes();
        bytes.push(0xFF);
        d.link_main("header", "header1.xml");
        d.add_with_override("word/header1.xml", CT_HEADER, bytes);
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "header decode-fail: {report:?}");
        let finding = assert_finding(&report, "XML-MALFORMED", Some("word/header1.xml"));
        assert_eq!(finding.severity, Severity::Error, "{report:?}");
        assert_eq!(
            report.coverage_notes,
            ["word/header1.xml declares UTF-16 but its bytes identify as UTF-8; the encoding disagreement could not be graded"]
        );
    }

    // Contrast: a part whose strict decode succeeds (even if its XML syntax is malformed) keeps the
    // existing "bytes were decoded as" wording unchanged.
    {
        let mut d = Doc::minimal();
        let bad_syntax = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><unclosed></w:document>"#);
        d.set("word/document.xml", encode_utf16_le(&bad_syntax, &[]));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "decoded syntax-malformed: {report:?}");
        let finding = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
        assert_eq!(finding.severity, Severity::Corrupt, "{report:?}");
        assert_eq!(
            report.coverage_notes,
            ["word/document.xml declares UTF-8 but its bytes were decoded as UTF-16LE; the encoding disagreement could not be graded"]
        );
    }
}

#[test]
fn cdata_with_character_reference_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t><![CDATA[&#x0;]]></w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn comment_with_character_reference_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><!--&#x0;--></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn xml_allowed_control_chars_do_not_fire() {
    let mut d = Doc::minimal();
    d.set_document("<w:p><w:r><w:t>tab\there\nand&#x9;ref</w:t></w:r></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn rel_dup_id() {
    let mut d = Doc::minimal();
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://one.example/" TargetMode="External"/>"#,
        r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://two.example/" TargetMode="External"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert!(!has(&report, "REL-DANGLING"), "external targets never dangle");
}

#[test]
fn the_same_id_in_two_rels_parts_is_not_a_duplicate() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://one.example/" TargetMode="External"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-DUP-ID"), "rId1 in another .rels part is legal");
}

#[test]
fn rel_dangling() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/missing.png"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
    assert!(f.message.contains("missing"), "message should say the content is missing: {}", f.message);
}

#[test]
fn external_relationship_does_not_dangle() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"));
}

#[test]
fn percent_encoded_target_resolves() {
    // Non-space percent-escapes stay as on base (unmeasured on Word).
    let report = validate(&image_doc("word/media/café.png", "media/caf%C3%A9.png"));
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn space_entry_does_not_match_percent20_target() {
    let report = validate(&image_doc("word/media/my image.png", "media/my%20image.png"));
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    let f = assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
    assert!(f.message.contains("word/media/my%20image.png"), "{}", f.message);
}

#[test]
fn space_entry_matches_space_target() {
    let report = validate(&image_doc("word/media/my image.png", "media/my image.png"));
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn space_mismatch_with_other_escape_still_dangles() {
    let report = validate(&image_doc("word/media/café image.png", "media/caf%C3%A9%20image.png"));
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
}

#[test]
fn percent25_followed_by_20_does_not_trigger_space_mismatch() {
    let report = validate(&image_doc("word/media/my%20image.png", "media/my%2520image.png"));
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn leading_encoded_slash_with_percent20_target_does_not_match_space_entry() {
    let report = validate(&image_doc("word/media/my image.png", "/%2Fword/media/my%20image.png"));
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
}

#[test]
fn space_directory_does_not_match_percent20_directory_target() {
    let report = validate(&image_doc("word/my dir/image.png", "my%20dir/image.png"));
    assert_eq!(report.verdict, Verdict::Fail, "{:?}", report.findings);
    assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
}

#[test]
fn percent20_entry_beats_space_entry_for_percent20_target() {
    let mut d = image_doc("word/media/my image.png", "media/my%20image.png");
    d.set("word/media/my%20image.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/media/my image.png", "text/plain"), ("/word/media/my%20image.png", "image/png")]));
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
    assert!(!has(&report, "REL-TYPED"), "{:?}", report.findings);
}

fn image_doc(entry: &str, target: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set(entry, b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(&format!(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{target}"/>"#
    ));
    d
}

#[test]
fn percent_encoded_entry_name_matches_encoded_target() {
    let encoded = validate(&image_doc("word/media/my%20image.png", "media/my%20image.png"));
    assert!(!has(&encoded, "REL-DANGLING"), "{:?}", encoded.findings);
}

#[test]
fn unescaped_target_does_not_match_encoded_entry() {
    let report = validate(&image_doc("word/media/my%20image.png", "media/my image.png"));
    assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
}

#[test]
fn percent_encoded_entry_name_is_not_an_orphan_or_untyped() {
    let mut d = image_doc("word/media/my%20image.png", "media/my%20image.png");
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/media/my%20image.png", "image/png")]));
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
    assert!(!has(&report, "CT-UNDECLARED"), "{:?}", report.findings);
    assert!(!report.findings.iter().any(|f| f.part.as_deref() == Some("word/media/my%20image.png")), "{:?}", report.findings);
}

#[test]
fn missing_percent_encoded_target_still_dangles() {
    let report = validate(&image_doc("word/media/other%20image.png", "media/my%20image.png"));
    assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
}

#[test]
fn lossy_target_spelled_like_its_entry_does_not_dangle() {
    // An escape that is not valid UTF-8, or that encodes a separator, still names the entry spelled the same.
    for name in ["caf%E9.png", "a%2Fb.png", "a%5Cb.png"] {
        let report = validate(&image_doc(&format!("word/media/{name}"), &format!("media/{name}")));
        assert!(!has(&report, "REL-DANGLING"), "{name}: {:?}", report.findings);
    }
}

#[test]
fn missing_lossy_target_still_dangles() {
    for (entry, target) in [("caf%E8.png", "caf%E9.png"), ("a%2Fc.png", "a%2Fb.png"), ("a%5Cc.png", "a%5Cb.png")] {
        let report = validate(&image_doc(&format!("word/media/{entry}"), &format!("media/{target}")));
        assert_eq!(report.verdict, Verdict::Fail, "{target}");
        assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
    }
}

#[test]
fn encoded_separator_in_entry_name_is_not_a_path_separator() {
    for entry in ["word/media%2Fimage1.png", "word/media%2fimage1.png", "word/media%5Cimage1.png", "word/media%5cimage1.png"] {
        let report = validate(&image_doc(entry, "media/image1.png"));
        assert_finding(&report, "REL-DANGLING", Some("word/_rels/document.xml.rels"));
    }
}

#[test]
fn target_with_query_and_fragment_resolves() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png?x=1#frag"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
}

#[test]
fn rel_typed_header() {
    let mut d = Doc::minimal();
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/_rels/document.xml.rels"));
    assert!(
        !has(&report, "CT-MISMATCH"),
        "a main-owned header relationship stays REL-TYPED's alone; CT-MISMATCH must not double-report it: {:?}",
        report.findings
    );
}

#[test]
fn rel_typed_image() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/media/pic.bin", "application/octet-stream")]));
    d.set("word/media/pic.bin", b"\x89PNG not image typed".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.bin"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/_rels/document.xml.rels"));
}

#[test]
fn rel_ref_missing() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REL-REF-MISSING", Some("word/document.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Inferred);
}

#[test]
fn rel_ref_present_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rId9" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#);
    d.set_document(r#"<w:p><w:hyperlink r:id="rId9"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "REL-REF-MISSING"), "{:?}", report.findings);
}

#[test]
fn ct_mismatch() {
    let mut d = Doc::minimal();
    d.add_with_override("word/comments.xml", CT_STYLES, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/comments.xml"));
}

#[test]
fn correct_fixed_type_does_not_mismatch() {
    let mut d = Doc::minimal();
    d.add_with_override("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
}

/// Build a `word/comments.xml` part wrapping the given inner XML.
fn comments(inner: &str) -> Vec<u8> {
    format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}">{inner}</w:comments>"#).into_bytes()
}

/// The distilled corpus defect: a glossary part declared with the main content type behind a
/// correct `glossaryDocument` relationship. CT-MISMATCH fires at the glossary part (the pairing is
/// the one oracle-observed row) and CT-DUP-MAIN fires at the same part, while the real main part
/// is not blamed.
#[test]
fn ct_mismatch_glossary_part_typed_as_main_fires_dup_main() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_MAIN)]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/glossary.xml"));
    assert_eq!(
        f.evidence,
        wordcraft_validate::Evidence::ByConstruction,
        "the glossary pairing has structural evidence pending a complete attestation"
    );
    assert_finding(&report, "CT-DUP-MAIN", Some("word/glossary.xml"));
    assert!(
        !report.findings.iter().any(|f| f.rule == "CT-DUP-MAIN" && f.part.as_deref() == Some("word/document.xml")),
        "the part the officeDocument relationship reaches must not be reported: {:?}",
        report.findings
    );
}

/// A newly covered kind, first of three: a chart part declared `image/png` behind a correct chart
/// relationship. CT-MISMATCH fires at the chart part.
#[test]
fn ct_mismatch_chart_typed_as_image() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/charts/chart1.xml", "image/png")]));
    d.set_doc_rels(
        r#"<Relationship Id="rCh" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
    );
    d.set("word/charts/chart1.xml", r#"<?xml version="1.0"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/charts/chart1.xml"));
}

/// A newly covered kind, second of three: a web-settings part declared with the settings type
/// behind a correct `webSettings` relationship. CT-MISMATCH fires at the web-settings part.
#[test]
fn ct_mismatch_websettings_typed_as_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/webSettings.xml", CT_SETTINGS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rW" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/webSettings" Target="webSettings.xml"/>"#,
    );
    d.set("word/webSettings.xml", format!(r#"<?xml version="1.0"?><w:webSettings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/webSettings.xml"));
}

/// A newly covered kind, third of three: the commentsIds part declared with the commentsExtended
/// type (a sibling swap) behind a correct `commentsIds` relationship. CT-MISMATCH fires at the
/// commentsIds part, carrying the Word-web observation.
#[test]
fn ct_mismatch_comments_ids_typed_as_comments_extended() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/commentsIds.xml", CT_COMMENTS_EXT)]));
    d.set_doc_rels(r#"<Relationship Id="rCI" Type="http://schemas.microsoft.com/office/2011/relationships/commentsIds" Target="commentsIds.xml"/>"#);
    d.set("word/commentsIds.xml", format!(r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/commentsIds.xml"));
    assert_eq!(
        f.evidence,
        wordcraft_validate::Evidence::ByConstruction,
        "the commentsIds pairing has structural evidence pending a complete attestation"
    );
}

/// The commentsExtended part declared with another catalogue type behind a correct
/// `commentsExtended` relationship. CT-MISMATCH fires at the commentsExtended part, carrying the
/// Word-web observation.
#[test]
fn ct_mismatch_comments_extended_typed_as_comments() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/commentsExtended.xml", CT_COMMENTS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    d.set("word/commentsExtended.xml", format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/commentsExtended.xml"));
    assert_eq!(
        f.evidence,
        wordcraft_validate::Evidence::ByConstruction,
        "the commentsExtended pairing has structural evidence pending a complete attestation"
    );
}

/// The people part declared `application/xml` behind a correct `people` relationship. CT-MISMATCH
/// fires at the people part, carrying the Word-web observation.
#[test]
fn ct_mismatch_people_typed_as_xml() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/people.xml", "application/xml")]));
    d.set_doc_rels(r#"<Relationship Id="rP" Type="http://schemas.microsoft.com/office/2011/relationships/people" Target="people.xml"/>"#);
    d.set("word/people.xml", format!(r#"<?xml version="1.0"?><w15:people xmlns:w15="{W15_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/people.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::ByConstruction, "the people pairing has structural evidence pending a complete attestation");
}

/// An inert second main-typed part produces coverage under a uniquely selected main.
#[test]
fn ct_dup_main_unreferenced_extra_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert!(!has(&report, "CT-DUP-MAIN"));
    assert_eq!(
        report.coverage_notes,
        [
            "CT-DUP-MAIN: word/extra.xml also carries the main document content type; the package officeDocument relationship selects word/document.xml"
        ]
    );
    assert!(!has(&report, "CT-MISMATCH"), "no relationship reaches the extra part, so the pairing check cannot flag it: {:?}", report.findings);
}

/// A whole `.docx` embedded through `w:altChunk` carries the main content type but is not a second
/// main document and is not an XML part, whatever its `+xml` type says.
#[test]
fn ct_dup_main_and_xml_malformed_ignore_embedded_docx_altchunk() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    let embedded = Doc::minimal().build();
    d.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.docx"/>"#));
    d.add_with_override("word/afchunk.docx", CT_MAIN, embedded);
    let report = validate(&d);
    assert!(!has(&report, "CT-DUP-MAIN") && !has(&report, "XML-MALFORMED"), "{report:?}");
    assert_ne!(report.verdict, Verdict::Fail, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("word/afchunk.docx") && n.contains("not examined")), "{report:?}");
}

/// An embedded altChunk package is noted even when it is the only main-typed part.
#[test]
fn ct_dup_main_notes_embedded_docx_altchunk_when_it_is_the_only_main_typed_part() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    let types = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    d.set("[Content_Types].xml", types.replace(&format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#), ""));
    d.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.docx"/>"#));
    d.add_with_override("word/afchunk.docx", CT_MAIN, Doc::minimal().build());
    let report = validate(&d);
    assert!(!has(&report, "CT-DUP-MAIN"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("word/afchunk.docx") && n.contains("not examined")), "{report:?}");
}

/// The part the officeDocument relationship selects stays XML-classified even when an aFChunk
/// relationship also targets it, so a zip in its place is still reported as malformed XML.
#[test]
fn xml_malformed_still_checks_main_document_that_is_also_an_altchunk_target() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/document.xml", Doc::minimal().build());
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="document.xml"/>"#));
    let report = validate(&d);
    assert!(has(&report, "XML-MALFORMED"), "{report:?}");
}

/// When `_rels/.rels` is unreadable, which part is the main document is unknown, so a zip in an
/// aFChunk-targeted part is still reported as malformed XML rather than skipped as an embedded package.
#[test]
fn xml_malformed_still_checks_altchunk_target_when_package_rels_is_unreadable() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/document.xml", Doc::minimal().build());
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="document.xml"/>"#));
    d.set("_rels/.rels", b"\xff\xfe\xff not utf-8".to_vec());
    let report = validate(&d);
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/document.xml")), "{report:?}");
}

/// A part reached through an XML relationship role stays XML-classified even when an aFChunk
/// relationship also targets it, so a zip in its place is still reported as malformed XML.
#[test]
fn xml_malformed_still_checks_altchunk_target_that_also_has_an_xml_role() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set_doc_rels(&format!(
        r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="chunk.bin"/><Relationship Id="rStyles" Type="{rel_ns}/styles" Target="chunk.bin"/>"#
    ));
    d.add_with_override("word/chunk.bin", "application/octet-stream", Doc::minimal().build());
    let report = validate(&d);
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/chunk.bin")), "{report:?}");
}

/// An embedded altChunk package with a non-main XML content type is excluded from the XML pass and
/// still receives a coverage note.
#[test]
fn notes_embedded_altchunk_package_with_a_non_main_xml_content_type() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.bin"/>"#));
    d.add_with_override("word/afchunk.bin", "application/xml", Doc::minimal().build());
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("word/afchunk.bin") && n.contains("not examined")), "{report:?}");
}

/// A document whose only aFChunk relationship lives in an orphan relationships part (its owner
/// part `word/ghost.xml` does not exist) targeting a ZIP part named `word/blob.rels`. The ZIP's
/// `.rels` suffix would otherwise XML-classify it, so the loader excludes it from XML
/// examination; that exclusion does not depend on the manifest.
fn orphan_altchunk_blob_doc() -> Doc {
    orphan_altchunk_blob_doc_with_target("blob.rels")
}

/// As `orphan_altchunk_blob_doc`, but with the aFChunk relationship's target spelled `target`.
fn orphan_altchunk_blob_doc_with_target(target: &str) -> Doc {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/blob.rels", Doc::minimal().build());
    d.set("word/_rels/ghost.xml.rels", rels_xml(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="{target}"/>"#)));
    d
}

/// The altChunk exclusion note is recorded even when `[Content_Types].xml` is missing:
/// `check_content_types` bails before `CT-DUP-MAIN`, but the loader exclusion that the note
/// reports never depended on the manifest.
#[test]
fn altchunk_embedded_note_present_when_manifest_is_missing() {
    let mut d = orphan_altchunk_blob_doc();
    d.remove("[Content_Types].xml");
    let report = validate(&d);
    assert_finding(&report, "PKG-NO-CONTENT-TYPES", None);
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n == "word/blob.rels is a package embedded through an altChunk relationship; its contents were not examined"),
        "{report:?}"
    );
    assert!(!report.checks_run.contains(&"CT-DUP-MAIN"), "the note is a coverage note, not a check result: {:?}", report.checks_run);
}

/// The altChunk exclusion note is recorded even when `[Content_Types].xml` is present but its
/// content cannot be read, the other manifest bail path in `check_content_types`.
#[test]
fn altchunk_embedded_note_present_when_manifest_is_undecodable() {
    let d = orphan_altchunk_blob_doc();
    // Claim an unsupported compression method for the manifest, the established way to make its
    // content unavailable (see `unreadable_content_types_does_not_fire_undeclared`).
    let zip = claim_entry_method(&d.build(), "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n == "word/blob.rels is a package embedded through an altChunk relationship; its contents were not examined"),
        "{report:?}"
    );
    assert!(!report.checks_run.contains(&"CT-DUP-MAIN"), "the note is a coverage note, not a check result: {:?}", report.checks_run);
}

/// Control: with a readable manifest the same package emits the same note through the normal
/// `CT-DUP-MAIN` path, even with the ZIP typed `application/octet-stream` (the note reaches it
/// through its `.rels` suffix, not an XML content type).
#[test]
fn altchunk_embedded_note_present_with_readable_manifest() {
    let mut d = orphan_altchunk_blob_doc();
    d.add_with_override("word/blob.rels", "application/octet-stream", Doc::minimal().build());
    let report = validate(&d);
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n == "word/blob.rels is a package embedded through an altChunk relationship; its contents were not examined"),
        "{report:?}"
    );
    assert!(report.checks_run.contains(&"CT-DUP-MAIN"), "{report:?}");
}

/// The encoded spelling `/%2Fword/blob.rels` segment-decodes to `/word/blob.rels`; the loader
/// trims leading slashes before comparing, so it still excludes `word/blob.rels`, and the note
/// must follow on the missing-manifest bail path too.
#[test]
fn altchunk_embedded_note_present_for_encoded_target_when_manifest_is_missing() {
    let mut d = orphan_altchunk_blob_doc_with_target("/%2Fword/blob.rels");
    d.remove("[Content_Types].xml");
    let report = validate(&d);
    assert_finding(&report, "PKG-NO-CONTENT-TYPES", None);
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n == "word/blob.rels is a package embedded through an altChunk relationship; its contents were not examined"),
        "{report:?}"
    );
    assert!(!report.checks_run.contains(&"CT-DUP-MAIN"), "the note is a coverage note, not a check result: {:?}", report.checks_run);
}

/// The same encoded-target exclusion is noted on the normal path with a readable manifest.
#[test]
fn altchunk_embedded_note_present_for_encoded_target_with_readable_manifest() {
    let mut d = orphan_altchunk_blob_doc_with_target("/%2Fword/blob.rels");
    d.add_with_override("word/blob.rels", "application/octet-stream", Doc::minimal().build());
    let report = validate(&d);
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n == "word/blob.rels is a package embedded through an altChunk relationship; its contents were not examined"),
        "{report:?}"
    );
    assert!(report.checks_run.contains(&"CT-DUP-MAIN"), "{report:?}");
}

/// When a relationships part is unreadable, XML-role membership is unknown, so a zip in an
/// aFChunk-targeted XML-typed part is still reported as malformed XML rather than skipped.
#[test]
fn xml_malformed_still_checks_altchunk_target_when_a_relationships_part_is_unreadable() {
    let rel_ns = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let mut d = Doc::minimal();
    d.set("word/document.xml", document_xml(&format!(r#"<w:altChunk xmlns:r="{rel_ns}" r:id="rChunk"/><w:p/>"#)));
    d.set_doc_rels(&format!(r#"<Relationship Id="rChunk" Type="{rel_ns}/aFChunk" Target="afchunk.bin"/>"#));
    d.add_with_override("word/afchunk.bin", "application/xml", Doc::minimal().build());
    d.set("word/_rels/afchunk.bin.rels", b"\xff\xfe\xff not utf-8".to_vec());
    let report = validate(&d);
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED" && f.part.as_deref() == Some("word/afchunk.bin")), "{report:?}");
}

#[test]
fn ct_dup_main_default_counts_parts_but_excludes_the_manifest() {
    let mut d = Doc::minimal();
    let types = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace("application/xml", CT_MAIN);
    d.set("[Content_Types].xml", types);
    let single = validate(&d);
    assert_eq!(single.verdict, Verdict::Pass);
    assert!(single.findings.is_empty() && single.coverage_notes.is_empty());
    d.set("word/extra.xml", document_xml("<w:p/>"));
    let extra = validate(&d);
    assert_eq!(extra.verdict, Verdict::Pass);
    assert!(extra.findings.is_empty());
    assert_eq!(extra.coverage_notes.len(), 1);
    assert!(extra.coverage_notes[0].starts_with("CT-DUP-MAIN: word/extra.xml "));
    assert_eq!(single.checks_run, ALL_CHECKS);
    assert_eq!(extra.checks_run, ALL_CHECKS);
}

#[test]
fn ct_dup_main_competing_roots_keep_errors_in_both_orders() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, document_xml("<w:p/>"));
    let relationship = |id, target| {
        format!(
            r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{target}"/>"#
        )
    };
    let main = relationship("m", "word/document.xml");
    let extra = relationship("x", "word/extra.xml");
    let reports = [format!("{main}{extra}"), format!("{extra}{main}")].map(|rels| {
        d.set("_rels/.rels", rels_xml(&rels));
        validate(&d)
    });
    assert_eq!(reports[0], reports[1]);
    assert_eq!(reports[0].verdict, Verdict::Fail);
    assert_eq!(reports[0].findings.len(), 2);
    for part in ["word/document.xml", "word/extra.xml"] {
        assert_eq!(assert_finding(&reports[0], "CT-DUP-MAIN", Some(part)).severity, Severity::Error);
    }
    assert!(!reports[0].coverage_notes.iter().any(|n| n.starts_with("CT-DUP-MAIN:")));
}

/// The broad positive control for the pairing table: every newly covered pairing, correctly typed,
/// produces neither CT-MISMATCH nor CT-DUP-MAIN.
#[test]
fn correct_catalogue_pairings_do_not_fire() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/charts/chart1.xml", CT_CHART),
                ("/word/webSettings.xml", CT_WEB_SETTINGS),
                ("/word/commentsIds.xml", CT_COMMENTS_IDS),
                ("/word/people.xml", CT_PEOPLE),
                ("/word/bibliography.xml", "application/xml"),
                ("/word/customXml/itemProps1.xml", CT_CUSTOMXML_PROPS),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        r#"<Relationship Id="rCh" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart" Target="charts/chart1.xml"/>"#,
        r#"<Relationship Id="rW" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/webSettings" Target="webSettings.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.microsoft.com/office/2011/relationships/commentsIds" Target="commentsIds.xml"/>"#,
        r#"<Relationship Id="rP" Type="http://schemas.microsoft.com/office/2011/relationships/people" Target="people.xml"/>"#,
        r#"<Relationship Id="rB" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/bibliography" Target="bibliography.xml"/>"#,
        r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
    ));
    d.set(
        "word/customXml/_rels/item1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rCp" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps1.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/charts/chart1.xml", r#"<?xml version="1.0"?><c:chartSpace xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart"/>"#);
    d.set("word/webSettings.xml", format!(r#"<?xml version="1.0"?><w:webSettings xmlns:w="{W_NS}"/>"#));
    d.set("word/commentsIds.xml", format!(r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"/>"#));
    d.set("word/people.xml", format!(r#"<?xml version="1.0"?><w15:people xmlns:w15="{W15_NS}"/>"#));
    d.set(
        "word/bibliography.xml",
        r#"<?xml version="1.0"?><b:Sources xmlns:b="http://schemas.openxmlformats.org/officeDocument/2006/bibliography"/>"#,
    );
    d.set("word/customXml/item1.xml", r#"<?xml version="1.0"?><stressRoot xmlns="urn:example:stress"/>"#);
    d.set(
        "word/customXml/itemProps1.xml",
        format!(r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{S}}"><ds:schemaRefs/></ds:datastoreItem>"#),
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert!(!has(&report, "CT-DUP-MAIN"), "{:?}", report.findings);
    assert_clean(&report);
}

/// A header relationship owned by the **glossary document** (the Part 1 catalogue lists the
/// glossary document as a header source, §11.3.9) targets a part typed `application/xml`. The
/// main-owned header/footer path (`REL-TYPED`) never sees it and the pairing table previously had
/// no header row, so this escaped both; CT-MISMATCH now covers a non-main owner's relationships.
#[test]
fn ct_mismatch_glossary_owned_header_typed_as_xml() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/headerGloss.xml", "application/xml")]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(
            r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="headerGloss.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/headerGloss.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "CT-MISMATCH", Some("word/headerGloss.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented, "the header row is the Part 1 catalogue, not an oracle observation");
}

/// A footer relationship owned by the glossary document targets a part typed with the settings
/// type. CT-MISMATCH covers the glossary-owned footer pairing and reports at the footer part.
#[test]
fn ct_mismatch_glossary_owned_footer_typed_as_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/footerGloss.xml", CT_SETTINGS)]));
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(
            r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footerGloss.xml"/>"#,
        ),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/footerGloss.xml", format!(r#"<?xml version="1.0"?><w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CT-MISMATCH", Some("word/footerGloss.xml"));
}

/// The positive control for the new owner scope: a glossary-owned header **and** footer, each
/// correctly typed, produce no CT-MISMATCH (and the package stays clean).
#[test]
fn correct_glossary_owned_header_and_footer_do_not_mismatch() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/headerGloss.xml", CT_HEADER), ("/word/footerGloss.xml", CT_FOOTER)]),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="headerGloss.xml"/>"#,
            r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footer" Target="footerGloss.xml"/>"#,
        )),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set("word/headerGloss.xml", format!(r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    d.set("word/footerGloss.xml", format!(r#"<?xml version="1.0"?><w:ftr xmlns:w="{W_NS}"><w:p/></w:ftr>"#));
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert_clean(&report);
}

/// CT-DUP-MAIN's template branch: the extra main-typed part carries the **template** main variant
/// while the reached part carries the ordinary main type. CT-DUP-MAIN fires at the extra part, and
/// only there.
#[test]
fn ct_dup_main_template_typed_extra_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_TEMPLATE_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
    assert_eq!(dups.len(), 1, "exactly one duplicate-main finding: {:?}", report.findings);
    assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
}

/// The mirror of the template branch: the reached part carries the template main type and the
/// extra part the ordinary main type. STILL exactly one CT-DUP-MAIN, at the extra part — the
/// template variant is one of the package's main types, not a second kind, so CT-MAIN-TYPE does
/// not fire at the template-typed reached part.
#[test]
fn ct_dup_main_template_typed_reached_part() {
    let mut d = Doc::minimal();
    d.add_with_override("word/extra.xml", CT_MAIN, format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let retagged = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap().replace(
        &format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#),
        &format!(r#"<Override PartName="/word/document.xml" ContentType="{CT_TEMPLATE_MAIN}"/>"#),
    );
    d.set("[Content_Types].xml", retagged);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
    assert_eq!(dups.len(), 1, "exactly one duplicate-main finding, at the extra part: {:?}", report.findings);
    assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
    assert!(!has(&report, "CT-MAIN-TYPE"), "a template-typed main part is not mistyped: {:?}", report.findings);
}

/// Macro-enabled document and template types also count toward the single-main-part limit.
#[test]
fn ct_dup_main_macro_enabled_parts() {
    for main_ct in [CT_MACRO_MAIN, CT_MACRO_TEMPLATE_MAIN] {
        for reached_is_macro in [false, true] {
            let mut d = Doc::minimal();
            let (reached_ct, extra_ct) = if reached_is_macro { (main_ct, CT_MAIN) } else { (CT_MAIN, main_ct) };
            let ct = String::from_utf8(content_types_xml(&[], &[])).unwrap().replace(CT_MAIN, reached_ct);
            d.set("[Content_Types].xml", ct);
            d.add_with_override("word/extra.xml", extra_ct, document_xml("<w:p/>"));
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Fail);
            assert!(!has(&report, "CT-MAIN-TYPE"), "{:?}", report.findings);
            let dups: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "CT-DUP-MAIN").collect();
            assert_eq!(dups.len(), 1, "exactly one duplicate-main finding: {:?}", report.findings);
            assert_eq!(dups[0].part.as_deref(), Some("word/extra.xml"));
        }
    }
}

#[test]
fn renamed_comments_part_is_found() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments2.xml",
        CT_COMMENTS,
        comments(r#"<w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments2.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments2.xml"));
    assert!(!has(&report, "ID-COMMENT-REF"), "a comment at a renamed part still resolves its reference: {:?}", report.findings);
}

#[test]
fn id_comment_dup() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::ByConstruction);
}

#[test]
fn id_comment_ref() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="5"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-REF", Some("word/document.xml"));
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("never referenced")),
        "an unreferenced comment is a coverage note: {:?}",
        report.coverage_notes
    );
}

#[test]
fn id_docpr_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><wp:docPr id="1" name="a"/></w:r><w:r><wp:docPr id="1" name="b"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-DOCPR-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn id_bookmark_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/><w:bookmarkStart w:id="1" w:name="b"/></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-BOOKMARK-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn a_bookmark_start_end_pair_is_not_a_duplicate() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "ID-BOOKMARK-DUP"));
    assert!(!has(&report, "BOOKMARK-UNPAIRED"));
}

#[test]
fn bookmark_unpaired_in_comments() {
    let mut d = Doc::minimal();
    d.add_linked("word/comments.xml", CT_COMMENTS, comments(r#"<w:comment w:id="1"><w:p><w:bookmarkStart w:id="7" w:name="bm"/></w:p></w:comment>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "BOOKMARK-UNPAIRED", Some("word/comments.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Inferred);
}

#[test]
fn bookmark_paired_in_comments_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        comments(r#"<w:comment w:id="1"><w:p><w:bookmarkStart w:id="7" w:name="bm"/><w:bookmarkEnd w:id="7"/></w:p></w:comment>"#),
    );
    let report = validate(&d);
    assert!(!has(&report, "BOOKMARK-UNPAIRED"), "{:?}", report.findings);
}

#[test]
fn id_revision_dup_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:ins w:id="1"><w:r><w:t>a</w:t></w:r></w:ins><w:ins w:id="1"><w:r><w:t>b</w:t></w:r></w:ins></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "ID-REVISION-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn note_dup() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "NOTE-DUP", Some("word/footnotes.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
}

#[test]
fn note_dup_endnotes() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/endnotes.xml",
        CT_ENDNOTES,
        format!(
            r#"<?xml version="1.0"?><w:endnotes xmlns:w="{W_NS}"><w:endnote w:id="1"><w:p/></w:endnote><w:endnote w:id="1"><w:p/></w:endnote></w:endnotes>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "NOTE-DUP", Some("word/endnotes.xml"));
}

#[test]
fn ref_note() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
    );
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="5"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "REF-NOTE", Some("word/document.xml"));
    assert!(f.message.contains("note body is absent"), "message should state the note body is absent: {}", f.message);
}

#[test]
fn a_matching_footnote_reference_is_fine() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1"><w:p/></w:footnote></w:footnotes>"#),
    );
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="1"/></w:r></w:p>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "REF-NOTE"));
}

#[test]
fn ref_header() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdMissing"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
}

#[test]
fn header_reference_to_an_image_relationship_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdImg"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
    assert!(!has(&report, "REL-TYPED"), "the image relationship is itself well-typed: {:?}", report.findings);
}

#[test]
fn correct_header_reference_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "REF-HEADER"), "{:?}", report.findings);
}

#[test]
fn ref_style_is_a_warning() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "REF-STYLE", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn undefined_comment_reference_does_not_fire_ref_style() {
    let normal_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#
    );
    let latent_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:latentStyles w:defLockedState="0" w:defUIPriority="99" w:defSemiHidden="0" w:defUnhideWhenUsed="0" w:defQFormat="0" w:count="1"><w:lsdException w:name="annotation reference" w:semiHidden="1" w:uiPriority="99" w:unhideWhenUsed="1"/></w:latentStyles><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style></w:styles>"#
    );
    let commented_doc = |extra: &str| {
        format!(
            r#"<w:p>{extra}<w:commentRangeStart w:id="0"/><w:r><w:t>hello</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="0"/></w:r></w:p>"#
        )
    };
    let build = |styles: &str, body: String| {
        let mut d = Doc::minimal();
        d.add_with_override("word/styles.xml", CT_STYLES, styles.to_string());
        d.add_with_override(
            "word/comments.xml",
            CT_COMMENTS,
            format!(
                r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}"><w:comment w:id="0" w:author="Reviewer" w:date="2026-01-01T00:00:00Z"><w:p><w:r><w:t>note</w:t></w:r></w:p></w:comment></w:comments>"#
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
            r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        ));
        d.set_document(&body);
        validate(&d)
    };
    for (label, styles) in [("without latentStyles", &normal_styles), ("with latentStyles exception", &latent_styles)] {
        let report = build(styles, commented_doc(""));
        assert_eq!(report.verdict, Verdict::Pass, "{label}: {report:?}");
        assert!(report.checks_run.contains(&"REF-STYLE"), "{label}: {report:?}");
        assert!(!has(&report, "REF-STYLE"), "{label}: {:?}", report.findings);
    }
    // Control: an undefined non-built-in style id alongside CommentReference still warns.
    let report = build(&latent_styles, commented_doc(r#"<w:pPr><w:pStyle w:val="NoSuchStyle"/></w:pPr>"#));
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    let ref_styles: Vec<_> = report.findings.iter().filter(|f| f.rule == "REF-STYLE").collect();
    assert_eq!(ref_styles.len(), 1, "{ref_styles:?}");
    assert_eq!(ref_styles[0].part.as_deref(), Some("word/document.xml"));
    assert_eq!(ref_styles[0].severity, Severity::Warning);
    assert!(ref_styles[0].message.contains("NoSuchStyle"), "{}", ref_styles[0].message);
}

#[test]
fn defined_comment_reference_keeps_style_checks() {
    let build = |style_type: &str| {
        let mut d = Doc::minimal();
        d.add_with_override(
            "word/styles.xml",
            CT_STYLES,
            format!(
                r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style><w:style w:type="{style_type}" w:styleId="CommentReference"><w:name w:val="annotation reference"/></w:style></w:styles>"#
            ),
        );
        d.add_with_override(
            "word/comments.xml",
            CT_COMMENTS,
            format!(
                r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}"><w:comment w:id="0" w:author="Reviewer" w:date="2026-01-01T00:00:00Z"><w:p><w:r><w:t>note</w:t></w:r></w:p></w:comment></w:comments>"#
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
            r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        ));
        d.set_document(
            r#"<w:p><w:commentRangeStart w:id="0"/><w:r><w:t>hello</w:t></w:r><w:commentRangeEnd w:id="0"/><w:r><w:rPr><w:rStyle w:val="CommentReference"/></w:rPr><w:commentReference w:id="0"/></w:r></w:p>"#,
        );
        validate(&d)
    };
    let clean = build("character");
    assert_eq!(clean.verdict, Verdict::Pass, "{clean:?}");
    assert!(!has(&clean, "REF-STYLE"), "{:?}", clean.findings);
    assert!(!has(&clean, "STYLE-RESERVED-NAME"), "{:?}", clean.findings);

    let wrong_type = build("paragraph");
    assert_eq!(wrong_type.verdict, Verdict::Pass, "{wrong_type:?}");
    assert!(!has(&wrong_type, "REF-STYLE"), "{:?}", wrong_type.findings);
    let f = assert_finding(&wrong_type, "STYLE-RESERVED-NAME", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn num_dangling() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="5"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/document.xml"));
}

#[test]
fn num_dangling_definition_side() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="9"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/numbering.xml"));
}

/// No-root fallback: with no officeDocument relationship the package has no
/// established root, so supporting parts are discovered by content type.
/// The numbering part carries two disagreeing Overrides, one of them the
/// numbering type. A conflicted declaration may still select the part, so
/// type-based discovery must not conclude the part is absent and report the
/// styles part's retained reference as missing the definition the part
/// actually holds. (Declaration order matters on this surface: the recorded
/// effective type is the last declaration, so the numbering type is
/// declared first.)
#[test]
fn num_dangling_conflicting_numbering_type_is_not_absent_in_fallback() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", rels_xml(""));
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/numbering.xml", "application/xml")]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="ListPara"><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("unknown numbering selection")), "notes: {:?}", report.coverage_notes);
}

/// No-root fallback with TWO numbering parts whose Overrides each carry
/// both the numbering type and application/xml, in opposite orders. A
/// conflicted declaration establishes no source: selection is unknown in
/// both orders, so the styles reference is never reported dangling against
/// a part picked by last-wins order. (In one order the pre-fix discovery
/// picks the part that lacks the referenced definition and reports it.)
#[test]
fn num_dangling_conflicted_singletons_are_unknown_in_both_orders() {
    let numbering = |id: u32| {
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="{id}"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        )
    };
    for (a_types, b_types) in [
        (("application/xml", CT_NUMBERING), (CT_NUMBERING, "application/xml")),
        ((CT_NUMBERING, "application/xml"), ("application/xml", CT_NUMBERING)),
    ] {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", rels_xml(""));
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[
                    ("/word/a.xml", a_types.0),
                    ("/word/a.xml", a_types.1),
                    ("/word/b.xml", b_types.0),
                    ("/word/b.xml", b_types.1),
                    ("/word/styles.xml", CT_STYLES),
                ],
            ),
        );
        // a.xml defines only numId 2; b.xml defines the referenced numId 1.
        d.set("word/a.xml", numbering(2));
        d.set("word/b.xml", numbering(1));
        d.set(
            "word/styles.xml",
            format!(
                r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="ListPara"><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
            ),
        );
        let report = validate(&d);
        assert!(!has(&report, "NUM-DANGLING"), "{a_types:?}/{b_types:?}: {:?}", report.findings);
        assert!(report.coverage_notes.iter().any(|n| n.contains("unknown numbering selection")), "notes: {:?}", report.coverage_notes);
    }
}

/// No-root fallback on an INCOMPLETE manifest: [Content_Types].xml omits
/// its closing </Types>, and the only numbering candidate is selected by
/// a Default for its extension. of() withholds Defaults on an incomplete
/// manifest, and could_be must not consult them either: the unknown is
/// unexamined discovery ("source discovery was not fully examined"), not
/// a conflicting declaration that does not exist.
#[test]
fn num_dangling_incomplete_manifest_default_is_unexamined_not_conflicted() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", rels_xml(""));
    let mut types = content_types_xml(&[("abc", CT_NUMBERING)], &[("/word/styles.xml", CT_STYLES)]);
    let full = types.len();
    types.truncate(full - "</Types>".len());
    d.set("[Content_Types].xml", types);
    d.set(
        "word/a.abc",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set(
        "word/styles.xml",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="ListPara"><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("unknown numbering selection") && n.contains("source discovery was not fully examined")),
        "notes: {:?}",
        report.coverage_notes
    );
    assert!(!report.coverage_notes.iter().any(|n| n.contains("conflicting content-type declaration")), "notes: {:?}", report.coverage_notes);
}

/// A conflicted Override pair for docProps/custom.xml establishes no
/// selection: the duplicate-name check is withheld (with the unknown
/// note) in both declaration orders, instead of running whenever the
/// last declaration happens to name the custom-properties type.
#[test]
fn prop_dup_name_conflicted_singleton_is_withheld() {
    for overrides in [
        [("/docProps/custom.xml", "application/xml"), ("/docProps/custom.xml", CT_CUSTOM_PROPS)],
        [("/docProps/custom.xml", CT_CUSTOM_PROPS), ("/docProps/custom.xml", "application/xml")],
    ] {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[], &overrides));
        d.set(
            "docProps/custom.xml",
            r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>A</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="REVIEWER"><vt:lpwstr>B</vt:lpwstr></property></Properties>"#.to_string(),
        );
        let report = validate(&d);
        assert!(!has(&report, "PROP-DUP-NAME"), "{overrides:?}: {:?}", report.findings);
        assert!(report.coverage_notes.iter().any(|n| n.contains("custom-properties selection is unknown")), "notes: {:?}", report.coverage_notes);
    }
}

#[test]
fn num_matched_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
}

#[test]
fn num_id_zero_is_not_dangling() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "numId 0 is the remove-numbering sentinel: {:?}", report.findings);
}

#[test]
fn style_num_id_is_checked() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/numbering.xml",
        CT_NUMBERING,
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

#[test]
fn style_num_id_zero_is_not_dangling() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="0"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "NUM-DANGLING"), "{:?}", report.findings);
}

#[test]
fn commentex_link() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(
            r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="BBBBBBBB" w15:paraIdParent="CCCCCCCC"/></w15:commentsEx>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "COMMENTEX-LINK", Some("word/commentsExtended.xml"));
    assert!(f.evidence == wordcraft_validate::Evidence::Inferred);
    assert!(report.checks_run.contains(&"COMMENTEX-LINK"), "the rule runs when commentsExtended.xml exists");
}

#[test]
fn commentex_matched_does_not_fire() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAAAAAA"/></w15:commentsEx>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/><Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENTEX-LINK"), "{:?}", report.findings);
}

#[test]
fn commentex_durable_id_without_counterpart() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAAAAAA"><w:r><w:t>hi</w:t></w:r></w:p></w:comment></w:comments>"#
        ),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAAAAAA"/></w15:commentsEx>"#),
    );
    d.add_with_override(
        "word/commentsIds.xml",
        CT_COMMENTS_IDS,
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="AAAAAAAA" w16cid:durableId="1"/><w16cid:commentId w16cid:paraId="ZZZZZZZZ" w16cid:durableId="2"/></w16cid:commentsIds>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIds.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "COMMENTEX-LINK", Some("word/commentsIds.xml"));
}

#[test]
fn fld_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "FLD-UNBALANCED", Some("word/document.xml"));
}

/// A field begin held in both branches of an mc:AlternateContent is balanced by an end after it (#10684):
/// the skipped begin is unseen, so the end must not be called extra; the field pairing is left undecided.
#[test]
fn fld_end_after_alternate_content_is_not_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(!has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// An extra field end that precedes any mc:AlternateContent is still unbalanced.
#[test]
fn fld_end_before_alternate_content_is_still_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"w\"><w:t/></mc:Choice>",
        "<mc:Fallback><w:t/></mc:Fallback></mc:AlternateContent></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// Only one branch of an mc:AlternateContent is ever used, so a begin in each branch excuses one end, not two:
/// the second field end after the block is extra whichever branch is chosen.
#[test]
fn fld_ends_beyond_skipped_begins_are_still_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// A nested mc:AlternateContent hands its enclosing branch the largest open count of its own branches, not their
/// sum: a begin in each inner branch excuses one end after the outer block, and a second end is extra.
#[test]
fn fld_ends_beyond_nested_skipped_begins_are_still_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"w\"><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/></mc:Fallback>",
        "</mc:AlternateContent></mc:Choice><mc:Fallback><w:t/></mc:Fallback></mc:AlternateContent></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"separate\"/></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// A nested mc:AlternateContent starts each alternative from the incoming open count and can lower it: an outer
/// begin closed by an end in both inner alternatives leaves nothing open, so the visible end after the block is
/// extra whichever branch is chosen.
#[test]
fn fld_end_after_nested_block_that_closes_the_outer_begin_in_every_alternative_is_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/>",
        "<mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"end\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"end\"/></mc:Fallback>",
        "</mc:AlternateContent></mc:Choice><mc:Fallback><w:t/></mc:Fallback></mc:AlternateContent></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// When only one inner alternative closes the outer begin, the other leaves it open, so the end after the block
/// stays excused (no FLD-UNBALANCED; the verdict is Incomplete, not Fail).
#[test]
fn fld_end_after_nested_block_that_closes_the_outer_begin_in_one_alternative_is_excused() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/>",
        "<mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"end\"/></mc:Choice>",
        "<mc:Fallback><w:t/></mc:Fallback>",
        "</mc:AlternateContent></mc:Choice><mc:Fallback><w:t/></mc:Fallback></mc:AlternateContent></w:r>",
        "<w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(!has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// A field complete inside each branch of an mc:AlternateContent (a text box with a page number, say) leaves no
/// begin open when its branch closes, so it cannot excuse a stray field end after the block.
#[test]
fn fld_end_after_alternate_content_with_complete_fields_is_still_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/><w:fldChar w:fldCharType=\"separate\"/>",
        "<w:fldChar w:fldCharType=\"end\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/><w:fldChar w:fldCharType=\"separate\"/>",
        "<w:fldChar w:fldCharType=\"end\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// An end in a later mc:AlternateContent closes the begin an earlier block left open, so the begin cannot also
/// excuse a stray field end after both blocks.
#[test]
fn fld_end_in_later_alternate_content_closes_earlier_begin_so_stray_end_is_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"end\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"end\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

/// A block with only an mc:Choice may render nothing, so its end cannot close the begin an earlier block left open:
/// the later visible end may be that begin's end, and the verdict is Incomplete, not Fail.
#[test]
fn fld_end_in_choice_only_alternate_content_does_not_close_earlier_begin() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"begin\"/></mc:Choice>",
        "<mc:Fallback><w:fldChar w:fldCharType=\"begin\"/></mc:Fallback>",
        "</mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:fldChar w:fldCharType=\"end\"/></mc:Choice>",
        "</mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(!has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// An mc:AlternateContent that holds no field cannot hide a begin: a stray field end after it is still unbalanced.
#[test]
fn fld_end_after_alternate_content_without_field_is_still_unbalanced() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:p><w:r><mc:AlternateContent><mc:Choice Requires=\"w\"><w:t/></mc:Choice>",
        "<mc:Fallback><w:t/></mc:Fallback></mc:AlternateContent></w:r></w:p>",
        "<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
    ));
    let report = validate(&d);
    assert!(has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

// Original in-memory fixtures derived from the spelling observations in #8850.
#[test]
fn fld_word_accepted_spellings() {
    let forms = ["begin", "separate", "end", "Begin", "END", "start", "sep", "close", "", " begin "];
    let mut failures = Vec::new();
    for form in forms {
        let sequences = match form {
            "begin" => vec![vec![form, "end"]],
            "end" => vec![vec!["begin", form]],
            "separate" => vec![vec!["begin", form, "end"]],
            _ => vec![vec![form, "end"], vec!["begin", form], vec!["begin", form, "end"]],
        };
        for sequence in sequences {
            let mut d = Doc::minimal();
            let chars: String = sequence.iter().map(|value| format!(r#"<w:fldChar w:fldCharType="{value}"/>"#)).collect();
            d.set_document(&format!("<w:p><w:r>{chars}</w:r></w:p>"));
            let report = validate(&d);
            if report.verdict != Verdict::Pass {
                failures.push(format!("{sequence:?}: {report:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "Word-accepted field spellings falsely fail: {failures:#?}");
}

#[test]
fn struct_tc_no_p() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:tcPr/></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
}

/// Fixture-32 shape: the outer cell ends in a nested table, not its inner paragraph.
#[test]
fn struct_end_p_cell_ending_in_nested_table() {
    let mut d = Doc::minimal();
    let defect = "<w:tbl><w:tr><w:tc><w:p/><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl>";
    d.set_document(defect);
    let report = validate(&d);
    let finding = assert_finding(&report, "STRUCT-END-P", Some("word/document.xml"));
    assert_eq!(finding.severity, Severity::Error);
    assert_eq!(finding.evidence, wordcraft_validate::Evidence::ByConstruction);
    assert_eq!(report.findings.len(), 1);
    assert!(!has(&report, "STRUCT-TC-NO-P"));

    // Repair only the terminal-block defect; the nested table remains intact.
    d.set_document(&defect.replace("</w:tbl></w:tc>", "</w:tbl><w:p/></w:tc>"));
    let repaired = validate(&d);
    assert_clean(&repaired);
    assert!(!has(&repaired, "STRUCT-END-P"));
}

/// A paragraph-only cell is the clean fixture-33 control shape.
#[test]
fn struct_end_p_paragraph_control() {
    let mut d = Doc::minimal();
    d.set_document("<w:tbl><w:tr><w:tc><w:p></w:p></w:tc></w:tr></w:tbl>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

/// Both empty-tag spellings belong exclusively to STRUCT-TC-NO-P.
#[test]
fn struct_end_p_empty_cell_is_only_tc_no_p() {
    for cell in ["<w:tc/>", "<w:tc><w:tcPr/></w:tc>"] {
        let mut d = Doc::minimal();
        d.set_document(&format!("<w:tbl><w:tr>{cell}</w:tr></w:tbl>"));
        let report = validate(&d);
        assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
        assert_eq!(report.findings.len(), 1);
        assert!(!has(&report, "STRUCT-END-P"));
    }
}

/// Only closed cells establish the terminal block; later malformed XML cannot undo it.
#[test]
fn struct_end_p_finish_split() {
    for (body, fires) in [("<w:tbl><w:tr><w:tc><w:tbl/></w:tc><", true), ("<w:tbl><w:tr><w:tc><w:tbl/><", false)] {
        let mut d = Doc::minimal();
        d.set("word/document.xml", format!("<w:document xmlns:w=\"{W_NS}\"><w:body>{body}").into_bytes());
        let report = validate(&d);
        assert_eq!(has(&report, "STRUCT-END-P"), fires, "{:?}", report.findings);
    }
}

/// A nested table is the calibrated non-paragraph ending: it requires a terminal paragraph.
#[test]
fn struct_end_p_other_block_kinds() {
    let mut d = Doc::minimal();
    d.set_document("<w:tbl><w:tr><w:tc><w:tbl/></w:tc></w:tr></w:tbl>");
    assert_finding(&validate(&d), "STRUCT-END-P", Some("word/document.xml"));
}

/// Two prefixes bound to the SAME unresolved entity are one declaration
/// scenario, not two: the cell ends in a table in every scenario
/// (the known nested table, or the candidate that ends the cell under that
/// binding), so STRUCT-END-P fires. Independent declarations keep the
/// candidates apart and the ending stays unestablished.
#[test]
fn struct_end_p_shared_unresolved_binding_ends_in_table() {
    let document_with = |q_val: &str, r_val: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE w:document SYSTEM "ext.dtd"><w:document xmlns:w="{W_NS}" xmlns:q="{q_val}" xmlns:r="{r_val}"><w:body><w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><q:p/><r:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></r:tbl></w:tc></w:tr></w:tbl></w:body></w:document>"#
            ),
        );
        d
    };
    let report = validate(&document_with("&e;", "&e;"));
    assert!(has(&report, "STRUCT-END-P"), "shared binding: {:?}", report.findings);
    let report = validate(&document_with("&e1;", "&e2;"));
    assert!(!has(&report, "STRUCT-END-P"), "independent bindings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
        "independent bindings must record the withholding, not silently omit the check: {:?}",
        report.coverage_notes
    );
}

/// Two unprefixed elements whose DEFAULT namespaces are spelled through
/// different unresolved entities are independent declarations, exactly as
/// two prefixes bound to different entities are. The cell first holds a
/// known table; under one interpretation the paragraph candidate is the
/// terminal block, under another the table candidate is, so the ending is
/// unestablished and STRUCT-END-P is withheld (with its note). Keying both
/// candidates by the empty prefix would merge them, let the table
/// overwrite the paragraph, and manufacture the error.
#[test]
fn struct_end_p_independent_default_namespaces_withhold() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY e "{W_NS}"><!ENTITY f "urn:foreign">]><w:document xmlns:w="{W_NS}"><w:body><w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><p xmlns="&e;"/><tbl xmlns="&f;"><w:tr><w:tc><w:p/></w:tc></w:tr></tbl></w:tc></w:tr></w:tbl></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-END-P"), "independent defaults: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
        "withholding note: {:?}",
        report.coverage_notes
    );
}

/// The same independence with the entities declared by an external subset
/// the scan does not read: the spellings stay unresolved and distinct.
#[test]
fn struct_end_p_independent_default_namespaces_external_subset_withhold() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document SYSTEM "ext.dtd"><w:document xmlns:w="{W_NS}"><w:body><w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><p xmlns="&e;"/><tbl xmlns="&f;"><w:tr><w:tc><w:p/></w:tc></w:tr></tbl></w:tc></w:tr></w:tbl></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-END-P"), "external-subset defaults: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
        "withholding note: {:?}",
        report.coverage_notes
    );
}

/// A default namespace inherited from an ancestor and a divergent local
/// redeclaration are different declarations: the inherited paragraph
/// candidate keys by the inherited value, the redeclaring table starts a
/// candidate of its own, and the ending stays unestablished.
#[test]
fn struct_end_p_redeclared_default_namespace_withholds() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY e "{W_NS}"><!ENTITY f "urn:foreign">]><w:document xmlns:w="{W_NS}"><w:body><w:tbl xmlns="&e;"><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl><p/><tbl xmlns="&f;"><w:tr><w:tc><w:p/></w:tc></w:tr></tbl></w:tc></w:tr></w:tbl></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-END-P"), "redeclared default: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided")),
        "withholding note: {:?}",
        report.coverage_notes
    );
}

/// Wrapper endings are unknown, not violations: an sdt, customXml or altChunk can hold a
/// terminal paragraph the scanner does not descend into, so none of them is flagged.
#[test]
fn struct_end_p_wrapper_endings_are_unknown() {
    for block in ["<w:sdt/>", "<w:customXml/>", "<w:altChunk/>"] {
        let mut d = Doc::minimal();
        d.set_document(&format!("<w:tbl><w:tr><w:tc>{block}</w:tc></w:tr></w:tbl>"));
        let report = validate(&d);
        assert!(!has(&report, "STRUCT-END-P"), "{block}: {:?}", report.findings);
        assert!(!has(&report, "STRUCT-TC-NO-P"), "{block}: {:?}", report.findings);
    }
}

/// A cell ending in a block sdt whose content ends in a paragraph is not flagged: the
/// wrapper's inner paragraph is a valid terminal block for the cell.
#[test]
fn struct_end_p_sdt_wrapping_paragraph() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

/// A skipped AlternateContent branch leaves its enclosing cell's terminal block unknown.
#[test]
fn struct_end_p_skipped_terminal_block_is_unknown() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        "<w:tbl><w:tr><w:tc><w:tbl/><mc:AlternateContent>",
        "<mc:Choice Requires=\"w\"><w:p/></mc:Choice>",
        "<mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:tc></w:tr></w:tbl>",
    ));
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
    assert!(report.coverage_notes.iter().any(|note| note.contains("AlternateContent")));
}

/// Helper: build a minimal document with an explicit DOCTYPE and `w:body` markup.
fn doc_with_doctype_body(doctype: &str, body: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?>{doctype}<w:document xmlns:w="{W_NS}"><w:body>{body}</w:body></w:document>"#),
    );
    d
}

/// Grid cell 1: a cell whose only content is a direct-child entity ref with outcome
/// `UnresolvedSubset` withholds `STRUCT-TC-NO-P` under an entity-caused note and yields
/// `Incomplete` rather than manufacturing a `STRUCT-TC-NO-P` finding.
#[test]
fn struct_tc_entity_unresolved_subset_withholds_tc_no_p() {
    // DoctypeForm::Other variants keep XML-DOCTYPE at Warning so the whole-package verdict
    // directly reflects the withheld Incomplete state.
    for doctype in [r#"<!DOCTYPE w:document SYSTEM "ext.dtd" [<!ENTITY unused "x">]>"#, r#"<!DOCTYPE w:document [<!ENTITY % pe "x">]>"#] {
        let d = doc_with_doctype_body(doctype, "<w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl>");
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Incomplete, "{doctype}: {report:?}");
        assert!(!has(&report, "STRUCT-TC-NO-P"), "{doctype}: {report:?}");
        assert!(report.coverage_notes.iter().any(|n| n.contains("unresolvable DOCTYPE subset")), "{doctype}: {report:?}");
        assert!(
            report
                .coverage_notes
                .iter()
                .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
            "{doctype}: {report:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("unresolved namespace")),
            "entity withhold must not be attributed to an unresolved namespace ({doctype}): {report:?}"
        );
    }

    // Pure external-only DOCTYPE also withholds STRUCT-TC-NO-P under the entity cause
    // (XML-DOCTYPE is its own Error on main).
    let ext = doc_with_doctype_body(r#"<!DOCTYPE w:document SYSTEM "ext.dtd">"#, "<w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl>");
    let report = validate(&ext);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{report:?}");
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
        "{report:?}"
    );
}

/// Grid cell 2: a cell whose only content is a direct-child entity ref with outcome
/// `UncheckedReplacement` withholds `STRUCT-TC-NO-P` under an entity-caused note and yields
/// `Incomplete` rather than manufacturing a `STRUCT-TC-NO-P` finding.
#[test]
fn struct_tc_entity_unchecked_replacement_withholds_tc_no_p() {
    // Declarations before a parameter entity stay in `decl_texts` (triggering UncheckedReplacement,
    // not UnresolvedSubset) while DoctypeForm::Other keeps XML-DOCTYPE at Warning so the verdict
    // is Incomplete.
    for doctype in [
        r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>"><!ENTITY % pe "x">]>"#,
        r#"<!DOCTYPE w:document [<!ENTITY inner "x"><!ENTITY block "&inner;"><!ENTITY % pe "x">]>"#,
    ] {
        let d = doc_with_doctype_body(doctype, "<w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl>");
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Incomplete, "{doctype}: {report:?}");
        assert!(!has(&report, "STRUCT-TC-NO-P"), "{doctype}: {report:?}");
        assert!(report.coverage_notes.iter().any(|n| n.contains("was not expanded")), "{doctype}: {report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.contains("unresolvable DOCTYPE subset")), "{doctype}: {report:?}");
        assert!(
            report
                .coverage_notes
                .iter()
                .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
            "{doctype}: {report:?}"
        );
        assert!(
            !report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("unresolved namespace")),
            "entity withhold must not be attributed to an unresolved namespace ({doctype}): {report:?}"
        );
    }

    // Pure complete internal subset with markup replacement text also withholds STRUCT-TC-NO-P.
    let internal = doc_with_doctype_body(r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>">]>"#, "<w:tbl><w:tr><w:tc>&block;</w:tc></w:tr></w:tbl>");
    let report = validate(&internal);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("was not expanded")), "{report:?}");
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unexamined entity reference")),
        "{report:?}"
    );
}

/// Grid cell 3: a cell with a known block (`<w:p/>`) plus a direct-child entity ref does not
/// withhold `STRUCT-TC-NO-P` on this ground, regardless of whether the entity precedes or follows
/// the known block.
#[test]
fn struct_tc_entity_with_known_block_does_not_withhold_tc_no_p() {
    let doctypes = [r#"<!DOCTYPE w:document [<!ENTITY % pe "x">]>"#, r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>"><!ENTITY % pe "x">]>"#];
    let bodies = ["<w:tbl><w:tr><w:tc><w:p/>&block;</w:tc></w:tr></w:tbl>", "<w:tbl><w:tr><w:tc>&block;<w:p/></w:tc></w:tr></w:tbl>"];
    for doctype in doctypes {
        for body in bodies {
            let d = doc_with_doctype_body(doctype, body);
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Incomplete, "{doctype} / {body}: {report:?}");
            assert!(!has(&report, "STRUCT-TC-NO-P"), "{doctype} / {body}: {report:?}");
            assert!(!has(&report, "STRUCT-END-P"), "{doctype} / {body}: {report:?}");
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")),
                "known block already satisfies STRUCT-TC-NO-P ({doctype} / {body}): {report:?}"
            );
            assert!(
                !report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P")),
                "STRUCT-END-P behaviour must remain unchanged ({doctype} / {body}): {report:?}"
            );
        }
    }
}

/// Grid cell 4: a cell with only an unresolved-namespace candidate keeps the existing
/// unresolved-namespace withhold unchanged and does not emit an entity-withheld note.
#[test]
fn struct_tc_unresolved_namespace_candidate_keeps_namespace_withhold() {
    let d = doc_with_doctype_body(
        r#"<!DOCTYPE w:document [<!ENTITY year "2006"><!ENTITY % pe "x">]>"#,
        r#"<w:tbl><w:tr><w:tc><q:p xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/&year;/main"/></w:tc></w:tr></w:tbl>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{report:?}");
    assert!(
        report
            .coverage_notes
            .iter()
            .any(|n| n.contains("STRUCT-TC-NO-P") && n.contains("could not be decided") && n.contains("unresolved namespace")),
        "{report:?}"
    );
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains("unexamined entity reference")),
        "unresolved-namespace withhold must not emit an entity-withheld note: {report:?}"
    );
}

/// A direct-child entity after a known table could supply a final paragraph. A later
/// known block settles the ending, and a nested reference cannot supply a sibling.
#[test]
fn struct_tc_entity_after_known_table_withholds_struct_end_p() {
    let doctypes = [r#"<!DOCTYPE w:document [<!ENTITY % pe "x">]>"#, r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>"><!ENTITY % pe "x">]>"#];
    for doctype in doctypes {
        let table = "<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>";
        let nested = "<w:tbl><w:tr><w:tc><w:p>&block;</w:p></w:tc></w:tr></w:tbl>";
        for (content, error, withheld) in [
            (format!("{table}&block;"), false, true),
            (format!("&block;{table}"), true, false),
            (format!("{table}&block;{table}"), true, false),
            (format!("{table}&block;<w:p/>"), false, false),
            (nested.to_string(), true, false),
        ] {
            let d = doc_with_doctype_body(doctype, &format!("<w:tbl><w:tr><w:tc>{content}</w:tc></w:tr></w:tbl>"));
            let report = validate(&d);
            assert_eq!(has(&report, "STRUCT-END-P"), error, "{doctype} / {content}: {report:?}");
            assert_eq!(report.verdict, if error { Verdict::Fail } else { Verdict::Incomplete }, "{doctype} / {content}: {report:?}");
            assert!(!has(&report, "STRUCT-TC-NO-P"), "{doctype}: {report:?}");
            assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{doctype}: {report:?}");
            let end_notes: Vec<_> = report.coverage_notes.iter().filter(|n| n.contains("STRUCT-END-P")).collect();
            assert_eq!(end_notes.len(), usize::from(withheld), "{doctype} / {content}: {report:?}");
            if withheld {
                assert!(end_notes[0].contains("unexamined entity reference") && !end_notes[0].contains("unresolved namespace"), "{report:?}");
            }
        }
    }

    // With an unresolved table candidate after a known paragraph, TcEnd::PossibleTable still
    // withholds STRUCT-END-P under the unresolved-namespace cause.
    let d = doc_with_doctype_body(
        r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>"><!ENTITY % pe "x">]>"#,
        r#"<w:tbl><w:tr><w:tc><w:p/><u:tbl xmlns:u="&u;"/>&block;</w:tc></w:tr></w:tbl>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-END-P"), "{report:?}");
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{report:?}");
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("STRUCT-END-P") && n.contains("could not be decided") && n.contains("unresolved namespace")),
        "{report:?}"
    );
    assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{report:?}");
}

/// Grid cell 6: an entity ref nested inside a child element (`w:p` or a non-block child such as
/// `w:tcPr`) is not a direct child of `w:tc`, so it does not set the cell flag or alter behaviour.
#[test]
fn struct_tc_nested_entity_does_not_set_tc_flag() {
    let doctypes = [r#"<!DOCTYPE w:document [<!ENTITY % pe "x">]>"#, r#"<!DOCTYPE w:document [<!ENTITY block "<w:p/>"><!ENTITY % pe "x">]>"#];
    for doctype in doctypes {
        for body in [
            "<w:tbl><w:tr><w:tc><w:p>&block;</w:p></w:tc></w:tr></w:tbl>",
            "<w:tbl><w:tr><w:tc><w:p><w:r><w:t>&block;</w:t></w:r></w:p></w:tc></w:tr></w:tbl>",
        ] {
            let d = doc_with_doctype_body(doctype, body);
            let report = validate(&d);
            assert_eq!(report.verdict, Verdict::Incomplete, "{doctype} / {body}: {report:?}");
            assert!(!has(&report, "STRUCT-TC-NO-P"), "{doctype} / {body}: {report:?}");
            assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{doctype} / {body}: {report:?}");
        }

        // Nested inside a non-block child of an otherwise empty cell: innermost frame is w:tcPr,
        // not w:tc, so STRUCT-TC-NO-P still fires and is NOT withheld.
        let nested_in_tcpr = doc_with_doctype_body(doctype, "<w:tbl><w:tr><w:tc><w:tcPr>&block;</w:tcPr></w:tc></w:tr></w:tbl>");
        let report = validate(&nested_in_tcpr);
        assert_eq!(report.verdict, Verdict::Fail, "{doctype}: {report:?}");
        assert!(has(&report, "STRUCT-TC-NO-P"), "non-direct-child entity in w:tcPr must not withhold STRUCT-TC-NO-P ({doctype}): {report:?}");
        assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{doctype}: {report:?}");
    }
}

/// Grid cell 7: ordinary cells (empty cell; cell with only `<w:p/>`) and a direct-child plain-text
/// entity (`GeneralRefOutcome::Ok`) remain unchanged.
#[test]
fn struct_tc_ordinary_cells_and_plain_entity_unchanged() {
    for cell in ["<w:tc/>", "<w:tc><w:tcPr/></w:tc>"] {
        let mut d = Doc::minimal();
        d.set_document(&format!("<w:tbl><w:tr>{cell}</w:tr></w:tbl>"));
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "{cell}: {report:?}");
        assert_finding(&report, "STRUCT-TC-NO-P", Some("word/document.xml"));
        assert!(report.coverage_notes.is_empty(), "{cell}: {report:?}");
    }

    let mut clean = Doc::minimal();
    clean.set_document("<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>");
    let report = validate(&clean);
    assert_clean(&report);
    assert!(report.coverage_notes.is_empty(), "{report:?}");

    // Plain-text entity expansion (GeneralRefOutcome::Ok) cannot supply a block element,
    // so STRUCT-TC-NO-P still fires and is not withheld.
    let plain = doc_with_doctype_body(r#"<!DOCTYPE w:document [<!ENTITY plain "text">]>"#, "<w:tbl><w:tr><w:tc>&plain;</w:tc></w:tr></w:tbl>");
    let report = validate(&plain);
    assert!(has(&report, "STRUCT-TC-NO-P"), "plain-text entity cannot supply a block: {report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("STRUCT-TC-NO-P")), "{report:?}");
}

/// The Office Math namespace, for the MATH-PLACEMENT fixtures.
const M_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/math";

/// A document whose main part declares the math namespace, with `body` inside `w:body`.
fn math_doc(body: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!("<?xml version=\"1.0\"?><w:document xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><w:body>{body}</w:body></w:document>").into_bytes(),
    );
    d
}

/// How many MATH-PLACEMENT findings a report carries.
fn math_findings(report: &Report) -> usize {
    report.findings.iter().filter(|f| f.rule == "MATH-PLACEMENT").count()
}

/// Valid math placements: an oMath inside a paragraph, and an oMathPara inside a
/// paragraph holding an oMath, are both clean.
#[test]
fn math_placement_valid_controls() {
    let d = math_doc(
        "<w:p><m:oMath><m:r><m:t>a</m:t></m:r></m:oMath></w:p><w:p><m:oMathPara><m:oMath><m:r><m:t>b</m:t></m:r></m:oMath></m:oMathPara></w:p>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// An oMath nested inside another oMath (here inside a math run's argument chain)
/// is refused by Word: exactly one finding, Error severity.
#[test]
fn math_placement_nested_omath() {
    let d = math_doc("<w:p><m:oMath><m:r><m:t>a</m:t></m:r><m:oMath/></m:oMath></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// A stray math island — math content with no oMath ancestor — is reported once,
/// at its root element, not once per descendant. Batch b6: Word for the
/// web tolerated exactly this shape (opened clean, rendered as plain
/// text) while the placement cases drew the corruption banner, so the
/// stray case is a Warning where the others are Errors.
#[test]
fn math_placement_stray_island_reported_once() {
    let d = math_doc("<w:p><m:f><m:num><m:r><m:t>1</m:t></m:r></m:num></m:f></w:p>");
    let report = validate(&d);
    let f = assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// An oMath directly under the body breaks two documented rules at once: it
/// occurs outside any w:p, and body is a prohibited direct parent. Two findings.
#[test]
fn math_placement_omath_outside_paragraph() {
    let d = math_doc("<m:oMath><m:r><m:t>a</m:t></m:r></m:oMath>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// An oMathPara descended from a math element is refused by Word, even inside a
/// paragraph; the enclosing oMath itself is fine.
#[test]
fn math_placement_omathpara_descendant_of_math() {
    let d = math_doc("<w:p><m:oMath><m:oMathPara/></m:oMath></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// An oMathPara outside any paragraph is refused on two grounds (outside any
/// w:p; body is a prohibited direct parent) — and so is the oMath inside it,
/// which is likewise outside any w:p: three findings.
#[test]
fn math_placement_omathpara_outside_paragraph() {
    let d = math_doc("<m:oMathPara><m:oMath><m:r/></m:oMath></m:oMathPara>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 3, "{:?}", report.findings);
}

/// Paragraph properties are a legal child of oMathPara: neither the properties
/// element nor its children are stray math content. Empty and populated forms.
#[test]
fn math_placement_omathparapr_is_legal() {
    let d = math_doc(
        "<w:p><m:oMathPara><m:oMathParaPr><m:jc m:val=\"center\"/></m:oMathParaPr><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></m:oMathPara></w:p><w:p><m:oMathPara><m:oMathParaPr/><m:oMath/></m:oMathPara></w:p>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A text box anchored in a paragraph still makes txbxContent a prohibited
/// direct parent: the outer paragraph does not rescue an oMath or oMathPara
/// placed directly in the text box's content.
#[test]
fn math_placement_txbxcontent_direct_child() {
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><m:oMath/></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><m:oMathPara><m:oMath/></m:oMathPara></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// But math inside a real paragraph inside the text box is fine.
#[test]
fn math_placement_txbxcontent_inner_paragraph_is_legal() {
    let d = math_doc("<w:p><w:r><w:pict><w:txbxContent><w:p><m:oMath><m:r/></m:oMath></w:p></w:txbxContent></w:pict></w:r></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A run-level content control inside a paragraph is not a prohibited parent:
/// the listed sdtContent parents are the block, cell, and row levels only.
#[test]
fn math_placement_run_level_sdt_is_legal() {
    let d = math_doc("<w:p><w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
}

/// A block-level content control is a prohibited parent — and with no paragraph
/// anywhere, the outside-any-p ground fires too: two findings.
#[test]
fn math_placement_block_level_sdt() {
    let d = math_doc("<w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A run-level customXml wrapper inside a paragraph is not a prohibited parent
/// either — for oMath directly, for oMathPara, and for math inside a run-level
/// content control nested in the wrapper.
#[test]
fn math_placement_run_level_customxml_is_legal() {
    let d = math_doc("<w:p><w:customXml><m:oMath><m:r><m:t>x</m:t></m:r></m:oMath></w:customXml></w:p>");
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "MATH-PLACEMENT"));
    let d = math_doc("<w:p><w:customXml><m:oMathPara><m:oMath/></m:oMathPara></w:customXml></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "MATH-PLACEMENT"), "{:?}", report.findings);
    let d = math_doc("<w:p><w:customXml><w:sdt><w:sdtContent><m:oMath/></w:sdtContent></w:sdt></w:customXml></w:p>");
    let report = validate(&d);
    assert!(!has(&report, "MATH-PLACEMENT"), "{:?}", report.findings);
}

/// A block-level customXml wrapper is a prohibited parent: two findings with
/// the outside-any-p ground.
#[test]
fn math_placement_block_level_customxml() {
    let d = math_doc("<w:customXml><m:oMath/></w:customXml>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A math element placed directly under a header root draws both grounds at
/// the header part.
#[test]
fn math_placement_header_root_direct_child() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><m:oMath/></w:hdr>").into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/header1.xml"));
    assert_eq!(math_findings(&report), 2, "{:?}", report.findings);
}

/// A document whose main part holds `markup` (SDT-wrapped contentPart
/// elements), with document relationships `rels` and one extra part at
/// `target` typed `target_ct`.
fn content_part_doc(markup: &str, rels: &str, target: &str, target_ct: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(markup);
    d.set("word/_rels/document.xml.rels", rels_xml(rels));
    d.add_with_override(target, target_ct, b"<root/>".to_vec());
    d
}

/// The SDT markup holding one contentPart with relationship id `rid`.
fn one_content_part(rid: &str) -> String {
    format!("<w:p><w:sdt><w:sdtContent><w:r><w:contentPart r:id=\"{rid}\"/></w:r></w:sdtContent></w:sdt></w:p>")
}

/// A contentPart whose target is an image: Word fails to load the document,
/// because the target's content type is not text/xml.
#[test]
fn contentpart_type_image_target() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
}

/// application/xml is likewise not text/xml — the near miss the note is about.
#[test]
fn contentpart_type_application_xml_target() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "application/xml",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
}

/// A text/xml target is the one type Word loads. This fixture's
/// [Content_Types].xml also carries the standard Default for the xml
/// extension (application/xml): the part's Override wins over the
/// extension Default (OPC §9.1.2), so the target resolves as text/xml.
#[test]
fn contentpart_type_text_xml_is_clean() {
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "CONTENTPART-TYPE"));
}

/// An undefined relationship id is REL-REF-MISSING's finding, not this
/// rule's; and two elements naming the same bad target report it once.
#[test]
fn contentpart_type_unknown_rel_and_dedup() {
    let d = content_part_doc(
        &one_content_part("rIdNope"),
        r#"<Relationship Id="rIdOther" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "image/png",
    );
    let report = validate(&d);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
    assert!(has(&report, "REL-REF-MISSING"), "{:?}", report.findings);
    let two = format!("{}{}", one_content_part("rIdCP"), one_content_part("rIdCP"));
    let d = content_part_doc(
        &two,
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "CONTENTPART-TYPE").count(), 1, "{:?}", report.findings);
}

/// A contentPart with no relationship id at all is not this rule's business.
#[test]
fn contentpart_type_no_rel_id() {
    let d = content_part_doc(
        "<w:p><w:sdt><w:sdtContent><w:r><w:contentPart/></w:r></w:sdtContent></w:sdt></w:p>",
        r#"<Relationship Id="rIdCP" Type="http://example.com/contentPartTarget" Target="data/item.xml"/>"#,
        "word/data/item.xml",
        "image/png",
    );
    let report = validate(&d);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
}

/// A main part whose single paragraph holds `starts` comment range starts.
fn range_doc(starts: usize) -> Doc {
    let mut d = Doc::minimal();
    let mut body = String::from("<w:p>");
    for _ in 0..starts {
        body.push_str("<w:commentRangeStart w:id=\"0\"/>");
    }
    body.push_str("</w:p>");
    d.set_document(&body);
    d
}

/// How many COMMENT-RANGE-COUNT findings a report carries.
fn range_count_findings(report: &Report) -> usize {
    report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-COUNT").count()
}

/// The boundary pair: exactly 32,767 comment ranges is the most Word opens.
#[test]
fn comment_range_count_at_limit_is_clean() {
    let report = validate(&range_doc(32_767));
    assert_clean(&report);
    assert!(!has(&report, "COMMENT-RANGE-COUNT"));
}

/// 32,768 comment ranges: Word will not open the file. One document-level
/// finding.
#[test]
fn comment_range_count_over_limit() {
    let report = validate(&range_doc(32_768));
    assert_finding(&report, "COMMENT-RANGE-COUNT", None);
    assert_eq!(range_count_findings(&report), 1, "{:?}", report.findings);
}

/// Ranges are summed across story parts: 20,000 in the main part and 20,000
/// in a header cross the limit together.
#[test]
fn comment_range_count_sums_across_stories() {
    let mut d = range_doc(20_000);
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    let mut hdr = String::from("<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:p>");
    for _ in 0..20_000 {
        hdr.push_str("<w:commentRangeStart w:id=\"0\"/>");
    }
    hdr.push_str("</w:p></w:hdr>");
    d.set("word/header1.xml", hdr.into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-COUNT", None);
    assert_eq!(range_count_findings(&report), 1, "{:?}", report.findings);
}

/// COMMENT-RANGE-UNPAIRED: a lone commentRangeStart in the main story.
/// MS-OI29500 §17.13.4.4 (b): Word re-anchors the comment at its
/// commentReference, collapsing the highlighted range to a point.
#[test]
fn comment_range_unpaired_start_in_main() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:t>text</w:t></w:r><w:r><w:commentReference w:id="4"/></w:r></w:p>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// The reverse: a lone commentRangeEnd.
#[test]
fn comment_range_unpaired_end_in_main() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>text</w:t></w:r><w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
}

/// A matched pair is clean, and pairing is per id: one paired id does
/// not cover another id's lone start.
#[test]
fn comment_range_paired_is_clean() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:t>text</w:t></w:r><w:commentRangeEnd w:id="4"/><w:r><w:commentReference w:id="4"/></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:commentRangeEnd w:id="4"/><w:commentRangeStart w:id="5"/><w:r><w:commentReference w:id="5"/></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// Word ignores ranges in headers, footers, footnotes and endnotes
/// (§17.13.4.4 (c)): lone starts there must not fire — although
/// COMMENT-RANGE-COUNT still counts them (see the cross-story test
/// above, whose header starts are all unpaired yet out of scope here).
#[test]
fn comment_range_unpaired_in_header_is_ignored() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set(
        "word/header1.xml",
        r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><w:commentRangeStart w:id="4"/></w:p></w:hdr>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// Ranges inside a text box are ignored even in the main story.
#[test]
fn comment_range_unpaired_in_textbox_is_ignored() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeStart w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// The glossary story honours ranges, as the main story does.
#[test]
fn comment_range_unpaired_in_glossary_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartPr><w:name w:val="Entry"/></w:docPartPr><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    d.link_main("glossaryDocument", "glossary.xml");
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// The glossary role also comes from the standard glossaryDocument
/// relationship when the part carries no glossary content-type override.
#[test]
fn comment_range_glossary_role_from_relationship() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    );
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// A custom relationship type that merely ends in "/glossaryDocument"
/// does not make its target a glossary (the settings role's exact-URI
/// discipline, applied to scope-adding roles generally).
#[test]
fn comment_range_custom_glossary_relationship_is_not_a_glossary() {
    let mut d = Doc::minimal();
    d.set_doc_rels(r#"<Relationship Id="rIdG" Type="https://example.test/glossaryDocument" Target="glossary.xml"/>"#);
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeStart w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "COMMENT-RANGE-UNPAIRED"), "{:?}", report.findings);
}

/// A range crossing a text-box boundary pairs only its outside half:
/// the inside endpoint is ignored, so the outside endpoint is lone —
/// in both directions.
#[test]
fn comment_range_crossing_textbox_boundary() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeStart w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r><w:commentRangeEnd w:id="4"/></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:commentRangeStart w:id="4"/><w:r><w:pict><v:textbox xmlns:v="urn:schemas-microsoft-com:vml"><w:txbxContent><w:p><w:commentRangeEnd w:id="4"/></w:p></w:txbxContent></v:textbox></w:pict></w:r></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 1, "{:?}", report.findings);
}

/// Pairing is per part: an end in the glossary does not pair a start in
/// the main story — each part reports its own lone endpoint.
#[test]
fn comment_range_pairing_is_per_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set_document(r#"<w:p><w:commentRangeStart w:id="4"/></w:p>"#);
    d.set(
        "word/glossary.xml",
        r#"<w:glossaryDocument xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:docPartObj><w:docPartBody><w:p><w:commentRangeEnd w:id="4"/></w:p></w:docPartBody></w:docPartObj></w:glossaryDocument>"#
            .as_bytes()
            .to_vec(),
    );
    d.link_main("glossaryDocument", "glossary.xml");
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "COMMENT-RANGE-UNPAIRED").count(), 2, "{:?}", report.findings);
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/document.xml"));
    assert_finding(&report, "COMMENT-RANGE-UNPAIRED", Some("word/glossary.xml"));
}

/// PARAID-DUP: the same w14:paraId on two paragraphs in one part.
/// MS-DOCX §2.6.2.3: a paraId is unique within the document part.
#[test]
fn paraid_dup_in_one_part() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"><w:r><w:t>one</w:t></w:r></w:p>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="22222222"><w:r><w:t>two</w:t></w:r></w:p>"#,
    ));
    let report = validate(&d);
    let f = assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::MsDocumented);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PARAID-DUP").count(), 1, "{:?}", report.findings);
}

/// Values are compared as numbers: leading zeros and case do not make
/// a distinct identity.
#[test]
fn paraid_dup_ignores_padding_and_case() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="0000002A" w14:textId="11111111"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="2a" w14:textId="22222222"/>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Uniqueness is per part: the same paraId in the main part and in a
/// header is not a duplicate.
#[test]
fn paraid_same_value_in_different_parts_is_clean() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#);
    d.set(
        "word/header1.xml",
        r#"<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/></w:hdr>"#
            .as_bytes()
            .to_vec(),
    );
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// The Alternate Content carve-out (MS-DOCX §2.6.2.3): a paraId need
/// not be unique across the Choice and Fallback of one block.
#[test]
fn paraid_dup_across_alternate_content_branches_is_clean() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// The excuse is narrow: a value shared between ordinary content and
/// a Choice branch is a duplicate — the exception covers only the two
/// branches of one block against each other.
#[test]
fn paraid_dup_between_content_and_branch_fires() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Two occurrences inside the SAME branch are a duplicate; so are
/// occurrences in two different blocks; and a value appearing twice
/// in a Choice is not excused by also appearing in the Fallback.
#[test]
fn paraid_dup_within_branch_and_across_blocks_fire() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
}

/// A block may carry several Choices: occurrences in two DIFFERENT
/// Choices of one block are alternatives and do not coexist.
#[test]
fn paraid_two_choices_of_one_block_are_clean() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Choice Requires="x">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// More mutually excused occurrences of one value than the bounded
/// collection retains (here, five Choices of one block sharing a
/// value) make the verdict INCOMPLETE rather than a guessed pass —
/// and no duplicate is reported.
#[test]
fn paraid_many_excused_occurrences_are_incomplete_not_passed() {
    let mut body = String::from(r#"<w:p><mc:AlternateContent>"#);
    for _ in 0..5 {
        body.push_str(r#"<mc:Choice Requires="w">"#);
        body.push_str(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#);
        body.push_str(r#"</mc:Choice>"#);
    }
    body.push_str(r#"<mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#);
    let mut d = Doc::minimal();
    d.set_document(&body);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "{:?}", report.findings);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// Nesting: an occurrence inside a nested block within the outer
/// Choice and one in the outer Fallback are in different branches of
/// the OUTER block, so they cannot coexist either.
#[test]
fn paraid_outer_branch_difference_excuses_nested_repeat() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
}

/// …but two sibling blocks inside the SAME outer branch coexist, so
/// a value shared between them is a duplicate.
#[test]
fn paraid_sibling_blocks_in_one_branch_fire() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
        r#"</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "PARAID-DUP", Some("word/document.xml"));
}

/// Branch membership is scoped to the branch element: an (invalid,
/// empty) Choice assigns nothing to the content after it, so a
/// paragraph directly under the block is branch-less and its repeat
/// in the Fallback is a duplicate. A branch element nested inside a
/// paragraph likewise assigns nothing.
#[test]
fn paraid_branch_membership_is_scoped_and_direct() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"/>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    // A mc:Choice buried inside a paragraph in the Fallback does not
    // reassign the paragraph's content to a new branch: both
    // occurrences are in the Fallback and the Choice of the block.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback><w:p><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice></w:p></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{:?}", report.findings);
    // The discriminating case: two occurrences inside ONE Fallback,
    // one of them inside a Choice buried in a paragraph. If the
    // buried Choice stole membership, the pair would look excused;
    // both are Fallback content, so the duplicate must fire.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<w:p><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Choice></w:p></mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
    // Branch closure restores branchlessness: content after a closed
    // (nonempty) Choice is in no branch, so its repeat in the
    // Fallback is a duplicate.
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"<mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="1A2B3C4D" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    assert_finding(&validate(&d), "PARAID-DUP", Some("word/document.xml"));
}

/// PARAID-VALUE applies inside branches too: an out-of-range value in
/// a Fallback and an unpaired textId in a Choice both fire.
#[test]
fn paraid_value_inside_branches_fires() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:textId="11111111"/>"#,
        r#"</mc:Choice><mc:Fallback>"#,
        r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="00000000" w14:textId="11111111"/>"#,
        r#"</mc:Fallback></mc:AlternateContent></w:p>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PARAID-VALUE").count(), 2, "{:?}", report.findings);
}

/// PARAID-VALUE: values must be greater than 0 and less than
/// 0x80000000 (MS-DOCX §2.6.2.3 / §2.6.2.4) — both attributes, both
/// boundaries, and a non-hex value.
#[test]
fn paraid_value_out_of_range() {
    for (attr, value) in [
        ("paraId", "00000000"),
        ("paraId", "80000000"),
        ("paraId", "ZZZZ"),
        ("paraId", "+00000001"),
        ("paraId", "-1"),
        ("textId", "00000000"),
        ("textId", "FFFFFFFF"),
        ("textId", "+00000001"),
        ("textId", "-1"),
    ] {
        let mut d = Doc::minimal();
        let other = if attr == "paraId" { "textId" } else { "paraId" };
        d.set_document(&format!(
            r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:{attr}="{value}" w14:{other}="11111111"/>"#
        ));
        let report = validate(&d);
        assert_finding(&report, "PARAID-VALUE", Some("word/document.xml"));
    }
    // In-range pair is clean.
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="7FFFFFFF" w14:textId="00000001"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "PARAID-VALUE"), "{:?}", report.findings);
}

/// A textId without a paraId violates MS-DOCX §2.6.2.4's MUST; the
/// document states no reciprocal requirement, so a paraId without a
/// textId is deliberately not flagged.
#[test]
fn paraid_value_pairing_is_one_directional() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:textId="11111111"/>"#);
    let report = validate(&d);
    assert_finding(&report, "PARAID-VALUE", Some("word/document.xml"));
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" w14:paraId="11111111"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "PARAID-VALUE"), "{:?}", report.findings);
}

/// A footnotes part holding a separator (id 0), a continuation separator
/// (id 1), and one normal note (id 2).
fn special_footnotes_doc() -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote><w:footnote w:type="continuationSeparator" w:id="1"><w:p/></w:footnote><w:footnote w:id="2"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    d
}

/// Settings whose footnotePr lists the given footnote ids.
fn settings_with_footnote_pr(ids: &[&str]) -> String {
    let items: String = ids.iter().map(|i| format!("<w:footnote w:id=\"{i}\"/>")).collect();
    format!("<w:footnotePr>{items}</w:footnotePr>")
}

/// Both special footnotes listed in settings: clean. The normal note
/// needs no listing.
#[test]
fn note_pr_listing_satisfied() {
    let mut d = special_footnotes_doc();
    let inner = settings_with_footnote_pr(&["0", "1"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
}

/// No footnotePr anywhere: both special footnotes are unlisted and will
/// not be loaded.
#[test]
fn note_pr_listing_missing() {
    let mut d = special_footnotes_doc();
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 2, "{:?}", report.findings);
    assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
}

/// The only footnotePr listing sits inside an AlternateContent wrapper of
/// unresolved namespace in settings, so it is never examined: the settings
/// listing is unestablished and the absence direction must be withheld
/// (the join reports Incomplete) instead of flagging the special note.
#[test]
fn note_pr_listing_inside_unresolved_wrapper_is_withheld() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote></w:footnotes>"#),
    );
    d.add_with_override(
        "word/settings.xml",
        CT_SETTINGS,
        format!(
            r#"<?xml version="1.0"?><!DOCTYPE w:settings SYSTEM "ext.dtd"><w:settings xmlns:w="{W_NS}"><x:AlternateContent xmlns:x="&ext;"><w:footnotePr><w:footnote w:id="0"/></w:footnotePr></x:AlternateContent></w:settings>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("could not be fully joined")), "notes: {:?}", report.coverage_notes);
}

/// The listing sits in both branches of a resolved mc:AlternateContent (and,
/// in the second shape, under an unresolved wrapper nested inside one). The
/// scan skips every branch, so the listing is unestablished, not absent: the
/// join withholds NOTE-PR-LISTING and reports Incomplete.
#[test]
fn note_pr_listing_inside_mc_alternate_content_is_withheld() {
    let listing = r#"<w:footnotePr><w:footnote w:id="0"/></w:footnotePr>"#;
    let shapes = [
        (
            "",
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="w14">{listing}</mc:Choice><mc:Fallback>{listing}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            r#"<!DOCTYPE w:settings SYSTEM "ext.dtd">"#,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="w14"><x:AlternateContent xmlns:x="&ext;">{listing}</x:AlternateContent></mc:Choice></mc:AlternateContent>"#
            ),
        ),
    ];
    for (doctype, inner) in shapes {
        let mut d = Doc::minimal();
        d.add_with_override(
            "word/footnotes.xml",
            CT_FOOTNOTES,
            format!(
                r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="separator" w:id="0"><w:p/></w:footnote></w:footnotes>"#
            ),
        );
        d.add_with_override(
            "word/settings.xml",
            CT_SETTINGS,
            format!(
                r#"<?xml version="1.0"?>{doctype}<w:settings xmlns:w="{W_NS}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">{inner}</w:settings>"#
            ),
        );
        d.set_doc_rels(
            r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
        );
        let report = validate(&d);
        assert!(!has(&report, "NOTE-PR-LISTING"), "{inner}: {:?}", report.findings);
        assert!(report.coverage_notes.iter().any(|n| n.contains("could not be fully joined")), "{inner}: notes: {:?}", report.coverage_notes);
    }
}

/// A listing inside a section's sectPr does NOT count: the listing
/// child exists only in the document-wide form (CT_FtnDocProps); the
/// section-wide footnotePr (CT_FtnProps) admits only numbering and
/// positioning children, so this markup cannot satisfy the join.
#[test]
fn note_pr_listing_in_sectpr_does_not_satisfy() {
    let mut d = special_footnotes_doc();
    d.set_document(&format!("<w:p><w:r><w:t>x</w:t></w:r></w:p><w:sectPr>{}</w:sectPr>", settings_with_footnote_pr(&["0", "1"])));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 2, "{:?}", report.findings);
}

/// §17.11.9 grades non-conformance on the note being "required by the
/// document content", and batch b6 tested exactly this shape — a
/// referenced ordinary footnote with unlisted separators: Word for the
/// web opened it clean and rendered the footnote with its separator.
/// Batch Mac-2 then ran the same shape in Word for Mac: the file
/// rendered a screenful and wedged Word unresponsive. Verdicts combine
/// by union across consumers, so every case is an Error now; necessity
/// never graded severity.
#[test]
fn note_pr_listing_error_even_when_required() {
    let mut d = special_footnotes_doc();
    d.set_document(r#"<w:p><w:r><w:footnoteReference w:id="2"/></w:r></w:p>"#);
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let sep = report.findings.iter().find(|f| f.rule == "NOTE-PR-LISTING" && f.message.contains("type separator")).expect("separator finding");
    assert_eq!(sep.severity, Severity::Error, "{:?}", report.findings);
    let cont =
        report.findings.iter().find(|f| f.rule == "NOTE-PR-LISTING" && f.message.contains("continuationSeparator")).expect("continuation finding");
    assert_eq!(cont.severity, Severity::Error, "{:?}", report.findings);
}

/// An ordinary definition nobody references does not make the
/// separator required either: unreferenced content renders nothing.
#[test]
fn note_pr_listing_error_when_ordinary_unreferenced() {
    let mut d = special_footnotes_doc();
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
    assert_eq!(f.severity, Severity::Error, "{:?}", report.findings);
}

/// The same unlisted special note with NO ordinary note of its kind —
/// nothing requires it — is an Error under the same union verdict.
#[test]
fn note_pr_listing_error_when_unused() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!(
            r#"<?xml version="1.0"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:type="continuationNotice" w:id="3"><w:p/></w:footnote></w:footnotes>"#
        ),
    );
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-LISTING", Some("word/footnotes.xml"));
    assert_eq!(f.severity, Severity::Error);
}

/// A malformed notes part leaves the definition side unknown: the
/// listing below names a note whose definition was never observed
/// (the part truncates mid-tag after one complete definition), so it
/// must not be reported dangling — and the join says so.
#[test]
fn note_pr_dangling_suppressed_when_notes_unreadable() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/footnotes.xml",
        CT_FOOTNOTES,
        format!("<w:footnotes xmlns:w=\"{W_NS}\"><w:footnote w:id=\"5\"><w:p/></w:footnote><w:footnote w:id="),
    );
    let inner = settings_with_footnote_pr(&["0"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
}

/// An unreadable settings part is a listing source even when the
/// package has no notes at all: the join reports its own incompleteness.
#[test]
fn note_pr_incomplete_when_settings_unreadable_and_no_notes() {
    let mut d = Doc::minimal();
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:footnotePr>"));
    d.set_doc_rels(
        r#"<Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    let report = validate(&d);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-DANGLING"), "{:?}", report.findings);
}

/// The endnote mirror: an unlisted continuationNotice endnote fires.
#[test]
fn note_pr_listing_endnote() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/endnotes.xml",
        CT_ENDNOTES,
        format!(
            r#"<?xml version="1.0"?><w:endnotes xmlns:w="{W_NS}"><w:endnote w:type="continuationNotice" w:id="3"><w:p/></w:endnote></w:endnotes>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rendnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "NOTE-PR-LISTING", Some("word/endnotes.xml"));
}

/// The reverse direction is a Warning: a listing for a note that does
/// not exist.
#[test]
fn note_pr_dangling_listing() {
    let mut d = special_footnotes_doc();
    let inner = settings_with_footnote_pr(&["0", "1", "7"]);
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\">{inner}</w:settings>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "NOTE-PR-DANGLING", None);
    assert_eq!(f.severity, Severity::Warning);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
}

/// An unreadable settings part leaves the join incomplete: no listing
/// findings, and a coverage note; malformed reachable XML independently fails.
#[test]
fn note_pr_unknown_when_settings_unreadable() {
    let mut d = special_footnotes_doc();
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:footnotePr>"));
    d.set_doc_rels(r#"<Relationship Id="rfootnotes" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rsettings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#);
    let report = validate(&d);
    // Reachable unclosed XML independently gets the pre-existing XML-MALFORMED Error:
    // Word must load settings and refuses or repairs it, so FAIL is correct. INCOMPLETE
    // was an orphan-fixture artifact; the join assertions below remain unchanged.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert!(!has(&report, "NOTE-PR-LISTING"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("footnotePr")), "{:?}", report.coverage_notes);
}

/// Settings carrying the given inner XML.
fn settings_doc(inner: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\" xmlns:r=\"{R_NS}\">{inner}</w:settings>"),
    );
    d
}

/// HEADERSOURCE-PRESENT: a w:headerSource under w:mailMerge in settings
/// is an Error — Word fails to open such documents (§17.14.16 (a);
/// batch b6: corruption banner in Word for the web — Observed).
#[test]
fn header_source_present_fires() {
    let d = settings_doc(r#"<w:mailMerge><w:mainDocumentType w:val="formLetters"/><w:headerSource r:id="rId1"/></w:mailMerge>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "HEADERSOURCE-PRESENT", Some("word/settings.xml"));
    assert_eq!(f.evidence, wordcraft_validate::Evidence::ByConstruction);
}

/// A mailMerge without headerSource is clean, and a headerSource
/// outside mailMerge (not its schema location) does not fire.
#[test]
fn header_source_absent_or_misplaced_is_clean() {
    let d = settings_doc(r#"<w:mailMerge><w:mainDocumentType w:val="formLetters"/><w:dataType w:val="textFile"/></w:mailMerge>"#);
    assert!(!has(&validate(&d), "HEADERSOURCE-PRESENT"));
    let d2 = settings_doc(r#"<w:headerSource r:id="rId1"/>"#);
    assert!(!has(&validate(&d2), "HEADERSOURCE-PRESENT"));
}

/// A document with body `body`; with `compat`, its settings carry the
/// Word 97–2003 compatibility flag the count limits key on.
fn counted_doc(body: &str, compat: bool) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(body);
    if compat {
        d.add_linked(
            "word/settings.xml",
            CT_SETTINGS,
            format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:settings>"),
        );
    }
    d
}

/// A document with body `body` whose settings carry the compat flag with an
/// explicit `w:val` of `val`.
fn counted_doc_val(body: &str, val: &str) -> Doc {
    let mut d = Doc::minimal();
    d.set_document(body);
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003 w:val=\"{val}\"/></w:settings>"),
    );
    d
}

/// A paragraph holding `n` uniquely named, paired bookmarks.
fn bookmark_body(n: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..n {
        body.push_str(&format!("<w:bookmarkStart w:id=\"{i}\" w:name=\"b{i}\"/><w:bookmarkEnd w:id=\"{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// A paragraph holding `n` paired range permissions.
fn perm_body(n: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..n {
        body.push_str(&format!("<w:permStart w:id=\"{i}\" w:ed=\"editor\"/><w:permEnd w:id=\"{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// A paragraph holding `from` paired move-from ranges and `to` paired
/// move-to ranges.
fn move_body(from: usize, to: usize) -> String {
    let mut body = String::from("<w:p>");
    for i in 0..from {
        body.push_str(&format!("<w:moveFromRangeStart w:id=\"{i}\" w:name=\"f{i}\"/><w:moveFromRangeEnd w:id=\"{i}\" w:name=\"f{i}\"/>"));
    }
    for i in 0..to {
        body.push_str(&format!("<w:moveToRangeStart w:id=\"{i}\" w:name=\"t{i}\"/><w:moveToRangeEnd w:id=\"{i}\" w:name=\"t{i}\"/>"));
    }
    body.push_str("</w:p>");
    body
}

/// The bookmark boundary pair under compat mode: 16,380 is the documented
/// limit with uiCompat97to2003 set; 16,381 exceeds it. Batch b6: Word
/// for the web opened 16,381 clean, so the finding is a Warning.
#[test]
fn bookmark_count_compat_boundary() {
    let report = validate(&counted_doc(&bookmark_body(16_380), true));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&bookmark_body(16_381), true));
    let f = assert_finding(&report, "BOOKMARK-COUNT", None);
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
    assert_eq!(report.findings.iter().filter(|f| f.rule == "BOOKMARK-COUNT").count(), 1, "{:?}", report.findings);
}

/// Without the compat flag the documented bookmark limit is 2,147,483,647:
/// 16,381 bookmarks are nothing.
#[test]
fn bookmark_count_no_compat_no_limit() {
    let report = validate(&counted_doc(&bookmark_body(16_381), false));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
}

/// The range-permission boundary pair under compat mode: 32,752 opens,
/// 32,753 does not.
#[test]
fn perm_count_compat_boundary() {
    let report = validate(&counted_doc(&perm_body(32_752), true));
    assert!(!has(&report, "PERM-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&perm_body(32_753), true));
    assert_finding(&report, "PERM-COUNT", None);
}

/// Move ranges are counted by their start markers, from-ranges and
/// to-ranges together: 32,751 markers open under compat mode; a split
/// 16,376 + 16,376 crosses the limit.
#[test]
fn move_range_count_compat_boundary() {
    let report = validate(&counted_doc(&move_body(32_751, 0), true));
    assert!(!has(&report, "MOVE-RANGE-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc(&move_body(16_376, 16_376), true));
    let f = assert_finding(&report, "MOVE-RANGE-COUNT", None);
    assert_eq!(f.severity, Severity::Error, "{:?}", report.findings);
}

/// The flag is an on/off setting: an explicit w:val of false or 0 leaves
/// it unset (no limits apply), while true sets it.
#[test]
fn compat_flag_explicit_val() {
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "false"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "0"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    let report = validate(&counted_doc_val(&bookmark_body(16_381), "true"));
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// A flag seen inside a settings part that then proves malformed
/// establishes nothing: the state is Unknown, not On.
#[test]
fn compat_flag_in_malformed_settings_is_unknown() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:wrong>"));
    let report = validate(&d);
    // The reachable malformed settings part is an Error, which outranks the Incomplete verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/settings.xml"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{:?}", report.coverage_notes);
}

/// But a second, readable settings part carrying the flag establishes On
/// even when another settings part is malformed.
#[test]
fn compat_flag_readable_part_wins() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked("word/settings.xml", CT_SETTINGS, format!("<w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:wrong>"));
    d.add_linked(
        "word/settings2.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:uiCompat97to2003/></w:settings>"),
    );
    let report = validate(&d);
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// The counters sum across story parts, like the comment-range count:
/// 10,000 bookmarks in the main story and 6,381 in a header cross the
/// compat limit together.
#[test]
fn bookmark_count_sums_across_stories() {
    let mut d = counted_doc(&bookmark_body(10_000), true);
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER), ("/word/settings.xml", CT_SETTINGS)]));
    let mut hdr = String::from("<w:hdr xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\">");
    hdr.push_str(&bookmark_body(6_381));
    hdr.push_str("</w:hdr>");
    d.set("word/header1.xml", hdr.into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "BOOKMARK-COUNT", None);
}

/// A settings part that cannot be read leaves the compat state unknown:
/// the limits are not applied, and the run is INCOMPLETE with a coverage
/// note rather than a guessed verdict.
#[test]
fn compat_counts_unknown_settings_incomplete() {
    let mut d = counted_doc(&bookmark_body(16_381), false);
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        "<w:settings xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:compat>".to_string(),
    );
    let report = validate(&d);
    // The reachable malformed settings part is an Error, which outranks the Incomplete verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/settings.xml"));
    assert!(!has(&report, "BOOKMARK-COUNT"), "{:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("compatibility limits")), "{:?}", report.coverage_notes);
}

// A settings part whose `w:settings` holds `inner` — `settings_doc`
// (defined with the note-Pr tests above) builds it.

/// A protection element carrying a password hash but not the full
/// required trio. MS-OI29500 says Word will not open the file; batch b6
/// found Word for the web opening a partial set clean, so the finding
/// is a Warning.
#[test]
fn protection_password_partial_attributes() {
    let d = settings_doc("<w:documentProtection w:edit=\"readOnly\" w:hashValue=\"aGFzaA==\"/>");
    let report = validate(&d);
    let f = assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
    assert_eq!(f.severity, Severity::Warning, "{:?}", report.findings);
}

/// Same for writeProtection carrying only a salt (start/end element form).
#[test]
fn protection_password_write_protection_salt_only() {
    let d = settings_doc("<w:writeProtection w:saltValue=\"c2FsdA==\"></w:writeProtection>");
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
}

/// Missing exactly one of the required three (spinCount) still fires.
#[test]
fn protection_password_missing_spin_count() {
    let d = settings_doc("<w:documentProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\"/>");
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
    assert_eq!(report.findings.iter().filter(|f| f.rule == "PROTECTION-PASSWORD").count(), 1, "{:?}", report.findings);
}

/// A password attribute repeated under a second prefix bound to the same
/// namespace is reported, not silently read as present. (A same-prefix
/// duplicate never reaches this check: the XML reader rejects it as a
/// malformed attribute first.)
#[test]
fn protection_password_duplicate_attribute() {
    let mut d = Doc::minimal();
    d.add_linked(
        "word/settings.xml",
        CT_SETTINGS,
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\" xmlns:w2=\"{W_NS}\"><w:documentProtection w:algorithmName=\"SHA-512\" w2:algorithmName=\"SHA-256\" w:hashValue=\"aGFzaA==\" w:spinCount=\"100000\"/></w:settings>"),
    );
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/settings.xml"));
}

/// A custom relationship type that merely ends in "/settings" does not make
/// its target a settings part: the role is matched on the complete type.
#[test]
fn protection_password_custom_settings_tail_is_not_settings() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/custom.xml", "application/xml")]));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(r#"<Relationship Id="rC" Type="https://example.com/relationships/settings" Target="custom.xml"/>"#),
    );
    d.set(
        "word/custom.xml",
        format!("<?xml version=\"1.0\"?><custom xmlns:w=\"{W_NS}\"><w:documentProtection w:hashValue=\"aGFzaA==\"/></custom>").into_bytes(),
    );
    let report = validate(&d);
    assert!(!has(&report, "PROTECTION-PASSWORD"), "{:?}", report.findings);
}

/// A genuine settings relationship classifies its target as settings even
/// under an unusual name and a generic content type.
#[test]
fn protection_password_real_settings_relationship() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/oddname.xml", "application/xml")]));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="oddname.xml"/>"#,
        ),
    );
    d.set(
        "word/oddname.xml",
        format!("<?xml version=\"1.0\"?><w:settings xmlns:w=\"{W_NS}\"><w:documentProtection w:hashValue=\"aGFzaA==\"/></w:settings>").into_bytes(),
    );
    let report = validate(&d);
    assert_finding(&report, "PROTECTION-PASSWORD", Some("word/oddname.xml"));
}

/// Legacy transitional protection attributes alone (the AG_TransitionalPassword
/// group: crypt* names, hash, salt) are the format Word itself writes for
/// legacy protection — they are not AG_Password and never trigger the rule.
#[test]
fn protection_password_legacy_attributes_are_clean() {
    let d = settings_doc(
        "<w:writeProtection w:cryptProviderType=\"rsaFull\" w:cryptAlgorithmClass=\"hash\" w:cryptAlgorithmType=\"typeAny\" w:cryptAlgorithmSid=\"14\" w:cryptSpinCount=\"10000\" w:hash=\"aGFzaA==\" w:salt=\"c2FsdA==\"/>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "PROTECTION-PASSWORD"));
}

/// The full trio (with or without a salt) is clean, as is a protection
/// element with no password attributes at all.
#[test]
fn protection_password_complete_or_absent_is_clean() {
    let d = settings_doc(
        "<w:documentProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\" w:saltValue=\"c2FsdA==\" w:spinCount=\"100000\"/><w:writeProtection w:algorithmName=\"SHA-512\" w:hashValue=\"aGFzaA==\" w:spinCount=\"100000\"/>",
    );
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "PROTECTION-PASSWORD"));
    let d = settings_doc("<w:documentProtection w:edit=\"readOnly\" w:enforcement=\"1\"/>");
    let report = validate(&d);
    assert!(!has(&report, "PROTECTION-PASSWORD"), "{:?}", report.findings);
}

/// Math content placed directly inside an oMathPara, with no oMath around it, is
/// math content outside any oMath: reported once, at the run.
#[test]
fn math_placement_content_directly_in_omathpara() {
    let d = math_doc("<w:p><m:oMathPara><m:r><m:t>x</m:t></m:r></m:oMathPara></w:p>");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/document.xml"));
    assert_eq!(math_findings(&report), 1, "{:?}", report.findings);
}

/// The rule applies in every story part, not just the main part: stray math in a
/// header is flagged there.
#[test]
fn math_placement_header_story_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\" xmlns:m=\"{M_NS}\"><w:p><m:f/></w:p></w:hdr>").into_bytes());
    d.link_main("header", "header1.xml");
    let report = validate(&d);
    assert_finding(&report, "MATH-PLACEMENT", Some("word/header1.xml"));
}

/// Story parts other than the main part retain their PR-1 scope.
#[test]
fn struct_end_p_header_out_of_scope() {
    let mut d = Doc::minimal();
    add_header(&mut d);
    d.set("word/header1.xml", format!("<w:hdr xmlns:w=\"{W_NS}\"><w:tbl><w:tr><w:tc><w:tbl/></w:tc></w:tr></w:tbl></w:hdr>").into_bytes());
    let report = validate(&d);
    assert_clean(&report);
    assert!(!has(&report, "STRUCT-END-P"));
}

#[test]
fn cell_with_nested_table_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{:?}", report.findings);
}

#[test]
fn cell_with_block_sdt_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:tbl><w:tr><w:tc><w:sdt><w:sdtContent><w:p/></w:sdtContent></w:sdt></w:tc></w:tr></w:tbl>"#);
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "{:?}", report.findings);
}

#[test]
fn alternate_content_cell_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:tbl><w:tr><w:tc><mc:AlternateContent><mc:Choice Requires="w"><w:p/></mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent></w:tc></w:tr></w:tbl>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "a cell whose content is in mc:Choice must not be flagged: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("AlternateContent")),
        "the skipped branch is a coverage note: {:?}",
        report.coverage_notes
    );
}

#[test]
fn alternate_content_branches_do_not_duplicate_ids() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></mc:Choice><mc:Fallback><w:bookmarkStart w:id="1" w:name="a"/><w:bookmarkEnd w:id="1"/></mc:Fallback></mc:AlternateContent></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "ID-BOOKMARK-DUP"), "ids inside mc:AlternateContent branches are not compared: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
}

#[test]
fn struct_deltext_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:del w:id="1"><w:r><w:t>x</w:t></w:r></w:del></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn struct_deltext_outside_del_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:delText>x</w:delText></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn struct_move_unpaired_is_a_warning() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn move_name_mismatch_fires() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="2" w:name="B"/><w:moveToRangeEnd w:id="2"/></w:p>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
}

#[test]
fn move_names_matched_do_not_fire() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="2" w:name="A"/><w:moveToRangeEnd w:id="2"/></w:p>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-MOVE-UNPAIRED"), "{:?}", report.findings);
}

#[test]
fn duplicate_move_start_id_fires() {
    let mut d = Doc::minimal();
    d.set_document(
        r#"<w:p><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeStart w:id="1" w:name="A"/><w:moveFromRangeEnd w:id="1"/><w:moveToRangeStart w:id="1" w:name="A"/><w:moveToRangeEnd w:id="1"/></w:p>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "STRUCT-MOVE-UNPAIRED", Some("word/document.xml"));
}

fn custom_xml_schema_doc(attached: bool) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{00000000-0000-0000-0000-000000000001}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:example:custom"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.set("customXml/item1.xml", r#"<item xmlns="urn:example:custom"/>"#);
    d.set(
        "customXml/_rels/item1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rProps" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps1.xml"/>"#,
        ),
    );
    let schema = if attached { r#"<w:attachedSchema w:val="urn:example:custom"/>"# } else { "" };
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{schema}</w:settings>"#));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
        r#"<Relationship Id="rXml" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/>"#,
    ));
    d
}

fn unattached_schema_notes(report: &Report) -> impl Iterator<Item = &str> {
    report.coverage_notes.iter().map(String::as_str).filter(|note| note.ends_with("which is not attached in settings.xml"))
}

#[test]
fn custom_xml_schema_unattached() {
    let report = validate(&custom_xml_schema_doc(false));
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert_clean(&report);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(report.checks_run.contains(&"CUSTOMXML-SCHEMA"), "{report:?}");
    assert_eq!(
        unattached_schema_notes(&report).collect::<Vec<_>>(),
        ["custom XML part customXml/itemProps1.xml declares schema urn:example:custom, which is not attached in settings.xml"]
    );
}

#[test]
fn custom_xml_schema_attached_does_not_fire() {
    let report = validate(&custom_xml_schema_doc(true));
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "{report:?}");
}

#[test]
fn custom_xml_inside_revision_wrapper() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:ins w:id="1"><w:customXml><w:r><w:t>x</w:t></w:r></w:customXml></w:ins></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "CUSTOMXML-SCHEMA", Some("word/document.xml"));
}

#[test]
fn custom_xml_outside_wrapper_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:customXml><w:r><w:t>x</w:t></w:r></w:customXml></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{:?}", report.findings);
}

#[test]
fn unused_media_magic_warns() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"this is not a png file at all".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Inferred);
}

#[test]
fn media_magic_keeps_the_error_for_a_hyperlink_to_an_image_relationship() {
    let mut doc = Doc::minimal();
    doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    doc.set_document(r#"<w:p><w:hyperlink r:id="rIdI"><w:r><w:t>Read attachment</w:t></w:r></w:hyperlink></w:p>"#);
    doc.set("word/media/pic.png", b"not an image".to_vec());
    doc.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    assert_eq!(assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png")).severity, Severity::Error);
}

#[test]
fn media_magic_calibration_retains_the_picture_error() {
    let report = validate_bytes(include_bytes!("../../corpus/calibration/26-media-magic.docx"));
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/image1.png"));
    assert_eq!(f.severity, Severity::Error);
    assert_eq!(f.evidence, wordcraft_validate::Evidence::Inferred);
    assert!(has(&report, "NOTE-PR-LISTING"));
}

#[test]
fn media_magic_splits_probed_png_from_unprobed_expected_kinds() {
    let drawn_body = r#"<w:p><w:r><w:drawing><wp:inline><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdI"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;

    // Unprobed expected kind (JPEG declared, unusable text bytes, drawn) keeps Error severity
    // with an Inferred stamp rather than claiming an Observed probe.
    let mut drawn_jpg = Doc::minimal();
    drawn_jpg.set("[Content_Types].xml", content_types_xml(&[("jpg", "image/jpeg")], &[]));
    drawn_jpg.set_document(drawn_body);
    drawn_jpg.set("word/media/pic.jpg", b"not a jpeg file".to_vec());
    drawn_jpg.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.jpg"/>"#,
    );
    let report = validate(&drawn_jpg);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.jpg"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::Inferred));

    // Unused JPEG keeps Warning severity with an Inferred stamp.
    let mut unused_jpg = Doc::minimal();
    unused_jpg.set("[Content_Types].xml", content_types_xml(&[("jpg", "image/jpeg")], &[]));
    unused_jpg.set("word/media/pic.jpg", b"not a jpeg file".to_vec());
    unused_jpg.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.jpg"/>"#,
    );
    let report = validate(&unused_jpg);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.jpg"));
    assert_eq!((f.severity, f.evidence), (Severity::Warning, wordcraft_validate::Evidence::Inferred));

    // Drawn PNG-declared arbitrary opaque binary (Astra review fixture) keeps Error severity with
    // Inferred evidence.
    let mut drawn_opaque = Doc::minimal();
    drawn_opaque.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    drawn_opaque.set_document(drawn_body);
    drawn_opaque.set("word/media/pic.png", vec![0x00, 0xfe, 0x00, 0x7f, 0x01, 0x02, 0x03, 0x04, 0x80, 0x81, 0x00, 0x05]);
    drawn_opaque.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&drawn_opaque);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::Inferred));

    // Drawn PNG-declared fall-through non-stub JPEG (JFIF header + malformed scan data, not a bare
    // signature stub) keeps Error severity with Inferred evidence.
    let mut drawn_bad_jpeg = Doc::minimal();
    drawn_bad_jpeg.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    drawn_bad_jpeg.set_document(drawn_body);
    drawn_bad_jpeg.set(
        "word/media/pic.png",
        vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9],
    );
    drawn_bad_jpeg.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&drawn_bad_jpeg);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::Inferred));

    // Positively drawn PNG-declared plain-text payload retains Error severity with Inferred evidence
    // until drawing target selection is one predicate over resolved relationship state.
    let mut drawn_text_png = Doc::minimal();
    drawn_text_png.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    drawn_text_png.set_document(drawn_body);
    drawn_text_png.set("word/media/pic.png", b"plain text payload".to_vec());
    drawn_text_png.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&drawn_text_png);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::Inferred));

    // Unused PNG-declared complete valid GIF keeps Warning severity with Inferred evidence.
    let valid_gif = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";
    let mut unused_gif_png = Doc::minimal();
    unused_gif_png.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    unused_gif_png.set("word/media/pic.png", valid_gif.to_vec());
    unused_gif_png.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&unused_gif_png);
    assert_eq!(report.verdict, Verdict::Pass);
    let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
    assert_eq!((f.severity, f.evidence), (Severity::Warning, wordcraft_validate::Evidence::Inferred));
}

#[test]
fn media_magic_remains_inferred_across_reference_and_manifest_cases() {
    let drawn_body = r#"<w:p><w:r><w:drawing><wp:inline><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdI"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#;
    let hyperlink_body = r#"<w:p><w:hyperlink r:id="rIdI"><w:r><w:t>link</w:t></w:r></w:hyperlink></w:p>"#;
    let unknown_ref_body = r#"<w:p><w:r><w:t r:other="unrelated">text</w:t></w:r></w:p>"#;
    let image_rel =
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#;
    let hyperlink_rel =
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="media/pic.png"/>"#;

    let stub = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x00, 0x00, 0x00];
    let text = b"plain text payload".to_vec();
    let bad_jpeg =
        vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xD9];
    // Minimal 1x1 baseline JPEG (valid complete image).
    let valid_jpeg: Vec<u8> = vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00,
        0x43, 0x00, 0x03, 0x02, 0x02, 0x02, 0x02, 0x02, 0x03, 0x02, 0x02, 0x02, 0x03, 0x03, 0x03, 0x03, 0x04, 0x06, 0x04, 0x04, 0x04, 0x04, 0x04,
        0x08, 0x06, 0x06, 0x05, 0x06, 0x09, 0x08, 0x0A, 0x0A, 0x09, 0x08, 0x09, 0x09, 0x0A, 0x0C, 0x0F, 0x0C, 0x0A, 0x0B, 0x0E, 0x0B, 0x09, 0x09,
        0x0D, 0x11, 0x0D, 0x0E, 0x0F, 0x10, 0x10, 0x11, 0x10, 0x0A, 0x0C, 0x12, 0x13, 0x12, 0x10, 0x13, 0x0F, 0x10, 0x10, 0x10, 0xFF, 0xC0, 0x00,
        0x0B, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x09, 0xFF, 0xC4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0xD2, 0xCF, 0x20, 0xFF,
        0xD9,
    ];

    let build = |ct: &str, body: &str, rel: &str, payload: &[u8]| {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[("png", ct)], &[]));
        d.set_document(body);
        d.set("word/media/pic.png", payload.to_vec());
        d.set_doc_rels(rel);
        validate(&d)
    };

    // All drawn PNG shapes (stub, text, valid JPEG) downgrade Observed -> Inferred while retaining
    // their existing Error/Warning severities.
    for (name, payload, want_sev) in
        [("drawn-stub", &stub, Severity::Error), ("drawn-text", &text, Severity::Error), ("drawn-valid-jpeg", &valid_jpeg, Severity::Warning)]
    {
        let report = build("image/png", drawn_body, image_rel, payload);
        let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
        assert_eq!((f.severity, f.evidence), (want_sev, wordcraft_validate::Evidence::Inferred), "{name}: {report:?}");
    }

    // Hyperlink-only references (no drawing) keep their severity with Inferred evidence.
    for (name, payload, rel, want_sev) in [
        ("hyperlink-text-hyperlink-rel", &text, hyperlink_rel, Severity::Error),
        ("hyperlink-text-image-rel", &text, image_rel, Severity::Error),
        ("hyperlink-stub", &stub, hyperlink_rel, Severity::Error),
        ("hyperlink-bad-jpeg", &bad_jpeg, hyperlink_rel, Severity::Error),
        ("hyperlink-valid-jpeg", &valid_jpeg, hyperlink_rel, Severity::Warning),
    ] {
        let report = build("image/png", hyperlink_body, rel, payload);
        let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
        assert_eq!((f.severity, f.evidence), (want_sev, wordcraft_validate::Evidence::Inferred), "{name}: {report:?}");
    }

    // Incomplete reference discovery (unrecognized r:other attr, no drawing) keeps severity with Inferred.
    for (name, payload, want_sev) in [
        ("unknown-ref-stub", &stub, Severity::Error),
        ("unknown-ref-text", &text, Severity::Error),
        ("unknown-ref-valid-jpeg", &valid_jpeg, Severity::Warning),
    ] {
        let report = build("image/png", unknown_ref_body, image_rel, payload);
        let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
        assert_eq!((f.severity, f.evidence), (want_sev, wordcraft_validate::Evidence::Inferred), "{name}: {report:?}");
    }

    // The recognized `.png` extension selects PNG signature checking under both `image/jpeg` and
    // `application/octet-stream` manifest declarations, pinning Error/Inferred for stub/text and
    // Warning/Inferred for usable JPEG.
    for ct in ["image/jpeg", "application/octet-stream"] {
        for (name, payload, want_sev) in [
            ("manifest-stub", &stub, Severity::Error),
            ("manifest-text", &text, Severity::Error),
            ("manifest-valid-jpeg", &valid_jpeg, Severity::Warning),
        ] {
            let report = build(ct, drawn_body, image_rel, payload);
            let f = assert_finding(&report, "MEDIA-MAGIC", Some("word/media/pic.png"));
            assert_eq!((f.severity, f.evidence), (want_sev, wordcraft_validate::Evidence::Inferred), "{ct}/{name}: {report:?}");
        }
    }
}

#[test]
fn real_png_magic_is_fine() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "MEDIA-MAGIC"));
}

#[test]
fn main_part_that_cannot_be_decompressed_is_incomplete() {
    let zip = corrupt_entry_data(&Doc::minimal().build(), "word/document.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete);
    assert_clean(&report);
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml")), "{:?}", report.coverage_notes);
}

/// Finding 1 canary (a): a part the archive cannot open (an unsupported compression method) leaves
/// the run INCOMPLETE with a note naming it, and because it is registered as present-but-unchecked
/// a relationship to it must not read as dangling.
#[test]
fn unreadable_zip_entry_is_incomplete_and_not_dangling() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let zip = claim_entry_method(&d.build(), "word/comments.xml", 12); // BZIP2: unsupported here
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("comments.xml")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "REL-DANGLING"), "an unreadable part must be present-but-unchecked, never dangling: {:?}", report.findings);
}

/// Finding 1 canary (b): a corrupt-deflate non-main story part is INCOMPLETE with the note, not a
/// silent pass and not a dangling-reference failure.
#[test]
fn corrupt_non_main_story_part_is_incomplete() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    let zip = corrupt_entry_data(&d.build(), "word/comments.xml");
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert_clean(&report);
    assert!(report.coverage_notes.iter().any(|n| n.contains("comments.xml")), "{:?}", report.coverage_notes);
    assert!(!has(&report, "REL-DANGLING"), "a present-but-unreadable part is not dangling: {:?}", report.findings);
}

/// §1 canary (a): an unreadable entry's identity must come from the zip crate, not a second parse
/// matched by index. The archive lists a real styles part twice (so a parser that keeps both records
/// shifts every later index) followed by an unsupported-method `word/comments.xml`. The recovered
/// name must be the unsupported part's own name, the duplicated part's real content must stay
/// intact, and the relationship to the unreadable part must not read as dangling.
#[test]
fn unreadable_entry_after_a_duplicate_keeps_its_own_identity() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS), ("/word/styles.xml", CT_STYLES)]));
    // The duplicated part is a real styles part whose content produces a finding when it is
    // retained: its `w:numPr` references a `numId` with no numbering definition (NUM-DANGLING).
    let styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    d.set("word/styles.xml", styles.clone());
    d.set("word/style0.xml", styles); // same 15-byte name length as word/styles.xml
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    // Rename the second of the pair so it duplicates the first (same byte length), then claim an
    // unsupported compression method for the comments part so the reader cannot open it.
    let bytes = replace_all(&d.build(), b"word/style0.xml", b"word/styles.xml");
    let zip = claim_entry_method(&bytes, "word/comments.xml", 12); // BZIP2: unsupported here
    let report = validate_bytes(&zip);
    // The PKG-DUP-ENTRY Error makes this run FAIL, not PASS; the point is where the unreadable
    // entry's identity lands, not the verdict.
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/comments.xml")),
        "the coverage note must name the part that actually failed: {:?}",
        report.coverage_notes
    );
    assert!(
        report.coverage_notes.iter().filter(|n| n.contains("word/styles.xml")).all(|n| {
            n == "duplicate records for word/styles.xml: the other record's content was not examined; dependent absence checks were skipped"
        }),
        "only the separate duplicate-record note may name styles; no unreadable-entry note may blame it: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.findings.iter().any(|f| f.rule == "REL-DANGLING" && f.part.as_deref() == Some("word/_rels/document.xml.rels")),
        "the unreadable part is present-but-unchecked, never dangling: {:?}",
        report.findings
    );
    // The duplicated part's retained CONTENT survived the index hazard: the real styles part's
    // dangling `numId` still produces its finding. A lost or blanked duplicated entry could not.
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

/// §2 canary: an unreadable part-level `.rels` must not make the part's `r:id` values look
/// unresolved (REL-REF-MISSING). Absence is not established from unavailable content.
#[test]
fn unreadable_part_rels_does_not_fire_ref_missing() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="rL1"/></w:p>"#);
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rL1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.com/" TargetMode="External"/>"#,
        ),
    );
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "REL-REF-MISSING"), "an unreadable .rels must not make r:ids look missing: {:?}", report.findings);
}

/// §2 canary: an unreadable `[Content_Types].xml` must not make every part look undeclared
/// (CT-UNDECLARED) or the main part mistyped (CT-MAIN-TYPE).
#[test]
fn unreadable_content_types_does_not_fire_undeclared() {
    let zip = claim_entry_method(&Doc::minimal().build(), "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CT-UNDECLARED"), "an unreadable manifest must not make every part undeclared: {:?}", report.findings);
    assert!(!has(&report, "CT-MAIN-TYPE"), "an unreadable manifest must not mistype the main part: {:?}", report.findings);
}

/// §1 canary (b): an unreadable `[Content_Types].xml` in a package that ALSO carries a valid header
/// relationship and a valid image relationship (with an image element referencing the latter) must
/// not make either look mistyped. `check_typed_targets` and `check_typed_image_refs` read the
/// target's declared type through the manifest; when the manifest's content is unavailable that
/// type is unknown, not absent, so no REL-TYPED fires and the verdict is INCOMPLETE.
#[test]
fn unreadable_content_types_does_not_fire_typed_relationships() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
    add_header(&mut d);
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng bytes".to_vec());
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    ));
    // An image element references the image relationship, so both the relationship-side
    // (`check_typed_targets`) and the element-side (`check_typed_image_refs`) typed checks run.
    d.set_document(
        r#"<w:p><w:r><w:drawing><wp:inline><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:pic xmlns:pic="http://schemas.openxmlformats.org/drawingml/2006/picture"><pic:blipFill><a:blip r:embed="rIdI"/></pic:blipFill></pic:pic></a:graphicData></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
    );
    // No w:headerReference element: the header is only a relationship, so this exercises
    // REL-TYPED's relationship-side check without involving REF-HEADER.
    let zip = claim_entry_method(&d.build(), "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        !has(&report, "REL-TYPED"),
        "an unreadable manifest must not make a valid header/image relationship look mistyped: {:?}",
        report.findings
    );
}

/// §1 canary (c): an unreadable owner `.rels` (`word/_rels/document.xml.rels`) in a package whose
/// customXml part carries a schema reference the settings part would satisfy must not report
/// the reference as unattached. The settings part is discovered through that `.rels`; when it cannot be read,
/// the attached-schema set is unknown, not empty, so the schema conclusion is skipped and the run is
/// INCOMPLETE.
#[test]
fn unreadable_owner_rels_does_not_fire_custom_xml_schema() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/settings.xml", CT_SETTINGS), ("/customXml/itemProps1.xml", CT_CUSTOMXML_PROPS)]));
    d.set(
        "word/settings.xml",
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/ns"/></w:settings>"#),
    );
    d.set(
        "customXml/itemProps1.xml",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    // The settings relationship lives in the owner's `.rels`; when that part is unreadable the
    // discovery source is gone, so the schema reference must not be reported as unattached.
    d.set_doc_rels(
        r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settings.xml"/>"#,
    );
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "an unreadable owner .rels leaves attachment unknown: {report:?}");
}

/// §1 by-construction guard: with no owner scope (no main part), the discovery source for settings
/// is the manifest; when both `_rels/.rels` and `[Content_Types].xml` are unreadable, no main part
/// exists and the no-owner scope applies. The predicate skips the check since the attached-schema
/// set is unknown. An unreadable manifest also leaves no typed customXml parts to check.
#[test]
fn no_owner_manifest_unavailable_does_not_fire_custom_xml_schema() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.add_with_override(
        "word/settings.xml",
        CT_SETTINGS,
        format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/ns"/></w:settings>"#),
    );
    // `_rels/.rels` unreadable removes the main part, so only the no-owner scope remains; the
    // manifest unreadable is the discovery source the guard must not treat as "no settings".
    let zip = claim_entry_method(&d.build(), "_rels/.rels", 12);
    let zip = claim_entry_method(&zip, "[Content_Types].xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "CUSTOMXML-SCHEMA"), "{report:?}");
    assert!(unattached_schema_notes(&report).next().is_none(), "an unreadable manifest leaves attachment unknown: {report:?}");
}

/// Opus N5: the "custom XML schema references were not checked" note is recorded only for an owner
/// that actually has customXml parts. With an unreadable owner `.rels` and no customXml part there
/// is nothing to lose, so no note; with a customXml part the note is kept. No finding changes.
#[test]
fn unreadable_owner_rels_note_only_for_owners_with_custom_xml() {
    const PHRASE: &str = "custom XML schema references were not checked";
    let without = Doc::minimal();
    let zip = claim_entry_method(&without.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        !report.coverage_notes.iter().any(|n| n.contains(PHRASE)),
        "an owner with no customXml part has nothing to report: {:?}",
        report.coverage_notes
    );

    let mut with = Doc::minimal();
    with.add_with_override(
        "customXml/itemProps1.xml",
        CT_CUSTOMXML_PROPS,
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    let zip = claim_entry_method(&with.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains(PHRASE)),
        "an owner with a customXml part keeps the explanatory note: {:?}",
        report.coverage_notes
    );
}

/// §2 canary: an unreadable comments part must not make the document's comment references look
/// dangling (ID-COMMENT-REF), on top of the REL-DANGLING the round-8 canary already checked.
#[test]
fn unreadable_comments_part_does_not_fire_comment_ref() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS)]));
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/comments.xml", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "REL-DANGLING"), "{:?}", report.findings);
    assert!(!has(&report, "ID-COMMENT-REF"), "an unreadable comments part must not make references dangling: {:?}", report.findings);
}

/// §1 residual canary: an unreadable owner `.rels` (`word/_rels/document.xml.rels`) plus a comments
/// part that is NOT discoverable by content type (typed only by the `xml` default, `application/xml`
/// — never the comments content type) must not make the document's comment references look dangling
/// (`ID-COMMENT-REF`). The supporting part's existence is unestablished, not established-absent, so
/// no dangling finding fires and the run is INCOMPLETE from the unreadable `.rels`. Removing the
/// guard restores the false FAIL (`ID-COMMENT-REF`, Error).
#[test]
fn unreadable_owner_rels_with_untyped_comments_does_not_fire_comment_ref() {
    let mut d = Doc::minimal();
    // The comments part exists and the owner's `.rels` names it, but no Override types it: it falls
    // back to the `xml` Default (`application/xml`), so it is not discoverable by content type.
    d.set("word/comments.xml", comments(r#"<w:comment w:id="1"><w:p/></w:comment>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "ID-COMMENT-REF"), "an unreadable owner .rels must not make references dangling: {:?}", report.findings);
}

/// §2 canary: an unreadable `_rels/.rels` must not make main resolution report PKG-NO-MAIN. The
/// officeDocument relationship is unknown, not absent.
#[test]
fn unreadable_package_rels_does_not_fire_no_main() {
    let zip = claim_entry_method(&Doc::minimal().build(), "_rels/.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "PKG-NO-MAIN"), "an unreadable _rels/.rels must not report no main: {:?}", report.findings);
}

/// §4 canary: `w14:paraId` / `w15:paraId` are ST_LongHexNumber, so the same number in different
/// case across comments.xml and commentsExtended.xml must still join (no COMMENTEX-LINK).
#[test]
fn commentex_hex_identifiers_join_despite_case() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.xml", CT_COMMENTS), ("/word/commentsExtended.xml", CT_COMMENTS_EXT)]));
    d.set(
        "word/comments.xml",
        format!(r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAA0001"/></w:comment></w:comments>"#),
    );
    d.set(
        "word/commentsExtended.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="aaaa0001"/></w15:commentsEx>"#),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(!has(&report, "COMMENTEX-LINK"), "hex identifiers that differ only in case must join: {:?}", report.findings);
}

#[test]
fn validate_path_on_missing_file_is_an_io_error() {
    assert!(validate_path(Path::new("/definitely/not/a/real/file.docx")).is_err());
}

/// Recursively collect all `.docx` files within a directory in sorted order.
fn docx_files(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            found.extend(docx_files(&path)?);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("docx")) {
            found.push(path);
        }
    }
    Ok(found)
}

#[test]
fn tc_inside_alternate_content_is_not_flagged() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<mc:AlternateContent><mc:Choice Requires="w"><w:tbl><w:tr><w:tc><w:tcPr/></w:tc></w:tr></w:tbl></mc:Choice></mc:AlternateContent>"#,
        r#"<w:tbl><w:tr><w:tc><w:p/></w:tc></w:tr></w:tbl>"#,
    ));
    let report = validate(&d);
    assert!(!has(&report, "STRUCT-TC-NO-P"), "a cell inside a skipped branch must not be flagged: {:?}", report.findings);
}

#[test]
fn del_close_inside_alternate_content_does_not_suppress_later_finding() {
    let mut d = Doc::minimal();
    d.set_document(concat!(
        r#"<mc:AlternateContent><mc:Choice Requires="w"><w:del w:id="1"><w:r><w:t>x</w:t></w:r></w:del></mc:Choice></mc:AlternateContent>"#,
        r#"<w:p><w:del w:id="2"><w:r><w:t>y</w:t></w:r></w:del></w:p>"#,
    ));
    let report = validate(&d);
    assert_finding(&report, "STRUCT-DELTEXT", Some("word/document.xml"));
    assert_eq!(report.verdict, Verdict::Pass, "a surviving late finding must be a warning-only run: {:?}", report.findings);
}

#[test]
fn utf16_styles_numbering_reference_is_checked() {
    let mut d = Doc::minimal();
    let styles = format!(
        r#"<?xml version="1.0" encoding="UTF-16"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    );
    d.add_with_override("word/styles.xml", CT_STYLES, utf16_le_with_bom(&styles));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
}

#[test]
fn invalid_utf8_part_is_malformed() {
    let mut d = Doc::minimal();
    let mut bytes = format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p>"#).into_bytes();
    bytes.push(0xFF);
    bytes.extend_from_slice(b"</w:p></w:body></w:document>");
    d.set("word/document.xml", bytes);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert_eq!(f.severity, Severity::Corrupt);
}

#[test]
fn unsupported_encoding_part_is_incomplete() {
    let mut d = Doc::minimal();
    d.set("word/junk.xml", br#"<?xml version="1.0" encoding="windows-1252"?><junk/>"#.to_vec());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(report.coverage_notes.iter().any(|n| n.contains("windows-1252")), "{:?}", report.coverage_notes);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/junk.xml")),
        "the unsupported-encoding note must name the affected part: {:?}",
        report.coverage_notes
    );
}

#[test]
fn reference_after_root_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}"><w:body/></w:document>&#65;"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn reference_before_root_is_malformed() {
    let mut d = Doc::minimal();
    d.set_document_raw(&format!(r#"<?xml version="1.0"?>&#65;<w:document xmlns:w="{W_NS}"><w:body/></w:document>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
}

#[test]
fn bare_ampersand_in_attribute_value_is_malformed() {
    for value in ["R&D", "a & b", "R&D;x", "&#;", "&#xZ;", "&1a;"] {
        let mut d = Doc::minimal();
        d.set_document(&format!(r#"<w:p><w:pPr><w:pStyle w:val="{value}"/></w:pPr></w:p>"#));
        let report = validate(&d);
        assert_ne!(report.verdict, Verdict::Pass, "{value}: {:?}", report.findings);
        assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    }
}

#[test]
fn bare_ampersand_attribute_still_reports_undeclared_prefixes() {
    // Element prefix, and an attribute prefix; `q` is never declared.
    for body in [r#"<q:x a="R&D"/>"#, r#"<w:p q:a="R&D"/>"#] {
        let mut d = Doc::minimal();
        d.set_document(body);
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "{body}: {:?}", report.findings);
        assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
        assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/document.xml"));
    }
    // Unreferenced part: malformed alone is only a Warning, so the undeclared prefix must carry the Fail.
    for body in [r#"<q:x a="R&D"/>"#, r#"<w:p q:a="R&D"/>"#] {
        let mut d = Doc::minimal();
        d.set("word/junk.xml", format!(r#"<j xmlns:w="{W_NS}">{body}</j>"#).into_bytes());
        let report = validate(&d);
        assert_finding(&report, "XML-UNDECLARED-PREFIX", Some("word/junk.xml"));
        assert_ne!(report.verdict, Verdict::Pass, "{body}: {:?}", report.findings);
    }
}

#[test]
fn bad_reference_message_echoes_bounded_text() {
    let long = "x".repeat(200);
    let mut d = Doc::minimal();
    d.set_document(&format!(r#"<w:p><w:pPr><w:pStyle w:val="&1{long};"/></w:pPr></w:p>"#));
    let report = validate(&d);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert!(f.message.len() < 200, "{}", f.message);
}

#[test]
fn undefined_entity_message_echoes_bounded_name() {
    let long = "x".repeat(200);
    let mut d = Doc::minimal();
    d.set_document(&format!(r#"<w:p><w:pPr><w:pStyle w:val="&{long};"/></w:pPr></w:p>"#));
    let report = validate(&d);
    let f = assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));
    assert!(f.message.contains("undefined entity reference"), "{}", f.message);
    assert!(f.message.contains(&format!("&{}…;", "x".repeat(24))), "{}", f.message);
    assert!(!f.message.contains(&"x".repeat(25)), "{}", f.message);
}

#[test]
fn valid_references_in_attribute_values_are_not_malformed() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="R&amp;D &#38; &#x26; &lt;&gt;&quot;&apos;"/></w:pPr></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{:?}", report.findings);
}

#[test]
fn xml_name_chars_in_attribute_reference_are_not_bare_ampersand() {
    // U+203F is an XML NameChar but not Unicode-alphanumeric.
    let mut d = Doc::minimal();
    d.set_document("<w:p><w:pPr><w:pStyle w:val=\"&a\u{203F}b;\"/></w:pPr></w:p>");
    let report = validate(&d);
    assert!(!report.findings.iter().any(|f| f.message.contains("does not start a valid reference")), "{:?}", report.findings);
}

#[test]
fn unexpanded_entity_in_attribute_value_leaves_coverage_note() {
    let mut d = Doc::minimal();
    for (entity, name, noted) in [(r#"<!ENTITY greet "hi"><!ENTITY alias "&greet;">"#, "alias", true), (r#"<!ENTITY greet "hi">"#, "greet", false)] {
        d.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [{entity}]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:pPr><w:pStyle w:val="&{name};"/></w:pPr></w:p></w:body></w:document>"#
            ),
        );
        let report = validate(&d);
        assert!(!has(&report, "XML-MALFORMED"), "{entity}: {report:?}");
        assert_eq!(report.coverage_notes.iter().any(|note| note.contains("was not expanded")), noted, "{entity}: {report:?}");
    }
}

#[test]
fn normal_character_reference_is_not_malformed() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:r><w:t>&#65;</w:t></w:r></w:p>"#);
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{:?}", report.findings);
    assert!(!has(&report, "XML-INVALID-CHAR"), "{:?}", report.findings);
}

#[test]
fn header_reference_to_external_relationship_fires() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="https://example.com/header.xml" TargetMode="External"/>"#,
    );
    d.set_document(r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REF-HEADER", Some("word/document.xml"));
}

const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

#[test]
fn blip_to_header_relationship_fires_rel_typed() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", rich_content_types());
    add_header(&mut d);
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdH"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
}

#[test]
fn blip_to_image_relationship_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdI"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert!(!has(&report, "REL-TYPED"), "{:?}", report.findings);
}

#[test]
fn blip_from_header_to_image_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/header1.xml", CT_HEADER)]));
    d.set("word/media/pic.png", b"\x89PNG\r\n\x1a\npng body".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set(
        "word/_rels/header1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="media/pic.png"/>"#,
        ),
    );
    let hdr = format!(
        r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:p><w:r><w:drawing><a:blip r:embed="rIdI"/></w:drawing></w:r></w:p></w:hdr>"#
    );
    d.set("word/header1.xml", hdr.into_bytes());
    let report = validate(&d);
    assert!(!has(&report, "REL-TYPED"), "an image reference to a proper image rel must not fire: {:?}", report.findings);
}

/// Construct a test document with main and glossary styles and numbering parts.
fn glossary_doc(gloss_styles_first: bool) -> Doc {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/stylesMain.xml", CT_STYLES),
                ("/word/stylesGloss.xml", CT_STYLES),
                ("/word/numberingMain.xml", CT_NUMBERING),
                ("/word/numberingGloss.xml", CT_NUMBERING),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesMain.xml"/>"#,
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingMain.xml"/>"#,
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    ));
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesGloss.xml"/>"#,
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingGloss.xml"/>"#,
        )),
    );
    d.set(
        "word/glossary.xml",
        format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#).into_bytes(),
    );
    let main_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="A"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
    )
    .into_bytes();
    let gloss_styles = format!(
        r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="B"><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
    )
    .into_bytes();
    let numbering =
        format!(r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#)
            .into_bytes();
    if gloss_styles_first {
        d.set("word/stylesGloss.xml", gloss_styles);
        d.set("word/stylesMain.xml", main_styles);
    } else {
        d.set("word/stylesMain.xml", main_styles);
        d.set("word/stylesGloss.xml", gloss_styles);
    }
    d.set("word/numberingMain.xml", numbering.clone());
    d.set("word/numberingGloss.xml", numbering);
    d
}

#[test]
fn main_styles_are_used_regardless_of_glossary_styles_order() {
    for gloss_first in [true, false] {
        let report = validate(&glossary_doc(gloss_first));
        assert_eq!(report.verdict, Verdict::Pass, "order {gloss_first}: {:?}", report.findings);
        assert_finding(&report, "NUM-DANGLING", Some("word/stylesMain.xml"));
        assert!(
            !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/stylesGloss.xml")),
            "order {gloss_first}: {:?}",
            report.findings
        );
    }
}

#[test]
fn glossary_dangling_comment_reference_fires_at_glossary_part() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY)]));
    d.set_doc_rels(r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#);
    d.set(
        "word/glossary.xml",
        format!(
            r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:r><w:commentReference w:id="7"/></w:r></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
        )
        .into_bytes(),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail);
    assert_finding(&report, "ID-COMMENT-REF", Some("word/glossary.xml"));
}

#[test]
fn renamed_item_props_part_gets_schema_note() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/props.xml", CT_CUSTOMXML_PROPS)]));
    d.set(
        "customXml/props.xml",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        )
        .into_bytes(),
    );
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(unattached_schema_notes(&report).any(|note| note.starts_with("custom XML part customXml/props.xml ")), "{report:?}");
}

#[test]
fn corpus_hook() {
    let Ok(dir) = std::env::var("WORDCRAFT_VALIDATE_CORPUS") else {
        return;
    };
    let files = docx_files(Path::new(&dir)).expect("WORDCRAFT_VALIDATE_CORPUS directory is readable");
    assert!(
        !files.is_empty(),
        "WORDCRAFT_VALIDATE_CORPUS is set to {dir} but it contains no .docx files; an empty configured corpus is a broken gate"
    );
    let mut checked = 0;
    for path in files {
        let report = validate_path(&path).expect("the corpus file reads");
        assert_clean(&report);
        assert_ne!(report.verdict, Verdict::Incomplete, "{} was not fully checked: {:?}", path.display(), report.coverage_notes);
        checked += 1;
    }
    eprintln!("wordcraft-validate corpus: {checked} documents, no Corrupt/Error findings");
}

#[test]
fn owner_scoped_numbering_references_fire_at_their_own_part() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[("/word/glossary.xml", CT_GLOSSARY), ("/word/numberingMain.xml", CT_NUMBERING), ("/word/numberingGloss.xml", CT_NUMBERING)],
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numberingGloss.xml"/>"#),
        );
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:numPr><w:numId w:val="88"/></w:numPr></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="77"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/numberingMain.xml",
            format!(
                r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="88"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        );
        d.set(
            "word/numberingGloss.xml",
            format!(
                r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="77"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert_finding(&report, "NUM-DANGLING", Some("word/document.xml"));
        assert_finding(&report, "NUM-DANGLING", Some("word/glossary.xml"));
    }
}

#[test]
fn owner_scoped_style_references_fire_at_their_own_part() {
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/stylesMain.xml", CT_STYLES), ("/word/stylesGloss.xml", CT_STYLES)]),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="stylesGloss.xml"/>"#),
        );
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:pStyle w:val="MainOnly"/></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="GlossOnly"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/stylesMain.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="MainOnly"><w:name w:val="MainOnly"/></w:style></w:styles>"#),
        );
        d.set(
            "word/stylesGloss.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="GlossOnly"><w:name w:val="GlossOnly"/></w:style></w:styles>"#),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert_finding(&report, "REF-STYLE", Some("word/document.xml"));
        assert_finding(&report, "REF-STYLE", Some("word/glossary.xml"));
    }
}

#[test]
fn missing_owner_relationship_does_not_widen_the_scope() {
    // Neither owner reaches a styles part through a relationship, yet a styles part exists by
    // content type and both owners carry style references. A first-by-content-type fallback would
    // let ZIP order decide which references are accepted (J2): the references must stay unchecked
    // in both orders, so no REF-STYLE may fire at either owner. The intentional no-finding case is
    // asserted explicitly, with the verdict.
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(&[], &[("/word/glossary.xml", CT_GLOSSARY), ("/word/stylesMain.xml", CT_STYLES), ("/word/stylesGloss.xml", CT_STYLES)]),
        );
        d.set_doc_rels(r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#);
        d.set("word/_rels/glossary.xml.rels", rels_xml(""));
        d.set(
            "word/glossary.xml",
            format!(
                r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:p><w:pPr><w:pStyle w:val="GlossOnly"/></w:pPr></w:p></w:docPart></w:docParts></w:glossaryDocument>"#
            ),
        );
        d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="MainOnly"/></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
        d.set(
            "word/stylesMain.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="MainOnly"><w:name w:val="MainOnly"/></w:style></w:styles>"#),
        );
        d.set(
            "word/stylesGloss.xml",
            format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="GlossOnly"><w:name w:val="GlossOnly"/></w:style></w:styles>"#),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Pass, "reverse {reverse}: {:?}", report.findings);
        assert!(
            !report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.part.as_deref() == Some("word/document.xml")),
            "reverse {reverse}: a main reference must not widen into a by-content-type styles part: {:?}",
            report.findings
        );
        assert!(
            !report.findings.iter().any(|f| f.rule == "REF-STYLE" && f.part.as_deref() == Some("word/glossary.xml")),
            "reverse {reverse}: a glossary reference must not widen into a by-content-type styles part: {:?}",
            report.findings
        );
    }
}

#[test]
fn skipped_alternate_content_style_num_id_does_not_fire() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/styles.xml", CT_STYLES)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set(
        "word/styles.xml",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><w:numPr><w:numId w:val="99"/></w:numPr></mc:Choice></mc:AlternateContent><w:numPr><w:numId w:val="98"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let findings: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "NUM-DANGLING").collect();
    assert_eq!(findings.len(), 1, "the skipped branch must not fire: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.xml"));
    assert!(findings[0].message.contains("98"), "{}", findings[0].message);
    assert!(!findings.iter().any(|f| f.message.contains("99")), "{:?}", report.findings);
}

#[test]
fn blip_embed_to_external_image_relationship_fires() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:embed="rIdX"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
}

#[test]
fn blip_embed_from_header_to_external_relationship_fires() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    d.set(
        "word/_rels/header1.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
        ),
    );
    let hdr = format!(
        r#"<?xml version="1.0"?><w:hdr xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:p><w:r><w:drawing><a:blip r:embed="rIdX"/></w:drawing></w:r></w:p></w:hdr>"#
    );
    d.set("word/header1.xml", hdr.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-TYPED", Some("word/header1.xml"));
}

#[test]
fn blip_link_to_external_image_relationship_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r#"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:a="{A_NS}"><w:body><w:p><w:r><w:drawing><a:blip r:link="rIdX"/></w:drawing></w:r></w:p></w:body></w:document>"#
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "a genuine external link is legitimate: {:?}", report.findings);
    assert!(!has(&report, "REL-TYPED"), "a genuine external link is legitimate: {:?}", report.findings);
}

#[test]
fn vml_imagedata_id_to_external_image_relationship_does_not_fire() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r##"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:v="urn:schemas-microsoft-com:vml"><w:body><w:p><w:r><w:pict><v:shape id="_x0000_i1025" type="#_x0000_t75" style="width:100pt;height:50pt"><v:imagedata r:id="rIdX"/></v:shape></w:pict></w:r></w:p></w:body></w:document>"##
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert!(!has(&report, "REL-TYPED"), "a linked VML picture is legitimate: {:?}", report.findings);
    assert_ne!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
}

#[test]
fn vml_imagedata_id_does_not_hide_blip_id_to_same_external_relationship() {
    let mut d = Doc::minimal();
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/pic.png" TargetMode="External"/>"#,
    );
    let doc = format!(
        r##"<?xml version="1.0"?><w:document xmlns:w="{W_NS}" xmlns:r="{R_NS}" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><w:body><w:p><w:r><w:pict><v:shape id="_x0000_i1025" type="#_x0000_t75" style="width:100pt;height:50pt"><v:imagedata r:id="rIdX"/></v:shape></w:pict></w:r><w:r><a:blip r:id="rIdX"/></w:r></w:p></w:body></w:document>"##
    );
    d.set("word/document.xml", doc.into_bytes());
    let report = validate(&d);
    assert!(has(&report, "REL-TYPED"), "the a:blip reference must still be checked: {:?}", report.findings);
}

#[test]
fn styles_part_named_without_xml_is_decoded_by_content_type() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.dat", CT_STYLES), ("/word/numbering.xml", CT_NUMBERING)]));
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.dat"/>"#,
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    ));
    d.set(
        "word/styles.dat",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert_finding(&report, "NUM-DANGLING", Some("word/styles.dat"));
}

#[test]
fn custom_xml_props_part_named_without_xml_is_decoded_by_content_type() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/props.dat", CT_CUSTOMXML_PROPS)]));
    d.set(
        "customXml/props.dat",
        format!(
            r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{X}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/ns"/></ds:schemaRefs></ds:datastoreItem>"#
        ),
    );
    d.add_with_override("word/settings.xml", CT_SETTINGS, format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"/>"#));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(unattached_schema_notes(&report).any(|note| note.starts_with("custom XML part customXml/props.dat ")), "{report:?}");
}

#[test]
fn long_encoding_declaration_is_incomplete_with_part_note() {
    let mut d = Doc::minimal();
    let decl = format!(r#"<?xml version="1.0" {} encoding="windows-1252"?><junk/>"#, " ".repeat(600));
    d.set("word/junk.xml", decl.into_bytes());
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/junk.xml") && n.contains("windows-1252")),
        "the note must name the part and its encoding: {:?}",
        report.coverage_notes
    );
}

#[test]
fn unterminated_encoding_declaration_is_incomplete() {
    let mut d = Doc::minimal();
    let mut bytes = b"<?xml ".to_vec();
    bytes.extend(std::iter::repeat_n(b'a', (1 << 20) + 16));
    d.set("word/big.xml", bytes);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/big.xml")),
        "an unterminated declaration must name its part: {:?}",
        report.coverage_notes
    );
}

#[test]
fn unavailable_numbering_part_does_not_fire_dangling_finding() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0" encoding="windows-1252"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/numbering.xml")),
        "the underlying cause must name its part: {:?}",
        report.coverage_notes
    );
    assert!(!has(&report, "NUM-DANGLING"), "an unreadable numbering part must not manufacture a dangling finding: {:?}", report.findings);
}

/// §2 residual canary: an unreadable owner `.rels` (`word/_rels/document.xml.rels`) with a
/// `w:numId val="99"` in the document must not manufacture a spurious NUM-DANGLING finding. The
/// owner's numbering is unestablished (its discovery source could not be read), not established
/// absent, so no dangling finding fires and the run is INCOMPLETE from the unreadable `.rels`.
/// Removing the `None`/`Some` distinction restores the spurious Warning.
#[test]
fn unreadable_owner_rels_does_not_fire_numbering_dangling() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:numPr><w:numId w:val="99"/></w:numPr></w:pPr><w:r><w:t>x</w:t></w:r></w:p>"#);
    let zip = claim_entry_method(&d.build(), "word/_rels/document.xml.rels", 12);
    let report = validate_bytes(&zip);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(!has(&report, "NUM-DANGLING"), "an unreadable owner .rels must not manufacture a numbering dangling finding: {:?}", report.findings);
}

#[test]
fn comments_ids_finding_keeps_its_own_part() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        content_types_xml(
            &[],
            &[
                ("/word/glossary.xml", CT_GLOSSARY),
                ("/word/commentsMain.xml", CT_COMMENTS),
                ("/word/commentsExtMain.xml", CT_COMMENTS_EXT),
                ("/word/commentsIdsMain.xml", CT_COMMENTS_IDS),
                ("/word/commentsGloss.xml", CT_COMMENTS),
                ("/word/commentsExtGloss.xml", CT_COMMENTS_EXT),
                ("/word/commentsIdsGloss.xml", CT_COMMENTS_IDS),
            ],
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="commentsMain.xml"/>"#,
        r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtMain.xml"/>"#,
        r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIdsMain.xml"/>"#,
        r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
    ));
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(concat!(
            r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="commentsGloss.xml"/>"#,
            r#"<Relationship Id="rCE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtGloss.xml"/>"#,
            r#"<Relationship Id="rCI" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsIds" Target="commentsIdsGloss.xml"/>"#,
        )),
    );
    d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    d.set(
        "word/commentsMain.xml",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="AAAA0001"/></w:comment></w:comments>"#
        ),
    );
    d.set(
        "word/commentsExtMain.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="AAAA0001"/></w15:commentsEx>"#),
    );
    d.set(
        "word/commentsIdsMain.xml",
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="AAAA0001" w16cid:durableId="1"/></w16cid:commentsIds>"#
        ),
    );
    d.set(
        "word/commentsGloss.xml",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="2"><w:p w14:paraId="BBBB0002"/></w:comment></w:comments>"#
        ),
    );
    d.set(
        "word/commentsExtGloss.xml",
        format!(r#"<?xml version="1.0"?><w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="BBBB0002"/></w15:commentsEx>"#),
    );
    d.set(
        "word/commentsIdsGloss.xml",
        format!(
            r#"<?xml version="1.0"?><w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="BBBB0002" w16cid:durableId="2"/><w16cid:commentId w16cid:paraId="ZZZZ9999" w16cid:durableId="3"/></w16cid:commentsIds>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let links: Vec<&Finding> = report.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").collect();
    assert_eq!(links.len(), 1, "the unmatched durableId must fire once, at its own part: {:?}", report.findings);
    assert_eq!(links[0].part.as_deref(), Some("word/commentsIdsGloss.xml"));
}

#[test]
fn custom_xml_schemas_are_checked_per_owner() {
    // J3: a glossary-only attached schema must not satisfy a main-owned reference, nor the reverse.
    // Each customXml properties part is checked against its owning scope's settings only.
    for reverse in [false, true] {
        let mut d = Doc::minimal();
        d.set(
            "[Content_Types].xml",
            content_types_xml(
                &[],
                &[
                    ("/word/glossary.xml", CT_GLOSSARY),
                    ("/word/settingsMain.xml", CT_SETTINGS),
                    ("/word/settingsGloss.xml", CT_SETTINGS),
                    ("/customXml/itemPropsMain.xml", CT_CUSTOMXML_PROPS),
                    ("/customXml/itemPropsGloss.xml", CT_CUSTOMXML_PROPS),
                ],
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settingsMain.xml"/>"#,
            r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/>"#,
        ));
        d.set(
            "word/_rels/glossary.xml.rels",
            rels_xml(concat!(
                r#"<Relationship Id="rSet" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="settingsGloss.xml"/>"#,
                r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/itemPropsGloss.xml"/>"#,
            )),
        );
        d.set("word/glossary.xml", format!(r#"<?xml version="1.0"?><w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
        d.set(
            "word/settingsMain.xml",
            format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/main"/></w:settings>"#),
        );
        d.set(
            "word/settingsGloss.xml",
            format!(r#"<?xml version="1.0"?><w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="http://example.com/gloss"/></w:settings>"#),
        );
        d.set(
            "customXml/itemPropsMain.xml",
            format!(
                r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{M}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/gloss"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        );
        d.set(
            "customXml/itemPropsGloss.xml",
            format!(
                r#"<?xml version="1.0"?><ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{G}}"><ds:schemaRefs><ds:schemaRef ds:uri="http://example.com/main"/></ds:schemaRefs></ds:datastoreItem>"#
            ),
        );
        if reverse {
            d.entries.reverse();
        }
        let report = validate(&d);
        assert_eq!(report.verdict, Verdict::Fail, "reverse {reverse}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{report:?}");
        assert_finding(&report, "CT-MISMATCH", Some("customXml/itemPropsGloss.xml"));
        for part in ["customXml/itemPropsMain.xml", "customXml/itemPropsGloss.xml"] {
            assert!(unattached_schema_notes(&report).any(|note| note.starts_with(&format!("custom XML part {part} "))), "{report:?}");
        }
    }
}

#[test]
fn non_xml_part_with_unsupported_encoding_is_incomplete() {
    // J4: a non-.xml part classified as XML by its content type has its decode error processed.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.dat", CT_NUMBERING)]));
    d.set(
        "word/numbering.dat",
        format!(
            r#"<?xml version="1.0" encoding="windows-1252"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Incomplete, "findings: {:?}", report.findings);
    assert!(
        report.coverage_notes.iter().any(|n| n.contains("word/numbering.dat") && n.contains("windows-1252")),
        "the decode note must name the part and its encoding: {:?}",
        report.coverage_notes
    );
}

#[test]
fn non_xml_malformed_part_is_xml_malformed() {
    // J4: a non-.xml part classified as XML by its content type is run through the normal scanner.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/styles.dat", CT_STYLES)]));
    d.set("word/styles.dat", format!(r#"<w:styles xmlns:w="{W_NS}"><w:style>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/styles.dat"));
}

#[test]
fn non_xml_story_part_references_are_collected() {
    // J4: a non-.xml story part is scanned, so its r:id references are collected and checked.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/comments.dat", CT_COMMENTS)]));
    d.set(
        "word/comments.dat",
        format!(
            r#"<?xml version="1.0"?><w:comments xmlns:w="{W_NS}" xmlns:r="{R_NS}"><w:comment w:id="1"><w:p><w:hyperlink r:id="rId9"/></w:p></w:comment></w:comments>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.dat"/>"#,
    );
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="1"/></w:r></w:p>"#);
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "REL-REF-MISSING", Some("word/comments.dat"));
}

#[test]
fn foreign_namespace_alternate_content_close_does_not_break_suppression() {
    // J5(a): inside a skipped mc:AlternateContent branch, a foreign-namespace element also named
    // AlternateContent must not decrement the suppression depth; the still-skipped sibling w:numId
    // 99 must produce no finding.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/styles.xml", CT_STYLES)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set(
        "word/styles.xml",
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:x="urn:example:foreign"><w:style w:type="paragraph" w:styleId="List"><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><x:AlternateContent><x:y/></x:AlternateContent><w:numPr><w:numId w:val="99"/></w:numPr></mc:Choice></mc:AlternateContent><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(concat!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(
        !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/styles.xml")),
        "a foreign-namespace same-name close must not unbalance suppression: {:?}",
        report.findings
    );
}

#[test]
fn skipped_nested_num_does_not_clear_active_outer_reference() {
    // J5(b): a skipped nested w:num must not clear the active outer w:num context, so the outer
    // w:abstractNumId stays recorded and checked.
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING)]));
    d.set(
        "word/numbering.xml",
        format!(
            r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}" xmlns:mc="{MC_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><mc:AlternateContent><mc:Choice Requires="w"><w:num w:numId="9"></w:num></mc:Choice></mc:AlternateContent><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    assert!(
        !report.findings.iter().any(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/numbering.xml")),
        "the skipped nested w:num must not erase the active outer w:abstractNumId: {:?}",
        report.findings
    );
}

/// K1: an Override-only manifest — a rels Default and the main-document Override, but no `xml`
/// Default — gives `[Content_Types].xml` no effective content type and no relationship role. The
/// manifest must still be XML-classified, so an illegal reference inside it cannot escape the
/// scanner and let the package PASS.
#[test]
fn override_only_manifest_illegal_reference_is_reported_at_the_manifest() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>&#x0;</Types>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-INVALID-CHAR", Some("[Content_Types].xml"));
}

/// K1: the same Override-only manifest, but syntactically malformed, must still be scanned for
/// well-formedness: `XML-MALFORMED` is reported for `[Content_Types].xml` (existing severity
/// policy unchanged: the manifest is reachable, so Error).
#[test]
fn override_only_manifest_malformed_is_xml_malformed() {
    let mut d = Doc::minimal();
    d.set(
        "[Content_Types].xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Override PartName="/word/document.xml" ContentType="{CT_MAIN}"/>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("[Content_Types].xml"));
}

/// J4 strengthening: a part whose ONLY XML classification is its relationship role — its content
/// type is neither an `+xml` type nor the rels type, and its name does not end in `.xml` — must
/// still have its decode error processed.
#[test]
fn relationship_only_classified_part_decode_error_is_processed() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/customXml/item1.dat", "application/octet-stream")]));
    // Invalid UTF-8 with no BOM and no XML declaration: a strict decode failure, not a lossy read.
    d.set("customXml/item1.dat", vec![0x3C, 0xFF, 0xFE, 0x3E]);
    d.set_doc_rels(
        r#"<Relationship Id="rCx" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.dat"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("customXml/item1.dat"));
}

// ---------------------------------------------------------------------------
// Vocabulary family (PR 3): style id/name collisions and reserved
// vocabulary in styles.xml, collisions in fontTable.xml and
// docProps/custom.xml. Severities and grades were set by the batch-5
// Word for the web fixtures; the reserved-name table is MS-OI29500
// section 17.7.4.9(d)'s.

/// A document whose styles part holds `inner` style definitions.
fn styles_doc(inner: &str) -> Doc {
    let mut d = Doc::minimal();
    d.add_with_override("word/styles.xml", CT_STYLES, format!(r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}">{inner}</w:styles>"#));
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    d
}

#[test]
fn style_dup_id_fires_once_case_folded() {
    // Exact second definition wins silently in Word for the web, and
    // ids differing only by case are one id there. Three definitions,
    // one finding.
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="Dup"><w:name w:val="One"/></w:style><w:style w:type="paragraph" w:styleId="DUP"><w:name w:val="Two"/></w:style><w:style w:type="paragraph" w:styleId="Dup"><w:name w:val="Three"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "STYLE-DUP-ID", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "STYLE-DUP-ID").count(), 1);
}

#[test]
fn style_dup_name_fires_after_trim_and_fold() {
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="A"><w:name w:val="My Style"/></w:style><w:style w:type="paragraph" w:styleId="B"><w:name w:val="  my style"/></w:style>"#,
    );
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-DUP-NAME", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_reserved_name_wrong_or_missing_type_fires() {
    let d = styles_doc(
        r#"<w:style w:type="character" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:styleId="QuoteStyle"><w:name w:val="Quote"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "STYLE-RESERVED-NAME").count(), 2, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "STYLE-RESERVED-NAME", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_reserved_names_with_their_types_are_clean() {
    // The normal built-in form: reserved names WITH their reserved
    // types, and the three reserved ids WITH their reserved types
    // (payload included, as in Word's own output).
    let d = styles_doc(
        r#"<w:style w:type="paragraph" w:styleId="Heading1"><w:name w:val="heading 1"/></w:style><w:style w:type="character" w:styleId="Hyperlink"><w:name w:val="Hyperlink"/></w:style><w:style w:type="numbering" w:styleId="NoList"><w:name w:val="No List"/></w:style><w:style w:type="table" w:styleId="TableNormal"><w:name w:val="Normal Table"/><w:tblPr><w:tblCellMar/></w:tblPr></w:style><w:style w:type="character" w:styleId="DefaultParagraphFont"><w:name w:val="Default Paragraph Font"/></w:style><w:style w:type="paragraph" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    for rule in ["STYLE-DUP-ID", "STYLE-DUP-NAME", "STYLE-RESERVED-NAME", "STYLE-RESERVED-ID", "STYLE-COUNT", "STYLE-ID-LENGTH"] {
        assert!(!has(&report, rule), "{rule} fired: {:?}", report.findings);
    }
}

#[test]
fn style_reserved_id_wrong_type_fires() {
    let d = styles_doc(r#"<w:style w:type="paragraph" w:styleId="TableNormal"><w:name w:val="My Table"/></w:style>"#);
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-RESERVED-ID", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_count_over_4079_fires() {
    let mut inner = String::new();
    for i in 0..4080 {
        inner.push_str(&format!(r#"<w:style w:type="paragraph" w:styleId="S{i}"><w:name w:val="Style {i}"/></w:style>"#));
    }
    let d = styles_doc(&inner);
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-COUNT", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn style_id_over_253_chars_fires() {
    let long = "a".repeat(254);
    let d = styles_doc(&format!(r#"<w:style w:type="paragraph" w:styleId="{long}"><w:name w:val="Long"/></w:style>"#));
    let report = validate(&d);
    let f = assert_finding(&report, "STYLE-ID-LENGTH", Some("word/styles.xml"));
    assert_eq!(f.severity, Severity::Warning);
}

#[test]
fn malformed_styles_part_fails_as_malformed() {
    // The part itself is XML-checked like every part; the vocabulary
    // pass's own could-not-run note adds INCOMPLETE on top, which the
    // Fail verdict outranks.
    let mut d = Doc::minimal();
    d.add_with_override("word/styles.xml", CT_STYLES, "<w:styles".to_string());
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    assert_finding(&report, "XML-MALFORMED", Some("word/styles.xml"));
}

#[test]
fn font_dup_name_case_variants_warn() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/fontTable.xml",
        CT_FONT_TABLE,
        format!(
            r#"<?xml version="1.0"?><w:fonts xmlns:w="{W_NS}"><w:font w:name="Calibri"><w:family w:val="swiss"/></w:font><w:font w:name="CALIBRI"><w:family w:val="swiss"/></w:font><w:font w:name="Cambria"><w:family w:val="roman"/></w:font></w:fonts>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "FONT-DUP-NAME", Some("word/fontTable.xml"));
    assert_eq!(f.severity, Severity::Warning);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "FONT-DUP-NAME").count(), 1);
}

#[test]
fn prop_dup_name_is_an_error() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "docProps/custom.xml",
        CT_CUSTOM_PROPS,
        r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>A</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="REVIEWER"><vt:lpwstr>B</vt:lpwstr></property></Properties>"#.to_string(),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "findings: {:?}", report.findings);
    let f = assert_finding(&report, "PROP-DUP-NAME", Some("docProps/custom.xml"));
    assert_eq!(f.severity, Severity::Error);
}

#[test]
fn vocab_suppressed_style_end_does_not_close_the_definition() {
    // A suppressed AlternateContent branch containing an element also
    // named w:style: its end tag must not close the outer definition
    // before the definition's own w:name arrives.
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(
            r#"<?xml version="1.0"?><w:styles xmlns:w="{W_NS}" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><w:style w:type="character" w:styleId="A"><mc:AlternateContent><mc:Fallback><w:style></w:style></mc:Fallback></mc:AlternateContent><w:name w:val="heading 1"/></w:style></w:styles>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "STYLE-RESERVED-NAME", Some("word/styles.xml"));
}

#[test]
fn vocab_nested_style_neither_opens_nor_steals_the_name() {
    // Malformed nesting: the inner w:style is not a direct child of
    // the root, so it opens nothing, and its w:name is not a direct
    // child of the outer style either - the outer style keeps no name
    // and no reserved-name finding may fire.
    let d = styles_doc(
        r#"<w:style w:type="character" w:styleId="Outer"><w:style w:type="paragraph" w:styleId="Inner"><w:name w:val="heading 1"/></w:style></w:style>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-NAME"), "findings: {:?}", report.findings);
}

#[test]
fn vocab_first_name_element_owns_the_slot() {
    // The first w:name has no value; a later sibling must not replace
    // it, so this character style has no primary name to reserve.
    let d = styles_doc(r#"<w:style w:type="character" w:styleId="A"><w:name/><w:name w:val="heading 1"/></w:style>"#);
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-NAME"), "findings: {:?}", report.findings);
}

#[test]
fn style_reserved_id_with_omitted_type_is_not_flagged() {
    let d = styles_doc(r#"<w:style w:styleId="TableNormal"><w:name w:val="Plain Name"/></w:style>"#);
    let report = validate(&d);
    assert!(!has(&report, "STYLE-RESERVED-ID"), "findings: {:?}", report.findings);
}

#[test]
fn font_three_way_collision_reports_once() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/fontTable.xml",
        CT_FONT_TABLE,
        format!(
            r#"<?xml version="1.0"?><w:fonts xmlns:w="{W_NS}"><w:font w:name="Calibri"/><w:font w:name="CALIBRI"/><w:font w:name="calibri"/></w:fonts>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rF" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/fontTable" Target="fontTable.xml"/>"#,
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "FONT-DUP-NAME").count(), 1, "findings: {:?}", report.findings);
}

#[test]
fn prop_three_way_collision_reports_once() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "docProps/custom.xml",
        CT_CUSTOM_PROPS,
        r#"<?xml version="1.0"?><Properties xmlns="http://schemas.openxmlformats.org/officeDocument/2006/custom-properties" xmlns:vt="http://schemas.openxmlformats.org/officeDocument/2006/docPropsVTypes"><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="2" name="Reviewer"><vt:lpwstr>A</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="3" name="REVIEWER"><vt:lpwstr>B</vt:lpwstr></property><property fmtid="{D5CDD505-2E9C-101B-9397-08002B2CF9AE}" pid="4" name="reviewer"><vt:lpwstr>C</vt:lpwstr></property></Properties>"#.to_string(),
    );
    let report = validate(&d);
    assert_eq!(report.findings.iter().filter(|x| x.rule == "PROP-DUP-NAME").count(), 1, "findings: {:?}", report.findings);
}

// ---------------------------------------------------------------------------
// #5982: the customXml row of CT-MISMATCH is consumption-sensitive. A
// customXml-typed relationship consumed by a w:contentPart is governed
// by CONTENTPART-TYPE (text/xml), not by the application/xml pairing.

#[test]
fn ct_mismatch_customxml_consumed_by_contentpart_is_scoped_out() {
    // The ECMA-376 section 17.3.3.2 shape: a contentPart reaching a
    // text/xml part through a customXml relationship. Batch b6: Word
    // for the web opens this cleanly.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
        "word/customXml/item1.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "findings: {:?}", report.findings);
    assert!(!has(&report, "CONTENTPART-TYPE"), "findings: {:?}", report.findings);
}

#[test]
fn ct_mismatch_contentpart_image_target_reports_contentpart_only() {
    // The same relationship reaching an image part: CONTENTPART-TYPE
    // fires (the batch-b6 banner case); CT-MISMATCH stays out of it.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data/blob.bin"/>"#,
        "word/data/blob.bin",
        "image/png",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
    assert!(!has(&report, "CT-MISMATCH"), "findings: {:?}", report.findings);
}

#[test]
fn ct_mismatch_customxml_not_consumed_still_fires() {
    // No contentPart anywhere: a customXml relationship reaching a
    // text/xml part keeps the application/xml expectation.
    let mut d = Doc::minimal();
    d.add_with_override("word/customXml/item1.xml", "text/xml", b"<root/>".to_vec());
    d.set_doc_rels(
        r#"<Relationship Id="rIdX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/>"#,
    );
    let report = validate(&d);
    assert_finding(&report, "CT-MISMATCH", Some("word/customXml/item1.xml"));
}

#[test]
fn ct_mismatch_duplicate_id_exemption_follows_the_resolved_relationship() {
    // The id is duplicated: the first relationship (the one
    // CONTENTPART-TYPE resolves for the contentPart) reaches a
    // text/xml part and is exempt; the duplicate reaches an image
    // part and is NOT the consumed relationship, so the pairing
    // applies to it. REL-DUP-ID fires on the duplication itself.
    let mut d = Doc::minimal();
    d.set_document(&one_content_part("rIdCP"));
    d.set(
        "word/_rels/document.xml.rels",
        rels_xml(
            r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customXml/item1.xml"/><Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="media/pic.png"/>"#,
        ),
    );
    d.add_with_override("word/customXml/item1.xml", "text/xml", b"<root/>".to_vec());
    d.add_with_override("word/media/pic.png", "image/png", b"PNG".to_vec());
    let report = validate(&d);
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert_finding(&report, "CT-MISMATCH", Some("word/media/pic.png"));
    assert!(!has(&report, "CONTENTPART-TYPE"), "findings: {:?}", report.findings);
}

/// Skipped text/xml references exempt the customXml pairing; application/xml needs no exemption.
#[test]
fn ct_mismatch_skipped_contentpart_is_exemption_only() {
    for element in [r#"<w:contentPart r:id="rIdCP"/>"#, r#"<w:contentPart r:id="rIdCP"></w:contentPart>"#] {
        for ct in ["text/xml", "application/xml"] {
            let markup =
                format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">{element}</mc:Choice><mc:Fallback/></mc:AlternateContent></w:p>"#);
            let d = content_part_doc(
                &markup,
                r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
                "word/data.xml",
                ct,
            );
            let report = validate(&d);
            assert!(!has(&report, "CT-MISMATCH"), "{ct}, {element}: {:?}", report.findings);
            assert!(!has(&report, "CONTENTPART-TYPE"), "{ct}, {element}: {:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Pass, "{ct}, {element}: {:?}", report.findings);
            assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
        }
    }
}

/// Skipped references to other declared types retain CT-MISMATCH without gaining CONTENTPART-TYPE.
#[test]
fn ct_mismatch_skipped_contentpart_wrong_type_is_not_exempt() {
    for element in [r#"<w:contentPart r:id="rIdCP"/>"#, r#"<w:contentPart r:id="rIdCP"></w:contentPart>"#] {
        for ct in ["application/octet-stream", "application/inkml+xml", "image/png"] {
            let markup =
                format!(r#"<w:p><mc:AlternateContent><mc:Choice Requires="w">{element}</mc:Choice><mc:Fallback/></mc:AlternateContent></w:p>"#);
            let d = content_part_doc(
                &markup,
                r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
                "word/data.xml",
                ct,
            );
            let report = validate(&d);
            assert_finding(&report, "CT-MISMATCH", Some("word/data.xml"));
            assert!(!has(&report, "CONTENTPART-TYPE"), "{ct}, {element}: {:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Fail, "{ct}, {element}: {:?}", report.findings);
            assert!(report.coverage_notes.iter().any(|n| n.contains("AlternateContent")), "{:?}", report.coverage_notes);
        }
    }
}

/// Active and skipped references in the same owner must both survive the pairing exemption index.
#[test]
fn ct_mismatch_active_and_skipped_contentparts_are_both_exempt() {
    let markup = format!(
        r#"{}<w:p><mc:AlternateContent><mc:Fallback><w:contentPart r:id="rIdSkipped"/></mc:Fallback></mc:AlternateContent></w:p>"#,
        one_content_part("rIdCP")
    );
    let d = content_part_doc(
        &markup,
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/><Relationship Id="rIdSkipped" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
        "word/data.xml",
        "text/xml",
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
    assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
}

/// Native Word 2010 contentParts only exempt their InkML pairing, including inside skipped branches.
#[test]
fn ct_mismatch_native_ink_contentpart_is_exemption_only() {
    for element in [
        format!(r#"<w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdInk"/>"#),
        format!(r#"<w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdInk"></w14:contentPart>"#),
    ] {
        for skipped in [false, true] {
            let drawing = format!(
                r#"<w:drawing><wp:inline><wp:extent cx="12700" cy="12700"/><wp:docPr id="1" name="Ink"/><a:graphic xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingInk">{element}</a:graphicData></a:graphic></wp:inline></w:drawing>"#
            );
            let content = if skipped {
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w">{drawing}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#)
            } else {
                drawing
            };
            let mut d = content_part_doc(
                &format!("<w:p><w:r>{content}</w:r></w:p>"),
                r#"<Relationship Id="rIdInk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="ink.xml"/>"#,
                "word/ink.xml",
                "application/inkml+xml",
            );
            d.set("word/ink.xml", r#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#);
            let report = validate(&d);
            assert!(!has(&report, "CT-MISMATCH"), "skipped={skipped}, {element}: {:?}", report.findings);
            assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
            assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        }
    }
}

/// Neither an unused InkML part, an unrelated namespace, nor a non-InkML target gains the native exemption.
#[test]
fn ct_mismatch_native_ink_exemption_stays_scoped() {
    let native = format!(r#"<w:p><w:r><w14:contentPart xmlns:w14="{W14_NS}" r:id="rIdCP"/></w:r></w:p>"#);
    let foreign = r#"<w:p><w:r><other:contentPart xmlns:other="urn:example:other" r:id="rIdCP"/></w:r></w:p>"#;
    for (markup, ct) in [("<w:p/>", "application/inkml+xml"), (foreign, "application/inkml+xml"), (native.as_str(), "text/xml")] {
        let d = content_part_doc(
            markup,
            r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
            "word/data.xml",
            ct,
        );
        let report = validate(&d);
        assert_finding(&report, "CT-MISMATCH", Some("word/data.xml"));
        assert!(!has(&report, "CONTENTPART-TYPE"), "{:?}", report.findings);
    }
    // The brief's literal w:contentPart remains governed by its existing text/xml rule.
    let d = content_part_doc(
        &one_content_part("rIdCP"),
        r#"<Relationship Id="rIdCP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="data.xml"/>"#,
        "word/data.xml",
        "application/inkml+xml",
    );
    let report = validate(&d);
    assert_finding(&report, "CONTENTPART-TYPE", Some("word/document.xml"));
    assert!(!has(&report, "CT-MISMATCH"), "{:?}", report.findings);
}

/// Finding 1: an unrecorded relationship is unknown, not missing.
#[test]
fn fredapps_1_truncated_relationships() {
    let mut d = Doc::minimal();
    let rels: String = (0..20_001).map(|i| format!(r#"<Relationship Id="r{i}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>"#)).collect();
    d.set_doc_rels(&rels);
    d.set_document(r#"<w:p><w:hyperlink r:id="r20000"><w:r><w:t>Link</w:t></w:r></w:hyperlink></w:p>"#);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "REL-REF-MISSING"), "{report:?}");
}

/// Finding 1: an omitted Override may supersede a recorded Default.
#[test]
fn fredapps_1_truncated_content_types() {
    let mut d = Doc::minimal();
    let defaults: Vec<_> = (0..20_000).map(|i| (format!("ext{i}"), "application/xml")).collect();
    let defaults: Vec<_> = defaults.iter().map(|(ext, ct)| (ext.as_str(), *ct)).collect();
    d.set("[Content_Types].xml", content_types_xml(&defaults, &[]));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "CT-MAIN-TYPE"), "{report:?}");
}

/// Finding 2: complete official URIs establish entry points; Strict remains an unsupported profile.
#[test]
fn fredapps_2_office_document_uri() {
    for (kind, valid) in [
        ("urn:custom/officeDocument", false),
        ("http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument", true),
        ("http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument", true),
    ] {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", rels_xml(&format!(r#"<Relationship Id="r1" Type="{kind}" Target="word/document.xml"/>"#)));
        let report = validate_bytes(&d.build());
        assert_eq!(has(&report, "PKG-NO-MAIN"), !valid, "{kind}: {report:?}");
        if valid {
            let expected =
                if kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" { Verdict::Incomplete } else { Verdict::Pass };
            assert_eq!(report.verdict, expected, "{report:?}");
        }
    }
}

/// Finding 3: declarations must have the OPC namespace and direct OPC container.
#[test]
fn fredapps_3_relationship_namespaces_and_container() {
    let ns = "http://schemas.openxmlformats.org/package/2006/relationships";
    let rel = r#"<Relationship Id="r1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
    for xml in [
        format!(r#"<Relationships xmlns="urn:not-opc">{rel}</Relationships>"#),
        format!(r#"<Relationships xmlns="{ns}">{}</Relationships>"#, rel.replace("<Relationship ", r#"<Relationship xmlns="urn:not-opc" "#)),
        format!(r#"<Other xmlns="{ns}">{rel}</Other>"#),
        format!(r#"<Relationships xmlns="{ns}"><Other>{rel}</Other></Relationships>"#),
    ] {
        let mut d = Doc::minimal();
        d.set("_rels/.rels", xml.clone());
        let report = validate_bytes(&d.build());
        assert!(has(&report, "PKG-NO-MAIN"), "{xml}: {report:?}");
    }
}

/// Finding 3: a foreign content-types root must not declare the main part's type.
#[test]
fn fredapps_3_content_type_namespaces_and_container() {
    let mut d = Doc::minimal();
    let original = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    for xml in [
        original.replace("http://schemas.openxmlformats.org/package/2006/content-types", "urn:not-opc"),
        original.replace("<Override ", r#"<Override xmlns="urn:not-opc" "#),
        original.replace("<Override ", "<Other><Override ").replace("</Types>", "</Other></Types>"),
    ] {
        d.set("[Content_Types].xml", xml.clone());
        let report = validate_bytes(&d.build());
        assert!(has(&report, "CT-MAIN-TYPE"), "{xml}: {report:?}");
    }
}

/// A correctly typed and related decimal-ID definition with a matching reference.
fn fredapps_id_doc(kind: &str, ct: &str, def: &str, reference: &str, duplicate: Option<&str>) -> Doc {
    let mut d = Doc::minimal();
    let definitions = format!(
        r#"<w:{kind} w:id="{def}"><w:p/></w:{kind}>{}"#,
        duplicate.map(|id| format!(r#"<w:{kind} w:id="{id}"><w:p/></w:{kind}>"#)).unwrap_or_default()
    );
    d.add_with_override(&format!("word/{kind}s.xml"), ct, format!(r#"<w:{kind}s xmlns:w="{W_NS}">{definitions}</w:{kind}s>"#));
    d.set_doc_rels(&format!(
        r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}s" Target="{kind}s.xml"/>"#
    ));
    d.set_document(&format!(r#"<w:p><w:r><w:{kind}Reference w:id="{reference}"/></w:r></w:p>"#));
    d
}

/// Finding 4: decimal joins accept signed and leading-zero forms without integer overflow.
#[test]
fn fredapps_4_decimal_joins() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES), ("comment", CT_COMMENTS)] {
        for (def, reference) in
            [("1", "01"), ("+0001", "1"), ("-01", "-1"), ("-0", "+000"), ("999999999999999999999999999999", "+0999999999999999999999999999999")]
        {
            let report = validate_bytes(&fredapps_id_doc(kind, ct, def, reference, None).build());
            assert_eq!(report.verdict, Verdict::Pass, "{kind} {def}/{reference}: {report:?}");
            assert!(!report.coverage_notes.iter().any(|n| n.contains("never referenced")), "{report:?}");
        }
    }
}

/// Finding 4: equivalent decimal spellings also collide within a definition part.
#[test]
fn fredapps_4_decimal_duplicates() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "NOTE-DUP"), ("endnote", CT_ENDNOTES, "NOTE-DUP"), ("comment", CT_COMMENTS, "ID-COMMENT-DUP")]
    {
        let report = validate_bytes(&fredapps_id_doc(kind, ct, "1", "1", Some("+01")).build());
        assert!(has(&report, rule), "{kind}: {report:?}");
    }
}

/// Main and glossary each reach their own definition part and reference their own ID.
fn fredapps_owner_doc(kind: &str, ct: &str, main_id: &str, gloss_id: &str) -> Doc {
    let mut d = fredapps_id_doc(kind, ct, main_id, "1", None);
    let main_rels = String::from_utf8(d.get("word/_rels/document.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/document.xml.rels", main_rels.replace("</Relationships>", r#"<Relationship Id="rG" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/glossaryDocument" Target="glossary.xml"/></Relationships>"#));
    d.add_with_override("word/glossary.xml", CT_GLOSSARY, format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts><w:docPart><w:docPartBody><w:p><w:r><w:{kind}Reference w:id="1"/></w:r></w:p></w:docPartBody></w:docPart></w:docParts></w:glossaryDocument>"#));
    d.add_with_override(
        &format!("word/gloss-{kind}s.xml"),
        ct,
        format!(r#"<w:{kind}s xmlns:w="{W_NS}"><w:{kind} w:id="{gloss_id}"><w:p/></w:{kind}></w:{kind}s>"#),
    );
    d.set(
        "word/_rels/glossary.xml.rels",
        rels_xml(&format!(
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}s" Target="gloss-{kind}s.xml"/>"#
        )),
    );
    d
}

/// Finding 5: IDs may repeat between independently owned definition parts.
#[test]
fn fredapps_5_owner_duplicates() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES), ("comment", CT_COMMENTS)] {
        let report = validate_bytes(&fredapps_owner_doc(kind, ct, "1", "1").build());
        assert_eq!(report.verdict, Verdict::Pass, "{kind}: {report:?}");
    }
}

/// Finding 5: another owner's definition cannot satisfy a missing reference in either direction.
#[test]
fn fredapps_5_owner_missing() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        for (main_id, gloss_id, part) in [("2", "1", "word/document.xml"), ("1", "2", "word/glossary.xml")] {
            let report = validate_bytes(&fredapps_owner_doc(kind, ct, main_id, gloss_id).build());
            assert_finding(&report, rule, Some(part));
        }
    }
}

/// Finding 1: known duplicate declarations remain errors even when later ones are unexamined.
#[test]
fn fredapps_1_partial_sets_retain_proven_errors() {
    let mut d = Doc::minimal();
    let rels: String = (0usize..20_001).map(|i| format!(r#"<Relationship Id="r{}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/hyperlink" Target="https://example.org/" TargetMode="External"/>"#, i.saturating_sub(1))).collect();
    d.set_doc_rels(&rels);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "REL-DUP-ID", Some("word/_rels/document.xml.rels"));
    assert!(report.coverage_notes.iter().any(|n| n.contains("later ones were not recorded")));

    let defaults: Vec<_> = (0..20_000).map(|i| (format!("ext{i}"), "application/xml")).collect();
    let mut defaults: Vec<_> = defaults.iter().map(|(ext, ct)| (ext.as_str(), *ct)).collect();
    defaults.insert(0, ("xml", "application/xml"));
    d.set_doc_rels("");
    d.set("[Content_Types].xml", content_types_xml(&defaults, &[]));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "CT-DUP-DEFAULT", Some("[Content_Types].xml"));
    assert!(!has(&report, "CT-MAIN-TYPE"), "{report:?}");
}

/// Finding 1: a main relationship beyond the scan limit is unknown, not absent.
#[test]
fn fredapps_1_truncated_package_relationships() {
    let mut d = Doc::minimal();
    let mut rels: String =
        (0..20_000).map(|i| format!(r#"<Relationship Id="r{i}" Type="urn:custom" Target="https://example.org/" TargetMode="External"/>"#)).collect();
    rels.push_str(r#"<Relationship Id="rMain" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#);
    d.set("_rels/.rels", rels_xml(&rels));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "PKG-NO-MAIN"), "{report:?}");
}

/// Finding 3: prefix spelling and empty versus expanded declaration syntax do not affect OPC identity.
#[test]
fn fredapps_3_prefixed_opc_declarations() {
    let mut d = Doc::minimal();
    for name in ["_rels/.rels", "[Content_Types].xml"] {
        let mut xml = String::from_utf8(d.get(name).to_vec()).unwrap();
        xml = xml.replace("xmlns=", "xmlns:opc=");
        for tag in ["Relationships", "Relationship", "Types", "Override", "Default"] {
            xml = xml.replace(&format!("<{tag} "), &format!("<opc:{tag} ")).replace(&format!("</{tag}>"), &format!("</opc:{tag}>"));
        }
        // Exercise nonempty child-element syntax as well as self-closing syntax.
        xml = xml.replace("/>", "></opc:Relationship>");
        if name == "[Content_Types].xml" {
            xml = xml.replace("></opc:Relationship>", "/>");
        }
        d.set(name, xml);
    }
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
}

/// Finding 5: an unreadable glossary definition cannot suppress a proven missing main ID.
#[test]
fn fredapps_5_unreadable_definition_is_local() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        let d = fredapps_owner_doc(kind, ct, "2", "1");
        let bytes = corrupt_entry_data(&d.build(), &format!("word/gloss-{kind}s.xml"));
        let report = validate_bytes(&bytes);
        assert_finding(&report, rule, Some("word/document.xml"));
        assert!(!report.findings.iter().any(|f| f.rule == rule && f.part.as_deref() == Some("word/glossary.xml")), "{report:?}");
    }
}

/// Finding 5: an unreadable definition source leaves its owner's unresolved reference INCOMPLETE.
#[test]
fn fredapps_5_unreadable_definition_is_incomplete() {
    for (kind, ct, rule) in [("footnote", CT_FOOTNOTES, "REF-NOTE"), ("endnote", CT_ENDNOTES, "REF-NOTE"), ("comment", CT_COMMENTS, "ID-COMMENT-REF")]
    {
        let d = fredapps_owner_doc(kind, ct, "1", "2");
        let bytes = corrupt_entry_data(&d.build(), &format!("word/gloss-{kind}s.xml"));
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
        assert!(!has(&report, rule), "{report:?}");
    }
}

/// Finding 5: a glossary reference cannot mark a main-owned comment as referenced.
#[test]
fn fredapps_5_unreferenced_comments_are_scoped() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    d.set_document("<w:p/>");
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("in word/comments.xml is never referenced")), "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("in word/gloss-comments.xml is never referenced")), "{report:?}");
}

/// Round 2 item 1: malformed declarations suppress a join only with explicit INCOMPLETE coverage.
#[test]
fn round2_malformed_story_relationships() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:hyperlink r:id="missing"><w:r><w:t>x</w:t></w:r></w:hyperlink></w:p>"#);
    d.set("word/_rels/document.xml.rels", r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship"#);
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!has(&report, "REL-REF-MISSING"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml.rels") && n.contains("declarations")), "{report:?}");
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="9"/></w:r></w:p>"#);
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(r#"<w:comments xmlns:w="{W_NS}"><w:comment w:id="1"><w:p/></w:comment><w:comment w:id="1"><w:p/></w:comment></w:comments>"#),
    );
    // The malformed main relationships cannot reach the comments part, so the package root does.
    d.link_package("comments", "word/comments.xml");
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "ID-COMMENT-DUP", Some("word/comments.xml"));
    assert!(report.coverage_notes.iter().any(|n| n.contains("document.xml.rels") && n.contains("declarations")), "{report:?}");
}

/// A glossary header remains identifiable when its ownership relationship cannot be examined.
fn round2_unknown_owner_doc(capped: bool) -> Doc {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "2", "1");
    d.set_document(r#"<w:p><w:r><w:commentReference w:id="2"/></w:r></w:p>"#);
    d.add_with_override(
        "word/gloss-header.xml",
        CT_HEADER,
        format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:commentReference w:id="1"/></w:r></w:p></w:hdr>"#),
    );
    if capped {
        let mut rels: String = (0..20_000)
            .map(|i| format!(r#"<Relationship Id="pad{i}" Type="urn:custom" Target="https://example.org/" TargetMode="External"/>"#))
            .collect();
        rels.push_str(r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="gloss-header.xml"/><Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="gloss-comments.xml"/>"#);
        d.set("word/_rels/glossary.xml.rels", rels_xml(&rels));
    }
    d
}

/// Round 2 item 2: unknown ownership cannot prove missing IDs, while main remains checkable.
fn round2_check_unknown_owner(capped: bool) {
    for missing_main in [false, true] {
        let mut d = round2_unknown_owner_doc(capped);
        if missing_main {
            d.set_document(r#"<w:p><w:r><w:commentReference w:id="9"/></w:r></w:p>"#);
        }
        let zip = d.build();
        let bytes = if capped { zip } else { corrupt_entry_data(&zip, "word/_rels/glossary.xml.rels") };
        let report = validate_bytes(&bytes);
        assert!(!report.findings.iter().any(|f| f.rule == "ID-COMMENT-REF" && f.part.as_deref() == Some("word/gloss-header.xml")), "{report:?}");
        assert_eq!(report.verdict, if missing_main { Verdict::Fail } else { Verdict::Incomplete }, "{report:?}");
        if missing_main {
            assert_finding(&report, "ID-COMMENT-REF", Some("word/document.xml"));
        }
    }
}

/// Round 2 item 2: unreadable glossary relationships leave header ownership unknown.
#[test]
fn round2_unreadable_ownership_discovery() {
    round2_check_unknown_owner(false);
}

/// Round 2 item 2: a valid ownership declaration beyond the cutoff is unknown too.
#[test]
fn round2_capped_ownership_discovery() {
    round2_check_unknown_owner(true);
}

/// Build fully related main/glossary special-note definitions and settings listings.
fn round2_note_pr_doc(kind: &str, ct: &str, reverse: bool, dangling: bool) -> Doc {
    let mut d = fredapps_owner_doc(kind, ct, "-1", "-1");
    d.set_document("<w:p/>");
    d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    for gloss in [false, true] {
        let prefix = if gloss { "gloss-" } else { "" };
        let defined = !dangling || gloss != reverse;
        let note = if defined { format!(r#"<w:{kind} w:id="-1" w:type="separator"><w:p/></w:{kind}>"#) } else { String::new() };
        d.set(&format!("word/{prefix}{kind}s.xml"), format!(r#"<w:{kind}s xmlns:w="{W_NS}">{note}</w:{kind}s>"#));
        let listed = dangling || gloss != reverse;
        let listing = if listed { format!(r#"<w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr>"#) } else { String::new() };
        d.add_with_override(&format!("word/{prefix}settings.xml"), CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{listing}</w:settings>"#));
        let rp = if gloss { "word/_rels/glossary.xml.rels" } else { "word/_rels/document.xml.rels" };
        let rels = String::from_utf8(d.get(rp).to_vec()).unwrap();
        d.set(rp, rels.replace("</Relationships>", &format!(r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/settings" Target="{prefix}settings.xml"/></Relationships>"#)));
    }
    d
}

/// A listing or definition in the other owner cannot discharge either special-note join direction.
fn round2_check_note_pr(kind: &str, ct: &str, dangling: bool) {
    for reverse in [false, true] {
        let d = round2_note_pr_doc(kind, ct, reverse, dangling);
        let report = validate_bytes(&d.build());
        let rule = if dangling { "NOTE-PR-DANGLING" } else { "NOTE-PR-LISTING" };
        assert_eq!(report.findings.iter().filter(|f| f.rule == rule).count(), 1, "{kind}, reverse {reverse}: {report:?}");
        if !dangling {
            let part = if reverse { format!("word/gloss-{kind}s.xml") } else { format!("word/{kind}s.xml") };
            assert_finding(&report, rule, Some(&part));
            assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
        }
    }
}

/// Round 2 item 3: footnote separator listings are owner local.
#[test]
fn round2_footnote_listing_ownership() {
    round2_check_note_pr("footnote", CT_FOOTNOTES, false);
}

/// Round 2 item 3: endnote separator listings are owner local.
#[test]
fn round2_endnote_listing_ownership() {
    round2_check_note_pr("endnote", CT_ENDNOTES, false);
}

/// Round 2 item 3: a glossary footnote cannot satisfy a main settings listing, or vice versa.
#[test]
fn round2_footnote_dangling_ownership() {
    round2_check_note_pr("footnote", CT_FOOTNOTES, true);
}

/// Round 2 item 3: a glossary endnote cannot satisfy a main settings listing, or vice versa.
#[test]
fn round2_endnote_dangling_ownership() {
    round2_check_note_pr("endnote", CT_ENDNOTES, true);
}

/// Round 2 item 4: rejected custom officeDocument URIs must not produce a false absent-target explanation.
#[test]
fn round2_custom_main_diagnostic() {
    let mut d = Doc::minimal();
    d.set("_rels/.rels", rels_xml(r#"<Relationship Id="rMain" Type="urn:custom/officeDocument" Target="word/document.xml"/>"#));
    let report = validate_bytes(&d.build());
    let finding = assert_finding(&report, "PKG-NO-MAIN", None);
    assert!(finding.message.contains("no officeDocument relationship"), "{report:?}");
}

/// Round 2 item 5: unreadable story references cannot establish that a comment is never referenced.
#[test]
fn round2_unreadable_comment_references() {
    let d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    let bytes = corrupt_entry_data(&d.build(), "word/document.xml");
    let report = validate_bytes(&bytes);
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("in word/comments.xml is never referenced")), "{report:?}");
}

/// Round 2 item 2 control: once the glossary relationships are readable, its header joins normally.
#[test]
fn round2_established_header_ownership() {
    let mut d = round2_unknown_owner_doc(false);
    let rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/glossary.xml.rels", rels.replace("</Relationships>", r#"<Relationship Id="rH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="gloss-header.xml"/></Relationships>"#));
    assert_eq!(validate_bytes(&d.build()).verdict, Verdict::Pass);
    d.set("word/gloss-header.xml", format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:commentReference w:id="2"/></w:r></w:p></w:hdr>"#));
    let report = validate_bytes(&d.build());
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_finding(&report, "ID-COMMENT-REF", Some("word/gloss-header.xml"));
}

/// Round 2 item 3 control: complete corresponding listings satisfy both owners in both families.
#[test]
fn round2_owner_note_listings_satisfied() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let mut d = round2_note_pr_doc(kind, ct, false, false);
        d.set("word/settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr></w:settings>"#));
        let report = validate_bytes(&d.build());
        assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
        assert!(!has(&report, "NOTE-PR-LISTING") && !has(&report, "NOTE-PR-DANGLING"), "{report:?}");
    }
}

/// Round 2 item 3: an unreadable listing source suppresses its join, retaining the other owner's error.
#[test]
fn round2_unreadable_note_listing_is_local() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let d = round2_note_pr_doc(kind, ct, false, false);
        let incomplete = validate_bytes(&corrupt_entry_data(&d.build(), "word/settings.xml"));
        assert_eq!(incomplete.verdict, Verdict::Incomplete, "{incomplete:?}");
        assert!(!has(&incomplete, "NOTE-PR-LISTING"), "{incomplete:?}");
        let retained = validate_bytes(&corrupt_entry_data(&d.build(), "word/gloss-settings.xml"));
        assert_eq!(retained.verdict, Verdict::Fail, "{retained:?}");
        assert_finding(&retained, "NOTE-PR-LISTING", Some(&format!("word/{kind}s.xml")));
        assert!(retained.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr")), "{retained:?}");
    }
}

/// Round 2 item 1: malformed manifest declarations also carry explicit incomplete coverage.
#[test]
fn round2_malformed_content_types() {
    let mut d = Doc::minimal();
    let ct = String::from_utf8(d.get("[Content_Types].xml").to_vec()).unwrap();
    d.set("[Content_Types].xml", ct.replace("</Types>", "<Override"));
    let report = validate_bytes(&d.build());
    assert!(report.coverage_notes.iter().any(|n| n.contains("[Content_Types].xml declarations were not fully examined")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "manifest malformation remains an independent Error: {report:?}");
    assert_finding(&report, "XML-MALFORMED", Some("[Content_Types].xml"));
}

/// Add an ownership edge without disturbing an owner's existing supporting relationships.
fn round3_add_rel(d: &mut Doc, owner: &str, id: &str, kind: &str, target: &str) {
    let part = format!("word/_rels/{owner}.xml.rels");
    let rels = String::from_utf8(d.get(&part).to_vec()).unwrap();
    d.set(&part, rels.replace("</Relationships>", &format!(r#"<Relationship Id="{id}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/{kind}" Target="{target}"/></Relationships>"#)));
}

/// Adding reachability cannot erase a shared header's established error.
fn round3_shared_story(kind: &str, ct: &str, rule: &str) {
    for reverse in [false, true] {
        let mut d = fredapps_owner_doc(kind, ct, if reverse { "2" } else { "1" }, if reverse { "1" } else { "2" });
        d.set_document("<w:p/>");
        d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
        d.add_with_override(
            "word/shared-header.xml",
            CT_HEADER,
            format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:{kind}Reference w:id="1"/></w:r></w:p></w:hdr>"#),
        );
        let bad_owner = if reverse { "document" } else { "glossary" };
        let good_owner = if reverse { "glossary" } else { "document" };
        round3_add_rel(&mut d, bad_owner, "rH", "header", "shared-header.xml");
        let control = validate_bytes(&d.build());
        assert_eq!(control.verdict, Verdict::Fail, "{control:?}");
        assert_finding(&control, rule, Some("word/shared-header.xml"));
        round3_add_rel(&mut d, good_owner, "rH", "header", "shared-header.xml");
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Fail, "{kind}, reverse {reverse}: {shared:?}");
        assert_finding(&shared, rule, Some("word/shared-header.xml"));
        // A reference satisfied in every established context is still clean.
        d.set(
            &format!("word/{}{kind}s.xml", if reverse { "" } else { "gloss-" }),
            format!(r#"<w:{kind}s xmlns:w="{W_NS}"><w:{kind} w:id="1"><w:p/></w:{kind}></w:{kind}s>"#),
        );
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, rule), "{satisfied:?}");
    }
}

/// Round 3 item 1: comments in a shared story are checked under both owners.
#[test]
fn round3_shared_comment_owners() {
    round3_shared_story("comment", CT_COMMENTS, "ID-COMMENT-REF");
}

/// The same shared-owner invariant applies to footnote references.
#[test]
fn round3_shared_footnote_owners() {
    round3_shared_story("footnote", CT_FOOTNOTES, "REF-NOTE");
}

/// The same shared-owner invariant applies to endnote references.
#[test]
fn round3_shared_endnote_owners() {
    round3_shared_story("endnote", CT_ENDNOTES, "REF-NOTE");
}

/// Unknown glossary settings cannot veto a proven main join in either direction.
fn round3_unknown_settings(kind: &str, ct: &str) {
    for dangling in [false, true] {
        let mut d = round2_note_pr_doc(kind, ct, false, dangling);
        let rule = if dangling { "NOTE-PR-DANGLING" } else { "NOTE-PR-LISTING" };
        let complete = validate_bytes(&d.build());
        assert!(has(&complete, rule), "{complete:?}");
        let rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
        let before_settings = rels.split("<Relationship Id=\"rS\"").next().unwrap();
        d.set("word/_rels/glossary.xml.rels", format!("{before_settings}<Relationship"));
        let partial = validate_bytes(&d.build());
        assert!(has(&partial, rule), "{kind}, dangling {dangling}: {partial:?}");
        if !dangling {
            assert_eq!(partial.verdict, Verdict::Fail, "{partial:?}");
            assert_finding(&partial, rule, Some(&format!("word/{kind}s.xml")));
        }
        assert!(partial.coverage_notes.iter().any(|n| n.contains("footnotePr/endnotePr") && n.contains("glossary")), "{partial:?}");
    }
}

/// Round 3 item 2: footnote joins retain known main errors under partial glossary discovery.
#[test]
fn round3_unknown_footnote_settings() {
    round3_unknown_settings("footnote", CT_FOOTNOTES);
}

/// Round 3 item 2: endnote joins retain known main errors under partial glossary discovery.
#[test]
fn round3_unknown_endnote_settings() {
    round3_unknown_settings("endnote", CT_ENDNOTES);
}

/// Round 3 item 3: unknown comments ownership cannot manufacture a missing-paragraph warning.
#[test]
fn round3_unknown_comments_threading() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/comments.xml",
        CT_COMMENTS,
        format!(r#"<w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="00000001"/></w:comment></w:comments>"#),
    );
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
    );
    let ext = r#"<Relationship Id="rE" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/commentsExtended" Target="commentsExtended.xml"/>"#;
    let comments =
        r#"<Relationship Id="rC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments" Target="comments.xml"/>"#;
    d.set_doc_rels(&format!("{ext}{comments}"));
    let complete = validate_bytes(&d.build());
    assert_eq!(complete.verdict, Verdict::Pass, "{complete:?}");
    assert!(!has(&complete, "COMMENTEX-LINK"), "{complete:?}");
    let partial_rels = String::from_utf8(rels_xml(ext)).unwrap().replace("</Relationships>", "<Relationship");
    d.set("word/_rels/document.xml.rels", partial_rels);
    let partial = validate_bytes(&d.build());
    assert_eq!(partial.verdict, Verdict::Incomplete, "{partial:?}");
    assert!(!has(&partial, "COMMENTEX-LINK"), "{partial:?}");
    assert!(partial.coverage_notes.iter().any(|n| n.contains("comment-threading") && n.contains("could not be")), "{partial:?}");
    // Parent links depend only on the established extension set and must still be checked.
    d.set(
        "word/commentsExtended.xml",
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001" w15:paraIdParent="00000002"/></w15:commentsEx>"#),
    );
    let parent = validate_bytes(&d.build());
    assert!(parent.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("paraIdParent")), "{parent:?}");
    assert!(!parent.findings.iter().any(|f| f.rule == "COMMENTEX-LINK" && f.message.contains("no paragraph")), "{parent:?}");
}

/// Exercise style/numbering consumers with an undiscovered header and an established main source.
fn round3_unknown_vocabulary(kind: &str, ct: &str, rule: &str, defs: &str, good: &str, bad: &str) {
    for missing_main in [false, true] {
        let mut d = round2_unknown_owner_doc(false);
        d.set_document(if missing_main { bad } else { good });
        d.set("word/gloss-header.xml", format!(r#"<w:hdr xmlns:w="{W_NS}">{bad}</w:hdr>"#));
        d.add_with_override(&format!("word/{kind}.xml"), ct, defs.to_string());
        round3_add_rel(&mut d, "document", "rV", kind, &format!("{kind}.xml"));
        let report = validate_bytes(&corrupt_entry_data(&d.build(), "word/_rels/glossary.xml.rels"));
        assert!(!report.findings.iter().any(|f| f.rule == rule && f.part.as_deref() == Some("word/gloss-header.xml")), "{report:?}");
        assert_eq!(report.findings.iter().filter(|f| f.rule == rule).count(), usize::from(missing_main), "{report:?}");
        if missing_main {
            assert_finding(&report, rule, Some("word/document.xml"));
        }
        assert_eq!(report.verdict, Verdict::Incomplete, "these rules are warnings: {report:?}");
    }
}

/// Round 3 lateral coverage: unknown style-reference ownership skips only the unknown reference.
#[test]
fn round3_unknown_style_ownership() {
    round3_unknown_vocabulary(
        "styles",
        CT_STYLES,
        "REF-STYLE",
        &format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Known"/></w:styles>"#),
        r#"<w:p><w:pPr><w:pStyle w:val="Known"/></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#,
    );
}

/// Round 3 lateral coverage: unknown numbering ownership retains the known owner's finding.
#[test]
fn round3_unknown_numbering_ownership() {
    round3_unknown_vocabulary(
        "numbering",
        CT_NUMBERING,
        "NUM-DANGLING",
        &format!(
            r#"<w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#,
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="9"/></w:numPr></w:pPr></w:p>"#,
    );
}

/// Shared special-note definitions must join against both owners' settings, for both families.
#[test]
fn round4_shared_special_note_joins() {
    for (kind, ct) in [("footnote", CT_FOOTNOTES), ("endnote", CT_ENDNOTES)] {
        let mut d = round2_note_pr_doc(kind, ct, true, false);
        d.set(&format!("word/gloss-{kind}s.xml"), format!(r#"<w:{kind}s xmlns:w="{W_NS}"/>"#));
        let single = validate_bytes(&d.build());
        assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
        assert!(!has(&single, "NOTE-PR-LISTING"), "{single:?}");
        let rels = d.entries.iter().find(|(n, _)| n == "word/_rels/glossary.xml.rels").unwrap().1.clone();
        let rels = String::from_utf8(rels).unwrap().replace(&format!("gloss-{kind}s.xml"), "shared-placeholder.xml");
        // Replace the existing role target, keeping the shared part its only selected source.
        let rels = rels.replace("shared-placeholder.xml", &format!("{kind}s.xml"));
        d.set("word/_rels/glossary.xml.rels", rels);
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Fail, "{kind}: {shared:?}");
        assert_eq!(shared.findings.iter().filter(|f| f.rule == "NOTE-PR-LISTING").count(), 1, "{shared:?}");
        assert_finding(&shared, "NOTE-PR-LISTING", Some(&format!("word/{kind}s.xml")));
        d.set("word/gloss-settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:{kind}Pr><w:{kind} w:id="-1"/></w:{kind}Pr></w:settings>"#));
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, "NOTE-PR-LISTING") && !has(&satisfied, "NOTE-PR-DANGLING"), "{satisfied:?}");
    }
}

/// A shared comments story referenced only in glossary must not be called unreferenced in main.
#[test]
fn round4_shared_unreferenced_comments() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    d.set_document("<w:p/>");
    let single = validate_bytes(&d.build());
    assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
    assert!(single.coverage_notes.iter().any(|n| n.contains("id 1 in word/comments.xml is never referenced")), "{single:?}");
    // Sharing selects the same source for both owners; a second distinct target is ambiguous.
    let glossary_rels = String::from_utf8(d.get("word/_rels/glossary.xml.rels").to_vec()).unwrap();
    d.set("word/_rels/glossary.xml.rels", glossary_rels.replace("gloss-comments.xml", "comments.xml"));
    d.remove("word/gloss-comments.xml");
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert!(!shared.coverage_notes.iter().any(|n| n.contains("never referenced")), "{shared:?}");
    // Without that second context's reference, the shared definition really is unreferenced.
    d.set("word/glossary.xml", format!(r#"<w:glossaryDocument xmlns:w="{W_NS}"><w:docParts/></w:glossaryDocument>"#));
    let absent = validate_bytes(&d.build());
    assert!(absent.coverage_notes.iter().any(|n| n.contains("id 1 in word/comments.xml is never referenced")), "{absent:?}");
}

/// Reach one header first through the satisfied owner, then through the owner missing its vocabulary.
fn round4_shared_vocabulary(kind: &str, ct: &str, rule: &str, defs: &str, reference: &str) {
    for reverse in [false, true] {
        let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
        let good_owner = if reverse { "glossary" } else { "document" };
        let bad_owner = if reverse { "document" } else { "glossary" };
        for (owner, prefix) in [(good_owner, "good-"), (bad_owner, "bad-")] {
            let empty = if kind == "styles" { format!(r#"<w:styles xmlns:w="{W_NS}"/>"#) } else { format!(r#"<w:numbering xmlns:w="{W_NS}"/>"#) };
            d.add_with_override(&format!("word/{prefix}{kind}.xml"), ct, if owner == good_owner { defs.to_string() } else { empty });
            round3_add_rel(&mut d, owner, "rV", kind, &format!("{prefix}{kind}.xml"));
        }
        d.add_with_override("word/shared-header.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}">{reference}</w:hdr>"#));
        round3_add_rel(&mut d, good_owner, "rH", "header", "shared-header.xml");
        let single = validate_bytes(&d.build());
        assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
        assert!(!has(&single, rule), "{single:?}");
        round3_add_rel(&mut d, bad_owner, "rH", "header", "shared-header.xml");
        let shared = validate_bytes(&d.build());
        assert_eq!(shared.verdict, Verdict::Pass, "the vocabulary rule is a warning: {shared:?}");
        assert_eq!(shared.findings.iter().filter(|f| f.rule == rule).count(), 1, "{kind}, reverse {reverse}: {shared:?}");
        assert_finding(&shared, rule, Some("word/shared-header.xml"));
        d.set(&format!("word/bad-{kind}.xml"), defs.to_string());
        let satisfied = validate_bytes(&d.build());
        assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
        assert!(!has(&satisfied, rule), "{satisfied:?}");
    }
}

/// A shared header's style is valid in main and absent in glossary, then the owner roles reverse.
#[test]
fn round4_shared_style_references() {
    round4_shared_vocabulary(
        "styles",
        CT_STYLES,
        "REF-STYLE",
        &format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Known"/></w:styles>"#),
        r#"<w:p><w:pPr><w:pStyle w:val="Known"/></w:pPr></w:p>"#,
    );
}

/// A shared header's numId must be defined in both contexts, in both owner directions.
#[test]
fn round4_shared_numbering_references() {
    round4_shared_vocabulary(
        "numbering",
        CT_NUMBERING,
        "NUM-DANGLING",
        &format!(
            r#"<w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
        ),
        r#"<w:p><w:pPr><w:numPr><w:numId w:val="1"/></w:numPr></w:pPr></w:p>"#,
    );
}

/// Reaching the comments story through glossary supplies its threading paragraph in that context.
#[test]
fn round4_shared_comment_threading() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    for (prefix, id) in [("", "00000001"), ("gloss-", "00000002")] {
        d.set(
            &format!("word/{prefix}comments.xml"),
            format!(r#"<w:comments xmlns:w="{W_NS}" xmlns:w14="{W14_NS}"><w:comment w:id="1"><w:p w14:paraId="{id}"/></w:comment></w:comments>"#),
        );
        d.add_with_override(
            &format!("word/{prefix}commentsExtended.xml"),
            CT_COMMENTS_EXT,
            format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
        );
        round3_add_rel(
            &mut d,
            if prefix.is_empty() { "document" } else { "glossary" },
            "rE",
            "commentsExtended",
            &format!("{prefix}commentsExtended.xml"),
        );
    }
    let single = validate_bytes(&d.build());
    assert_eq!(single.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").count(), 1, "{single:?}");
    assert_finding(&single, "COMMENTEX-LINK", Some("word/gloss-commentsExtended.xml"));
    let rels = d.entries.iter().find(|(n, _)| n == "word/_rels/glossary.xml.rels").unwrap().1.clone();
    let rels = String::from_utf8(rels).unwrap().replace("gloss-comments.xml", "shared-placeholder.xml");
    // Replace the existing role target, keeping the shared part its only selected source.
    let rels = rels.replace("shared-placeholder.xml", "comments.xml");
    d.set("word/_rels/glossary.xml.rels", rels);
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert!(!has(&shared, "COMMENTEX-LINK"), "{shared:?}");
    d.set(
        "word/gloss-commentsExtended.xml",
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000003"/></w15:commentsEx>"#),
    );
    let absent = validate_bytes(&d.build());
    assert_eq!(absent.findings.iter().filter(|f| f.rule == "COMMENTEX-LINK").count(), 1, "{absent:?}");
    assert_finding(&absent, "COMMENTEX-LINK", Some("word/gloss-commentsExtended.xml"));
}

/// Custom XML reached through a shared header must use both owners' attached-schema contexts.
#[test]
fn round4_shared_custom_xml() {
    let mut d = fredapps_owner_doc("comment", CT_COMMENTS, "1", "1");
    for (owner, prefix, schema) in [("document", "", r#"<w:attachedSchema w:val="urn:shared"/>"#), ("glossary", "gloss-", "")] {
        d.add_with_override(&format!("word/{prefix}settings.xml"), CT_SETTINGS, format!(r#"<w:settings xmlns:w="{W_NS}">{schema}</w:settings>"#));
        round3_add_rel(&mut d, owner, "rS", "settings", &format!("{prefix}settings.xml"));
    }
    d.add_with_override("word/shared-header.xml", CT_HEADER, format!(r#"<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#));
    d.add_with_override("customXml/itemProps.xml", CT_CUSTOMXML_PROPS, format!(r#"<ds:datastoreItem xmlns:ds="{DS_NS}" ds:itemID="{{S}}"><ds:schemaRefs><ds:schemaRef ds:uri="urn:shared"/></ds:schemaRefs></ds:datastoreItem>"#));
    d.set("customXml/item.xml", "<item/>");
    d.set("customXml/_rels/item.xml.rels", rels_xml(r#"<Relationship Id="rP" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXmlProps" Target="itemProps.xml"/>"#));
    d.set("word/_rels/shared-header.xml.rels", rels_xml(r#"<Relationship Id="rX" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item.xml"/>"#));
    round3_add_rel(&mut d, "document", "rH", "header", "shared-header.xml");
    let single = validate_bytes(&d.build());
    assert_eq!(single.verdict, Verdict::Pass, "{single:?}");
    assert!(!has(&single, "CUSTOMXML-SCHEMA"), "{single:?}");
    assert!(unattached_schema_notes(&single).next().is_none(), "{single:?}");
    round3_add_rel(&mut d, "glossary", "rH", "header", "shared-header.xml");
    let shared = validate_bytes(&d.build());
    assert_eq!(shared.verdict, Verdict::Pass, "{shared:?}");
    assert_eq!(
        unattached_schema_notes(&shared).collect::<Vec<_>>(),
        ["custom XML part customXml/itemProps.xml declares schema urn:shared, which is not attached in settings.xml"]
    );
    d.set("word/gloss-settings.xml", format!(r#"<w:settings xmlns:w="{W_NS}"><w:attachedSchema w:val="urn:shared"/></w:settings>"#));
    let satisfied = validate_bytes(&d.build());
    assert_eq!(satisfied.verdict, Verdict::Pass, "{satisfied:?}");
    assert!(!has(&satisfied, "CUSTOMXML-SCHEMA"), "{satisfied:?}");
    assert!(unattached_schema_notes(&satisfied).next().is_none(), "{satisfied:?}");
}

// Round 6: relationship classification and the unsupported Strict profile.
/// A vendor relationship before the real styles edge must not select the vendor's definitions.
#[test]
fn round6_custom_styles_cannot_shadow_real_styles() {
    let mut d = Doc::minimal();
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Real"/></w:pPr></w:p>"#);
    d.add_with_override(
        "word/vendor.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Vendor"/></w:styles>"#),
    );
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:type="paragraph" w:styleId="Real"/></w:styles>"#),
    );
    d.set_doc_rels(r#"<Relationship Id="vendor" Type="https://vendor.example/rels/styles" Target="vendor.xml"/><Relationship Id="real" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#);
    let report = validate(&d);
    eprintln!("custom styles: {report:?}");
    assert!(!report.findings.iter().any(|f| f.rule == "REF-STYLE"), "{report:?}");
    // The actual definitions still resolve, and actual absence still warns.
    d.set_document(r#"<w:p><w:pPr><w:pStyle w:val="Missing"/></w:pPr></w:p>"#);
    assert!(validate(&d).findings.iter().any(|f| f.rule == "REF-STYLE"));
}

/// Custom types with catalogue suffixes prescribe no content type and no XML decoding.
#[test]
fn round6_custom_types_do_not_create_false_content_mismatches() {
    let mut rejected = Vec::new();
    for kind in [
        "styles",
        "numbering",
        "comments",
        "footnotes",
        "endnotes",
        "header",
        "footer",
        "settings",
        "theme",
        "chart",
        "customXml",
        "glossaryDocument",
        "commentsExtended",
        "commentsIds",
        "people",
        "customXmlProps",
        "fontTable",
        "webSettings",
        "bibliography",
        "image",
    ] {
        let mut d = Doc::minimal();
        d.add_with_override("word/vendor.dat", "application/octet-stream", vec![0xff, 0xfe, 0xfd]);
        d.set_doc_rels(&format!(r#"<Relationship Id="vendor" Type="https://vendor.example/rels/{kind}" Target="vendor.dat"/>"#));
        let report = validate(&d);
        eprintln!("custom {kind}: {report:?}");
        if report.verdict != Verdict::Pass || !report.findings.is_empty() {
            rejected.push(kind);
        }
    }
    assert!(rejected.is_empty(), "custom types rejected: {rejected:?}");
}

/// Strict markup and relationship namespaces are unsupported, so their checks cannot silently pass.
#[test]
fn round6_strict_profile_is_incomplete() {
    let mut d = Doc::minimal();
    let root = String::from_utf8(d.get("_rels/.rels").to_vec()).unwrap().replace(
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument",
        "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument",
    );
    d.set("_rels/.rels", root);
    d.set_document_raw(r#"<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main" xmlns:r="http://purl.oclc.org/ooxml/officeDocument/relationships"><w:body><w:p><w:r><w:t>Strict</w:t></w:r></w:p></w:body></w:document>"#);
    let report = validate(&d);
    eprintln!("Strict profile: {report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert!(report.coverage_notes.iter().any(|n| n.contains("Strict") && n.contains("profile")), "{report:?}");
}

/// The supported profile retains the existing PASS verdict.
#[test]
fn round6_transitional_profile_still_passes() {
    let report = validate(&Doc::minimal());
    assert_eq!(report.verdict, Verdict::Pass, "{report:?}");
    assert!(!report.coverage_notes.iter().any(|n| n.contains("Strict")));
}

/// Definition-source loss suppresses absence; a retained reference can still prove a defect.
#[test]
fn round6_auxiliary_eof_guards_do_not_manufacture_conclusions() {
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/styles.xml",
        CT_STYLES,
        format!(r#"<w:styles xmlns:w="{W_NS}"><w:style w:styleId="A"><w:pPr><w:numPr><w:numId w:val="2"/></w:numPr></w:pPr></w:style>"#),
    );
    d.add_with_override("word/numbering.xml", CT_NUMBERING, format!(r#"<w:numbering xmlns:w="{W_NS}"/>"#));
    d.set_doc_rels(r#"<Relationship Id="s" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/><Relationship Id="n" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#);
    let report = validate(&d);
    eprintln!("unclosed style num refs: {report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"));
    // The numbering definition set is complete and empty. The retained numId=2 reference is
    // positive evidence even though its styles source is unclosed; this is no false absence.
    assert!(report.findings.iter().any(|f| f.rule == "NUM-DANGLING"));
    let mut d = Doc::minimal();
    d.add_with_override(
        "word/commentsExtended.xml",
        CT_COMMENTS_EXT,
        format!(r#"<w15:commentsEx xmlns:w15="{W15_NS}"><w15:commentEx w15:paraId="00000001"/></w15:commentsEx>"#),
    );
    d.add_with_override(
        "word/commentsIds.xml",
        CT_COMMENTS_IDS,
        format!(r#"<w16cid:commentsIds xmlns:w16cid="{W16CID_NS}"><w16cid:commentId w16cid:paraId="00000002"/>"#),
    );
    d.set_doc_rels(r#"<Relationship Id="e" Type="http://schemas.microsoft.com/office/2011/relationships/commentsExtended" Target="commentsExtended.xml"/><Relationship Id="i" Type="http://schemas.microsoft.com/office/2016/09/relationships/commentsIds" Target="commentsIds.xml"/>"#);
    let report = validate(&d);
    eprintln!("unclosed commentsIds: {report:?}");
    assert!(report.findings.iter().any(|f| f.rule == "XML-MALFORMED"));
    assert!(!report.findings.iter().any(|f| f.message.contains("counterpart")));
}

/// CodeRabbit PR#18: merging part.exemptions keeps skipped w:contentPart exemptions alongside native InkML.
#[test]
fn coderabbit_exemptions_merge_skipped_content_part_and_native_inkml() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:mc="{MC_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14">
  <w:body>
    <mc:AlternateContent>
      <mc:Choice Requires="w99"><w:p><w:r><w:contentPart r:id="rSkip"/></w:r></w:p></mc:Choice>
      <mc:Fallback><w:p/></mc:Fallback>
    </mc:AlternateContent>
    <w:p><w14:contentPart r:id="rInk"/></w:p>
  </w:body>
</w:document>"#
        ),
    );
    d.add_with_override("word/customText.xml", "text/xml", r#"<customData xmlns="urn:example:custom"/>"#);
    d.add_with_override("word/ink1.xml", "application/inkml+xml", r#"<ink xmlns="http://www.w3.org/2003/InkML"/>"#);
    d.set_doc_rels(
        r#"<Relationship Id="rSkip" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="customText.xml"/>
<Relationship Id="rInk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="ink1.xml"/>"#,
    );
    let report = validate(&d);
    assert!(!has(&report, "CT-MISMATCH"), "skipped w:contentPart exemption was lost: {report:?}");
}

/// CodeRabbit PR#18: REL-TYPED image reference dedup keys on (attr, rel_id), not rel_id alone.
#[test]
fn coderabbit_image_ref_dedups_by_attr_and_rel_id() {
    const A_NS: &str = "http://schemas.openxmlformats.org/drawingml/2006/main";
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:a="{A_NS}">
  <w:body><w:p><a:blip r:link="rExt" r:embed="rExt"/></w:p></w:body>
</w:document>"#
        ),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rExt" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="https://example.com/a.png" TargetMode="External"/>"#,
    );
    let report = validate(&d);
    let finding = assert_finding(&report, "REL-TYPED", Some("word/document.xml"));
    assert!(finding.message.contains("rExt"), "{finding:?}");
}

/// CodeRabbit PR#18: skipped AlternateContent separates syntax completion from bookmark pairing completeness.
#[test]
fn coderabbit_alternate_content_bookmark_pairing_stays_incomplete() {
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}">
  <w:body>
    <w:bookmarkStart w:id="1" w:name="b1"/>
    <mc:AlternateContent>
      <mc:Choice Requires="w99"><w:bookmarkEnd w:id="1"/></mc:Choice>
      <mc:Fallback><w:p/></mc:Fallback>
    </mc:AlternateContent>
  </w:body>
</w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "BOOKMARK-UNPAIRED"), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
}

/// CodeRabbit PR#18: deeply nested AlternateContent paths compare linearly and branch 0 collisions still fire.
#[test]
fn coderabbit_paths_conflict_deep_alternate_content_and_branch_zero() {
    let mut nested = String::from(
        r#"<mc:AlternateContent><mc:Choice Requires="w99"><w:p w14:paraId="00000001"/></mc:Choice><mc:Fallback><w:p w14:paraId="00000001"/></mc:Fallback></mc:AlternateContent>"#,
    );
    for _ in 0..24 {
        nested =
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w99">{nested}</mc:Choice><mc:Fallback><w:p/></mc:Fallback></mc:AlternateContent>"#);
    }
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:mc="{MC_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14"><w:body>{nested}</w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "PARAID-DUP"), "{report:?}");

    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<w:document xmlns:w="{W_NS}" xmlns:w14="{W14_NS}" mc:Ignorable="w14" xmlns:mc="{MC_NS}">
  <w:body>
    <mc:AlternateContent>
      <w:p w14:paraId="00000001"/>
      <mc:Choice Requires="w99"><w:p/></mc:Choice>
      <mc:Fallback><w:p w14:paraId="00000001"/></mc:Fallback>
    </mc:AlternateContent>
  </w:body>
</w:document>"#
        ),
    );
    let dup_report = validate(&d);
    assert_finding(&dup_report, "PARAID-DUP", Some("word/document.xml"));
}

/// CodeRabbit PR#18: named general entities validate against predefined XML and complete internal DOCTYPE subsets.
#[test]
fn coderabbit_doctype_entities_and_unresolved_general_refs() {
    // Unresolved named reference reports XML-MALFORMED.
    let mut d = Doc::minimal();
    d.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&undeclared;</w:t></w:r></w:p></w:body></w:document>"#),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // A declared plain-text entity produces no diagnostic beyond the DOCTYPE refusal.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY greet "hi">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&greet;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    assert_eq!(report.findings.len(), 1, "{report:?}");
    assert_finding(&report, "XML-DOCTYPE", Some("word/document.xml"));

    // External DTD subset leaves unresolved entity names incomplete instead of XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document SYSTEM "ext.dtd" [<!ENTITY greet "hi">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&fromExt;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("unresolvable DOCTYPE subset")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // Parameter entity in internal subset leaves unresolved entity names incomplete instead of XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY % pe "<!ENTITY greet 'hi'>">%pe;]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&greet;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "XML-MALFORMED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("unresolvable DOCTYPE subset")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");

    // Predefined numeric reference behavior stays intact.
    d.set(
        "word/document.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&#65;&#x0;</w:t></w:r></w:p></w:body></w:document>"#),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-INVALID-CHAR", Some("word/document.xml"));

    // Direct self-referential DOCTYPE entity reference is XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY loop "&loop;">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&loop;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // Indirectly recursive DOCTYPE entity references are also XML-MALFORMED.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY a "&b;"><!ENTITY b "&a;">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&a;</w:t></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert_finding(&report, "XML-MALFORMED", Some("word/document.xml"));

    // Replacement text containing markup or another entity ref leaves a coverage note.
    for entity in [r#"<!ENTITY markup "<w:p/>">"#, r#"<!ENTITY greet "hi"><!ENTITY alias "&greet;">"#] {
        let name = if entity.contains("markup") { "markup" } else { "alias" };
        d.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [{entity}]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r><w:t>&{name};</w:t></w:r></w:p></w:body></w:document>"#
            ),
        );
        let report = validate(&d);
        assert!(!has(&report, "XML-MALFORMED"), "{entity}: {report:?}");
        assert!(report.coverage_notes.iter().any(|note| note.contains("was not expanded")), "{entity}: {report:?}");
        assert_eq!(report.verdict, Verdict::Fail, "{entity}: {report:?}");
    }

    // An entity-supplied field begin leaves field balance unexamined.
    d.set(
        "word/document.xml",
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE w:document [<!ENTITY fbegin "<w:fldChar w:fldCharType='begin'/>">]><w:document xmlns:w="{W_NS}"><w:body><w:p><w:r>&fbegin;<w:fldChar w:fldCharType="end"/></w:r></w:p></w:body></w:document>"#
        ),
    );
    let report = validate(&d);
    assert!(!has(&report, "FLD-UNBALANCED"), "{report:?}");
    assert!(report.coverage_notes.iter().any(|note| note.contains("was not expanded")), "{report:?}");
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
}

#[test]
fn doctype_overlapping_header_at_diagram_layout_path_preserves_form_precedence() {
    // Minimal header stored at word/diagrams/layout1.xml (Astra review reproduction):
    // External SYSTEM and External PUBLIC consult the header content type and fail with the
    // measured Error/ByConstruction finding and measured-outcomes message suffix, while internal forms
    // keep the diagram-definition Warning/ByConstruction precedence.
    let header_rel = r#"<Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="diagrams/layout1.xml"/>"#;
    let body = r#"<w:p/><w:sectPr><w:headerReference w:type="default" r:id="rId3"/></w:sectPr>"#;
    let ct = content_types_xml(&[], &[("/word/diagrams/layout1.xml", "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml")]);

    for (doctype, want_verdict, want_sev, want_ev, want_suffix) in [
        (r#"<!DOCTYPE w:hdr SYSTEM "urn:astra:test">"#, Verdict::Fail, Severity::Error, wordcraft_validate::Evidence::ByConstruction, true),
        (
            r#"<!DOCTYPE w:hdr PUBLIC "-//Review//DTD Example//EN" "urn:astra:test">"#,
            Verdict::Fail,
            Severity::Error,
            wordcraft_validate::Evidence::ByConstruction,
            true,
        ),
        (r#"<!DOCTYPE w:hdr [<!ENTITY unused "x">]>"#, Verdict::Pass, Severity::Warning, wordcraft_validate::Evidence::ByConstruction, false),
    ] {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", ct.clone());
        d.set_doc_rels(header_rel);
        d.set_document(body);
        d.set(
            "word/diagrams/layout1.xml",
            format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>{doctype}<w:hdr xmlns:w="{W_NS}"><w:p/></w:hdr>"#),
        );
        let report = validate(&d);
        assert_eq!(report.verdict, want_verdict, "{doctype}: {report:?}");
        assert_eq!(report.findings.len(), 1, "{doctype}: {report:?}");
        assert!(report.coverage_notes.is_empty(), "{doctype}: {report:?}");
        let f = assert_finding(&report, "XML-DOCTYPE", Some("word/diagrams/layout1.xml"));
        assert_eq!((f.severity, f.evidence), (want_sev, want_ev), "{doctype}: {f:?}");
        assert_eq!(f.message.ends_with("; see corpus/EVIDENCE.md for measured outcomes"), want_suffix, "{doctype}: {}", f.message);
    }
}

#[test]
fn doctype_overlapping_customxml_and_tolerated_roles_preserve_form_precedence() {
    // LabelInfo + customXml target on External PUBLIC: customXml adverse wins over LabelInfo PUBLIC tolerance.
    let mut label_pub = Doc::minimal();
    label_pub
        .set("[Content_Types].xml", content_types_xml(&[], &[("/docMetadata/LabelInfo.xml", "application/vnd.ms-office.classificationlabels+xml")]));
    label_pub.set_doc_rels(
        r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../docMetadata/LabelInfo.xml"/>"#,
    );
    label_pub.set(
        "docMetadata/LabelInfo.xml",
        r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE clbl:labelList PUBLIC "-//Test//DTD//EN" "urn:test"><clbl:labelList xmlns:clbl="http://schemas.microsoft.com/office/2020/mipLabelMetadata"/>"#,
    );
    let report = validate(&label_pub);
    let f = assert_finding(&report, "XML-DOCTYPE", Some("docMetadata/LabelInfo.xml"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::ByConstruction));

    // XHTML altChunk + customXml target: External PUBLIC keeps altChunk tolerance (Warning/ByConstruction),
    // while InternalEntity falls through to customXml adverse (Error/ByConstruction).
    for (doctype, want_sev, want_ev) in [
        (r#"<!DOCTYPE html PUBLIC "-//W3C//DTD XHTML 1.0 Strict//EN" "urn:test">"#, Severity::Warning, wordcraft_validate::Evidence::ByConstruction),
        (r#"<!DOCTYPE html [<!ENTITY unused "x">]>"#, Severity::Error, wordcraft_validate::Evidence::ByConstruction),
    ] {
        let mut alt = Doc::minimal();
        alt.set("[Content_Types].xml", content_types_xml(&[], &[("/word/chunk.xhtml", "application/xhtml+xml")]));
        alt.set_doc_rels(concat!(
            r#"<Relationship Id="rIdA" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/aFChunk" Target="chunk.xhtml"/>"#,
            r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="chunk.xhtml"/>"#,
        ));
        alt.set(
            "word/chunk.xhtml",
            format!(r#"<?xml version="1.0" encoding="UTF-8"?>{doctype}<html xmlns="http://www.w3.org/1999/xhtml"><body/></html>"#),
        );
        let report = validate(&alt);
        let f = assert_finding(&report, "XML-DOCTYPE", Some("word/chunk.xhtml"));
        assert_eq!((f.severity, f.evidence), (want_sev, want_ev), "{doctype}: {f:?}");
    }

    // Main document also targeted as customXml: document.xml.rels with InternalAttlist falls through
    // to CustomXmlItemRels adverse (Error/ByConstruction) rather than MainDocumentRels unmeasured Warning.
    let mut doc_rels = Doc::minimal();
    doc_rels.set(
        "word/_rels/document.xml.rels",
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<!DOCTYPE Relationships [<!ATTLIST Relationship extra CDATA #IMPLIED>]>"#,
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rIdC" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="document.xml"/>"#,
            r#"</Relationships>"#,
        ),
    );
    let report = validate(&doc_rels);
    let f = assert_finding(&report, "XML-DOCTYPE", Some("word/_rels/document.xml.rels"));
    assert_eq!((f.severity, f.evidence), (Severity::Error, wordcraft_validate::Evidence::ByConstruction));
}

/// Generate an original in-memory WordprocessingML fixture with optional compatibility wrapping.
fn geometry_report(geometry: &str, alternate: bool) -> Report {
    let shape = format!(
        r#"<w:drawing><wp:inline><wp:extent cx="100" cy="100"/><wp:docPr id="1" name="Shape"/>
        <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
        <wps:wsp><wps:spPr>{geometry}
        <a:gradFill><a:path path="shape"><a:fillToRect l="12.5%"/></a:path></a:gradFill>
        </wps:spPr><wps:bodyPr/></wps:wsp>
        </a:graphicData></a:graphic></wp:inline></w:drawing>"#
    );
    let drawing = if alternate {
        format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{shape}</mc:Choice><mc:Fallback/></mc:AlternateContent>"#)
    } else {
        shape
    };
    let mut doc = Doc::minimal();
    doc.set(
        "word/document.xml",
        document_xml(&format!(
            r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:r>{drawing}</w:r></w:p>"#
        )),
    );
    validate(&doc)
}

#[test]
fn dml_coordinate_arc_radii_inside_alternate_content() {
    let custom = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let strict_arc = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <sa:arcTo xmlns:sa="http://purl.oclc.org/ooxml/drawingml/main" wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let strict_geom = |radius: &str| {
        format!(
            r#"<sa:custGeom xmlns:sa="http://purl.oclc.org/ooxml/drawingml/main"><sa:pathLst><sa:path w="100" h="100"><sa:moveTo><sa:pt x="0" y="0"/></sa:moveTo>
            <sa:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </sa:path></sa:pathLst></sa:custGeom>"#
        )
    };
    // Every measured-refused form (Word for Mac 16.114.4, 2026-12-02) must Fail at Error / Observed:
    // plain decimal fraction, minus-sign-prefixed fraction, space-padded fraction, zero fraction,
    // and Strict-namespace arcTo (purl.oclc.org) in a Transitional package.
    for (label, geometry, alternate) in [
        ("plain inside AlternateContent", custom("12.5"), true),
        ("plain decimal fraction", custom("407.666666666667"), false),
        ("sign-prefixed fraction", custom("-407.666666666667"), true),
        ("space-padded fraction", custom(" 407.666666666667 "), true),
        ("zero fraction", custom("407.0"), true),
        ("strict-namespace arcTo in transitional custGeom", strict_arc("407.666666666667"), true),
        ("strict-namespace custGeom and arcTo in transitional package", strict_geom("407.666666666667"), false),
    ] {
        let report = geometry_report(&geometry, alternate);
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        for attr in ["wR", "hR"] {
            assert!(
                report.findings.iter().any(|finding| {
                    finding.rule == "DML-COORDINATE"
                        && finding.part.as_deref() == Some("word/document.xml")
                        && finding.severity == Severity::Error
                        && finding.evidence == Evidence::Observed
                        && finding.message.contains(attr)
                }),
                "{label}/{attr}: {:?}",
                report.findings
            );
        }
    }
    // Measured opening form (integer) and valid DrawingML alternatives must Pass cleanly.
    for (geometry, alternate) in [
        (custom("407"), true),
        (custom("407"), false),
        (strict_arc("407"), true),
        (custom("1.5pt"), false),
        (r#"<a:prstGeom prst="roundRect"><a:avLst/></a:prstGeom>"#.into(), true),
    ] {
        let report = geometry_report(&geometry, alternate);
        assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }
}

#[test]
fn dml_coordinate_checks_sibling_geometry_attributes() {
    let geometry = r#"<a:custGeom>
        <a:ahLst><a:ahXY minX="1.5"><a:pos x="2.5" y="b"/></a:ahXY>
        <a:ahPolar minAng="3.5"><a:pos x="r" y="b"/></a:ahPolar></a:ahLst>
        <a:cxnLst><a:cxn ang="4.5"><a:pos x="r" y="b"/></a:cxn></a:cxnLst>
        <a:rect l="5.5" t="t" r="r" b="b"/>
        <a:pathLst><a:path w="6.5"><a:moveTo><a:pt x="0" y="7.5"/></a:moveTo>
        <a:arcTo wR="10" hR="10" stAng="8.5" swAng="3cd4"></a:arcTo></a:path></a:pathLst>
        </a:custGeom>"#;
    let report = geometry_report(geometry, false);
    assert_eq!(report.verdict, Verdict::Pass, "unmeasured sibling attributes must not fail: {:?}", report.findings);
    let invalid = [
        "ahXY attribute minX",
        "pos attribute x",
        "ahPolar attribute minAng",
        "cxn attribute ang",
        "rect attribute l",
        "path attribute w",
        "pt attribute y",
        "arcTo attribute stAng",
    ];
    let findings: Vec<_> = report.findings.iter().filter(|finding| finding.rule == "DML-COORDINATE").collect();
    assert_eq!(findings.len(), invalid.len(), "{:?}", report.findings);
    for attr in invalid {
        let finding = findings.iter().find(|finding| finding.message.contains(attr));
        let Some(finding) = finding else {
            panic!("missing {attr}: {findings:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}: {finding:?}");
    }
    let report = geometry_report(&geometry.replace(".5", ""), false);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    assert!(report.findings.is_empty(), "{:?}", report.findings);
}

#[test]
fn dml_coordinate_unmeasured_arc_radii_lexical_classes_warn_without_observed_failure() {
    for raw in [
        // Unmeasured sign (+): only leading `-` was measured.
        "+407.666666666667",
        "+407.0",
        // Unmeasured whitespace padding characters: only ASCII space `' '` was measured.
        "\t407.666666666667\t",
        "\n407.666666666667",
        "407.666666666667\r",
        // Entity / character-reference-encoded spellings (raw XML source is not a plain decimal).
        "&#52;07.666666666667",
        "&#x34;07.666666666667",
        "407&#46;666666666667",
        "&#45;407.666666666667",
        "&#32;407.666666666667&#32;",
        "&#9;407.666666666667&#9;",
        // Empty, whitespace-only, lone signs, leading/trailing/lone dots.
        "",
        " ",
        "   ",
        "\t",
        "+",
        "-",
        ".",
        "+.",
        "-.",
        ".5",
        "-.5",
        "12.",
        "-12.",
        // Exponent forms.
        "1e2",
        "1.5e2",
        "1E-2",
        "407.0e0",
        // Out-of-i64-range integers and whole parts.
        "99999999999999999999",
        "99999999999999999999.5",
        "-99999999999999999999.5",
    ] {
        let geometry = format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{raw}" hR="{raw}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        );
        let report = geometry_report(&geometry, true);
        assert_eq!(report.verdict, Verdict::Pass, "{raw:?}: {:?}", report.findings);
        let findings: Vec<_> = report.findings.iter().filter(|finding| finding.rule == "DML-COORDINATE").collect();
        assert_eq!(findings.len(), 2, "{raw:?}: {findings:?}");
        for attr in ["wR", "hR"] {
            let finding = findings.iter().find(|finding| finding.message.contains(attr));
            let Some(finding) = finding else {
                panic!("missing {attr} for {raw:?}: {findings:?}");
            };
            assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{raw:?}/{attr}: {finding:?}");
        }
    }
    // Non-ASCII whitespace padding (both literal and character-reference) and non-DrawingML
    // arcTo namespaces must never Fail.
    for geometry in [
        r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <a:arcTo wR="&#xA0;407.666666666667&#xA0;" hR="&#xA0;407.666666666667&#xA0;" stAng="0" swAng="cd4"/>
        </a:path></a:pathLst></a:custGeom>"#,
        "<a:custGeom><a:pathLst><a:path w=\"100\" h=\"100\"><a:moveTo><a:pt x=\"0\" y=\"0\"/></a:moveTo>\
        <a:arcTo wR=\"\u{00A0}407.666666666667\u{00A0}\" hR=\"\u{00A0}407.666666666667\u{00A0}\" stAng=\"0\" swAng=\"cd4\"/>\
        </a:path></a:pathLst></a:custGeom>",
        r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <x:arcTo xmlns:x="urn:example:other" wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
        </a:path></a:pathLst></a:custGeom>"#,
    ] {
        let report = geometry_report(geometry, true);
        assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
        assert!(
            !report.findings.iter().any(|f| f.rule == "DML-COORDINATE" && (f.severity == Severity::Error || f.evidence == Evidence::Observed)),
            "{:?}",
            report.findings
        );
    }
}

#[test]
fn dml_coordinate_doctype_entity_spellings_emit_warning_with_raw_text() {
    // DOCTYPE-declared entity radius on a:arcTo wR/hR (and partial entity spelling) must reach
    // classification using the raw text and emit Warning / MsDocumented, never silently dropped
    // and never promoted to Error / Observed. Normalizing decimal radii on the same element must
    // still take the Error / Observed path unchanged.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE w:document [
  <!ENTITY wR "407.5">
  <!ENTITY frac "5">
  <!ENTITY coord "12.5">
]>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
            xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:body>
    <w:p><w:r>
      <a:custGeom>
        <a:ahLst>
          <a:ahXY minX="&coord;"><a:pos x="0" y="&coord;"/></a:ahXY>
          <a:ahPolar minAng="&coord;"><a:pos x="r" y="b"/></a:ahPolar>
        </a:ahLst>
        <a:cxnLst><a:cxn ang="&coord;"><a:pos x="r" y="b"/></a:cxn></a:cxnLst>
        <a:rect l="&coord;" t="t" r="r" b="b"/>
        <a:pathLst>
          <a:path w="&coord;" h="100">
            <a:moveTo><a:pt x="&coord;" y="0"/></a:moveTo>
            <a:arcTo wR="&wR;" hR="407.&frac;" stAng="&coord;" swAng="cd4"/>
            <a:arcTo wR="&wR;" hR="407.5" stAng="0" swAng="cd4"/>
          </a:path>
        </a:pathLst>
      </a:custGeom>
    </w:r></w:p>
  </w:body>
</w:document>"#;
    let mut doc = Doc::minimal();
    doc.set("word/document.xml", xml);
    let report = validate(&doc);
    let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();

    let expected_warnings = [
        ("ahXY attribute minX", "\"&coord;\""),
        ("pos attribute y", "\"&coord;\""),
        ("ahPolar attribute minAng", "\"&coord;\""),
        ("cxn attribute ang", "\"&coord;\""),
        ("rect attribute l", "\"&coord;\""),
        ("path attribute w", "\"&coord;\""),
        ("pt attribute x", "\"&coord;\""),
        ("arcTo attribute stAng", "\"&coord;\""),
        ("arcTo attribute wR", "\"&wR;\""),
        ("arcTo attribute hR", "\"407.&frac;\""),
    ];
    for (attr, raw) in expected_warnings {
        let found = dml.iter().find(|f| f.message.contains(attr) && f.message.contains(raw));
        let Some(finding) = found else {
            panic!("missing Warning for {attr} {raw}: {dml:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}/{raw}: {finding:?}");
    }
    // The second arcTo has wR="&wR;" (Warning) and hR="407.5" (normalizes cleanly -> Error/Observed).
    let dml_errors: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Error || f.evidence == Evidence::Observed).collect();
    assert_eq!(dml_errors.len(), 1, "only normalized decimal hR=\"407.5\" may Fail: {dml:?}");
    assert_eq!((dml_errors[0].severity, dml_errors[0].evidence), (Severity::Error, Evidence::Observed));
    assert!(dml_errors[0].message.contains("arcTo attribute hR") && dml_errors[0].message.contains("\"407.5\""), "{dml_errors:?}");

    // In a part where XML-DOCTYPE is tolerated (word/diagrams/layout1.xml), an entity-encoded
    // radius warns without failing the package.
    let diagram = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [<!ENTITY wR "407.5">]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <a:custGeom><a:pathLst><a:path w="100" h="100">
    <a:arcTo wR="&wR;" hR="100" stAng="0" swAng="cd4"/>
  </a:path></a:pathLst></a:custGeom>
</dgm:layoutDef>"#;
    let mut tolerated_doc = Doc::minimal();
    tolerated_doc.set("word/diagrams/layout1.xml", diagram);
    let tolerated_report = validate(&tolerated_doc);
    assert_eq!(tolerated_report.verdict, Verdict::Pass, "{:?}", tolerated_report.findings);
    let diag_dml: Vec<_> = tolerated_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(diag_dml.len(), 1, "{diag_dml:?}");
    assert_eq!((diag_dml[0].severity, diag_dml[0].evidence), (Severity::Warning, Evidence::MsDocumented));
    assert!(diag_dml[0].message.contains("\"&wR;\""), "{diag_dml:?}");
}

#[test]
fn dml_coordinate_warnings_at_cap_do_not_crowd_out_measured_errors() {
    // 2,500 arcTo elements with Warning radii ("+12.5") produce 5,000 Warnings (the default
    // per-rule finding cap), followed by one arcTo with measured Error radii ("12.5").
    // The measured Errors must survive at the cap and Fail the document while keeping findings bounded.
    let mut arcs = String::with_capacity(2_501 * 64);
    for _ in 0..2_500 {
        arcs.push_str(r#"<a:arcTo wR="+12.5" hR="+12.5" stAng="0" swAng="cd4"/>"#);
    }
    arcs.push_str(r#"<a:arcTo wR="12.5" hR="12.5" stAng="0" swAng="cd4"/>"#);
    let geometry =
        format!(r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>{arcs}</a:path></a:pathLst></a:custGeom>"#);
    let report = geometry_report(&geometry, false);

    assert_eq!(report.verdict, Verdict::Fail, "measured Error after cap must Fail: notes={:?}", report.coverage_notes);
    let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(dml.len(), 5_000, "DML-COORDINATE findings must stay bounded at the per-rule cap");
    let errors: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed).collect();
    let warnings: Vec<_> = dml.iter().filter(|f| f.severity == Severity::Warning && f.evidence == Evidence::MsDocumented).collect();
    assert_eq!(errors.len(), 2, "both measured Error radii must be retained: {errors:?}");
    assert_eq!(warnings.len(), 4_998, "remaining cap slots should retain deferred Warnings");
    assert!(errors.iter().any(|f| f.message.contains("arcTo attribute wR") && f.message.contains("\"12.5\"")));
    assert!(errors.iter().any(|f| f.message.contains("arcTo attribute hR") && f.message.contains("\"12.5\"")));
    let cap_notes = report.coverage_notes.iter().filter(|n| n.starts_with("more than 5000 DML-COORDINATE")).count();
    assert_eq!(cap_notes, 1, "truncation note should be emitted once: {:?}", report.coverage_notes);
}

#[test]
fn dml_coordinate_integer_schema_bounds_warn_without_failing() {
    // Repro: one above ST_PositiveCoordinate max (27273042316900) on a:path/@w warns without Failing.
    let repro = r#"<a:custGeom><a:pathLst><a:path w="27273042316901" h="100">
        <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
    </a:path></a:pathLst></a:custGeom>"#;
    let repro_report = geometry_report(repro, false);
    assert_eq!(repro_report.verdict, Verdict::Pass, "{:?}", repro_report.findings);
    let repro_dml: Vec<_> = repro_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(repro_dml.len(), 1, "{repro_dml:?}");
    assert_eq!((repro_dml[0].severity, repro_dml[0].evidence), (Severity::Warning, Evidence::MsDocumented));
    assert!(repro_dml[0].message.contains("path attribute w") && repro_dml[0].message.contains("\"27273042316901\""), "{repro_dml:?}");

    // Boundary-valid values stay Valid (no findings):
    // - ST_PositiveCoordinate: 0 and 27273042316900
    // - ST_AdjCoordinate: negative coordinates (-100, -27273042329600) and +27273042316900
    // - ST_AdjAngle: i32::MIN (-2147483648) and i32::MAX (2147483647)
    let valid_bounds = r#"<a:custGeom>
        <a:ahLst>
            <a:ahXY minX="-27273042329600" maxX="27273042316900" minY="-100" maxY="0"><a:pos x="-50" y="27273042316900"/></a:ahXY>
            <a:ahPolar minR="-27273042329600" maxR="27273042316900" minAng="-2147483648" maxAng="2147483647"><a:pos x="0" y="0"/></a:ahPolar>
        </a:ahLst>
        <a:cxnLst><a:cxn ang="-2147483648"><a:pos x="-1" y="1"/></a:cxn></a:cxnLst>
        <a:rect l="-27273042329600" t="-100" r="27273042316900" b="0"/>
        <a:pathLst><a:path w="27273042316900" h="0">
            <a:moveTo><a:pt x="-100" y="-27273042329600"/></a:moveTo>
            <a:arcTo wR="-407" hR="27273042316900" stAng="-2147483648" swAng="2147483647"/>
        </a:path></a:pathLst>
    </a:custGeom>"#;
    let valid_report = geometry_report(valid_bounds, false);
    assert_eq!(valid_report.verdict, Verdict::Pass, "{:?}", valid_report.findings);
    assert!(valid_report.findings.is_empty(), "in-range values must stay Valid: {:?}", valid_report.findings);

    // Out-of-range integers per schema type emit Warning / MsDocumented and never Fail:
    // - ST_PositiveCoordinate: -1 and 27273042316901
    // - ST_AdjCoordinate: -27273042329601 and 27273042316901 (including a:arcTo wR/hR!)
    // - ST_AdjAngle: -2147483649 and 2147483648
    let out_of_range = r#"<a:custGeom>
        <a:cxnLst><a:cxn ang="2147483648"><a:pos x="0" y="0"/></a:cxn></a:cxnLst>
        <a:pathLst><a:path w="-1" h="27273042316901">
            <a:moveTo><a:pt x="-27273042329601" y="27273042316901"/></a:moveTo>
            <a:arcTo wR="27273042316901" hR="-27273042329601" stAng="-2147483649" swAng="2147483648"/>
        </a:path></a:pathLst>
    </a:custGeom>"#;
    let oor_report = geometry_report(out_of_range, true);
    assert_eq!(oor_report.verdict, Verdict::Pass, "out-of-range integers must never Fail: {:?}", oor_report.findings);
    let expected = [
        ("cxn attribute ang", "\"2147483648\""),
        ("path attribute w", "\"-1\""),
        ("path attribute h", "\"27273042316901\""),
        ("pt attribute x", "\"-27273042329601\""),
        ("pt attribute y", "\"27273042316901\""),
        ("arcTo attribute wR", "\"27273042316901\""),
        ("arcTo attribute hR", "\"-27273042329601\""),
        ("arcTo attribute stAng", "\"-2147483649\""),
        ("arcTo attribute swAng", "\"2147483648\""),
    ];
    let oor_dml: Vec<_> = oor_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(oor_dml.len(), expected.len(), "{oor_dml:?}");
    for (attr, raw) in expected {
        let Some(finding) = oor_dml.iter().find(|f| f.message.contains(attr) && f.message.contains(raw)) else {
            panic!("missing Warning for {attr} {raw}: {oor_dml:?}");
        };
        assert_eq!((finding.severity, finding.evidence), (Severity::Warning, Evidence::MsDocumented), "{attr}/{raw}: {finding:?}");
    }
}

#[test]
fn dml_coordinate_context_selection_alternate_content_and_strict_parts() {
    let shape = |radius: &str| {
        format!(
            r#"<w:drawing><wp:inline><wp:extent cx="100" cy="100"/><wp:docPr id="1" name="Shape"/>
            <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
            <wps:wsp><wps:spPr><a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom></wps:spPr><wps:bodyPr/></wps:wsp>
            </a:graphicData></a:graphic></wp:inline></w:drawing>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");
    let run_mc = |body: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            document_xml(&format!(
                r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                        xmlns:wpg="http://schemas.microsoft.com/office/word/2010/wordprocessingGroup"
                        xmlns:wp14="http://schemas.microsoft.com/office/word/2010/wordprocessingDrawing"
                        xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
                        xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml"
                        xmlns:a14="http://schemas.microsoft.com/office/drawing/2010/main"
                        xmlns:future2099="http://schemas.microsoft.com/office/word/2099/wordprocessingShape"
                        xmlns:sw="http://purl.oclc.org/ooxml/wordprocessingml/main"
                        xmlns:foreign="urn:example:foreign"
                        xmlns:spoof1="http://schemas.openxmlformats.org.evil.example/ns"
                        xmlns:spoof2="http://schemas.microsoft.com/office-fake/ns"
                        xmlns:spoof3="http://purl.oclc.org/ooxml-fake/ns"><w:r>{body}</w:r></w:p>"#
            )),
        );
        validate(&doc)
    };

    let assert_mc_cases = |cases: &[(&str, String)], want_verdict: Verdict, want_sev: Severity, want_ev: Evidence| {
        for (label, body) in cases {
            let report = run_mc(body);
            assert_eq!(report.verdict, want_verdict, "{label}: {:?}", report.findings);
            if want_sev != Severity::Error {
                assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{label}: {:?}", report.findings);
            }
            let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
            assert_eq!(dml.len(), 2, "{label}: {dml:?}");
            for attr in ["wR", "hR"] {
                let Some(finding) = dml.iter().find(|f| f.message.contains(attr)) else {
                    panic!("{label}: missing {attr}: {dml:?}");
                };
                assert_eq!((finding.severity, finding.evidence), (want_sev, want_ev), "{label}/{attr}: {finding:?}");
            }
        }
    };

    // Definitively unselected mc:AlternateContent branches: validator grades Warning / Observed
    // (no Error) and returns Verdict::Pass. Under Warning grade precedence, a definitively
    // unselected enclosing branch reports Warning / Observed even if another enclosing
    // AlternateContent has unresolved selection.
    assert_mc_cases(
        &[
            (
                "fallback-only-bad with Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with empty Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps"/><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with no-Requires Choice",
                format!(r#"<mc:AlternateContent><mc:Choice>{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with Requires=\"w wps\" Choice (CodeRabbit 4782348484)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "fallback-only-bad with allowlisted Choice Requires (wpg wp14 w15 a14)",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wpg wp14 w15 a14">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "fallback-only-bad with prefix declared on Choice itself",
                format!(
                    r#"<mc:AlternateContent><mc:Choice xmlns:localwps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" Requires="localwps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "second Choice bad after Supported first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "second Choice with unlisted capability bad after Supported first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: selected outer Choice, unselected inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps"><mc:AlternateContent><mc:Choice Requires="w14">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unselected outer Fallback, selected inner Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unselected second outer Choice wrapping inner unresolved AlternateContent",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14"><mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unresolved outer Choice wrapping definitively unselected inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099"><mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: outer Fallback-first wrapping definitively unselected inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback><mc:Choice Requires="wps">{ok}</mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: definitively unselected outer Fallback wrapping inner Fallback-first",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="w14">{ok}</mc:Choice></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Pass,
        Severity::Warning,
        Evidence::Observed,
    );

    // Unresolved mc:AlternateContent branches (unlisted, undeclared, malformed, or empty Requires
    // prefix; or Fallback-first construction):
    // - An Unresolved Choice encountered while no selection is established leaves uncertainty
    //   persisting forward through later branches (even when a later Choice names a supported
    //   capability), so its own geometry and every later branch grade Warning / MsDocumented in a
    //   non-Strict part with no definitively unselected enclosing branch (Strict parts and
    //   definitively unselected enclosing branches grade Warning / Observed), and Verdict::Pass
    //   when nothing else fails. Uncertainty never reaches back to an earlier definitively
    //   selected Supported Choice.
    // - A Fallback encountered before any Choice has no selection established and selection not
    //   yet determinable at that position: when any Choice (or unresolved branch / second
    //   Fallback) follows in the block (probes s2/s2b, whose integer control s2-int also refuses
    //   in Word for Mac), selection is unestablished and both the leading Fallback and trailing
    //   branches grade Warning / MsDocumented (never Error).
    // - In particular, the q1b-shaped case (Fallback behind a foreign-Requires Choice) is Warning
    //   rather than Error because Word refuses that file for the MCE construction, not measurably
    //   for the geometry.
    assert_mc_cases(
        &[
            (
                "unresolved foreign Choice bad while Fallback valid",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "unresolved family-shaped unmeasured Choice (2099/wordprocessingShape) bad while Fallback valid",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "unresolved unlisted Strict-URI Choice bad while Fallback valid",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="sw">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "FredApps R3 regression: unlisted earlier Choice + later Choice naming supported capability bad",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "FredApps R3 regression: empty unlisted earlier Choice + later Choice naming supported capability bad",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099"/><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "later Choice naming supported capability bad after foreign first Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                // q1b-shaped: Word refuses that file for the MCE construction, not measurably for the geometry.
                "q1b-shaped: Fallback bad behind foreign-namespace Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "FredApps R3 regression: Fallback bad behind unlisted family-shaped Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind mixed allowlisted+foreign Requires Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind spoofed OOXML-like namespace URIs",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="spoof1">{ok}</mc:Choice><mc:Choice Requires="spoof2">{ok}</mc:Choice><mc:Choice Requires="spoof3">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind undeclared Requires prefix",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="undeclared">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "empty Requires attribute bad in Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "Fallback bad behind empty Requires attribute Choice",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                // Malformed non-NCName Requires prefix (`1w` begins with a digit): must remain
                // Unresolved even when the lenient XML resolver binds `xmlns:1w` to an allowlisted URI.
                "malformed non-NCName Requires prefix (1w) bound to allowlisted URI in Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice xmlns:1w="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" Requires="1w">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback bad behind malformed non-NCName Requires prefix (1w) bound to allowlisted URI",
                format!(
                    r#"<mc:AlternateContent><mc:Choice xmlns:1w="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" Requires="1w">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "mixed allowlisted + malformed non-NCName Requires prefix (wps 1w) in Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice xmlns:1w="http://schemas.microsoft.com/office/word/2010/wordprocessingShape" Requires="wps 1w">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                // Probe s2 / s2-int (Word for Mac): Fallback-first refuses with integer radii too,
                // so selection is unestablished and geometry grades Warning / MsDocumented.
                "s2: Fallback-first bad before integer Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="wps">{ok}</mc:Choice></mc:AlternateContent>"#),
            ),
            (
                // Probe s2b shape: Fallback-first before a trailing foreign Choice also grades
                // Warning / MsDocumented (selection unestablished).
                "s2b: Fallback-first bad before integer foreign Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="foreign">{ok}</mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "Fallback-first bad before empty trailing Supported Choice",
                format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="wps"/></mc:AlternateContent>"#),
            ),
            (
                "Fallback-first with bad geometry in trailing Choice naming supported capability",
                format!(r#"<mc:AlternateContent><mc:Fallback>{ok}</mc:Fallback><mc:Choice Requires="wps">{bad}</mc:Choice></mc:AlternateContent>"#),
            ),
            (
                "duplicate Fallback before any Choice",
                format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "nested: outer Fallback-first wrapping inner choice-less Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback><mc:Choice Requires="wps">{ok}</mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: outer Fallback-first wrapping inner Supported Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Fallback><mc:Choice Requires="wps">{ok}</mc:Choice></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: outer Supported Choice wrapping inner Fallback-first",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps"><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="w14">{ok}</mc:Choice></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: unresolved outer Fallback and unresolved inner Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Pass,
        Severity::Warning,
        Evidence::MsDocumented,
    );

    // Supported-selected mc:AlternateContent branches and bare drawing: validator grades
    // Error / Observed and returns Verdict::Fail.
    assert_mc_cases(
        &[
            ("bare drawing outside AlternateContent (r2)", bad.clone()),
            (
                "selected first Choice bad (wps)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                // Probe s1 (over-determined: s1-int also refuses independently for the trailing
                // foreign Choice): the first Choice's Error rests on its locally definitively
                // selected Supported-Choice branch state being a measured refusal cause in
                // isolation, and a trailing foreign Choice does not reach back to downgrade it.
                "s1: selected Supported Choice bad before foreign Choice and integer Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Choice Requires="foreign">{ok}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "selected Choice with no Requires bad (r1)",
                format!(r#"<mc:AlternateContent><mc:Choice>{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "selected Choice with Requires=\"w wps\" bad (CodeRabbit 4782348484)",
                format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
            ),
            (
                "selected Choice with multi-prefix allowlisted Requires bad",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            ("choice-less Fallback selected bad", format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#)),
            (
                "nested: selected outer Choice and selected inner Choice",
                format!(
                    r#"<mc:AlternateContent><mc:Choice Requires="wps"><mc:AlternateContent><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
                ),
            ),
            (
                "nested: selected outer choice-less Fallback and selected inner choice-less Fallback",
                format!(
                    r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
                ),
            ),
        ],
        Verdict::Fail,
        Severity::Error,
        Evidence::Observed,
    );

    // Strict parts (root element namespace under http://purl.oclc.org/ooxml/...) emit
    // Warning / Observed for measured fractional radii (never Error), while unmeasured sibling
    // attributes in the same Strict part still emit Warning / MsDocumented.
    let strict_chart = r#"<?xml version="1.0" encoding="UTF-8"?>
<c:chartSpace xmlns:c="http://purl.oclc.org/ooxml/drawingml/chart"
              xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"
              xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
              xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  <mc:AlternateContent>
    <mc:Choice Requires="wps">
      <a:custGeom><a:pathLst><a:path w="100" h="100">
        <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
        <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="8.5" swAng="cd4"/>
      </a:path></a:pathLst></a:custGeom>
    </mc:Choice>
    <mc:Fallback/>
  </mc:AlternateContent>
</c:chartSpace>"#;
    let strict_hdr = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"
       xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <w:p><w:r>
    <a:custGeom><a:pathLst><a:path w="100" h="100">
      <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
      <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
    </a:path></a:pathLst></a:custGeom>
  </w:r></w:p>
</w:hdr>"#;
    let mut strict_parts_doc = Doc::minimal();
    strict_parts_doc.set("word/charts/chart1.xml", strict_chart);
    strict_parts_doc.set("word/header1.xml", strict_hdr);
    let strict_parts_report = validate(&strict_parts_doc);
    assert_eq!(strict_parts_report.verdict, Verdict::Pass, "{:?}", strict_parts_report.findings);
    let strict_dml: Vec<_> = strict_parts_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(strict_dml.len(), 5, "{strict_dml:?}");
    assert!(strict_dml.iter().all(|f| f.severity == Severity::Warning), "Strict parts must never Error: {strict_dml:?}");
    for (part, attr, want_evidence) in [
        ("word/charts/chart1.xml", "arcTo attribute wR", Evidence::Observed),
        ("word/charts/chart1.xml", "arcTo attribute hR", Evidence::Observed),
        ("word/charts/chart1.xml", "arcTo attribute stAng", Evidence::MsDocumented),
        ("word/header1.xml", "arcTo attribute wR", Evidence::Observed),
        ("word/header1.xml", "arcTo attribute hR", Evidence::Observed),
    ] {
        let matching: Vec<_> = strict_dml.iter().filter(|f| f.part.as_deref() == Some(part) && f.message.contains(attr)).collect();
        assert_eq!(matching.len(), 1, "expected exactly one finding for {part}/{attr}: {strict_dml:?}");
        assert_eq!((matching[0].severity, matching[0].evidence), (Severity::Warning, want_evidence), "{part}/{attr}: {:?}", matching[0]);
    }

    // Full Strict package (conformance="strict" + Strict officeDocument relationship): hits the
    // EntryPointProfile::Strict gate (Verdict::Incomplete, document checks skipped, no Error).
    let strict_doc_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://purl.oclc.org/ooxml/wordprocessingml/main"
            xmlns:a="http://purl.oclc.org/ooxml/drawingml/main"
            conformance="strict">
  <w:body><w:p><w:r>
    <a:custGeom><a:pathLst><a:path w="100" h="100">
      <a:moveTo><a:pt x="0" y="0"/></a:moveTo>
      <a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/>
    </a:path></a:pathLst></a:custGeom>
  </w:r></w:p></w:body>
</w:document>"#;
    let mut strict_pkg = Doc::minimal();
    strict_pkg.set(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#,
    );
    strict_pkg.set("word/document.xml", strict_doc_xml);
    let strict_pkg_report = validate(&strict_pkg);
    assert_eq!(strict_pkg_report.verdict, Verdict::Incomplete, "{strict_pkg_report:?}");
    assert!(!strict_pkg_report.findings.iter().any(|f| f.severity == Severity::Error), "{:?}", strict_pkg_report.findings);
    assert!(strict_pkg_report.findings.is_empty(), "EntryPointProfile::Strict gate skips document checks: {:?}", strict_pkg_report.findings);
    assert!(
        strict_pkg_report.coverage_notes.iter().any(|n| n.contains("Strict OOXML profile is unsupported")),
        "{:?}",
        strict_pkg_report.coverage_notes
    );

    // When a Strict w:document part IS reached by the XML scanner (e.g. alongside a Transitional
    // main entry point), word/document.xml must report exactly one DML-COORDINATE finding for wR
    // and one for hR, each Warning / Observed, with no Error.
    let mut strict_doc_scanned = Doc::minimal();
    strict_doc_scanned.set(
        "[Content_Types].xml",
        r#"<?xml version="1.0" encoding="UTF-8"?><Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="xml" ContentType="application/xml"/><Override PartName="/word/main.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#,
    );
    strict_doc_scanned.set(
        "_rels/.rels",
        r#"<?xml version="1.0" encoding="UTF-8"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/main.xml"/></Relationships>"#,
    );
    strict_doc_scanned.set("word/main.xml", document_xml("<w:p/>"));
    strict_doc_scanned.set("word/document.xml", strict_doc_xml);
    let strict_scanned_report = validate(&strict_doc_scanned);
    assert_eq!(strict_scanned_report.verdict, Verdict::Pass, "{strict_scanned_report:?}");
    assert!(!strict_scanned_report.findings.iter().any(|f| f.severity == Severity::Error), "{:?}", strict_scanned_report.findings);
    let strict_doc_dml: Vec<_> =
        strict_scanned_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE" && f.part.as_deref() == Some("word/document.xml")).collect();
    assert_eq!(strict_doc_dml.len(), 2, "Strict word/document.xml must report wR and hR: {strict_doc_dml:?}");
    for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
        let matching: Vec<_> = strict_doc_dml.iter().filter(|f| f.message.contains(attr)).collect();
        assert_eq!(matching.len(), 1, "expected exactly one DML-COORDINATE finding for {attr}: {strict_doc_dml:?}");
        assert_eq!((matching[0].severity, matching[0].evidence), (Severity::Warning, Evidence::Observed), "{attr}: {:?}", matching[0]);
    }
}

#[test]
fn dml_coordinate_signature_8_corpus_shape_fails_and_integer_twin_passes() {
    // Regression fixture matching the corpus signature-8 shape (d60c276dc845):
    // a wps custom-geometry shape inside mc:AlternateContent / selected mc:Choice Requires="wps"
    // with four a:arcTo elements carrying fractional wR/hR radii and a VML mc:Fallback.
    let build = |radius: &str| {
        let mut doc = Doc::minimal();
        doc.set(
            "word/document.xml",
            document_xml(&format!(
                r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                        xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                        xmlns:v="urn:schemas-microsoft-com:vml">
                  <w:r>
                    <mc:AlternateContent>
                      <mc:Choice Requires="wps">
                        <w:drawing><wp:inline><wp:extent cx="100000" cy="100000"/><wp:docPr id="1" name="RoundedBox"/>
                          <a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
                            <wps:wsp><wps:spPr>
                              <a:custGeom><a:avLst/><a:gdLst/><a:ahLst/><a:cxnLst/><a:rect l="0" t="0" r="r" b="b"/>
                                <a:pathLst><a:path w="21600" h="21600">
                                  <a:moveTo><a:pt x="408" y="0"/></a:moveTo>
                                  <a:lnTo><a:pt x="21192" y="0"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="16200000" swAng="5400000"/>
                                  <a:lnTo><a:pt x="21600" y="21192"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="5400000"/>
                                  <a:lnTo><a:pt x="408" y="21600"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="5400000" swAng="5400000"/>
                                  <a:lnTo><a:pt x="0" y="408"/></a:lnTo>
                                  <a:arcTo wR="{radius}" hR="{radius}" stAng="10800000" swAng="5400000"/>
                                  <a:close/>
                                </a:path></a:pathLst>
                              </a:custGeom>
                            </wps:spPr><wps:bodyPr/></wps:wsp>
                          </a:graphicData></a:graphic>
                        </wp:inline></w:drawing>
                      </mc:Choice>
                      <mc:Fallback>
                        <w:pict><v:roundrect style="width:10pt;height:10pt"/></w:pict>
                      </mc:Fallback>
                    </mc:AlternateContent>
                  </w:r>
                </w:p>"#
            )),
        );
        validate(&doc)
    };

    let failing = build("407.666666666667");
    assert_eq!(failing.verdict, Verdict::Fail, "{:?}", failing.findings);
    let dml: Vec<_> = failing.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(dml.len(), 8, "four arcTo elements x (wR, hR) = 8 findings: {dml:?}");
    assert!(dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{dml:?}");

    let passing = build("407");
    assert_eq!(passing.verdict, Verdict::Pass, "{:?}", passing.findings);
    assert!(passing.findings.is_empty(), "{:?}", passing.findings);
}

#[test]
fn dml_coordinate_unresolved_alternate_content_withholds_error() {
    let shape = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");

    // In a DOCTYPE-tolerated part (word/diagrams/layout1.xml), entity-obscured AlternateContent
    // selection must withhold DML-COORDINATE Error (Warning / MsDocumented only, no Error, never Fail).
    let run_diagram = |body: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
  <!ENTITY wpsns "http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  <!ENTITY req "wps">
  <!ENTITY plain " ">
  <!ENTITY choice '<mc:Choice Requires="wps"><a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:arcTo wR="407" hR="407" stAng="0" swAng="cd4"/></a:path></a:pathLst></a:custGeom></mc:Choice>'>
]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
               xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
               xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  {body}
</dgm:layoutDef>"#
        );
        let mut doc = Doc::minimal();
        doc.set("word/diagrams/layout1.xml", xml);
        validate(&doc)
    };

    for (label, body) in [
        (
            "unresolved AlternateContent with bad Choice",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved AlternateContent with bad Fallback",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        ("unresolved AlternateContent with direct bad geometry", format!(r#"<mc:AlternateContent xmlns:mc="&mcns;">{bad}</mc:AlternateContent>"#)),
        (
            "unresolved AlternateContent with literal-mc Choice child",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved outer AlternateContent wrapping resolved selected inner AlternateContent",
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps"><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with unresolved Choice before Fallback",
            format!(
                r#"<mc:AlternateContent><q:Choice xmlns:q="&mcns;" Requires="wps">{ok}</q:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with entity-obscured Requires prefix before Fallback",
            format!(
                r#"<mc:AlternateContent><mc:Choice xmlns:ewps="&wpsns;" Requires="ewps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "resolved AlternateContent with entity-obscured Requires value before Fallback",
            format!(r#"<mc:AlternateContent><mc:Choice Requires="&req;">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "resolved AlternateContent with leading Fallback before unresolved Choice",
            format!(
                r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><q:Choice xmlns:q="&mcns;" Requires="wps">{ok}</q:Choice></mc:AlternateContent>"#
            ),
        ),
        (
            "unclosed leading Fallback (malformed before AlternateContent close) flushes Warning without Error",
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>"#),
        ),
    ] {
        let report = run_diagram(&body);
        assert_ne!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{label}: {:?}", report.findings);
        let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
        assert_eq!(dml.len(), 2, "{label}: {dml:?}");
        for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
            let matching: Vec<_> = dml.iter().filter(|f| f.message.contains(attr)).collect();
            assert_eq!(matching.len(), 1, "{label}/{attr}: {dml:?}");
            assert_eq!(
                (matching[0].severity, matching[0].evidence),
                (Severity::Warning, Evidence::MsDocumented),
                "{label}/{attr}: {:?}",
                matching[0]
            );
        }
    }

    // Leading mc:Fallback followed by a direct-child named entity whose replacement text contains
    // an mc:Choice leaves selection unproven: deferred leading-Fallback geometry grades Warning /
    // MsDocumented (never Error) and the package verdict is Incomplete from the unexamined entity.
    let entity_choice = run_diagram(&format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>&choice;</mc:AlternateContent>"#));
    assert_eq!(entity_choice.verdict, Verdict::Incomplete, "{:?}", entity_choice.findings);
    assert!(!entity_choice.findings.iter().any(|f| f.severity == Severity::Error), "{:?}", entity_choice.findings);
    let ent_dml: Vec<_> = entity_choice.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(ent_dml.len(), 2, "{ent_dml:?}");
    assert!(ent_dml.iter().all(|f| f.severity == Severity::Warning && f.evidence == Evidence::MsDocumented), "{ent_dml:?}");

    // Control: the same shape with a fully examined plain-text entity keeps Error / Observed and Fails.
    let plain_entity = run_diagram(&format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>&plain;</mc:AlternateContent>"#));
    assert_eq!(plain_entity.verdict, Verdict::Fail, "{:?}", plain_entity.findings);
    let plain_dml: Vec<_> = plain_entity.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(plain_dml.len(), 2, "{plain_dml:?}");
    assert!(plain_dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{plain_dml:?}");

    // Established selection in the same DOCTYPE-tolerated part still emits Error / Observed and Fails.
    let established = run_diagram(&format!(
        r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
    ));
    assert_eq!(established.verdict, Verdict::Fail, "{:?}", established.findings);
    let est_dml: Vec<_> = established.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(est_dml.len(), 2, "{est_dml:?}");
    assert!(est_dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{est_dml:?}");
}

#[test]
fn dml_coordinate_leading_fallback_then_entity_choice_in_rels_part_is_not_selected() {
    // A relationships part expands entities for coverage but never evaluates mc: branch selection,
    // so a leading Fallback followed by an entity that expands to an mc:Choice must stay a
    // Warning, as the same Choice written inline does.
    let bad = r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:arcTo wR="407.5" hR="407.5" stAng="0" swAng="cd4"/></a:path></a:pathLst></a:custGeom>"#;
    let run_rels = |entity: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE Relationships [
  <!ENTITY choice '<mc:Choice Requires="wps"/>'>
]>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
               xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
               xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  <mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>{entity}</mc:AlternateContent>
</Relationships>"#
        );
        let mut doc = Doc::minimal();
        doc.set("word/_rels/footnotes.xml.rels", xml);
        validate(&doc)
    };
    let dml_grades =
        |report: &Report| report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").map(|f| (f.severity, f.evidence)).collect::<Vec<_>>();
    let with_entity = dml_grades(&run_rels("&choice;"));
    let inline = dml_grades(&run_rels(r#"<mc:Choice Requires="wps"/>"#));
    assert!(!with_entity.is_empty(), "the entity case must reach the DML scanner");
    assert!(
        with_entity.iter().all(|&(severity, evidence)| severity == Severity::Warning && evidence == Evidence::MsDocumented),
        "an entity-expanded Choice must keep the leading Fallback unproven: {with_entity:?}"
    );
    assert_eq!(with_entity, inline, "an entity-expanded Choice must grade like the same Choice written inline");
    // Control: with no entity the same leading Fallback closes alone and reaches Error.
    let plain = dml_grades(&run_rels(""));
    assert!(!plain.is_empty() && plain.iter().all(|&(severity, _)| severity == Severity::Error), "control: {plain:?}");
}

#[test]
fn dml_coordinate_alternate_content_entity_scope_and_nesting() {
    let shape = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");
    let inner_bad = shape("507.5");

    let run_diagram = |doctype: &str, body: &str| {
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
{doctype}
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram"
               xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
               xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
               xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape">
  {body}
</dgm:layoutDef>"#
        );
        let mut doc = Doc::minimal();
        doc.set("word/diagrams/layout1.xml", xml);
        validate(&doc)
    };

    let internal_dtd = r#"<!DOCTYPE dgm:layoutDef [
  <!ENTITY choice '<mc:Choice Requires="wps"><a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:arcTo wR="407" hR="407" stAng="0" swAng="cd4"/></a:path></a:pathLst></a:custGeom></mc:Choice>'>
]>"#;
    let external_dtd = r#"<!DOCTYPE dgm:layoutDef SYSTEM "ext.dtd">"#;

    // Direct-child unexamined entities poison only the open AlternateContent block forward
    // (never Error; Warning / MsDocumented + Incomplete), including external DOCTYPE subsets,
    // forward poisoning before a Supported Choice, outer blocks wrapping nested pending Fallbacks,
    // and repeated unexamined entities after an earlier entity in the part.
    for (label, dtd, body) in [
        (
            "direct-child unexamined entity before Supported Choice",
            internal_dtd,
            format!(
                r#"<mc:AlternateContent>&choice;<mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "nested pending leading Fallback poisoned by outer block's direct-child unexamined entity",
            internal_dtd,
            format!(
                r#"<mc:AlternateContent><mc:Fallback><mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback>&choice;</mc:AlternateContent>"#
            ),
        ),
        (
            "direct-child unexamined entity after an earlier unexamined entity in the part",
            internal_dtd,
            format!(r#"&choice;<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>&choice;</mc:AlternateContent>"#),
        ),
        (
            "direct-child entity from an unresolvable external DOCTYPE subset after leading Fallback",
            external_dtd,
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback>&extchoice;</mc:AlternateContent>"#),
        ),
    ] {
        let report = run_diagram(dtd, &body);
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {:?}", report.findings);
        assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{label}: {:?}", report.findings);
        let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
        assert_eq!(dml.len(), 2, "{label}: {dml:?}");
        assert!(dml.iter().all(|f| f.severity == Severity::Warning && f.evidence == Evidence::MsDocumented), "{label}: {dml:?}");
    }

    // Controls: unexamined entities outside the AlternateContent block, nested inside mc:Fallback
    // (not a direct child of AlternateContent), or after an already-established Supported Choice
    // must keep the measured Error / Observed grading.
    for (label, body) in [
        (
            "unexamined entity before closed leading-Fallback block",
            format!(r#"&choice;<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "unexamined entity after closed leading-Fallback block",
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>&choice;"#),
        ),
        (
            "unexamined entity nested inside leading Fallback",
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}&choice;</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "established Supported Choice before direct-child unexamined entity",
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice>&choice;<mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
    ] {
        let report = run_diagram(internal_dtd, &body);
        assert_eq!(report.verdict, Verdict::Fail, "{label}: {:?}", report.findings);
        let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
        assert_eq!(dml.len(), 2, "{label}: {dml:?}");
        assert!(dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{label}: {dml:?}");
    }

    // Forward-only control: after a definitively selected Supported Choice, a direct-child
    // unexamined entity does not unset selection, so a trailing mc:Fallback stays definitively
    // unselected (Warning / Observed, not MsDocumented), with Verdict::Incomplete from the entity.
    let unselected_after_entity = run_diagram(
        internal_dtd,
        &format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice>&choice;<mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
    );
    assert_eq!(unselected_after_entity.verdict, Verdict::Incomplete, "{:?}", unselected_after_entity.findings);
    let unsel_dml: Vec<_> = unselected_after_entity.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(unsel_dml.len(), 2, "{unsel_dml:?}");
    assert!(unsel_dml.iter().all(|f| f.severity == Severity::Warning && f.evidence == Evidence::Observed), "{unsel_dml:?}");

    // Nested-block isolation control: a direct-child unexamined entity inside an inner
    // AlternateContent affects only the inner block (inner leading-Fallback geometry -> Warning /
    // MsDocumented) while the outer block's own leading-Fallback geometry still grades Error /
    // Observed at outer block close.
    let nested_isolation = run_diagram(
        internal_dtd,
        &format!(
            r#"<mc:AlternateContent><mc:Fallback>{bad}<mc:AlternateContent><mc:Fallback>{inner_bad}</mc:Fallback>&choice;</mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
        ),
    );
    assert_eq!(nested_isolation.verdict, Verdict::Fail, "{:?}", nested_isolation.findings);
    let nested_dml: Vec<_> = nested_isolation.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
    assert_eq!(nested_dml.len(), 4, "{nested_dml:?}");
    let outer_dml: Vec<_> = nested_dml.iter().filter(|f| f.message.contains("407.666666666667")).collect();
    let inner_dml: Vec<_> = nested_dml.iter().filter(|f| f.message.contains("507.5")).collect();
    assert_eq!(outer_dml.len(), 2, "{nested_dml:?}");
    assert_eq!(inner_dml.len(), 2, "{nested_dml:?}");
    assert!(outer_dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{outer_dml:?}");
    assert!(inner_dml.iter().all(|f| f.severity == Severity::Warning && f.evidence == Evidence::MsDocumented), "{inner_dml:?}");
}

#[test]
fn dml_coordinate_profile_branch_decision_table() {
    #[derive(Clone, Copy)]
    enum ProfileKind {
        Transitional,
        Strict,
        Unresolved,
    }
    #[derive(Clone, Copy)]
    enum BranchKind {
        SupportedSelected,
        Bare,
        Unselected,
        Unresolved,
    }

    let shape = |radius: &str| {
        format!(
            r#"<a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo>
            <a:arcTo wR="{radius}" hR="{radius}" stAng="0" swAng="cd4"/>
            </a:path></a:pathLst></a:custGeom>"#
        )
    };
    let ok = shape("407");
    let bad = shape("407.666666666667");

    let common_ns = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"
                xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main"
                xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"
                xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"
                xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml"
                xmlns:future2099="http://schemas.microsoft.com/office/word/2099/wordprocessingShape""#;

    let wrap_profile = |profile_label: &str, body: &str| -> String {
        match profile_label {
            "transitional" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="http://schemas.openxmlformats.org/drawingml/2006/diagram" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "strict" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="http://purl.oclc.org/ooxml/drawingml/diagram" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "unresolved-entity-prefix" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE dgm:layoutDef [
  <!ENTITY dgmns "http://schemas.openxmlformats.org/drawingml/2006/diagram">
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<dgm:layoutDef xmlns:dgm="&dgmns;" {common_ns}>
  {body}
</dgm:layoutDef>"#
            ),
            "unresolved-entity-default" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE layoutDef [
  <!ENTITY dgmns "http://schemas.openxmlformats.org/drawingml/2006/diagram">
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<layoutDef xmlns="&dgmns;" {common_ns}>
  {body}
</layoutDef>"#
            ),
            "unresolved-unbound-root" => format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE layoutDef [
  <!ENTITY mcns "http://schemas.openxmlformats.org/markup-compatibility/2006">
]>
<layoutDef {common_ns}>
  {body}
</layoutDef>"#
            ),
            other => panic!("unexpected profile label: {other}"),
        }
    };

    let profiles = [
        ("transitional", ProfileKind::Transitional),
        ("strict", ProfileKind::Strict),
        ("unresolved-entity-prefix", ProfileKind::Unresolved),
        ("unresolved-entity-default", ProfileKind::Unresolved),
        ("unresolved-unbound-root", ProfileKind::Unresolved),
    ];

    let branches = [
        (
            "supported-selected: Choice Requires=wps",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: Choice Requires=w wps",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="w wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: Choice without Requires",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Choice>{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "supported-selected: choice-less Fallback",
            BranchKind::SupportedSelected,
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        ("bare: outside AlternateContent", BranchKind::Bare, bad.clone()),
        (
            "unselected: Fallback behind Supported Choice",
            BranchKind::Unselected,
            format!(r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#),
        ),
        (
            "unselected: second Choice behind Supported Choice",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Choice Requires="w14">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unselected: outer unselected Fallback wrapping inner unresolved AlternateContent",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback><mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unselected: outer unresolved AlternateContent wrapping inner unselected Fallback",
            BranchKind::Unselected,
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps"><mc:AlternateContent xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"><mc:Choice Requires="wps">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent></mc:Choice></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: later Choice naming supported capability after unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: Fallback behind unlisted Choice",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent><mc:Choice Requires="future2099">{ok}</mc:Choice><mc:Fallback>{bad}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
        (
            "unresolved: Fallback-first before Supported Choice",
            BranchKind::Unresolved,
            format!(r#"<mc:AlternateContent><mc:Fallback>{bad}</mc:Fallback><mc:Choice Requires="wps">{ok}</mc:Choice></mc:AlternateContent>"#),
        ),
        (
            "unresolved: entity-obscured AlternateContent",
            BranchKind::Unresolved,
            format!(
                r#"<mc:AlternateContent xmlns:mc="&mcns;"><mc:Choice Requires="wps">{bad}</mc:Choice><mc:Fallback>{ok}</mc:Fallback></mc:AlternateContent>"#
            ),
        ),
    ];

    for (profile_label, profile_kind) in profiles {
        for (branch_label, branch_kind, body) in &branches {
            let xml = wrap_profile(profile_label, body);
            let mut doc = Doc::minimal();
            doc.set("word/diagrams/layout1.xml", xml);
            let report = validate(&doc);

            let (want_sev, want_ev) = match (profile_kind, branch_kind) {
                (ProfileKind::Transitional, BranchKind::SupportedSelected | BranchKind::Bare) => (Severity::Error, Evidence::Observed),
                (ProfileKind::Strict, _)
                | (_, BranchKind::Unselected)
                | (ProfileKind::Unresolved, BranchKind::SupportedSelected | BranchKind::Bare) => (Severity::Warning, Evidence::Observed),
                (ProfileKind::Transitional | ProfileKind::Unresolved, BranchKind::Unresolved) => (Severity::Warning, Evidence::MsDocumented),
            };

            if want_sev == Severity::Error {
                assert_eq!(report.verdict, Verdict::Fail, "{profile_label} x {branch_label}: {:?}", report.findings);
            } else {
                assert_ne!(report.verdict, Verdict::Fail, "{profile_label} x {branch_label}: {:?}", report.findings);
                assert!(!report.findings.iter().any(|f| f.severity == Severity::Error), "{profile_label} x {branch_label}: {:?}", report.findings);
            }

            let dml: Vec<_> = report.findings.iter().filter(|f| f.rule == "DML-COORDINATE").collect();
            assert_eq!(dml.len(), 2, "{profile_label} x {branch_label}: {dml:?}");
            for attr in ["arcTo attribute wR", "arcTo attribute hR"] {
                let matching: Vec<_> = dml.iter().filter(|f| f.message.contains(attr)).collect();
                assert_eq!(matching.len(), 1, "{profile_label} x {branch_label} / {attr}: {dml:?}");
                assert_eq!(
                    (matching[0].severity, matching[0].evidence),
                    (want_sev, want_ev),
                    "{profile_label} x {branch_label} / {attr}: {:?}",
                    matching[0]
                );
            }
        }
    }
}

#[test]
fn alternate_content_coverage_note_names_skipping_checks() {
    let mut doc = Doc::minimal();
    doc.set_document(
        r#"<w:p><mc:AlternateContent><mc:Choice Requires="w"><w:r><w:t>a</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>b</w:t></w:r></mc:Fallback></mc:AlternateContent></w:p>"#,
    );
    let report = validate(&doc);
    assert_eq!(report.verdict, Verdict::Pass, "{:?}", report.findings);
    let expected = "word/document.xml contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing";
    assert!(
        report.coverage_notes.iter().any(|note| note == expected),
        "expected scoped AlternateContent coverage note, got: {:?}",
        report.coverage_notes
    );
    assert!(
        !report.coverage_notes.iter().any(|note| note.contains("its contents were skipped")),
        "coverage note must not claim contents were skipped wholesale: {:?}",
        report.coverage_notes
    );
}

#[test]
fn dml_coordinate_fallback_finding_and_alternate_content_note_agree() {
    let expected_note = "word/document.xml contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing";

    // Leading mc:Fallback carrying fractional DML geometry produces DML-COORDINATE Error findings
    // from the branch contents alongside the scoped coverage note.
    let mut leading_fallback = Doc::minimal();
    leading_fallback.set(
        "word/document.xml",
        document_xml(
            r#"<w:p xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:wps="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><w:r><mc:AlternateContent><mc:Fallback><w:drawing><wp:inline><wp:extent cx="100" cy="100"/><wp:docPr id="1" name="Shape"/><a:graphic><a:graphicData uri="http://schemas.microsoft.com/office/word/2010/wordprocessingShape"><wps:wsp><wps:spPr><a:custGeom><a:pathLst><a:path w="100" h="100"><a:moveTo><a:pt x="0" y="0"/></a:moveTo><a:arcTo wR="407.666666666667" hR="407.666666666667" stAng="0" swAng="cd4"/></a:path></a:pathLst></a:custGeom></wps:spPr><wps:bodyPr/></wps:wsp></a:graphicData></a:graphic></wp:inline></w:drawing></mc:Fallback></mc:AlternateContent></w:r></w:p>"#,
        ),
    );
    let leading_report = validate(&leading_fallback);
    assert_eq!(leading_report.verdict, Verdict::Fail, "{:?}", leading_report.findings);
    let leading_dml: Vec<_> =
        leading_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE" && f.part.as_deref() == Some("word/document.xml")).collect();
    assert_eq!(leading_dml.len(), 2, "{leading_dml:?}");
    assert!(leading_dml.iter().all(|f| f.severity == Severity::Error && f.evidence == Evidence::Observed), "{leading_dml:?}");
    assert!(leading_report.coverage_notes.iter().any(|note| note == expected_note), "{:?}", leading_report.coverage_notes);
    assert!(!leading_report.coverage_notes.iter().any(|note| note.contains("its contents were skipped")), "{:?}", leading_report.coverage_notes);

    // Calibration fixture 29 (fractional DML geometry in mc:Fallback behind a supported mc:Choice)
    // likewise emits DML-COORDINATE findings alongside the scoped coverage note.
    let fixture_report = validate_bytes(include_bytes!("../../corpus/calibration/29-dml-fallback-fractional.docx"));
    assert_eq!(fixture_report.verdict, Verdict::Pass, "{:?}", fixture_report.findings);
    let fixture_dml: Vec<_> =
        fixture_report.findings.iter().filter(|f| f.rule == "DML-COORDINATE" && f.part.as_deref() == Some("word/document.xml")).collect();
    assert_eq!(fixture_dml.len(), 2, "{fixture_dml:?}");
    assert!(fixture_dml.iter().all(|f| f.severity == Severity::Warning && f.evidence == Evidence::Observed), "{fixture_dml:?}");
    assert!(fixture_report.coverage_notes.iter().any(|note| note == expected_note), "{:?}", fixture_report.coverage_notes);
    assert!(!fixture_report.coverage_notes.iter().any(|note| note.contains("its contents were skipped")), "{:?}", fixture_report.coverage_notes);
}

#[test]
fn entity_mc_namespace_style_num_id_and_alternate_content_note_coexist() {
    let build_doc = |mc_binding: &str| {
        let mut d = Doc::minimal();
        d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/numbering.xml", CT_NUMBERING), ("/word/styles.xml", CT_STYLES)]));
        d.set(
            "word/numbering.xml",
            format!(
                r#"<?xml version="1.0"?><w:numbering xmlns:w="{W_NS}"><w:abstractNum w:abstractNumId="0"/><w:num w:numId="1"><w:abstractNumId w:val="0"/></w:num></w:numbering>"#
            ),
        );
        d.set(
            "word/styles.xml",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE w:styles [<!ENTITY mcns "{MC_NS}">]><w:styles xmlns:w="{W_NS}" xmlns:mc="{mc_binding}"><w:style w:type="paragraph" w:styleId="List"><w:pPr><mc:AlternateContent><mc:Choice Requires="w"><w:numPr><w:numId w:val="99"/></w:numPr></mc:Choice></mc:AlternateContent><w:numPr><w:numId w:val="98"/></w:numPr></w:pPr></w:style></w:styles>"#
            ),
        );
        d.set_doc_rels(concat!(
            r#"<Relationship Id="rN" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/numbering" Target="numbering.xml"/>"#,
            r#"<Relationship Id="rS" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>"#,
        ));
        d
    };

    // Entity-valued xmlns:mc="&mcns;" is unresolved for the auxiliary styles parser, so
    // NUM-DANGLING reports both the post-block reference (98) and the branch-only reference (99).
    let entity_report = validate(&build_doc("&mcns;"));
    let entity_num: Vec<&Finding> =
        entity_report.findings.iter().filter(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/styles.xml")).collect();
    assert_eq!(entity_num.len(), 2, "auxiliary styles parser reports both 98 and branch-only 99: {:?}", entity_report.findings);
    assert!(entity_num.iter().any(|f| f.message.contains("98")), "{entity_num:?}");
    assert!(entity_num.iter().any(|f| f.message.contains("99")), "{entity_num:?}");

    // Control with the literal MC URI binding: auxiliary styles parser suppresses the resolved
    // mc:AlternateContent branch, so NUM-DANGLING reports only 98.
    let literal_report = validate(&build_doc(MC_NS));
    let literal_num: Vec<&Finding> =
        literal_report.findings.iter().filter(|f| f.rule == "NUM-DANGLING" && f.part.as_deref() == Some("word/styles.xml")).collect();
    assert_eq!(literal_num.len(), 1, "literal MC URI binding suppresses branch-only 99: {:?}", literal_report.findings);
    assert!(literal_num[0].message.contains("98"), "{}", literal_num[0].message);
    assert!(!literal_num.iter().any(|f| f.message.contains("99")), "{literal_num:?}");

    // The main-scan-scoped coverage note coexists with the auxiliary NUM-DANGLING finding without
    // contradicting it.
    let expected_note = "word/styles.xml contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing";
    assert!(
        entity_report.coverage_notes.iter().any(|note| note == expected_note),
        "entity binding expected main-scan-scoped note, got: {:?}",
        entity_report.coverage_notes
    );
    assert!(
        literal_report.coverage_notes.iter().any(|note| note == expected_note),
        "literal binding expected main-scan-scoped note, got: {:?}",
        literal_report.coverage_notes
    );
    assert!(!entity_report.coverage_notes.iter().any(|note| note.contains("its contents were skipped")), "{:?}", entity_report.coverage_notes);
    assert!(!literal_report.coverage_notes.iter().any(|note| note.contains("its contents were skipped")), "{:?}", literal_report.coverage_notes);
}

#[test]
fn unresolved_non_mc_alternate_content_note_uses_treated_as_wording() {
    let build_doc = |x_binding: &str| {
        let mut d = Doc::minimal();
        d.set(
            "word/document.xml",
            format!(
                r#"<?xml version="1.0"?><!DOCTYPE w:document [<!ENTITY inner "urn:other"><!ENTITY ns "&inner;">]><w:document xmlns:w="{W_NS}" xmlns:x="{x_binding}"><w:body><w:p><x:AlternateContent><w:r><w:t>a</w:t></w:r></x:AlternateContent></w:p></w:body></w:document>"#
            ),
        );
        d
    };

    // Control with the literal non-MC URI: the resolved namespace is not MC, so no
    // AlternateContent coverage note fires.
    let literal_report = validate(&build_doc("urn:other"));
    assert!(
        !literal_report.coverage_notes.iter().any(|note| note.contains("AlternateContent")),
        "literal non-MC URI must not emit an AlternateContent note, got: {:?}",
        literal_report.coverage_notes
    );

    // Entity-valued xmlns:x="&ns;" leaves the namespace unresolved even though &ns; expands (through
    // a chained entity, which is not a definite plain-text expansion) to
    // non-MC "urn:other". The main scan conservatively treats x:AlternateContent as MC and emits
    // the note with the "an element treated as mc:AlternateContent" wording.
    let entity_report = validate(&build_doc("&ns;"));
    let expected_note = "word/document.xml contains an element treated as mc:AlternateContent; the main XML scan skipped its branch contents for checks including relationship references, content-part types, structure and pairing";
    assert!(
        entity_report.coverage_notes.iter().any(|note| note == expected_note),
        "unresolved non-MC AlternateContent expected treated-as note, got: {:?}",
        entity_report.coverage_notes
    );
    assert!(
        !entity_report.coverage_notes.iter().any(|note| note.contains("contains mc:AlternateContent")),
        "coverage note must not overstate unresolved non-MC element as mc:AlternateContent: {:?}",
        entity_report.coverage_notes
    );
}

#[test]
fn rels_expand_content_entities_bom_multiplicity_matches_counted_slicing() {
    let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
        let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
        let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
    };
    let report_shape = |r: &Report| {
        (
            r.verdict,
            r.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.clone(), f.message.clone())).collect::<Vec<_>>(),
            r.coverage_notes.clone(),
            r.checks_run.clone(),
        )
    };

    // Part A: footnotes relationships part (internal-entity DOCTYPE is a tolerated Warning, so
    // slicing failures directly flip top-level verdicts between Pass, Fail, and Incomplete).
    let footnotes_rels_part = "word/notes/_rels/references.xml.rels";
    let make_footnotes_report = |raw_rels: Vec<u8>| {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(
            r#"<Relationship Id="rNote" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="notes/references.xml"/>"#,
        );
        doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/notes/references.xml", CT_FOOTNOTES)]));
        doc.set("word/notes/references.xml", format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/media/note.png", b"\x89PNG\r\n\x1a\n".to_vec());
        doc.set(footnotes_rels_part, raw_rels);
        validate(&doc)
    };
    let rels_doc = |prolog: &str, target: &str| {
        let rel = format!(
            r#"<Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{target}"/>"#
        );
        format!(
            r#"{prolog}<!DOCTYPE Relationships [<!ENTITY r '{rel}'>]><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">&r;</Relationships>"#
        )
    };

    let footnote_cases = [
        ("bare doctype valid", rels_doc("", "../media/note.png"), Verdict::Pass, false),
        ("bare doctype dangling", rels_doc("", "../media/miss.png"), Verdict::Fail, true),
        ("xml decl valid", rels_doc(r#"<?xml version="1.0" encoding="UTF-8"?>"#, "../media/note.png"), Verdict::Pass, false),
        ("xml decl dangling", rels_doc(r#"<?xml version="1.0" encoding="UTF-8"?>"#, "../media/miss.png"), Verdict::Fail, true),
        ("comment prolog valid", rels_doc("<!-- prolog -->", "../media/note.png"), Verdict::Pass, false),
        ("multibyte pi valid", rels_doc("<?pi \u{2026}?>", "../media/note.png"), Verdict::Pass, false),
        ("multibyte pi dangling", rels_doc("<?pi \u{2026}?>", "../media/miss.png"), Verdict::Fail, true),
        ("leading lf valid", rels_doc("\n", "../media/note.png"), Verdict::Pass, false),
    ];

    for (label, xml, expect_verdict, expect_dangling) in &footnote_cases {
        let plain = make_footnotes_report(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, *expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.findings.iter().any(|f| f.rule == "REL-DANGLING"), *expect_dangling, "{label} plain: {plain:?}");
        assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);
        let dt = assert_finding(&plain, "XML-DOCTYPE", Some(footnotes_rels_part));
        assert_eq!((dt.severity, dt.evidence), (Severity::Warning, Evidence::ByConstruction));

        let utf16_baselines = xml.contains(r#"encoding="UTF-8""#).then(|| {
            let variants = encode_variants(xml, 0);
            let le = make_footnotes_report(variants[1].1.clone());
            let be = make_footnotes_report(variants[2].1.clone());
            for (enc_label, rep) in [("UTF-16LE", &le), ("UTF-16BE", &be)] {
                let expected_verdict = if plain.verdict == Verdict::Fail { Verdict::Fail } else { Verdict::Incomplete };
                assert_eq!(rep.verdict, expected_verdict, "{label} ({enc_label}): {rep:?}");
                assert_eq!(rep.findings, plain.findings, "{label} ({enc_label}) findings mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{label} ({enc_label}) checks_run mismatch");
                assert_eq!(rep.coverage_notes.len(), plain.coverage_notes.len() + 1, "{label} ({enc_label}) notes: {:?}", rep.coverage_notes);
                assert!(
                    rep.coverage_notes.iter().any(|n| n.contains(footnotes_rels_part)
                        && n.contains("UTF-8")
                        && n.contains(enc_label)
                        && n.contains("encoding disagreement")),
                    "{label} ({enc_label}) notes: {:?}",
                    rep.coverage_notes
                );
            }
            (le, be)
        });

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(xml, bom_count) {
                let rep = make_footnotes_report(bytes.clone());
                if bom_count == 0 && enc != "utf8" && !xml.starts_with('<') {
                    // Accepted limitation under the scope cut: BOM-less UTF-16 with leading
                    // whitespace takes the UTF-8 fallback (safe-direction failure matching raw
                    // 1-BOM UTF-8).
                    let raw_utf8 = make_footnotes_report([[0xEF, 0xBB, 0xBF].as_slice(), &bytes].concat());
                    assert_eq!(report_shape(&rep), report_shape(&raw_utf8), "{label} fallback ({enc}, bom=0)");
                    assert_eq!(rep.verdict, Verdict::Fail, "{label} fallback must fail safely ({enc}, bom=0)");
                } else {
                    let expected = match (enc, &utf16_baselines) {
                        ("utf16le", Some((le, _))) => le,
                        ("utf16be", Some((_, be))) => be,
                        _ => &plain,
                    };
                    assert_eq!(report_shape(&rep), report_shape(expected), "{label} ({enc}, bom={bom_count})");
                }
            }
        }
    }

    // Three BOMs remain XML-MALFORMED with unexpanded-entity / unexamined-declarations loss
    // identically across encodings (the 3rd BOM is never silently stripped by expansion).
    for (label, xml) in [("bare", &footnote_cases[0].1), ("xml decl", &footnote_cases[2].1)] {
        let variants = encode_variants(xml, 3);
        let first = make_footnotes_report(variants[0].1.clone());
        assert_finding(&first, "XML-MALFORMED", Some(footnotes_rels_part));
        assert!(
            first.coverage_notes.iter().any(|n| n.contains("declarations were not fully examined")),
            "{label} bom=3 should keep unexamined-declarations note: {:?}",
            first.coverage_notes
        );
        for (enc, bytes) in variants.into_iter().skip(1) {
            let rep = make_footnotes_report(bytes);
            assert_eq!(report_shape(&rep), report_shape(&first), "{label} bom=3 ({enc})");
        }
    }

    // Part B: `_rels/.rels` with entity-supplied core-properties relationship. A bare DOCTYPE
    // mis-slice (`>]>`) flips `inventory_complete` to false, withholding `COREPROP-TIMESTAMP`.
    let make_core_report = |raw_rels: Vec<u8>, modified: &str| {
        let mut doc = Doc::minimal();
        let core_xml = format!(
            concat!(
                r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
                r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
                r#"<dcterms:modified xsi:type="dcterms:W3CDTF">{modified}</dcterms:modified>"#,
                r#"</cp:coreProperties>"#,
            ),
            modified = modified
        );
        doc.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml);
        doc.set("_rels/.rels", raw_rels);
        validate(&doc)
    };
    let root_rels_doc = |prolog: &str| {
        let core_rel = format!(r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#);
        format!(
            concat!(
                r#"{prolog}<!DOCTYPE Relationships [<!ENTITY core '{core_rel}'>]>"#,
                r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
                r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
                r#"&core;</Relationships>"#,
            ),
            prolog = prolog,
            core_rel = core_rel,
        )
    };

    for (label, prolog, modified, expect_ts_finding) in [
        ("root bare doctype refused core", "", "garbage", true),
        ("root bare doctype clean core", "", "2026-12-02T15:04:05Z", false),
        ("root xml decl refused core", r#"<?xml version="1.0" encoding="UTF-8"?>"#, "garbage", true),
    ] {
        let xml = root_rels_doc(prolog);
        let plain = make_core_report(xml.as_bytes().to_vec(), modified);
        assert!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), "{label} plain: {plain:?}");
        assert_eq!(plain.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), expect_ts_finding, "{label} plain: {plain:?}");
        assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);

        let utf16_baselines = xml.contains(r#"encoding="UTF-8""#).then(|| {
            let variants = encode_variants(&xml, 0);
            let le = make_core_report(variants[1].1.clone(), modified);
            let be = make_core_report(variants[2].1.clone(), modified);
            for (enc_label, rep) in [("UTF-16LE", &le), ("UTF-16BE", &be)] {
                let expected_verdict = if plain.verdict == Verdict::Fail { Verdict::Fail } else { Verdict::Incomplete };
                assert_eq!(rep.verdict, expected_verdict, "{label} ({enc_label}): {rep:?}");
                assert_eq!(rep.findings, plain.findings, "{label} ({enc_label}) findings mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{label} ({enc_label}) checks_run mismatch");
                assert_eq!(rep.coverage_notes.len(), plain.coverage_notes.len() + 1, "{label} ({enc_label}) notes: {:?}", rep.coverage_notes);
                assert!(
                    rep.coverage_notes
                        .iter()
                        .any(|n| n.contains("_rels/.rels") && n.contains("UTF-8") && n.contains(enc_label) && n.contains("encoding disagreement")),
                    "{label} ({enc_label}) notes: {:?}",
                    rep.coverage_notes
                );
            }
            (le, be)
        });

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(&xml, bom_count) {
                let rep = make_core_report(bytes, modified);
                let expected = match (enc, &utf16_baselines) {
                    ("utf16le", Some((le, _))) => le,
                    ("utf16be", Some((_, be))) => be,
                    _ => &plain,
                };
                assert_eq!(report_shape(&rep), report_shape(expected), "{label} ({enc}, bom={bom_count})");
            }
        }
    }

    // Three BOMs on `_rels/.rels` remain XML-MALFORMED and withhold COREPROP-TIMESTAMP.
    for (enc, bytes) in encode_variants(&root_rels_doc(""), 3) {
        let rep = make_core_report(bytes, "garbage");
        assert_finding(&rep, "XML-MALFORMED", Some("_rels/.rels"));
        assert!(!rep.checks_run.contains(&"COREPROP-TIMESTAMP"), "root bom=3 ({enc}): {rep:?}");
    }
}

fn assert_utf16_utf8_disagreement_notes(label: &str, part: &str, enc_label: &str, actual: &[String], plain: &[String]) {
    let expected_decl = format!("{part} declares UTF-8");
    let expected_decoded = format!("decoded as {enc_label}");
    let mut remaining = actual.to_vec();
    let matches: Vec<usize> = remaining
        .iter()
        .enumerate()
        .filter_map(|(i, n)| (n.contains(&expected_decl) && n.contains(&expected_decoded) && n.contains("encoding disagreement")).then_some(i))
        .collect();
    assert_eq!(matches.len(), 1, "{label} ({enc_label}) expected exactly one encoding disagreement note for {part}: {actual:?}");
    remaining.remove(matches[0]);
    assert_eq!(remaining, plain, "{label} ({enc_label}) non-disagreement coverage_notes mismatch");
}

#[test]
fn rels_expand_content_entities_bom_multiplicity_matches_work_budget_boundary() {
    let encode_variants = |xml: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
        let utf8 = [0xEFu8, 0xBB, 0xBF].repeat(bom_count).into_iter().chain(xml.bytes()).collect();
        let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(xml.encode_utf16().flat_map(u16::to_be_bytes)).collect();
        [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
    };
    let report_shape = |r: &Report| {
        (
            r.verdict,
            r.findings.iter().map(|f| (f.rule, f.severity, f.evidence, f.part.clone(), f.message.clone())).collect::<Vec<_>>(),
            r.coverage_notes.clone(),
            r.checks_run.clone(),
        )
    };

    let footnotes_rels_part = "word/notes/_rels/references.xml.rels";
    let make_report = |raw_rels: Vec<u8>| {
        let mut doc = Doc::minimal();
        doc.set_doc_rels(
            r#"<Relationship Id="rNote" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="notes/references.xml"/>"#,
        );
        doc.set("[Content_Types].xml", content_types_xml(&[("png", "image/png")], &[("/word/notes/references.xml", CT_FOOTNOTES)]));
        doc.set("word/notes/references.xml", format!(r#"<w:footnotes xmlns:w="{W_NS}"/>"#));
        doc.set("word/media/note.png", b"\x89PNG\r\n\x1a\n".to_vec());
        doc.set(footnotes_rels_part, raw_rels);
        validate(&doc)
    };

    let payload = " ".repeat(1090);
    let refs = "&a;".repeat(5);
    let build_at_delta = |prolog: &str, target: &str, delta: isize| {
        let rel = format!(
            r#"<Relationship Id="rImg" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/image" Target="{target}"/>"#
        );
        let doctype = format!(r#"<!DOCTYPE Relationships [<!ENTITY a "{payload}"><!ENTITY r '{rel}'>]>"#);
        let make_xml = |pad_body: usize| {
            let pad = " ".repeat(pad_body);
            format!(
                r#"{prolog}{doctype}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{pad}{refs}&r;</Relationships>"#
            )
        };
        let zero_pad = make_xml(0);
        let work_limit_at_zero = zero_pad.len() * 2 + 8192;
        let body_len_at_zero = zero_pad.len() - prolog.len() - doctype.len();
        let work_done_at_zero = prolog.len() + body_len_at_zero + 2 * 5 * payload.len() + 2 * rel.len();
        let margin_at_zero = isize::try_from(work_done_at_zero).unwrap() - isize::try_from(work_limit_at_zero).unwrap();
        let pad_body = usize::try_from(margin_at_zero - delta).unwrap();
        make_xml(pad_body)
    };

    let decl = r#"<?xml version="1.0" encoding="UTF-8"?>"#;
    let cases = [
        ("bare delta=0 valid (at budget)", "", "../media/note.png", 0, Verdict::Pass, false),
        ("bare delta=0 dangling (at budget)", "", "../media/miss.png", 0, Verdict::Fail, true),
        ("bare delta=+1 valid (exhausted)", "", "../media/note.png", 1, Verdict::Incomplete, false),
        ("bare delta=+1 dangling (exhausted)", "", "../media/miss.png", 1, Verdict::Incomplete, false),
        ("bare delta=+3 valid (base net slack edge)", "", "../media/note.png", 3, Verdict::Incomplete, false),
        ("bare delta=+3 dangling (base net slack edge)", "", "../media/miss.png", 3, Verdict::Incomplete, false),
        ("bare delta=+6 valid (raw +6 budget edge)", "", "../media/note.png", 6, Verdict::Incomplete, false),
        ("bare delta=+6 dangling (raw +6 budget edge)", "", "../media/miss.png", 6, Verdict::Incomplete, false),
        ("xml decl delta=0 valid (at budget)", decl, "../media/note.png", 0, Verdict::Pass, false),
        ("xml decl delta=+6 valid (raw +6 budget edge)", decl, "../media/note.png", 6, Verdict::Incomplete, false),
        ("lf delta=0 valid (at budget)", "\n", "../media/note.png", 0, Verdict::Pass, false),
        ("lf delta=+6 valid (raw +6 budget edge)", "\n", "../media/note.png", 6, Verdict::Incomplete, false),
    ];

    for (label, prolog, target, delta, expect_verdict, expect_dangling) in cases {
        let xml = build_at_delta(prolog, target, delta);
        let plain = make_report(xml.as_bytes().to_vec());
        assert_eq!(plain.verdict, expect_verdict, "{label} plain: {plain:?}");
        assert_eq!(plain.findings.iter().any(|f| f.rule == "REL-DANGLING"), expect_dangling, "{label} plain: {plain:?}");
        if delta > 0 {
            assert!(
                plain.coverage_notes.iter().any(|n| n.contains("was not expanded")),
                "{label} plain should note unexpanded entity: {:?}",
                plain.coverage_notes
            );
            assert!(
                plain.coverage_notes.iter().any(|n| n.contains("declarations were not fully examined")),
                "{label} plain should note unexamined declarations: {:?}",
                plain.coverage_notes
            );
        } else {
            assert!(plain.coverage_notes.is_empty(), "{label} plain notes: {:?}", plain.coverage_notes);
        }

        let utf16_baselines = xml.contains(r#"encoding="UTF-8""#).then(|| {
            let variants = encode_variants(&xml, 0);
            let le = make_report(variants[1].1.clone());
            let be = make_report(variants[2].1.clone());
            for (enc_label, rep) in [("UTF-16LE", &le), ("UTF-16BE", &be)] {
                let expected_verdict = if plain.verdict == Verdict::Fail { Verdict::Fail } else { Verdict::Incomplete };
                assert_eq!(rep.verdict, expected_verdict, "{label} ({enc_label}): {rep:?}");
                assert_eq!(rep.findings, plain.findings, "{label} ({enc_label}) findings mismatch");
                assert_eq!(rep.checks_run, plain.checks_run, "{label} ({enc_label}) checks_run mismatch");
                assert_eq!(rep.coverage_notes.len(), plain.coverage_notes.len() + 1, "{label} ({enc_label}) notes: {:?}", rep.coverage_notes);
                assert_utf16_utf8_disagreement_notes(label, footnotes_rels_part, enc_label, &rep.coverage_notes, &plain.coverage_notes);
            }
            (le, be)
        });

        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(&xml, bom_count) {
                let rep = make_report(bytes.clone());
                if bom_count == 0 && enc != "utf8" && !xml.starts_with('<') {
                    let raw_utf8 = make_report([[0xEF, 0xBB, 0xBF].as_slice(), &bytes].concat());
                    assert_eq!(report_shape(&rep), report_shape(&raw_utf8), "{label} fallback ({enc}, bom=0)");
                    assert_eq!(rep.verdict, Verdict::Fail, "{label} fallback must fail safely ({enc}, bom=0)");
                } else {
                    let expected = match (enc, &utf16_baselines) {
                        ("utf16le", Some((le, _))) => le,
                        ("utf16be", Some((_, be))) => be,
                        _ => &plain,
                    };
                    assert_eq!(report_shape(&rep), report_shape(expected), "{label} ({enc}, bom={bom_count})");
                }
            }
        }
    }

    // `_rels/.rels` at the exact entity-expansion budget boundary: COREPROP-TIMESTAMP selection
    // and findings must be BOM-count-invariant across 0, 1, and 2 BOMs.
    let make_core_report = |raw_rels: Vec<u8>| {
        let mut doc = Doc::minimal();
        let core_xml = concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties" "#,
            r#"xmlns:dcterms="http://purl.org/dc/terms/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">"#,
            r#"<dcterms:modified xsi:type="dcterms:W3CDTF">garbage</dcterms:modified>"#,
            r#"</cp:coreProperties>"#,
        );
        doc.add_with_override("docProps/core.xml", CT_CORE_PROPS, core_xml);
        doc.set("_rels/.rels", raw_rels);
        validate(&doc)
    };
    let build_root_at_delta = |delta: isize| {
        let main_rel = r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#;
        let core_rel = format!(r#"<Relationship Id="rId2" Type="{REL_CORE_PROPS}" Target="docProps/core.xml"/>"#);
        let doctype = format!(r#"<!DOCTYPE Relationships [<!ENTITY a "{payload}"><!ENTITY core '{core_rel}'>]>"#);
        let make_xml = |pad_body: usize| {
            let pad = " ".repeat(pad_body);
            format!(
                r#"{doctype}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">{main_rel}{pad}{refs}&core;</Relationships>"#
            )
        };
        let zero_pad = make_xml(0);
        let work_limit_at_zero = zero_pad.len() * 2 + 8192;
        let body_len_at_zero = zero_pad.len() - doctype.len();
        let work_done_at_zero = body_len_at_zero + 2 * 5 * payload.len() + 2 * core_rel.len();
        let margin_at_zero = isize::try_from(work_done_at_zero).unwrap() - isize::try_from(work_limit_at_zero).unwrap();
        let pad_body = usize::try_from(margin_at_zero - delta).unwrap();
        make_xml(pad_body)
    };
    for (label, delta, expect_checked) in
        [("root delta=0 (at budget)", 0, true), ("root delta=+1 (exhausted)", 1, false), ("root delta=+6 (raw +6 edge)", 6, false)]
    {
        let xml = build_root_at_delta(delta);
        let plain = make_core_report(xml.as_bytes().to_vec());
        assert_eq!(plain.checks_run.contains(&"COREPROP-TIMESTAMP"), expect_checked, "{label} plain: {plain:?}");
        assert_eq!(plain.findings.iter().any(|f| f.rule == "COREPROP-TIMESTAMP"), expect_checked, "{label} plain: {plain:?}");
        for bom_count in 0..=2 {
            for (enc, bytes) in encode_variants(&xml, bom_count) {
                let rep = make_core_report(bytes);
                assert_eq!(report_shape(&rep), report_shape(&plain), "{label} ({enc}, bom={bom_count})");
            }
        }
    }

    // Control: three BOMs remain XML-MALFORMED and agree across encodings.
    let xml = build_at_delta("", "../media/note.png", 0);
    let variants = encode_variants(&xml, 3);
    let first = make_report(variants[0].1.clone());
    assert_finding(&first, "XML-MALFORMED", Some(footnotes_rels_part));
    for (enc, bytes) in variants.into_iter().skip(1) {
        let rep = make_report(bytes);
        assert_eq!(report_shape(&rep), report_shape(&first), "budget bom=3 ({enc})");
    }
}
