//! Integration tests for `#8233` Sol B (closed six-row table, exact SHA-256 lookup, header-rule
//! withholding, priced surrender, and B4 verdict/report preservation).

use std::path::Path;

use wordcraft_validate::{
    INPUT_EXCEEDS_LIMIT_REASON, OUTSIDE_MEASURED_SCOPE_REASON, OUTSIDE_VERSION_ONLY_SCOPE_REASON, RowId, RowStatus, Verdict,
    format_header_withholding, sol_b_table, validate_bytes, validate_path,
};

use crate::common::Doc;

const DOS_TIME: u16 = 0;
const DOS_DATE: u16 = 0x21 | (1 << 5);
const PLAIN: u16 = 20;
const RAW_0314: u16 = 0x0314;
const UNIFORM_45: u16 = 0x002D;

/// Exact compressed payloads of the five synthetic minimal XML parts from the WordCraft
/// `measurements/8233-zip-version-needed/generate_fixtures.py` anchor package (all five fixtures
/// `V1`–`V5` share these exact compressed bytes and differ only in their `version_needed` fields).
const ANCHOR_PARTS: &[(&str, u32, u32, &[u8])] = &[
    (
        "[Content_Types].xml",
        0x1afb_8023,
        668,
        &[
            165, 82, 187, 78, 195, 48, 20, 221, 249, 10, 203, 107, 149, 56, 48, 32, 132, 146, 116, 224, 49, 66, 135, 242, 1, 150, 125, 147, 88, 248,
            37, 95, 183, 180, 127, 207, 117, 91, 58, 160, 80, 129, 24, 157, 243, 244, 137, 219, 229, 206, 89, 182, 133, 132, 38, 248, 142, 95, 215,
            13, 103, 224, 85, 208, 198, 143, 29, 127, 91, 63, 87, 119, 156, 97, 150, 94, 75, 27, 60, 116, 124, 15, 200, 151, 253, 85, 187, 222, 71,
            64, 70, 98, 143, 29, 159, 114, 142, 247, 66, 160, 154, 192, 73, 172, 67, 4, 79, 200, 16, 146, 147, 153, 142, 105, 20, 81, 170, 119, 57,
            130, 184, 105, 154, 91, 161, 130, 207, 224, 115, 149, 139, 7, 239, 219, 71, 24, 228, 198, 102, 246, 180, 163, 207, 199, 34, 9, 44, 114,
            246, 112, 36, 150, 172, 142, 203, 24, 173, 81, 50, 19, 46, 182, 94, 127, 75, 169, 78, 9, 53, 41, 15, 28, 156, 76, 196, 5, 17, 184, 152,
            77, 40, 200, 207, 1, 39, 221, 43, 45, 147, 140, 6, 182, 146, 41, 191, 72, 71, 44, 241, 17, 146, 22, 58, 168, 141, 35, 101, 125, 217, 102,
            166, 103, 24, 6, 163, 224, 172, 47, 110, 49, 5, 5, 136, 52, 185, 179, 245, 25, 113, 210, 248, 197, 133, 30, 68, 92, 165, 16, 145, 230,
            76, 240, 247, 30, 95, 123, 21, 117, 69, 13, 34, 164, 108, 0, 127, 149, 72, 214, 255, 190, 56, 148, 95, 161, 65, 207, 100, 139, 195, 227,
            234, 63, 1,
        ],
    ),
    (
        "_rels/.rels",
        0x56a8_166c,
        589,
        &[
            173, 146, 205, 74, 3, 65, 12, 128, 239, 62, 197, 144, 123, 119, 182, 21, 68, 164, 179, 189, 136, 208, 155, 72, 125, 128, 48, 147, 221,
            29, 186, 243, 67, 38, 173, 237, 219, 59, 136, 138, 149, 90, 122, 240, 56, 153, 228, 203, 151, 144, 229, 234, 16, 38, 181, 39, 46, 62, 69,
            3, 243, 166, 5, 69, 209, 38, 231, 227, 96, 224, 117, 243, 52, 187, 7, 85, 4, 163, 195, 41, 69, 50, 112, 164, 2, 171, 238, 102, 249, 66,
            19, 74, 173, 41, 163, 207, 69, 85, 72, 44, 6, 70, 145, 252, 160, 117, 177, 35, 5, 44, 77, 202, 20, 235, 79, 159, 56, 160, 212, 39, 15,
            58, 163, 221, 226, 64, 122, 209, 182, 119, 154, 127, 50, 160, 59, 97, 170, 181, 51, 192, 107, 55, 7, 181, 57, 102, 186, 134, 157, 250,
            222, 91, 122, 76, 118, 23, 40, 202, 153, 22, 191, 50, 42, 25, 121, 32, 49, 240, 150, 216, 105, 247, 25, 110, 42, 22, 244, 121, 155, 197,
            245, 54, 127, 79, 170, 3, 9, 58, 20, 212, 54, 49, 205, 50, 215, 106, 22, 95, 23, 251, 45, 84, 93, 158, 107, 184, 124, 100, 92, 18, 186,
            253, 207, 245, 208, 65, 40, 58, 114, 151, 149, 48, 231, 47, 35, 125, 114, 5, 221, 59,
        ],
    ),
    (
        "word/document.xml",
        0x10a5_cb94,
        431,
        &[
            141, 80, 77, 111, 194, 48, 12, 189, 239, 87, 68, 185, 67, 10, 98, 19, 170, 104, 185, 76, 187, 77, 154, 180, 237, 7, 132, 196, 109, 34,
            53, 113, 228, 152, 21, 246, 235, 151, 22, 80, 175, 187, 60, 127, 63, 251, 249, 112, 188, 132, 65, 252, 0, 101, 143, 177, 145, 155, 117,
            37, 5, 68, 131, 214, 199, 190, 145, 223, 95, 111, 171, 189, 20, 153, 117, 180, 122, 192, 8, 141, 188, 66, 150, 199, 246, 233, 48, 214,
            22, 205, 57, 64, 100, 81, 24, 98, 174, 199, 70, 58, 230, 84, 43, 149, 141, 131, 160, 243, 26, 19, 196, 82, 235, 144, 130, 230, 18, 82,
            175, 70, 36, 155, 8, 13, 228, 92, 22, 132, 65, 109, 171, 234, 69, 5, 237, 163, 188, 211, 208, 127, 104, 176, 235, 188, 129, 215, 251, 1,
            55, 18, 130, 65, 115, 17, 145, 157, 79, 89, 182, 229, 192, 19, 218, 235, 100, 211, 4, 52, 1, 183, 119, 165, 171, 8, 96, 193, 10, 29, 141,
            67, 18, 157, 191, 240, 153, 224, 160, 166, 150, 9, 105, 198, 121, 48, 131, 225, 143, 121, 58, 245, 159, 191, 98, 156, 132, 110, 182, 219,
            93, 121, 212, 88, 187, 226, 63, 239, 139, 175, 110, 13, 239, 154, 74, 150, 49, 149, 252, 238, 214, 66, 190, 119, 188, 132, 39, 100, 198,
            176, 196, 3, 116, 143, 170, 154, 151, 62, 246, 169, 135, 0, 181, 188, 186, 253, 3,
        ],
    ),
    (
        "docProps/core.xml",
        0x3041_f143,
        262,
        &[
            101, 206, 193, 106, 195, 48, 16, 4, 208, 123, 191, 66, 232, 30, 175, 157, 64, 9, 70, 118, 110, 61, 247, 208, 124, 192, 178, 218, 216,
            162, 210, 74, 72, 155, 146, 254, 125, 157, 82, 124, 233, 113, 152, 225, 49, 238, 242, 72, 209, 124, 113, 109, 33, 203, 100, 135, 174,
            183, 134, 133, 178, 15, 178, 76, 246, 250, 241, 118, 56, 91, 211, 20, 197, 99, 204, 194, 147, 253, 230, 102, 47, 243, 139, 163, 50, 82,
            174, 252, 94, 115, 225, 170, 129, 155, 217, 32, 105, 35, 149, 201, 174, 170, 101, 4, 104, 180, 114, 194, 214, 109, 11, 217, 202, 91, 174,
            9, 117, 139, 117, 129, 130, 244, 137, 11, 195, 177, 239, 95, 33, 177, 162, 71, 69, 120, 130, 135, 178, 139, 246, 143, 244, 180, 147, 229,
            94, 227, 47, 224, 9, 56, 114, 98, 209, 6, 67, 55, 128, 157, 157, 167, 81, 131, 70, 158, 207, 199, 211, 201, 160, 208, 154, 171, 185, 133,
            135, 222, 43, 59, 216, 91, 7, 255, 174, 207, 63,
        ],
    ),
    (
        "docProps/app.xml",
        0x8a85_a3ec,
        211,
        &[
            77, 142, 193, 10, 194, 48, 16, 68, 239, 126, 69, 200, 189, 77, 245, 32, 34, 105, 139, 32, 222, 68, 15, 138, 231, 144, 108, 109, 160, 217,
            13, 201, 42, 245, 239, 13, 30, 212, 227, 240, 102, 30, 163, 251, 57, 76, 226, 9, 41, 123, 194, 86, 46, 235, 70, 10, 64, 75, 206, 227,
            189, 149, 215, 203, 161, 218, 72, 145, 217, 160, 51, 19, 33, 180, 242, 5, 89, 246, 221, 66, 159, 19, 69, 72, 236, 33, 139, 98, 192, 220,
            202, 145, 57, 110, 149, 202, 118, 132, 96, 114, 93, 48, 22, 50, 80, 10, 134, 75, 76, 119, 69, 195, 224, 45, 236, 201, 62, 2, 32, 171, 85,
            211, 172, 21, 204, 12, 232, 192, 85, 241, 43, 148, 157, 222, 197, 56, 121, 107, 184, 156, 234, 142, 222, 38, 202, 52, 176, 56, 125, 246,
            226, 70, 201, 105, 245, 95, 209, 234, 119, 167, 123, 3,
        ],
    ),
];

fn build_anchor_zip(version_for: impl Fn(&str, bool) -> u16) -> Vec<u8> {
    let mut body = Vec::new();
    let mut central = Vec::new();
    for &(name, crc, raw_len, comp) in ANCHOR_PARTS {
        let name_b = name.as_bytes();
        let offset = u32::try_from(body.len()).unwrap_or(0);
        let comp_len = u32::try_from(comp.len()).unwrap_or(0);
        let name_len = u16::try_from(name_b.len()).unwrap_or(0);
        let local_ver = version_for(name, true);
        let central_ver = version_for(name, false);
        body.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        body.extend_from_slice(&local_ver.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(&8u16.to_le_bytes());
        body.extend_from_slice(&DOS_TIME.to_le_bytes());
        body.extend_from_slice(&DOS_DATE.to_le_bytes());
        body.extend_from_slice(&crc.to_le_bytes());
        body.extend_from_slice(&comp_len.to_le_bytes());
        body.extend_from_slice(&raw_len.to_le_bytes());
        body.extend_from_slice(&name_len.to_le_bytes());
        body.extend_from_slice(&0u16.to_le_bytes());
        body.extend_from_slice(name_b);
        body.extend_from_slice(comp);

        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&central_ver.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&DOS_TIME.to_le_bytes());
        central.extend_from_slice(&DOS_DATE.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&raw_len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let count = u16::try_from(ANCHOR_PARTS.len()).unwrap_or(0);
    let cd_size = u32::try_from(central.len()).unwrap_or(0);
    let cd_off = u32::try_from(body.len()).unwrap_or(0);
    let mut out = body;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn v1_r4_bytes() -> Vec<u8> {
    build_anchor_zip(|name, _| if name == "[Content_Types].xml" { RAW_0314 } else { PLAIN })
}

fn v2_central_normalized_bytes() -> Vec<u8> {
    build_anchor_zip(|name, local| if name == "[Content_Types].xml" && local { RAW_0314 } else { PLAIN })
}

fn v3_local_normalized_bytes() -> Vec<u8> {
    build_anchor_zip(|name, local| if name == "[Content_Types].xml" && !local { RAW_0314 } else { PLAIN })
}

fn v4_r5_bytes() -> Vec<u8> {
    build_anchor_zip(|_, _| PLAIN)
}

fn v5_r6_bytes() -> Vec<u8> {
    build_anchor_zip(|_, _| UNIFORM_45)
}

#[test]
fn closed_table_holds_only_six_pinned_rows_and_all_ship_withheld_after_step_0() {
    let table = sol_b_table();
    assert_eq!(table.len(), 6);
    assert_eq!(table.iter().map(|r| r.id).collect::<Vec<_>>(), vec![RowId::R1, RowId::R2, RowId::R3, RowId::R4, RowId::R5, RowId::R6]);
    // R1 has digest known, bytes lost; R2/R3 have no byte-exact identity; R4-R6 have 1667-byte pins.
    assert!(table[0].sha256.is_some() && table[0].byte_len.is_none());
    assert!(table[1].sha256.is_none() && table[1].byte_len.is_none());
    assert!(table[2].sha256.is_none() && table[2].byte_len.is_none());
    for row in &table[3..6] {
        assert!(row.sha256.is_some());
        assert_eq!(row.byte_len, Some(1667));
    }
    // Step 0 offline certification yielded 0/6 certified rows: every row ships Withheld.
    for row in table {
        assert!(matches!(row.status, RowStatus::Withheld(_)), "row {:?} must ship Withheld after Step 0", row.id);
    }
}

#[test]
fn production_withheld_rows_r4_r5_r6_hit_named_row_and_never_grade_or_pass() {
    for (row_label, bytes) in [("R4", v1_r4_bytes()), ("R5", v4_r5_bytes()), ("R6", v5_r6_bytes())] {
        assert_eq!(bytes.len(), 1667);
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Incomplete, "{row_label}: {report:?}");
        assert!(report.findings.is_empty(), "{row_label}: withheld row must emit no version finding: {report:?}");
        assert!(!report.checks_run.contains(&"PKG-ZIP-VERSION-NEEDED"), "{row_label}: {report:?}");
        assert!(!report.checks_run.contains(&"PKG-DUP-ENTRY"), "{row_label}: {report:?}");
        assert!(!report.checks_run.contains(&"PKG-CASE-COLLISION"), "{row_label}: {report:?}");
        assert_eq!(report.header_withholdings.len(), 3, "{row_label}: {report:?}");
        let ver = &report.header_withholdings[0];
        assert_eq!(ver.rule, "PKG-ZIP-VERSION-NEEDED");
        assert_eq!(ver.row, Some(row_label));
        assert!(ver.reason.contains("Step 0 offline certification incomplete"), "{row_label}: {}", ver.reason);
        for other in &report.header_withholdings[1..] {
            assert_eq!(other.row, Some(row_label));
            assert_eq!(other.reason, OUTSIDE_VERSION_ONLY_SCOPE_REASON);
        }
        // JSON serialization preserves all named header withholdings.
        let json = serde_json::to_value(&report).unwrap_or_default();
        assert_eq!(json["verdict"], "Incomplete");
        assert_eq!(json["header_withholdings"][0]["row"], row_label);
    }
}

#[test]
fn v2_and_v3_single_entry_analogues_are_not_substituted_for_r2_r3() {
    for (label, bytes) in [("V2-central-normalized", v2_central_normalized_bytes()), ("V3-local-normalized", v3_local_normalized_bytes())] {
        assert_eq!(bytes.len(), 1667);
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label}: {report:?}");
        assert_eq!(report.header_withholdings.len(), 3);
        for w in &report.header_withholdings {
            assert_eq!(w.row, None, "{label} must miss the closed table, never substitute for R2/R3: {w:?}");
            assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON);
        }
    }
}

#[test]
fn near_miss_one_byte_mutations_of_r4_r5_r6_miss_closed_table_and_withhold() {
    for (name, base) in [("R4/V1", v1_r4_bytes()), ("R5/V4", v4_r5_bytes()), ("R6/V5", v5_r6_bytes())] {
        // One-byte append, one-byte truncation, and single-byte flips (including the final EOCD comment byte).
        let mut appended = base.clone();
        appended.push(0x00);
        let mut truncated = base.clone();
        truncated.pop();
        let mut flipped_first = base.clone();
        flipped_first[0] ^= 0x01;
        let mut flipped_mid = base.clone();
        flipped_mid[base.len() / 2] ^= 0x01;
        let mut flipped_last = base.clone();
        if let Some(last) = flipped_last.last_mut() {
            *last ^= 0x01;
        }
        for (kind, bytes) in
            [("append", appended), ("truncate", truncated), ("flip-first", flipped_first), ("flip-mid", flipped_mid), ("flip-last", flipped_last)]
        {
            let report = validate_bytes(&bytes);
            assert_ne!(report.verdict, Verdict::Pass, "{name}/{kind}: {report:?}");
            assert!(!report.findings.iter().any(|f| f.rule == "PKG-ZIP-VERSION-NEEDED"), "{name}/{kind}: {report:?}");
            assert!(!report.checks_run.contains(&"PKG-ZIP-VERSION-NEEDED"), "{name}/{kind}: {report:?}");
            assert_eq!(report.header_withholdings.len(), 3, "{name}/{kind}: {report:?}");
            for w in &report.header_withholdings {
                assert_eq!(w.row, None, "{name}/{kind} must not match any table row: {w:?}");
                assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON);
            }
        }
    }
}

#[test]
fn arbitrary_unmeasured_files_and_calibration_header_fixtures_withhold_as_outside_scope() {
    let mut dup_doc = Doc::minimal();
    dup_doc.set("word/dupA.xml", b"<a/>".to_vec());
    dup_doc.set("word/dupB.xml", b"<b/>".to_vec());
    let clean_dup = crate::common::replace_all(&dup_doc.build(), b"word/dupB.xml", b"word/dupA.xml");

    let mut case_doc = Doc::minimal();
    case_doc.set("word/Case.xml", b"<a/>".to_vec());
    case_doc.set("word/case.xml", b"<b/>".to_vec());

    // Arbitrary clean unmeasured archives (including duplicate-entry and case-collision layouts)
    // emit zero header grades and keep Verdict::Incomplete (never PASS).
    for (label, bytes) in [("minimal-doc", Doc::minimal().build()), ("clean-dup-entry", clean_dup), ("clean-case-collision", case_doc.build())] {
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Incomplete, "{label}: {report:?}");
        assert!(report.findings.is_empty(), "{label} must emit zero findings: {report:?}");
        assert_eq!(report.header_withholdings.len(), 3, "{label}: {report:?}");
        for w in &report.header_withholdings {
            assert_eq!(w.row, None, "{label}: {w:?}");
            assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON);
            let formatted = format_header_withholding(w);
            assert!(report.coverage_notes.contains(&formatted), "{label}: missing note {formatted:?}");
        }
    }

    // Legacy calibration fixtures 02-dup-entry and 03-case-collision lose their unmeasured header grades
    // under Sol B (priced surrender) and carry the named header withholdings.
    let cal_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    for label in ["02-dup-entry.docx", "03-case-collision.docx"] {
        let bytes = std::fs::read(cal_dir.join(label)).unwrap_or_default();
        assert!(!bytes.is_empty(), "fixture {label} must load");
        let report = validate_bytes(&bytes);
        assert!(
            !report.findings.iter().any(|f| matches!(f.rule, "PKG-ZIP-VERSION-NEEDED" | "PKG-DUP-ENTRY" | "PKG-CASE-COLLISION")),
            "{label} must emit zero header grades: {report:?}"
        );
        assert_eq!(report.header_withholdings.len(), 3, "{label}: {report:?}");
        for w in &report.header_withholdings {
            assert_eq!(w.row, None, "{label}: {w:?}");
            assert_eq!(w.reason, OUTSIDE_MEASURED_SCOPE_REASON);
        }
    }
}

#[test]
fn real_failure_with_required_header_withholding_stays_fail_and_preserves_reasons() {
    let cal_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    for fixture in ["01-not-zip.docx", "04-no-content-types.docx", "05-no-main.docx", "08-xml-malformed-main.docx"] {
        let bytes = std::fs::read(cal_dir.join(fixture)).unwrap_or_default();
        assert!(!bytes.is_empty(), "{fixture}");
        let report = validate_bytes(&bytes);
        assert_eq!(report.verdict, Verdict::Fail, "{fixture}: real failure must win over header withholding: {report:?}");
        assert_eq!(report.header_withholdings.len(), 3, "{fixture}: header reasons must survive on FAIL: {report:?}");
    }
}

#[test]
fn oversized_file_preserves_named_header_withholdings_and_incomplete_verdict() {
    let sparse = std::env::temp_dir().join(format!("wordcraft-solb-oversized-{}.docx", std::process::id()));
    let created = std::fs::File::create(&sparse).and_then(|f| f.set_len((512 << 20) + 1));
    assert!(created.is_ok(), "create sparse file: {created:?}");
    let report = validate_path(&sparse);
    let _ = std::fs::remove_file(&sparse);
    let report = match report {
        Ok(r) => r,
        Err(e) => panic!("validate_path on sparse file failed: {e}"),
    };
    assert_eq!(report.verdict, Verdict::Incomplete, "{report:?}");
    assert_eq!(report.header_withholdings.len(), 3, "{report:?}");
    for w in &report.header_withholdings {
        assert_eq!(w.row, None);
        assert_eq!(w.reason, INPUT_EXCEEDS_LIMIT_REASON);
    }
}
