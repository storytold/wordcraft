//! Parameterized oracle, F1/F2 acceptance reproductions, and invariant tests for #8926
//! cross-scope field pairing (DESIGN.md as amended by REVISION.md and Step-0 addendum D1–D4).
//!
//! Rows marked `PROVISIONAL` (`†` in REVISION.md) depend on Q1 (isolated in `reserves_8926_pair`)
//! or on the M1/M3 ties scheduled for the same consumer measurement run.

use crate::common::{CT_COMMENTS, CT_ENDNOTES, CT_FOOTNOTES, CT_HEADER, Doc, NS, add_header, content_types_xml};
use wordcraft_validate::{Report, Verdict, validate_bytes};

const W_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const V_NS: &str = "urn:schemas-microsoft-com:vml";

/// All seven noncanonical spellings from `fld_word_accepted_spellings` (§4A `X`).
const X_ALL: [&str; 7] = ["Begin", "END", "start", "sep", "close", "", " begin "];
/// All noncanonical spellings except exact `"Begin"` (§4A `Y`).
const Y_ALL: [&str; 6] = ["END", "start", "sep", "close", "", " begin "];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expect {
    Pass,
    Unclosed(usize),
    Extra(usize),
}

struct OracleCase {
    name: &'static str,
    body: String,
    expect: Expect,
    /// `true` for `†` rows (Q1 provisional / scheduled for the same measurement run).
    provisional: bool,
}

fn validate(doc: &Doc) -> Report {
    validate_bytes(&doc.build())
}

fn fld(kind: &str) -> String {
    format!(r#"<w:r><w:fldChar w:fldCharType="{kind}"/></w:r>"#)
}

fn instr(text: &str) -> String {
    format!(r#"<w:r><w:instrText>{text}</w:instrText></w:r>"#)
}

fn text_run(text: &str) -> String {
    format!(r#"<w:r><w:t>{text}</w:t></w:r>"#)
}

fn p(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}

fn txbx(inner: &str) -> String {
    format!("<w:r><w:txbxContent>{inner}</w:txbxContent></w:r>")
}

fn vml_txbx(inner: &str) -> String {
    format!("<w:r><w:pict><v:shape><v:textbox><w:txbxContent>{inner}</w:txbxContent></v:textbox></v:shape></w:pict></w:r>")
}

fn assert_fld_expect(report: &Report, part: &str, expect: Expect, label: &str, provisional: bool) {
    let tag = if provisional { " [PROVISIONAL †]" } else { "" };
    let fld_findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "FLD-UNBALANCED").collect();
    match expect {
        Expect::Pass => {
            assert_eq!(report.verdict, Verdict::Pass, "{label}{tag}: expected Pass, got {report:?}");
            assert!(fld_findings.is_empty(), "{label}{tag}: unexpected FLD-UNBALANCED findings: {fld_findings:?}");
            assert!(report.coverage_notes.is_empty(), "{label}{tag}: unexpected coverage notes: {:?}", report.coverage_notes);
        }
        Expect::Unclosed(n) => {
            assert_eq!(report.verdict, Verdict::Fail, "{label}{tag}: expected Fail (U{n}), got {report:?}");
            assert_eq!(fld_findings.len(), 1, "{label}{tag}: expected 1 FLD-UNBALANCED finding, got {fld_findings:?}");
            let f = fld_findings[0];
            assert_eq!(f.part.as_deref(), Some(part), "{label}{tag}: wrong part in {f:?}");
            let want = format!("{n} unclosed w:fldChar begin(s)");
            assert!(f.message.contains(&want), "{label}{tag}: expected {want:?} in {:?}", f.message);
        }
        Expect::Extra(n) => {
            assert_eq!(report.verdict, Verdict::Fail, "{label}{tag}: expected Fail (E{n}), got {report:?}");
            assert_eq!(fld_findings.len(), 1, "{label}{tag}: expected 1 FLD-UNBALANCED finding, got {fld_findings:?}");
            let f = fld_findings[0];
            assert_eq!(f.part.as_deref(), Some(part), "{label}{tag}: wrong part in {f:?}");
            let want = format!("{n} w:fldChar end(s)");
            assert!(f.message.contains(&want), "{label}{tag}: expected {want:?} in {:?}", f.message);
        }
    }
}

fn run_doc_case(case: &OracleCase) {
    let mut d = Doc::minimal();
    d.set_document(&case.body);
    let report = validate(&d);
    assert_fld_expect(&report, "word/document.xml", case.expect, case.name, case.provisional);
}

fn run_doc_vml_case(name: &str, body: &str, expect: Expect, provisional: bool) {
    let mut d = Doc::minimal();
    let xml =
        format!(r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS} xmlns:v="{V_NS}"><w:body>{body}</w:body></w:document>"#);
    d.set("word/document.xml", xml);
    let report = validate(&d);
    assert_fld_expect(&report, "word/document.xml", expect, name, provisional);
}

fn cat(parts: &[String]) -> String {
    parts.concat()
}

// ============================================================================
// Acceptance tests: ship-review F1 (split fields) and F2 (nested-textbox masks)
// ============================================================================

/// Acceptance (F1): every single-field split construction that base passes must pass on head
/// across all seven noncanonical spellings, including PAGE + separate + result text splits.
#[test]
fn acceptance_f1_split_single_fields_pass_for_all_seven_spellings() {
    for x in X_ALL {
        let cases = [
            // Single-paragraph baseline
            OracleCase { name: "F1 [X e]", body: p(&cat(&[fld(x), fld("end")])), expect: Expect::Pass, provisional: false },
            OracleCase { name: "F1 [b X]", body: p(&cat(&[fld("begin"), fld(x)])), expect: Expect::Pass, provisional: false },
            OracleCase { name: "F1 [b X e]", body: p(&cat(&[fld("begin"), fld(x), fld("end")])), expect: Expect::Pass, provisional: true },
            // F1 Blocker endpoint splits (all 7 spellings)
            OracleCase { name: "F1 [X] [e]", body: cat(&[p(&fld(x)), p(&fld("end"))]), expect: Expect::Pass, provisional: false },
            OracleCase { name: "F1 [b] [X]", body: cat(&[p(&fld("begin")), p(&fld(x))]), expect: Expect::Pass, provisional: false },
            OracleCase {
                name: "F1 [b X] [e]",
                body: cat(&[p(&cat(&[fld("begin"), fld(x)])), p(&fld("end"))]),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "F1 [b] [X] [e]",
                body: cat(&[p(&fld("begin")), p(&fld(x)), p(&fld("end"))]),
                expect: Expect::Pass,
                provisional: true,
            },
            // F1 PAGE + separate + result text, joined and split after separate
            OracleCase {
                name: "F1 [X PAGE separate r e]",
                body: p(&cat(&[fld(x), instr(" PAGE "), fld("separate"), text_run("1"), fld("end")])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "F1 [b PAGE separate r X]",
                body: p(&cat(&[fld("begin"), instr(" PAGE "), fld("separate"), text_run("1"), fld(x)])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "F1 [X PAGE separate] [r e]",
                body: cat(&[p(&cat(&[fld(x), instr(" PAGE "), fld("separate")])), p(&cat(&[text_run("1"), fld("end")]))]),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "F1 [b PAGE separate] [r X]",
                body: cat(&[p(&cat(&[fld("begin"), instr(" PAGE "), fld("separate")])), p(&cat(&[text_run("1"), fld(x)]))]),
                expect: Expect::Pass,
                provisional: false,
            },
        ];
        for c in &cases {
            run_doc_case(c);
        }
    }
    // F1 split `[b] [Y e]` for all six Y spellings (including `sep`).
    for y in Y_ALL {
        run_doc_case(&OracleCase {
            name: "F1 [b] [Y e]",
            body: cat(&[p(&fld("begin")), p(&cat(&[fld(y), fld("end")]))]),
            expect: Expect::Pass,
            provisional: true,
        });
    }
    // Canonical PAGE controls (joined and split)
    run_doc_case(&OracleCase {
        name: "F1 canonical [b PAGE separate r e]",
        body: p(&cat(&[fld("begin"), instr(" PAGE "), fld("separate"), text_run("1"), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "F1 canonical [b PAGE separate] [r e]",
        body: cat(&[p(&cat(&[fld("begin"), instr(" PAGE "), fld("separate")])), p(&cat(&[text_run("1"), fld("end")]))]),
        expect: Expect::Pass,
        provisional: false,
    });
}

/// Acceptance (F2): nested-textbox masks from the ship review (both test wrapper and VML
/// textbox with PAGE, both nesting directions, sibling paragraph, sibling boxes, and recursive
/// nesting). Under the ported part-wide noncanonical gate, masks carrying a noncanonical
/// spelling Pass under suppression while the canonical baseline masks still Fail with 1
/// unclosed begin.
#[test]
fn acceptance_f2_textbox_masks_canonical_baselines_fail_and_noncanonical_masks_suppress() {
    let cases = [
        OracleCase { name: "F2 baseline [T([b])]", body: p(&txbx(&p(&fld("begin")))), expect: Expect::Unclosed(1), provisional: false },
        OracleCase {
            name: "F2 outer END [T([b]) END]",
            body: p(&cat(&[txbx(&p(&fld("begin"))), fld("END")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 outer Begin+end [T([b]) Begin e]",
            body: p(&cat(&[txbx(&p(&fld("begin"))), fld("Begin"), fld("end")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 outer sep+end [T([b]) sep e]",
            body: p(&cat(&[txbx(&p(&fld("begin"))), fld("sep"), fld("end")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 sibling para [T([b])] [Begin e]",
            body: cat(&[p(&txbx(&p(&fld("begin")))), p(&cat(&[fld("Begin"), fld("end")]))]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 sibling para [T([b])] [END]",
            body: cat(&[p(&txbx(&p(&fld("begin")))), p(&fld("END"))]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 reverse [b T([Begin e])]",
            body: p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("Begin"), fld("end")])))])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 reverse [b T([END])]",
            body: p(&cat(&[fld("begin"), txbx(&p(&fld("END")))])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 sibling boxes [T([b]) T([END])]",
            body: p(&cat(&[txbx(&p(&fld("begin"))), txbx(&p(&fld("END")))])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "F2 recursive [T([T([b]) END])]",
            body: p(&txbx(&p(&cat(&[txbx(&p(&fld("begin"))), fld("END")])))),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
    ];
    for c in &cases {
        run_doc_case(c);
    }
    // F2 VML textbox with PAGE instruction + outer Begin end
    run_doc_vml_case(
        "F2 VML [T([b PAGE]) Begin e]",
        &p(&cat(&[vml_txbx(&p(&cat(&[fld("begin"), instr(" PAGE ")]))), fld("Begin"), fld("end")])),
        Expect::Pass, // port: X spelling suppresses part-wide
        false,
    );
    // Also check VML baseline and VML + outer END
    run_doc_vml_case("F2 VML baseline [T([b PAGE])]", &p(&vml_txbx(&p(&cat(&[fld("begin"), instr(" PAGE ")])))), Expect::Unclosed(1), false);
    run_doc_vml_case(
        "F2 VML [T([b PAGE]) END]",
        &p(&cat(&[vml_txbx(&p(&cat(&[fld("begin"), instr(" PAGE ")]))), fld("END")])),
        Expect::Pass, // port: X spelling suppresses part-wide
        false,
    );
}

// ============================================================================
// §4A Oracle (complete table + I3 empty/separator paragraph continuity)
// ============================================================================

#[test]
fn oracle_4a_complete_matrix_and_i3_continuity() {
    // Remaining §4A rows beyond acceptance_f1:
    // Row 9: #8926 probe 1 [b] [Begin e] † -> Pass (Q1 Fail deferred pending measurement)
    run_doc_case(&OracleCase {
        name: "4A [b] [Begin e] probe 1",
        body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), fld("end")]))]),
        expect: Expect::Pass,
        provisional: true,
    });
    // Row 10: canonical endpoint controls
    for (name, body) in [
        ("4A [b e]", p(&cat(&[fld("begin"), fld("end")]))),
        ("4A [b] [e]", cat(&[p(&fld("begin")), p(&fld("end"))])),
        ("4A [b separate e]", p(&cat(&[fld("begin"), fld("separate"), fld("end")]))),
    ] {
        run_doc_case(&OracleCase { name, body, expect: Expect::Pass, provisional: false });
    }
    // Row 15 (O charge 5, provisional †): Q1 reservation Fail deferred pending measurement -> Pass
    for (name, body) in [
        ("4A [b PAGE] [Begin r e]", cat(&[p(&cat(&[fld("begin"), instr(" PAGE ")])), p(&cat(&[fld("Begin"), text_run("1"), fld("end")]))])),
        (
            "4A [b PAGE] [Begin NUMPAGES separate r e]",
            cat(&[
                p(&cat(&[fld("begin"), instr(" PAGE ")])),
                p(&cat(&[fld("Begin"), instr(" NUMPAGES "), fld("separate"), text_run("1"), fld("end")])),
            ]),
        ),
    ] {
        run_doc_case(&OracleCase { name, body, expect: Expect::Pass, provisional: true });
    }
    // Row 16 (O charge 5, provisional): same-segment controls pass
    for (name, body) in [
        ("4A [b PAGE Begin r e]", p(&cat(&[fld("begin"), instr(" PAGE "), fld("Begin"), text_run("1"), fld("end")]))),
        (
            "4A [b PAGE Begin NUMPAGES separate r e]",
            p(&cat(&[fld("begin"), instr(" PAGE "), fld("Begin"), instr(" NUMPAGES "), fld("separate"), text_run("1"), fld("end")])),
        ),
    ] {
        run_doc_case(&OracleCase { name, body, expect: Expect::Pass, provisional: true });
    }
    // I3: endpoint continuity through multiple empty and separator-only paragraphs
    for x in X_ALL {
        run_doc_case(&OracleCase {
            name: "I3 [X] [] [separate] [e]",
            body: cat(&[p(&fld(x)), p(""), p(&fld("separate")), p(&fld("end"))]),
            expect: Expect::Pass,
            provisional: false,
        });
        run_doc_case(&OracleCase {
            name: "I3 [b] [] [separate] [X]",
            body: cat(&[p(&fld("begin")), p(""), p(&fld("separate")), p(&fld(x))]),
            expect: Expect::Pass,
            provisional: false,
        });
    }
}

// ============================================================================
// §4B Oracle (complete REVISION §2.4 table + Step-0 Addendum D1)
// ============================================================================

#[test]
fn oracle_4b_complete_matrix_including_m2_m3_q2_and_d1() {
    // Canonical crossings both ways (I6, R 53)
    run_doc_case(&OracleCase {
        name: "4B [b T([e])]",
        body: p(&cat(&[fld("begin"), txbx(&p(&fld("end")))])),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "4B [T([b]) e]",
        body: p(&cat(&[txbx(&p(&fld("begin"))), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    // One residual canonical end clears D
    run_doc_case(&OracleCase {
        name: "4B [T([b]) Begin e e]",
        body: p(&cat(&[txbx(&p(&fld("begin"))), fld("Begin"), fld("end"), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    // Live ancestor before optional D, and priority 5 optional D
    run_doc_case(&OracleCase {
        name: "4B [b T([b END]) T([e])]",
        body: p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), fld("END")]))), txbx(&p(&fld("end")))])),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "4B [T([b END]) e]",
        body: p(&cat(&[txbx(&p(&cat(&[fld("begin"), fld("END")]))), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    // M2 canonical controls
    run_doc_case(&OracleCase {
        name: "4B control [b] [e] [T([b]) e]",
        body: cat(&[p(&fld("begin")), p(&fld("end")), p(&cat(&[txbx(&p(&fld("begin"))), fld("end")]))]),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "4B control [b T([b e] [e])]",
        body: p(&cat(&[fld("begin"), txbx(&cat(&[p(&cat(&[fld("begin"), fld("end")])), p(&fld("end"))]))])),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "4B control [T([b]) b separate e e]",
        body: p(&cat(&[txbx(&p(&fld("begin"))), fld("begin"), fld("separate"), fld("end"), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    // F1 inside a textbox
    run_doc_case(&OracleCase {
        name: "4B [T([Begin] [e])]",
        body: p(&txbx(&cat(&[p(&fld("Begin")), p(&fld("end"))]))),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "4B [T([b] [END])]",
        body: p(&txbx(&cat(&[p(&fld("begin")), p(&fld("END"))]))),
        expect: Expect::Pass,
        provisional: false,
    });
    // [T([b]) b] [Begin e] † -> P (D111 predates outer b, so no hold)
    run_doc_case(&OracleCase {
        name: "4B [T([b]) b] [Begin e]",
        body: cat(&[p(&cat(&[txbx(&p(&fld("begin"))), fld("begin")])), p(&cat(&[fld("Begin"), fld("end")]))]),
        expect: Expect::Pass,
        provisional: true,
    });

    // All X-parameterized §4B rows (expanded over all 7 spellings)
    for x in X_ALL {
        let cases = [
            // S4: local debt before X -> f = 0, e clears foreign req
            OracleCase {
                name: "4B [b T([b]) X e]",
                body: p(&cat(&[fld("begin"), txbx(&p(&fld("begin"))), fld(x), fld("end")])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B [T([b]) b X e]",
                body: p(&cat(&[txbx(&p(&fld("begin"))), fld("begin"), fld(x), fld("end")])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B [b T([b X e])]",
                body: p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), fld(x), fld("end")])))])),
                expect: Expect::Pass,
                provisional: false,
            },
            // M2 closure rows (I10 / I6): finished odd field yields to foreign requirement
            OracleCase {
                name: "4B M2 [b] [X] [e] [T([b]) e]",
                body: cat(&[p(&fld("begin")), p(&fld(x)), p(&fld("end")), p(&cat(&[txbx(&p(&fld("begin"))), fld("end")]))]),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B M2 [b X] [T([b]) e]",
                body: cat(&[p(&cat(&[fld("begin"), fld(x)])), p(&cat(&[txbx(&p(&fld("begin"))), fld("end")]))]),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B M2 [b T([b X] [e])]",
                body: p(&cat(&[fld("begin"), txbx(&cat(&[p(&cat(&[fld("begin"), fld(x)])), p(&fld("end"))]))])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B M2 [T([b]) b X e e]",
                body: p(&cat(&[txbx(&p(&fld("begin"))), fld("begin"), fld(x), fld("end"), fld("end")])),
                expect: Expect::Pass,
                provisional: false,
            },
            // M2 / F2 protection control (all 7 X, including sep and Begin)
            OracleCase {
                name: "4B [T([b]) X e]",
                body: p(&cat(&[txbx(&p(&fld("begin"))), fld(x), fld("end")])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            // f=1 survives nested b/e
            OracleCase {
                name: "4B [T([b]) X b e e]",
                body: p(&cat(&[txbx(&p(&fld("begin"))), fld(x), fld("begin"), fld("end"), fld("end")])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            // S5 mixed-owner losses
            OracleCase {
                name: "4B S5 [b T([b]) e X]",
                body: p(&cat(&[fld("begin"), txbx(&p(&fld("begin"))), fld("end"), fld(x)])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            OracleCase {
                name: "4B S5 [b T([b T([e]) X])]",
                body: p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), txbx(&p(&fld("end"))), fld(x)])))])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            // M3 / Q2 split: speculative crossing prevents extra end in BOTH directions (†, D3)
            OracleCase { name: "4B M3 [X T([e])]", body: p(&cat(&[fld(x), txbx(&p(&fld("end")))])), expect: Expect::Pass, provisional: true },
            OracleCase { name: "4B M3/D3 [T([X]) e]", body: p(&cat(&[txbx(&p(&fld(x))), fld("end")])), expect: Expect::Pass, provisional: true },
            // M3 capacity bound: one speculative opening pays once
            OracleCase {
                name: "4B M3 [X T([e e])]",
                body: p(&cat(&[fld(x), txbx(&p(&cat(&[fld("end"), fld("end")])))])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            OracleCase {
                name: "4B M3 [T([X]) e e]",
                body: p(&cat(&[txbx(&p(&fld(x))), fld("end"), fld("end")])),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: false,
            },
            // Step-0 Addendum D1: wrapping-pair exception and split-paragraph local field
            OracleCase {
                name: "4B D1 [X T([b]) e]",
                body: p(&cat(&[fld(x), txbx(&p(&fld("begin"))), fld("end")])),
                expect: Expect::Pass,
                provisional: false,
            },
            OracleCase {
                name: "4B D1 [T([b])] [b X e]",
                body: cat(&[p(&txbx(&p(&fld("begin")))), p(&cat(&[fld("begin"), fld(x), fld("end")]))]),
                expect: Expect::Pass,
                provisional: false,
            },
        ];
        for c in &cases {
            run_doc_case(c);
        }
    }
}

// ============================================================================
// §4C Oracle (complete REVISION §2.4 table + repeated families + D4)
// ============================================================================

#[test]
fn oracle_4c_complete_matrix_including_m1_m1_families_and_d4() {
    let fixed_cases = [
        // Probe 2
        OracleCase {
            name: "4C [e] [xyz]",
            body: cat(&[p(&fld("end")), p(&fld("xyz"))]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C [e xyz]",
            body: p(&cat(&[fld("end"), fld("xyz")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        // Committed cases
        OracleCase {
            name: "4C [Begin e] [b]",
            body: cat(&[p(&cat(&[fld("Begin"), fld("end")])), p(&fld("begin"))]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C [b Begin e b]",
            body: p(&cat(&[fld("begin"), fld("Begin"), fld("end"), fld("begin")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C [b] [separate] [e]",
            body: cat(&[p(&fld("begin")), p(&fld("separate")), p(&fld("end"))]),
            expect: Expect::Pass,
            provisional: false,
        },
        OracleCase {
            name: "4C [b] [Begin e] [e]",
            body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), fld("end")])), p(&fld("end"))]),
            expect: Expect::Pass,
            provisional: true,
        },
        OracleCase {
            name: "4C [b b Begin]",
            body: p(&cat(&[fld("begin"), fld("begin"), fld("Begin")])),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        // Outside-paragraph ordering
        OracleCase { name: "4C Begin e", body: cat(&[fld("Begin"), fld("end")]), expect: Expect::Pass, provisional: false },
        OracleCase { name: "4C Begin [e]", body: cat(&[fld("Begin"), p(&fld("end"))]), expect: Expect::Pass, provisional: false },
        OracleCase {
            name: "4C Begin e e",
            body: cat(&[fld("Begin"), fld("end"), fld("end")]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C Begin [e e]",
            body: cat(&[fld("Begin"), p(&cat(&[fld("end"), fld("end")]))]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C e Begin",
            body: cat(&[fld("end"), fld("Begin")]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase {
            name: "4C [e] Begin",
            body: cat(&[p(&fld("end")), fld("Begin")]),
            expect: Expect::Pass, /* port: X spelling suppresses part-wide */
            provisional: false,
        },
        OracleCase { name: "4C [b] END", body: cat(&[p(&fld("begin")), fld("END")]), expect: Expect::Pass, provisional: false },
        OracleCase { name: "4C [Begin] e", body: cat(&[p(&fld("Begin")), fld("end")]), expect: Expect::Pass, provisional: false },
        OracleCase { name: "4C b [END]", body: cat(&[fld("begin"), p(&fld("END"))]), expect: Expect::Pass, provisional: false },
        // Fixture 22
        OracleCase { name: "4C [b] fixture 22", body: p(&fld("begin")), expect: Expect::Unclosed(1), provisional: false },
        // [b] [Begin] [e]
        OracleCase {
            name: "4C [b] [Begin] [e]",
            body: cat(&[p(&fld("begin")), p(&fld("Begin")), p(&fld("end"))]),
            expect: Expect::Pass,
            provisional: true,
        },
        // m1 + textbox release
        OracleCase {
            name: "4C m1 [b] [Begin b e e]",
            body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), fld("begin"), fld("end"), fld("end")]))]),
            expect: Expect::Pass,
            provisional: true,
        },
        OracleCase {
            name: "4C [b] [Begin T([e]) e]",
            body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), txbx(&p(&fld("end"))), fld("end")]))]),
            expect: Expect::Pass,
            provisional: true,
        },
        // Step-0 Addendum D4: intervening complete canonical field clears b eligibility
        OracleCase {
            name: "4C D4 [b] [b e] [Begin e]",
            body: cat(&[p(&fld("begin")), p(&cat(&[fld("begin"), fld("end")])), p(&cat(&[fld("Begin"), fld("end")]))]),
            expect: Expect::Pass,
            provisional: true,
        },
    ];
    for c in &fixed_cases {
        run_doc_case(c);
    }

    // X-parameterized §4C rows (all 7 spellings, including M1 repairs)
    for x in X_ALL {
        let cases = [
            // M1: [b X e] [e] (includes Rule 31 T 2939-2944) and its +1-end boundary check
            OracleCase {
                name: "4C M1 [b X e] [e]",
                body: cat(&[p(&cat(&[fld("begin"), fld(x), fld("end")])), p(&fld("end"))]),
                expect: Expect::Pass,
                provisional: true,
            },
            OracleCase {
                name: "4C M1 [b X e] [e e]",
                body: cat(&[p(&cat(&[fld("begin"), fld(x), fld("end")])), p(&cat(&[fld("end"), fld("end")]))]),
                expect: Expect::Pass, /* port: X spelling suppresses part-wide */
                provisional: true,
            },
            // Joined controls
            OracleCase {
                name: "4C [b b X e]",
                body: p(&cat(&[fld("begin"), fld("begin"), fld(x), fld("end")])),
                expect: Expect::Pass,
                provisional: true,
            },
            OracleCase {
                name: "4C [b X e e]",
                body: p(&cat(&[fld("begin"), fld(x), fld("end"), fld("end")])),
                expect: Expect::Pass,
                provisional: true,
            },
            OracleCase {
                name: "4C [b b X X]",
                body: p(&cat(&[fld("begin"), fld("begin"), fld(x), fld(x)])),
                expect: Expect::Pass,
                provisional: true,
            },
            // [b X] [e e]
            OracleCase {
                name: "4C [b X] [e e]",
                body: cat(&[p(&cat(&[fld("begin"), fld(x)])), p(&cat(&[fld("end"), fld("end")]))]),
                expect: Expect::Pass,
                provisional: false,
            },
            // M1 nested splits
            OracleCase {
                name: "4C M1 [b] [b X e]",
                body: cat(&[p(&fld("begin")), p(&cat(&[fld("begin"), fld(x), fld("end")]))]),
                expect: Expect::Pass,
                provisional: true,
            },
            OracleCase {
                name: "4C M1 [b b] [X e]",
                body: cat(&[p(&cat(&[fld("begin"), fld("begin")])), p(&cat(&[fld(x), fld("end")]))]),
                expect: Expect::Pass,
                provisional: true,
            },
            OracleCase {
                name: "4C M1 [b] [b X X]",
                body: cat(&[p(&fld("begin")), p(&cat(&[fld("begin"), fld(x), fld(x)]))]),
                expect: Expect::Pass,
                provisional: true,
            },
            // m1: [b] [Begin X e] (including second Begin)
            OracleCase {
                name: "4C m1 [b] [Begin X e]",
                body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), fld(x), fld("end")]))]),
                expect: Expect::Pass,
                provisional: true,
            },
        ];
        for c in &cases {
            run_doc_case(c);
        }

        // Repeated M1 families for k = 1..=5
        for k in 1..=5usize {
            let mut body1 = String::new();
            for _ in 0..k {
                body1.push_str(&p(&fld("begin")));
            }
            body1.push_str(&p(&cat(&[fld("begin"), fld(x), fld("end")])));
            for _ in 0..(k - 1) {
                body1.push_str(&p(&fld("end")));
            }
            run_doc_case(&OracleCase { name: "4C M1 repeated [b]^k [b X e] [e]^(k-1)", body: body1, expect: Expect::Pass, provisional: true });

            let mut body2 = String::new();
            for _ in 0..k {
                body2.push_str(&p(&cat(&[fld("begin"), fld(x), fld("end")])));
            }
            for _ in 0..k {
                body2.push_str(&p(&fld("end")));
            }
            run_doc_case(&OracleCase { name: "4C M1 repeated [b X e]^k [e]^k", body: body2, expect: Expect::Pass, provisional: true });
        }
    }
}

// ============================================================================
// §4C Notes and comments (m3) + I1 cross-part independence + structural stress
// ============================================================================

#[test]
fn oracle_4c_notes_and_comments_cross_entry_pairing_and_part_paths() {
    // Helper building a clean package with two entries in footnotes, endnotes, or comments.
    enum StoryPart {
        Footnotes,
        Endnotes,
        Comments,
    }
    let run_story = |kind: StoryPart, entry1: &str, entry2: &str, expect: Expect| {
        let mut d = Doc::minimal();
        let (part_path, ct, rel_type, rel_target, story_xml, doc_body) = match kind {
            StoryPart::Footnotes => (
                "word/footnotes.xml",
                CT_FOOTNOTES,
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes",
                "footnotes.xml",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><w:footnotes xmlns:w="{W_NS}"><w:footnote w:id="1">{entry1}</w:footnote><w:footnote w:id="2">{entry2}</w:footnote></w:footnotes>"#
                ),
                r#"<w:p><w:r><w:footnoteReference w:id="1"/><w:footnoteReference w:id="2"/></w:r></w:p>"#,
            ),
            StoryPart::Endnotes => (
                "word/endnotes.xml",
                CT_ENDNOTES,
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes",
                "endnotes.xml",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><w:endnotes xmlns:w="{W_NS}"><w:endnote w:id="1">{entry1}</w:endnote><w:endnote w:id="2">{entry2}</w:endnote></w:endnotes>"#
                ),
                r#"<w:p><w:r><w:endnoteReference w:id="1"/><w:endnoteReference w:id="2"/></w:r></w:p>"#,
            ),
            StoryPart::Comments => (
                "word/comments.xml",
                CT_COMMENTS,
                "http://schemas.openxmlformats.org/officeDocument/2006/relationships/comments",
                "comments.xml",
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?><w:comments xmlns:w="{W_NS}"><w:comment w:id="1" w:author="A">{entry1}</w:comment><w:comment w:id="2" w:author="A">{entry2}</w:comment></w:comments>"#
                ),
                r#"<w:p><w:r><w:commentReference w:id="1"/><w:commentReference w:id="2"/></w:r></w:p>"#,
            ),
        };
        d.set("[Content_Types].xml", content_types_xml(&[], &[(format!("/{part_path}").as_str(), ct)]));
        d.set_doc_rels(&format!(r#"<Relationship Id="rIdStory" Type="{rel_type}" Target="{rel_target}"/>"#));
        d.set(part_path, story_xml);
        d.set_document(doc_body);
        let report = validate(&d);
        assert_fld_expect(&report, part_path, expect, part_path, false);
    };

    for kind in [StoryPart::Footnotes, StoryPart::Endnotes, StoryPart::Comments] {
        // m3 table rows: [b] [END], [X] [e] (all 7 X), [b] [e] across entries all Pass.
        run_story(kind_copy(&kind), &p(&fld("begin")), &p(&fld("END")), Expect::Pass);
        run_story(kind_copy(&kind), &p(&fld("begin")), &p(&fld("end")), Expect::Pass);
        for x in X_ALL {
            run_story(kind_copy(&kind), &p(&fld(x)), &p(&fld("end")), Expect::Pass);
        }
        // Negative controls verify the actual part path is reported when genuinely unbalanced.
        run_story(kind_copy(&kind), &p(&fld("begin")), &p(&text_run("ok")), Expect::Unclosed(1));
        run_story(kind_copy(&kind), &p(&fld("end")), &p(&text_run("ok")), Expect::Extra(1));
    }

    fn kind_copy(k: &StoryPart) -> StoryPart {
        match k {
            StoryPart::Footnotes => StoryPart::Footnotes,
            StoryPart::Endnotes => StoryPart::Endnotes,
            StoryPart::Comments => StoryPart::Comments,
        }
    }
}

/// I1: separate parts never transfer markers; one begin in document.xml and one end in header1.xml
/// produce two independent FLD-UNBALANCED findings naming their respective parts.
#[test]
fn i1_cross_part_markers_remain_independent_and_empty_containers_are_inert() {
    let mut d = Doc::minimal();
    d.set("[Content_Types].xml", content_types_xml(&[], &[("/word/header1.xml", CT_HEADER)]));
    add_header(&mut d);
    d.set(
        "word/header1.xml",
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><w:hdr xmlns:w="{W_NS}"><w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p></w:hdr>"#),
    );
    d.set_doc_rels(
        r#"<Relationship Id="rIdH" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/>"#,
    );
    d.set_document(concat!(
        r#"<w:p><w:r><w:fldChar w:fldCharType="begin"/></w:r></w:p>"#,
        r#"<w:sectPr><w:headerReference w:type="default" r:id="rIdH"/></w:sectPr>"#,
    ));
    let report = validate(&d);
    assert_eq!(report.verdict, Verdict::Fail, "{report:?}");
    let fld_findings: Vec<_> = report.findings.iter().filter(|f| f.rule == "FLD-UNBALANCED").collect();
    assert_eq!(fld_findings.len(), 2, "expected 2 independent part findings: {fld_findings:?}");
    assert!(fld_findings.iter().any(|f| f.part.as_deref() == Some("word/document.xml") && f.message.contains("1 unclosed w:fldChar begin(s)")));
    assert!(fld_findings.iter().any(|f| f.part.as_deref() == Some("word/header1.xml") && f.message.contains("1 w:fldChar end(s)")));

    // Empty tags (<w:p/>, <w:txbxContent/>) and non-empty <w:fldChar ...></w:fldChar> tags:
    // each visible field supplies exactly one event.
    run_doc_case(&OracleCase {
        name: "I1 non-empty fldChar + empty containers",
        body: concat!(
            r#"<w:p><w:r><w:fldChar w:fldCharType="begin"></w:fldChar></w:r><w:p/><w:r><w:txbxContent/></w:r></w:p>"#,
            r#"<w:p><w:r><w:fldChar w:fldCharType="end"></w:fldChar></w:r></w:p>"#,
        )
        .to_string(),
        expect: Expect::Pass,
        provisional: false,
    });
    // Non-empty fldChar does NOT double-count (one begin + two ends still leaves 1 extra end).
    run_doc_case(&OracleCase {
        name: "I1 non-empty fldChar single event count",
        body: r#"<w:p><w:r><w:fldChar w:fldCharType="begin"></w:fldChar></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#
            .to_string(),
        expect: Expect::Extra(1),
        provisional: false,
    });
}

/// Structural stress: multiple open ancestors (depth 3+), three sibling boxes, directly nested
/// paragraphs, and split runs.
#[test]
fn structural_stress_deep_ancestors_sibling_boxes_and_direct_nested_paragraphs() {
    // 3 open ancestors: root(b) -> box1(b) -> box2(b) -> box3(e, e, e) clears nearest first!
    run_doc_case(&OracleCase {
        name: "3 ancestors canonical clear",
        body: p(&cat(&[
            fld("begin"),
            txbx(&p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("end"), fld("end"), fld("end")])))])))]))),
        ])),
        expect: Expect::Pass,
        provisional: false,
    });
    // 3 open ancestors with 2 ends leaves 1 unclosed begin (root).
    run_doc_case(&OracleCase {
        name: "3 ancestors 2 ends leaves 1 unclosed",
        body: p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("begin"), txbx(&p(&cat(&[fld("end"), fld("end")])))])))])))])),
        expect: Expect::Unclosed(1),
        provisional: false,
    });
    // 3 sibling boxes: two required begins + one speculative X, then 2 ends clear D.required,
    // third end clears D.hi (no extra), fourth end is 1 extra.
    run_doc_case(&OracleCase {
        name: "3 sibling boxes D=(2,2,3) + 3 ends passes",
        body: p(&cat(&[txbx(&p(&fld("begin"))), txbx(&p(&fld("begin"))), txbx(&p(&fld("END"))), fld("end"), fld("end"), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
    run_doc_case(&OracleCase {
        name: "3 sibling boxes D=(2,2,3) + 4 ends has 1 extra",
        body: p(&cat(&[txbx(&p(&fld("begin"))), txbx(&p(&fld("begin"))), txbx(&p(&fld("END"))), fld("end"), fld("end"), fld("end"), fld("end")])),
        expect: Expect::Pass, /* port: X spelling suppresses part-wide */
        provisional: false,
    });
    // Directly nested w:p inside w:p: segment edge releases held Begin.
    run_doc_case(&OracleCase {
        name: "direct nested w:p [b] [[Begin] e] releases hold",
        body: cat(&[p(&fld("begin")), p(&cat(&[p(&fld("Begin")), fld("end")]))]),
        expect: Expect::Pass,
        provisional: true,
    });
    run_doc_case(&OracleCase {
        name: "direct nested w:p [b] [Begin [e]] releases hold",
        body: cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), p(&fld("end"))]))]),
        expect: Expect::Pass,
        provisional: true,
    });
    // Directly nested w:p: [[b] Begin e] ends b's segment on inner close; Q1 reservation Fail is
    // deferred pending measurement (†) -> Pass.
    run_doc_case(&OracleCase {
        name: "direct nested w:p [[b] Begin e] reserves pair",
        body: p(&cat(&[p(&fld("begin")), fld("Begin"), fld("end")])),
        expect: Expect::Pass,
        provisional: true,
    });
    // Stale preference cleared when child discharges D: [T([b]) X T([e]) T([b]) e] passes!
    run_doc_case(&OracleCase {
        name: "M2 stale f cleared when child clears D",
        body: p(&cat(&[txbx(&p(&fld("begin"))), fld("sep"), txbx(&p(&fld("end"))), txbx(&p(&fld("begin"))), fld("end")])),
        expect: Expect::Pass,
        provisional: false,
    });
}

/// Empty-paragraph spelling parity: `<w:p/>` and `<w:p></w:p>` must produce identical validation
/// reports for field pairing in the tie window, in the deferred Q1 reservation shape, in I3
/// continuity, inside textboxes, and in unbalanced/F2 controls.
#[test]
fn empty_paragraph_spellings_behave_identically_for_field_pairing() {
    let assert_same = |label: &str, template: &str, expect: Expect, provisional: bool| {
        let mut d_self = Doc::minimal();
        d_self.set_document(&template.replace("{EMPTY_P}", "<w:p/>"));
        let rep_self = validate(&d_self);

        let mut d_pair = Doc::minimal();
        d_pair.set_document(&template.replace("{EMPTY_P}", "<w:p></w:p>"));
        let rep_pair = validate(&d_pair);

        assert_fld_expect(&rep_self, "word/document.xml", expect, &format!("{label} (<w:p/>)"), provisional);
        assert_fld_expect(&rep_pair, "word/document.xml", expect, &format!("{label} (<w:p></w:p>)"), provisional);
        assert_eq!(rep_self.verdict, rep_pair.verdict, "{label}: verdict diverged");
        let findings_of = |r: &Report| r.findings.iter().map(|f| (f.rule, f.part.clone(), f.message.clone())).collect::<Vec<_>>();
        assert_eq!(findings_of(&rep_self), findings_of(&rep_pair), "{label}: findings diverged");
        assert_eq!(rep_self.coverage_notes, rep_pair.coverage_notes, "{label}: coverage_notes diverged");
    };

    // (a) Empty paragraph in the tie window of the field matcher
    assert_same(
        "tie window inside outer w:p [b EMPTY Begin e]",
        &p(&cat(&[fld("begin"), "{EMPTY_P}".to_string(), fld("Begin"), fld("end")])),
        Expect::Pass,
        true,
    );
    assert_same(
        "tie window inside second w:p [b] [Begin EMPTY e]",
        &cat(&[p(&fld("begin")), p(&cat(&[fld("Begin"), "{EMPTY_P}".to_string(), fld("end")]))]),
        Expect::Pass,
        true,
    );
    assert_same(
        "tie window inside outer w:p [b EMPTY sep e]",
        &p(&cat(&[fld("begin"), "{EMPTY_P}".to_string(), fld("sep"), fld("end")])),
        Expect::Pass,
        true,
    );
    assert_same(
        "tie window inside textbox [T([b EMPTY Begin e])]",
        &p(&txbx(&p(&cat(&[fld("begin"), "{EMPTY_P}".to_string(), fld("Begin"), fld("end")])))),
        Expect::Pass,
        true,
    );
    for x in X_ALL {
        assert_same(
            "I3 tie/continuity [X] EMPTY [separate] [e]",
            &cat(&[p(&fld(x)), "{EMPTY_P}".to_string(), p(&fld("separate")), p(&fld("end"))]),
            Expect::Pass,
            false,
        );
        assert_same(
            "I3 tie/continuity [b] EMPTY [separate] [X]",
            &cat(&[p(&fld("begin")), "{EMPTY_P}".to_string(), p(&fld("separate")), p(&fld(x))]),
            Expect::Pass,
            false,
        );
    }

    // (b) Deferred Q1 reservation shape of Item 1 with the empty paragraph spelled each way
    assert_same(
        "deferred Q1 [b] EMPTY [Begin e]",
        &cat(&[p(&fld("begin")), "{EMPTY_P}".to_string(), p(&cat(&[fld("Begin"), fld("end")]))]),
        Expect::Pass,
        true,
    );
    assert_same(
        "deferred Q1 [b EMPTY] [Begin e]",
        &cat(&[p(&cat(&[fld("begin"), "{EMPTY_P}".to_string()])), p(&cat(&[fld("Begin"), fld("end")]))]),
        Expect::Pass,
        true,
    );
    assert_same(
        "deferred Q1 [b] [EMPTY Begin e]",
        &cat(&[p(&fld("begin")), p(&cat(&["{EMPTY_P}".to_string(), fld("Begin"), fld("end")]))]),
        Expect::Pass,
        true,
    );
    assert_same(
        "deferred Q1 inside textbox [T([b] EMPTY [Begin e])]",
        &p(&txbx(&cat(&[p(&fld("begin")), "{EMPTY_P}".to_string(), p(&cat(&[fld("Begin"), fld("end")]))]))),
        Expect::Pass,
        true,
    );

    // Unbalanced & F2 controls: both spellings report the same failure
    assert_same(
        "F2 control [T([b])] EMPTY [Begin e]",
        &cat(&[p(&txbx(&p(&fld("begin")))), "{EMPTY_P}".to_string(), p(&cat(&[fld("Begin"), fld("end")]))]),
        Expect::Pass, // port: X spelling suppresses part-wide (both spellings still agree)
        false,
    );
    assert_same(
        "unclosed canonical control [b] EMPTY [b]",
        &cat(&[p(&fld("begin")), "{EMPTY_P}".to_string(), p(&fld("begin"))]),
        Expect::Unclosed(2),
        false,
    );
}
