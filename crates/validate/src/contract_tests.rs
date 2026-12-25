//! The generated register, its rejection paths, and the sealed-authority boundary audit run with
//! the ordinary validator tests.
//!
//! **Capability boundary model**: Rust module visibility, type privacy, and invariant `'scope`
//! lifetime branding (`package::authority`) are the actual capability boundary — check modules
//! outside `package::authority` never receive raw outer-ZIP bytes or private `SealedPackage`
//! internals, and cannot forge branded handles or scope witnesses. This test file audits two
//! complementary invariants using Rust lexical tokenization (`proc_macro2` + `litrs`, dev-deps
//! only — no comment-stripping substring scanners):
//! 1. The `pub` surface of `src/package/authority.rs` (private internals stay private, `Withheld`
//!    has a single constructor choke point, and `SealedPackage` exposes zero `pub` fields).
//! 2. Decoded literal signatures (byte strings, byte/integer arrays, integer constants decoded to
//!    actual byte values while ignoring ordinary `LitStr` string literals by construction) plus
//!    exact `zip` crate identifiers across `src/` and `tests/`, checked against a token-precise
//!    reviewed exception table for test/oracle fixtures.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use proc_macro2::{Delimiter, TokenStream, TokenTree};

#[test]
fn observation_contracts_are_current_and_reject_undeclared_consumption() {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("observations/generate.py");
    let mut result = std::process::Command::new("python3").arg(&script).args(["--check", "--self-test"]).output();
    if result.as_ref().is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        result = std::process::Command::new("python").arg(&script).args(["--check", "--self-test"]).output();
    }
    let output = result.expect("Python 3 is required for the observation-contract and model tooling gates");
    assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
}

#[test]
fn authority_boundary_seals_raw_zip_entries_and_capability_constructors() {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    if let Err(err) = audit_crate_boundary(crate_root) {
        panic!("{err}");
    }
}

fn audit_crate_boundary(crate_root: &Path) -> Result<(), String> {
    let src_root = crate_root.join("src");
    let tests_root = crate_root.join("tests");

    let mut src_files = Vec::new();
    collect_rs_files(&src_root, &mut src_files);
    src_files.sort();

    let mut test_files = Vec::new();
    collect_rs_files(&tests_root, &mut test_files);
    test_files.sort();

    // Reviewed token-precise exception table for test/oracle files outside `package::authority`.
    // Every entry names the EXACT `zip` crate identifiers and decoded raw-header signature tokens
    // permitted in that file:
    //   - any detected token absent from a file's permitted set FAILS the test;
    //   - any permitted token no longer present in the file FAILS as stale (unrelated identifiers
    //     such as `raw_zip::` never satisfy `zip::` or writer identifiers, and ordinary `LitStr`
    //     string literals are ignored by construction).
    // For `src/` files this exception applies strictly to `#[cfg(test)]` / `*_tests.rs`; production
    // `src/` code has ZERO exceptions.
    let reviewed_exceptions: BTreeMap<&str, &[&str]> = BTreeMap::from([
        // #[cfg(test)] synthetic .docx fixture builders (`ZipWriter`) + local/central uncompressed-size patching
        ("src/lib.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod", "raw-lfh-bstr", "raw-cdfh-bstr"][..]),
        // synthetic .docx fixture builder (`ZipWriter`)
        ("src/resolution_tests.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod"][..]),
        // independent `zip` filename-decoding oracle included in `authority::tests`
        ("src/zip_name_tests.rs", &["zip::", "ZipArchive"][..]),
        // shared integration-test fixture builder (`ZipWriter`) + case/duplicate raw-header patching
        ("tests/common/mod.rs", &["zip::", "ZipWriter", "SimpleFileOptions", "CompressionMethod", "raw-lfh-bytes", "raw-cdfh-bytes"][..]),
        // synthetic stored-ZIP fixture builder
        ("tests/common/raw_zip.rs", &["raw-lfh-hex", "raw-cdfh-hex", "raw-eocd-hex"][..]),
        // synthetic deflated-payload fixture builder (`ZipWriter`) + byte-string local/central header patching
        (
            "tests/it/round20.rs",
            &["zip::", "ZipWriter", "FileOptions", "ExtendedFileOptions", "CompressionMethod", "raw-lfh-bstr", "raw-cdfh-bstr"][..],
        ),
        // synthetic encrypted-flag local/central header patching
        ("tests/it/round20_recording.rs", &["raw-lfh-bstr", "raw-cdfh-bstr"][..]),
        // synthetic raw-ZIP EOCD/CD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round21.rs",
            &["zip::", "ZipArchive", "raw-lfh-hex", "raw-cdfh-hex", "raw-eocd-hex", "raw-zip64-eocd-hex", "raw-zip64-loc-hex"][..],
        ),
        // synthetic malformed/EOCD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round22.rs",
            &[
                "zip::",
                "ZipArchive",
                "ZipWriter",
                "SimpleFileOptions",
                "CompressionMethod",
                "raw-lfh-bytes",
                "raw-lfh-hex",
                "raw-cdfh-hex",
                "raw-eocd-hex",
                "raw-zip64-eocd-hex",
                "raw-zip64-loc-hex",
            ][..],
        ),
        // synthetic malformed/EOCD fixture builder + independent `ZipArchive` oracle
        (
            "tests/it/round23.rs",
            &[
                "zip::",
                "ZipArchive",
                "ZipWriter",
                "SimpleFileOptions",
                "CompressionMethod",
                "raw-lfh-bytes",
                "raw-lfh-hex",
                "raw-cdfh-hex",
                "raw-eocd-hex",
                "raw-zip64-eocd-hex",
                "raw-zip64-loc-hex",
            ][..],
        ),
    ]);

    let mut visited_exception_files: BTreeSet<String> = BTreeSet::new();
    let mut saw_authority = false;

    for path in src_files.iter().chain(test_files.iter()) {
        let rel = path.strip_prefix(crate_root).unwrap().to_string_lossy().replace('\\', "/");
        if rel == "src/contracts_generated.rs" {
            continue;
        }
        let raw = fs::read_to_string(path).unwrap();
        let all_tokens = parse_tokens(&raw, &rel);

        if rel == "src/package/authority.rs" {
            saw_authority = true;
            let prod_tokens = strip_cfg_test_items(&all_tokens);
            check_authority_pub_surface(&prod_tokens)?;
            continue;
        }

        // 1. Production code in `src/` (excluding `*_tests.rs` and `#[cfg(test)]` items):
        //    zero exceptions for any raw ZIP, authority-internal, or capability token.
        if rel.starts_with("src/") && !rel.ends_with("_tests.rs") {
            let prod_tokens = strip_cfg_test_items(&all_tokens);
            let prod_audit = audit_tokens(&prod_tokens);
            if !prod_audit.forbidden_authority.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden tokens {:?} found outside package::authority",
                    prod_audit.forbidden_authority
                ));
            }
            if !prod_audit.forbidden_struct_literals.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden struct literals {:?} found outside package::authority",
                    prod_audit.forbidden_struct_literals
                ));
            }
            if !prod_audit.zip_and_raw.is_empty() {
                return Err(format!(
                    "authority boundary violation in {rel} (production): forbidden ZIP/raw-header tokens {:?} found outside package::authority",
                    prod_audit.zip_and_raw
                ));
            }
        }

        // 2. Full file (including `#[cfg(test)]`, `*_tests.rs`, and `tests/**`):
        //    - Authority-internal and capability tokens have ZERO exceptions.
        let full_audit = audit_tokens(&all_tokens);
        if !full_audit.forbidden_authority.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: forbidden tokens {:?} found outside package::authority",
                full_audit.forbidden_authority
            ));
        }
        if !full_audit.forbidden_struct_literals.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: forbidden struct literals {:?} found outside package::authority",
                full_audit.forbidden_struct_literals
            ));
        }

        //    - ZIP reader/writer identifiers and decoded raw-header signatures require an exact
        //      token-precise entry in `reviewed_exceptions`.
        let permitted_tokens: BTreeSet<&str> = reviewed_exceptions.get(rel.as_str()).map(|list| list.iter().copied().collect()).unwrap_or_default();
        if reviewed_exceptions.contains_key(rel.as_str()) {
            visited_exception_files.insert(rel.clone());
        }
        let unpermitted: Vec<&str> = full_audit.zip_and_raw.difference(&permitted_tokens).copied().collect();
        if !unpermitted.is_empty() {
            return Err(format!(
                "authority boundary violation in {rel}: unpermitted ZIP/raw-header tokens {unpermitted:?} outside reviewed exception list"
            ));
        }
        let stale: Vec<&str> = permitted_tokens.difference(&full_audit.zip_and_raw).copied().collect();
        if !stale.is_empty() {
            return Err(format!("stale exception tokens in reviewed_exceptions for {rel}: {stale:?} are no longer present in the file"));
        }
    }

    if !saw_authority {
        return Err("expected src/package/authority.rs to exist".to_string());
    }
    for exc in reviewed_exceptions.keys() {
        if !visited_exception_files.contains(*exc) {
            return Err(format!("stale file entry in reviewed_exceptions: {exc}"));
        }
    }
    Ok(())
}

#[test]
fn token_precise_boundary_scanner_rejects_raw_zip_import_as_zip_crate_match() {
    // Astra's Round-1 mutation probe: removing real ZIP/writer identifiers while leaving
    // `use raw_zip::Record;` must NOT satisfy `zip::` or writer tokens.
    let mutated = r#"
        #[path = "../common/raw_zip.rs"]
        mod raw_zip;
        use raw_zip::Record;
        fn helper(_r: &[Record]) {}
    "#;
    let audit = audit_tokens(&parse_tokens(mutated, "probe"));
    assert!(audit.zip_and_raw.is_empty(), "raw_zip:: import must never satisfy zip:: or writer tokens, got {:?}", audit.zip_and_raw);
}

#[test]
fn lexical_boundary_scanner_decodes_escaped_byte_strings_and_ignores_ordinary_strings() {
    // Astra's Round-2 escaping mutation 1: alternative escape spellings of ZIP signatures in
    // byte-string literals (`b"\x50\x4b\x03\x04"`, `b"\x50K\x01\x02"`), byte-char array literals
    // (`[b'P', b'K', 5, 6]`), and decimal u32 literals (`67324752u32` == 0x04034b50) are decoded to
    // actual byte/integer values and caught by construction.
    let escaped_signatures = r#"
        const A: &[u8] = b"\x50\x4b\x03\x04";
        const B: &[u8] = b"\x50K\x01\x02";
        const C: [u8; 4] = [b'P', b'K', 5, 6];
        const D: u32 = 67324752u32;
    "#;
    let escaped_audit = audit_tokens(&parse_tokens(escaped_signatures, "escaped"));
    assert_eq!(
        escaped_audit.zip_and_raw,
        BTreeSet::from(["raw-lfh-bstr", "raw-cdfh-bstr", "raw-eocd-bytes", "raw-lfh-hex"]),
        "escaped/alternative signature spellings must be decoded and detected by construction"
    );

    // Astra's Round-2 escaping mutation 2: tokens and byte-string spellings appearing inside
    // ordinary `LitStr` string literals (and raw strings) are ignored by construction.
    let inside_ordinary_strings = r####"
        const S1: &str = "b\"\x50\x4b\x03\x04\"";
        const S2: &str = r#"b"PK\x03\x04" [0x50, 0x4b, 0x03, 0x04] 0x04034b50"#;
        const S3: &str = "zip::ZipWriter CentralDirectory Withheld( SealedPackage {";
    "####;
    let string_audit = audit_tokens(&parse_tokens(inside_ordinary_strings, "strings"));
    assert!(
        string_audit.zip_and_raw.is_empty() && string_audit.forbidden_authority.is_empty() && string_audit.forbidden_struct_literals.is_empty(),
        "ordinary LitStr contents must be ignored by construction: zip={:?} auth={:?} struct={:?}",
        string_audit.zip_and_raw,
        string_audit.forbidden_authority,
        string_audit.forbidden_struct_literals
    );
}

#[test]
fn raw_identifier_mutations_are_flagged_by_boundary_and_visibility_audits() {
    // Direct scanner check: raw identifier spellings (`r#...`) must normalize to their plain
    // identifiers for ZIP access, authority-internal names, calls, and struct literals.
    let raw_zip_src = r#"
        use r#zip::r#ZipArchive as ReviewZipArchive;
        fn probe(_a: r#CentralDirectory) {
            let _ = r#part_bytes();
            let _ = r#SealedPackage { x: 1 };
        }
    "#;
    let raw_audit = audit_tokens(&parse_tokens(raw_zip_src, "raw_ident_probe"));
    assert_eq!(raw_audit.zip_and_raw, BTreeSet::from(["zip::", "ZipArchive"]));
    assert_eq!(raw_audit.forbidden_authority, BTreeSet::from(["CentralDirectory", "part_bytes("]));
    assert_eq!(raw_audit.forbidden_struct_literals, BTreeSet::from(["SealedPackage"]));

    // Full temporary-copy audit covering Astra's raw-identifier mutation in an unlisted test file
    // and raw spellings of private authority identifiers in the visibility audit.
    let tmp = TempCrateCopy::from_current_crate();
    audit_crate_boundary(&tmp.root).expect("unmodified temporary copy must pass full audit");

    // Mutation 1: unlisted test file with `use r#zip::r#ZipArchive as ReviewZipArchive;`.
    let unlisted_test = tmp.root.join("tests/it/raw_ident_mutation_probe.rs");
    fs::write(&unlisted_test, "use r#zip::r#ZipArchive as ReviewZipArchive;\n").unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("raw-identifier ZIP import in unlisted test file must fail audit");
    assert!(
        err.contains("tests/it/raw_ident_mutation_probe.rs") && err.contains("zip::") && err.contains("ZipArchive"),
        "expected audit error to flag raw ZIP import, got: {err}"
    );
    fs::remove_file(&unlisted_test).unwrap();

    // Mutation 2: raw private authority type, function, and Withheld constructor in `authority.rs`.
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig_authority = fs::read_to_string(&authority_path).unwrap();

    let pub_raw_type = format!("{orig_authority}\npub struct r#SealedEntry;\n");
    fs::write(&authority_path, &pub_raw_type).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub struct r#SealedEntry must fail visibility audit");
    assert!(err.contains("SealedEntry"), "expected visibility error for SealedEntry, got: {err}");

    let pub_raw_fn = format!("{orig_authority}\npub(crate) fn r#part_bytes() {{}}\n");
    fs::write(&authority_path, &pub_raw_fn).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub(crate) fn r#part_bytes must fail visibility audit");
    assert!(err.contains("part_bytes"), "expected visibility error for part_bytes, got: {err}");

    let raw_withheld_ctor = format!("{orig_authority}\nfn extra_withheld() {{ let _ = r#Withheld(()); }}\n");
    fs::write(&authority_path, &raw_withheld_ctor).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("extra r#Withheld(...) constructor must fail authority surface audit");
    assert!(err.contains("Withheld"), "expected Withheld constructor count error, got: {err}");

    // Positive control: raw-spelled `r#SealedPackage` with all-private fields must be recognized
    // and accepted without error.
    let raw_sealed_private_fields = orig_authority.replacen("pub struct SealedPackage {", "pub struct r#SealedPackage {", 1);
    assert_ne!(raw_sealed_private_fields, orig_authority, "expected SealedPackage definition in authority.rs");
    fs::write(&authority_path, &raw_sealed_private_fields).unwrap();
    audit_crate_boundary(&tmp.root).expect("raw-spelled r#SealedPackage with only private fields must pass authority surface audit");

    // Negative case: raw-spelled `r#SealedPackage` with a `pub` field must fail with the specific
    // field-visibility error (not a missing-definition lookup error).
    let raw_sealed_pub_field = orig_authority.replacen("pub struct SealedPackage {", "pub struct r#SealedPackage {\n    pub leak: u8,", 1);
    assert_ne!(raw_sealed_pub_field, orig_authority, "expected SealedPackage definition in authority.rs");
    fs::write(&authority_path, &raw_sealed_pub_field).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub field on r#SealedPackage must fail authority surface audit");
    assert_eq!(
        err, "SealedPackage must not expose any pub or pub(...) fields",
        "expected specific SealedPackage pub-field visibility error, got: {err}"
    );

    fs::write(&authority_path, &orig_authority).unwrap();
    audit_crate_boundary(&tmp.root).expect("restored temporary copy must pass full audit");
}

#[test]
fn aliased_zip_crate_imports_are_flagged_while_std_iter_zip_passes() {
    for src in [
        "use zip as zip_dep;",
        "use ::zip as zip_dep;",
        "use r#zip as zip_dep;",
        "extern crate zip as z;",
        "extern crate r#zip as z;",
        "use {std::fmt, zip as z};",
        "use ::{std::fmt, zip as z};",
        "use {{zip as z}};",
        "use {{{zip}}};",
        "use {{{zip as z}}};",
        "use ::{{zip as z}};",
        "use {std::fmt, {zip as z}};",
        "use {std::fmt, {{r#zip as z}}};",
    ] {
        let audit = audit_tokens(&parse_tokens(src, "zip_alias_probe"));
        assert!(audit.zip_and_raw.contains("zip::"), "expected ZIP crate reference for `{src}`, got {:?}", audit.zip_and_raw);
    }

    let std_controls = r#"
        use std::iter::zip as z;
        use ::std::iter::zip as z2;
        use std::iter::{zip as z3};
        use std::{iter::zip, fmt};
        use {std::{iter::zip, fmt}};
        use {{crate::local::zip}};
        use {{{crate::local::zip as z4}}};
        use {std::fmt, {crate::local::zip}};
    "#;
    let control_audit = audit_tokens(&parse_tokens(std_controls, "std_iter_zip_control"));
    assert!(
        control_audit.zip_and_raw.is_empty(),
        "qualified non-crate zip imports must not be flagged as ZIP crate references, got {:?}",
        control_audit.zip_and_raw
    );

    let tmp = TempCrateCopy::from_current_crate();
    let probe = tmp.root.join("tests/it/zip_alias_mutation_probe.rs");

    for control in ["use std::iter::zip as z;\n", "use std::{iter::zip, fmt};\n", "use {{crate::local::zip}};\n"] {
        fs::write(&probe, control).unwrap();
        audit_crate_boundary(&tmp.root).unwrap_or_else(|e| panic!("control `{control}` must pass full crate boundary audit: {e}"));
    }

    for src in ["use zip as zip_dep;\n", "extern crate zip as z;\n", "use {{zip as z}};\n", "use {{{zip}}};\n", "use {std::fmt, {zip as z}};\n"] {
        fs::write(&probe, src).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("aliased zip crate import must fail full crate boundary audit");
        assert!(err.contains("tests/it/zip_alias_mutation_probe.rs") && err.contains("zip::"), "expected audit error to flag `{src}`, got: {err}");
    }

    fs::remove_file(&probe).unwrap();

    // Production file mutation (Astra Finding 2): `use {{zip as z}};` in `src/` must fail.
    let prod_probe = tmp.root.join("src/nested_zip_alias_probe.rs");
    fs::write(&prod_probe, "use {{zip as z}};\n").unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("nested root use group `use {{zip as z}};` in production src/ must fail");
    assert!(
        err.contains("src/nested_zip_alias_probe.rs") && err.contains("production") && err.contains("zip::"),
        "expected production audit error for nested root use group, got: {err}"
    );
    fs::remove_file(&prod_probe).unwrap();
}

#[test]
fn raw_use_module_identifier_is_not_mistaken_for_use_keyword() {
    // Astra Finding 3: `r#use` is an ordinary module identifier, never the `use` keyword.
    let clean_raw_use = r#"
        mod r#use {
            pub fn zip() {}
        }
        use crate::r#use::zip as z;
        use crate::r#use::{zip as z2};
        use crate::r#use::{{zip as z3}};
    "#;
    let audit = audit_tokens(&parse_tokens(clean_raw_use, "raw_use_mod_control"));
    assert!(
        audit.zip_and_raw.is_empty(),
        "raw identifier `r#use` before `::zip` must not be mistaken for the `use` keyword, got {:?}",
        audit.zip_and_raw
    );

    // Genuine root `zip` crate imports (including raw-identifier crate name `r#zip`) stay rejected.
    for src in ["use zip as z;", "use ::zip as z;", "use r#zip as z;", "use ::r#zip as z;", "extern crate zip as z;", "extern crate r#zip as z;"] {
        let audit = audit_tokens(&parse_tokens(src, "genuine_root_zip_probe"));
        assert!(audit.zip_and_raw.contains("zip::"), "expected ZIP crate reference for `{src}`, got {:?}", audit.zip_and_raw);
    }

    let tmp = TempCrateCopy::from_current_crate();
    let prod_probe = tmp.root.join("src/raw_use_mod_probe.rs");
    fs::write(&prod_probe, "mod r#use { pub fn zip() {} }\nuse crate::r#use::zip as z;\n").unwrap();
    audit_crate_boundary(&tmp.root).expect("`use crate::r#use::zip as z;` in production src/ must stay clean");
    fs::remove_file(&prod_probe).unwrap();
}

#[test]
fn moved_sole_withheld_constructor_is_rejected_by_surface_audit() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();
    let target = "        Withheld(self._brand)\n    }";
    assert!(orig.contains(target), "expected sole Withheld constructor at end of CheckCtx::issue_withheld");

    // Mutation A: move sole construction into a sibling helper on `CheckCtx` (total count stays 1).
    let sibling_helper = orig.replacen(
        target,
        "        self.rogue_withheld()\n    }\n    fn rogue_withheld(&self) -> Withheld<'scope> {\n        Withheld(self._brand)\n    }",
        1,
    );
    fs::write(&authority_path, &sibling_helper).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("moving sole Withheld(...) to sibling helper must fail");
    assert!(err.contains("CheckCtx::issue_withheld"), "expected CheckCtx::issue_withheld error, got: {err}");

    // Mutation B: move sole construction into a free function outside `impl CheckCtx` (total count stays 1).
    let free_fn = format!(
        "{}\nfn rogue_free_withheld<'scope>(brand: InvariantBrand<'scope>) -> Withheld<'scope> {{ Withheld(brand) }}\n",
        orig.replacen(target, "        rogue_free_withheld(self._brand)\n    }", 1)
    );
    fs::write(&authority_path, &free_fn).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("moving sole Withheld(...) to free function must fail");
    assert!(err.contains("CheckCtx::issue_withheld"), "expected CheckCtx::issue_withheld error, got: {err}");

    // Mutation C: hide sole construction inside a nested `fn` inside `issue_withheld` (total count stays 1).
    let nested_fn =
        orig.replacen(target, "        fn rogue<'s>(b: InvariantBrand<'s>) -> Withheld<'s> { Withheld(b) }\n        rogue(self._brand)\n    }", 1);
    fs::write(&authority_path, &nested_fn).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("nesting sole Withheld(...) in inner fn must fail");
    assert!(err.contains("CheckCtx::issue_withheld"), "expected CheckCtx::issue_withheld error, got: {err}");

    // Mutation D (Astra Finding 4): hide sole construction inside a nested `fn` whose return type
    // carries a braced const generic argument (`Identity<{ 2 - 1 }, Withheld<'s>>`).
    let nested_braced_const = orig.replacen(
        target,
        "        type Identity<const N: usize, T> = T;\n        fn rogue<'s>(b: InvariantBrand<'s>) -> Identity<{ 2 - 1 }, Withheld<'s>> { Withheld(b) }\n        rogue(self._brand)\n    }",
        1,
    );
    fs::write(&authority_path, &nested_braced_const).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("nesting sole Withheld(...) in inner fn with braced const arg must fail");
    assert!(err.contains("CheckCtx::issue_withheld"), "expected CheckCtx::issue_withheld error, got: {err}");

    // Mutation E: hide sole construction inside a nested `fn` whose `where`-clause carries a
    // braced const generic argument (including a `->` return arrow inside bounds).
    let nested_where_const = orig.replacen(
        target,
        "        type Identity<const N: usize, T> = T;\n        fn rogue<'s, F>(b: InvariantBrand<'s>) -> Withheld<'s> where F: Fn() -> Identity<{ 2 - 1 }, ()> { Withheld(b) }\n        rogue::<fn()>(self._brand)\n    }",
        1,
    );
    fs::write(&authority_path, &nested_where_const).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("nesting sole Withheld(...) in inner fn with where-clause braced const arg must fail");
    assert!(err.contains("CheckCtx::issue_withheld"), "expected CheckCtx::issue_withheld error, got: {err}");

    // Positive control 1: raw-spelled `r#CheckCtx` / `r#issue_withheld` still passes.
    let raw_spelled = orig.replacen("impl<'scope, 'pkg> CheckCtx<'scope, 'pkg> {", "impl<'scope, 'pkg> r#CheckCtx<'scope, 'pkg> {", 1).replacen(
        "fn issue_withheld(",
        "fn r#issue_withheld(",
        1,
    );
    assert_ne!(raw_spelled, orig);
    fs::write(&authority_path, &raw_spelled).unwrap();
    audit_crate_boundary(&tmp.root).expect("raw-spelled CheckCtx::issue_withheld must pass");

    // Positive control 2: legitimate `CheckCtx::issue_withheld` whose signature itself carries a
    // braced const generic argument (and where-clause const generic argument) must still pass.
    let sig_target = "    fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Withheld<'scope> {";
    assert!(orig.contains(sig_target), "expected CheckCtx::issue_withheld signature in authority.rs");
    let braced_const_sig = format!(
        "type Identity<const N: usize, T> = T;\n{}",
        orig.replacen(
            sig_target,
            "    fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Identity<{ 2 - 1 }, Withheld<'scope>> where Identity<{ 1 + 1 }, ()>: Copy {",
            1,
        )
    );
    fs::write(&authority_path, &braced_const_sig).unwrap();
    audit_crate_boundary(&tmp.root).expect("legitimate CheckCtx::issue_withheld with braced const generic signature must pass");

    fs::write(&authority_path, &orig).unwrap();
}

#[test]
fn nested_fn_with_braced_type_macro_cannot_hide_withheld_constructor() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();
    let target = "        Withheld(self._brand)\n    }";
    assert!(orig.contains(target), "expected sole Withheld constructor at end of CheckCtx::issue_withheld");

    // Low B core mutation: hide sole construction inside a nested `fn` whose return type is a
    // braced type macro (`review_ty!{Withheld<'s>}`).
    for (label, replacement) in [
        (
            "braced type macro return",
            "        macro_rules! review_ty { ($t:ty) => { $t }; }\n        fn rogue<'s>(b: InvariantBrand<'s>) -> review_ty!{Withheld<'s>} { Withheld(b) }\n        rogue(self._brand)\n    }",
        ),
        (
            "qualified braced type macro return",
            "        fn rogue<'s>(b: InvariantBrand<'s>) -> crate::review_ty!{Withheld<'s>} { Withheld(b) }\n        rogue(self._brand)\n    }",
        ),
        (
            "braced type macro in where clause",
            "        fn rogue<'s, F>(b: InvariantBrand<'s>) -> Withheld<'s> where review_ty!{()}: Copy, F: Fn() -> review_ty!{()} { Withheld(b) }\n        rogue::<fn()>(self._brand)\n    }",
        ),
        (
            "raw-ident braced type macro return",
            "        fn rogue<'s>(b: InvariantBrand<'s>) -> r#type!{Withheld<'s>} { Withheld(b) }\n        rogue(self._brand)\n    }",
        ),
        (
            "never-type nested fn hiding Withheld",
            "        fn rogue<'s>(b: InvariantBrand<'s>) -> ! { let _ = Withheld(b); loop {} }\n        rogue(self._brand)\n    }",
        ),
    ] {
        let mutated = orig.replacen(target, replacement, 1);
        assert_ne!(mutated, orig, "mutation `{label}` must change authority.rs");
        fs::write(&authority_path, &mutated).unwrap();
        let Err(err) = audit_crate_boundary(&tmp.root) else {
            panic!("`{label}` must fail CheckCtx::issue_withheld audit");
        };
        assert!(err.contains("CheckCtx::issue_withheld"), "expected `{label}` to fail CheckCtx::issue_withheld audit, got: {err}");
    }

    // Braced macro in `struct SealedPackage` where-clause must not hide a `pub` field.
    let sealed_where_pub = orig.replacen("pub struct SealedPackage {", "pub struct SealedPackage where review_ty!{()}: Copy {\n    pub leak: u8,", 1);
    assert_ne!(sealed_where_pub, orig, "expected SealedPackage definition in authority.rs");
    fs::write(&authority_path, &sealed_where_pub).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("pub field after braced macro in SealedPackage where-clause must fail");
    assert_eq!(err, "SealedPackage must not expose any pub or pub(...) fields");

    // Positive control 1: legitimate `CheckCtx::issue_withheld` with a braced type macro in its own
    // signature still passes when `Withheld(self._brand)` resides directly in its body.
    let sig_target = "    fn issue_withheld(&mut self, message: String, deduplicate: bool) -> Withheld<'scope> {";
    assert!(orig.contains(sig_target), "expected CheckCtx::issue_withheld signature in authority.rs");
    let braced_macro_sig =
        orig.replacen(sig_target, "    fn issue_withheld(&mut self, message: String, deduplicate: bool) -> review_ty!{Withheld<'scope>} {", 1);
    fs::write(&authority_path, &braced_macro_sig).unwrap();
    audit_crate_boundary(&tmp.root).expect("legitimate CheckCtx::issue_withheld with braced type macro return must pass");

    // Positive control 2: diverging nested helpers returning `!`, `&'a !`, `&'a mut !`, `*const !`
    // must NOT be mistaken for braced macros (their bodies end cleanly before `Withheld(self._brand)`).
    let never_helpers = orig.replacen(
        target,
        "        fn helper_never() -> ! { loop {} }\n        fn helper_ref<'a>() -> &'a ! { loop {} }\n        fn helper_mut<'a>() -> &'a mut ! { loop {} }\n        fn helper_ptr() -> *const ! { loop {} }\n        Withheld(self._brand)\n    }",
        1,
    );
    fs::write(&authority_path, &never_helpers).unwrap();
    audit_crate_boundary(&tmp.root).expect("never-type nested helpers before sole Withheld(...) must pass");

    // Negative control for `strip_cfg_test_items`: a `#[cfg(test)]` item-level braced macro must
    // end at its own closing brace and must NOT swallow a following production visibility violation.
    let cfg_test_item_macro = format!("{orig}\n#[cfg(test)]\nreview_test_item! {{ fn ok() {{}} }}\npub(crate) fn part_bytes() {{}}\n");
    fs::write(&authority_path, &cfg_test_item_macro).unwrap();
    let err = audit_crate_boundary(&tmp.root).expect_err("production fn after #[cfg(test)] braced macro item must still be audited");
    assert!(err.contains("fn part_bytes must remain private"), "expected part_bytes visibility error, got: {err}");

    fs::write(&authority_path, &orig).unwrap();
}

#[test]
fn modifier_prefixed_authority_functions_are_rejected_by_visibility_audit() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();

    for decl in [
        "pub(crate) const fn part_bytes() {}",
        "pub(crate) async fn part_bytes() {}",
        "pub(crate) unsafe fn part_bytes() {}",
        "pub(crate) extern \"C\" fn part_bytes() {}",
        "pub(crate) extern fn part_bytes() {}",
        "pub(crate) const unsafe extern \"C\" fn r#part_bytes() {}",
    ] {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("modifier-prefixed forbidden fn must fail visibility audit");
        assert!(err.contains("fn part_bytes must remain private"), "expected part_bytes visibility error for `{decl}`, got: {err}");
    }

    let const_control = format!("{orig}\npub(crate) const PART_BYTES_CONTROL: usize = 0;\n");
    fs::write(&authority_path, &const_control).unwrap();
    audit_crate_boundary(&tmp.root).expect("pub(crate) const item must not trigger fn visibility check");

    fs::write(&authority_path, &orig).unwrap();
}

#[test]
fn forbidden_authority_types_are_rejected_across_all_type_declaration_forms() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();

    // Existing struct/enum controls, the four CodeRabbit reproductions (union, trait, type,
    // unsafe trait), additional trait modifiers (auto/unsafe auto/const), visibility variants,
    // raw identifiers, generic/where-clause shapes, and representative coverage of all six
    // forbidden authority type names.
    for (decl, expected_err) in [
        ("pub struct RawZip;", "struct RawZip must remain private to package::authority"),
        ("pub(crate) enum RawZip {}", "enum RawZip must remain private to package::authority"),
        ("pub(crate) union RawZip { f: u32 }", "union RawZip must remain private to package::authority"),
        ("pub trait RawZip {}", "trait RawZip must remain private to package::authority"),
        ("pub type RawZip = u8;", "type RawZip must remain private to package::authority"),
        ("pub unsafe trait RawZip {}", "trait RawZip must remain private to package::authority"),
        ("pub auto trait RawZip {}", "trait RawZip must remain private to package::authority"),
        ("pub(crate) unsafe auto trait RawZip {}", "trait RawZip must remain private to package::authority"),
        ("pub(crate) const trait RawZip {}", "trait RawZip must remain private to package::authority"),
        ("pub(in crate::package) union RawZip { f: u32 }", "union RawZip must remain private to package::authority"),
        // Representative spread across all six forbidden type names in newly covered forms.
        ("pub(crate) union SealedEntry { f: u32 }", "union SealedEntry must remain private to package::authority"),
        ("pub trait RecordMeta {}", "trait RecordMeta must remain private to package::authority"),
        ("pub unsafe trait RawDirectory {}", "trait RawDirectory must remain private to package::authority"),
        ("pub type RawDirectoryView = u8;", "type RawDirectoryView must remain private to package::authority"),
        ("pub(crate) type UnconditionalArchiveFatalProof = u8;", "type UnconditionalArchiveFatalProof must remain private to package::authority"),
        // Raw identifiers on newly covered forms.
        ("pub(crate) union r#RawZip { f: u32 }", "union RawZip must remain private to package::authority"),
        ("pub trait r#SealedEntry {}", "trait SealedEntry must remain private to package::authority"),
        ("pub unsafe trait r#RecordMeta {}", "trait RecordMeta must remain private to package::authority"),
        ("pub(crate) type r#RawDirectory = u8;", "type RawDirectory must remain private to package::authority"),
        // Generic and where-clause shapes on newly covered forms.
        ("pub(crate) union RawZip<T: Copy> where T: Sized { f: T }", "union RawZip must remain private to package::authority"),
        ("pub trait RawZip<'a>: Send where Self: 'a {}", "trait RawZip must remain private to package::authority"),
        ("pub unsafe trait RawZip<T> where T: Copy {}", "trait RawZip must remain private to package::authority"),
        ("pub type RawZip<T> = Option<T>;", "type RawZip must remain private to package::authority"),
        ("pub type RawZip<'a, T> where T: 'a = &'a T;", "type RawZip must remain private to package::authority"),
    ] {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("forbidden type declaration must fail visibility audit");
        assert_eq!(err, expected_err, "unexpected visibility audit result for `{decl}`");
    }

    // All six forbidden type names verified in one newly-covered form (shared normalization).
    for name in ["RawZip", "SealedEntry", "RecordMeta", "RawDirectory", "RawDirectoryView", "UnconditionalArchiveFatalProof"] {
        let decl = format!("pub(crate) type {name} = u8;");
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("forbidden type alias must fail visibility audit");
        assert_eq!(err, format!("type {name} must remain private to package::authority"), "unexpected error for `{decl}`");
    }

    // Positive controls: non-forbidden type declarations and contextual/raw struct field names pass.
    for control in [
        "pub(crate) union SafeUnionControl { f: u32 }",
        "pub(crate) trait SafeTraitControl {}",
        "pub(crate) unsafe trait SafeUnsafeTraitControl {}",
        "pub(crate) auto trait SafeAutoTraitControl {}",
        "pub(crate) type SafeAliasControl<T> = Option<T>;",
        "pub(crate) struct ContextualFieldControl { pub union: u32, pub auto: u32, pub safe: u32, pub r#type: u32 }",
    ] {
        let mutated = format!("{orig}\n{control}\n");
        fs::write(&authority_path, &mutated).unwrap();
        audit_crate_boundary(&tmp.root).unwrap_or_else(|e| panic!("control `{control}` must pass visibility audit: {e}"));
    }

    fs::write(&authority_path, &orig).unwrap();
}

#[test]
fn forbidden_authority_names_are_rejected_in_const_static_mod_use_and_extern_crate() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();

    for (decl, expected_err) in [
        // Value-namespace const and static items (including mut, extern-block safe/unsafe, inherent impl).
        ("pub(crate) const RawZip: u8 = 0;", "const RawZip must remain private to package::authority"),
        ("pub(crate) const part_bytes: usize = 0;", "const part_bytes must remain private to package::authority"),
        ("pub const r#part_bytes: usize = 0;", "const part_bytes must remain private to package::authority"),
        ("impl SealedPackage { pub(crate) const part_bytes: usize = 0; }", "const part_bytes must remain private to package::authority"),
        ("pub static RawZip: u8 = 0;", "static RawZip must remain private to package::authority"),
        ("pub(crate) static part_bytes: usize = 0;", "static part_bytes must remain private to package::authority"),
        ("pub(crate) static mut RawZip: u8 = 0;", "static RawZip must remain private to package::authority"),
        ("pub(crate) static mut r#part_bytes: usize = 0;", "static part_bytes must remain private to package::authority"),
        ("unsafe extern \"C\" { pub safe static RawZip: u8; }", "static RawZip must remain private to package::authority"),
        ("unsafe extern \"C\" { pub unsafe static part_bytes: usize; }", "static part_bytes must remain private to package::authority"),
        // Rust 2024 extern-block safe fn and inherent impl method.
        ("unsafe extern \"C\" { pub safe fn part_bytes(); }", "fn part_bytes must remain private to package::authority"),
        ("impl SealedPackage { pub(crate) fn part_bytes() {} }", "fn part_bytes must remain private to package::authority"),
        // Module declarations.
        ("pub mod RawZip {}", "mod RawZip must remain private to package::authority"),
        ("pub(crate) mod r#SealedEntry;", "mod SealedEntry must remain private to package::authority"),
        ("pub(crate) mod part_bytes {}", "mod part_bytes must remain private to package::authority"),
        // Use re-exports (direct path, alias to forbidden name, renamed forbidden source, groups, self, raw idents).
        ("pub use self::RawZip;", "use RawZip must remain private to package::authority"),
        ("pub(crate) use self::SealedPackage as RawZip;", "use RawZip must remain private to package::authority"),
        ("pub(crate) use self::helper as part_bytes;", "use part_bytes must remain private to package::authority"),
        ("pub(crate) use self::RawZip as PublicAlias;", "use RawZip must remain private to package::authority"),
        ("pub(crate) use self::{SealedPackage, RawDirectoryView};", "use RawDirectoryView must remain private to package::authority"),
        ("pub(crate) use self::RecordMeta::{self};", "use RecordMeta must remain private to package::authority"),
        (
            "pub(crate) use self::SealedPackage::{self as r#UnconditionalArchiveFatalProof};",
            "use UnconditionalArchiveFatalProof must remain private to package::authority",
        ),
        ("pub use ::self::r#RawZip;", "use RawZip must remain private to package::authority"),
        // Extern crate declarations.
        ("pub extern crate RawZip;", "extern crate RawZip must remain private to package::authority"),
        ("pub(crate) extern crate std as RawZip;", "extern crate RawZip must remain private to package::authority"),
        ("pub(crate) extern crate std as r#part_bytes;", "extern crate part_bytes must remain private to package::authority"),
    ] {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let err = audit_crate_boundary(&tmp.root).expect_err("forbidden declaration must fail visibility audit");
        assert_eq!(err, expected_err, "unexpected visibility audit error for `{decl}`");
    }

    for control in [
        "pub(crate) const PART_BYTES_CONTROL: usize = 0;",
        "pub(crate) static SAFE_STATIC_CONTROL: usize = 0;",
        "pub(crate) mod safe_mod_control {}",
        "pub(crate) use crate::resolution::Resolution;",
        "pub(crate) use self::open::SafeHelper;",
        "pub(crate) use self::SealedPackage as _;",
        "pub(crate) extern crate std as safe_std_control;",
    ] {
        let mutated = format!("{orig}\n{control}\n");
        fs::write(&authority_path, &mutated).unwrap();
        audit_crate_boundary(&tmp.root).unwrap_or_else(|e| panic!("control `{control}` must pass visibility audit: {e}"));
    }

    fs::write(&authority_path, &orig).unwrap();
}

#[test]
fn grouped_use_tree_terminal_self_reproductions_and_controls() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let authority_dir = tmp.root.join("src/package/authority");
    let orig = fs::read_to_string(&authority_path).unwrap();
    fs::create_dir_all(&authority_dir).unwrap();

    // Reviewer acceptance case 1: terminal `self` in a group re-exporting forbidden `open`.
    let exports_child = authority_dir.join("exports.rs");
    fs::write(&exports_child, "pub use std::io as open;\n").unwrap();
    fs::write(&authority_path, format!("{orig}\nmod exports;\npub(crate) use exports::{{open::self}};\n")).unwrap();
    let res_missed = audit_crate_boundary(&tmp.root);

    // Control: `exports::open::{self}` must remain rejected.
    fs::write(&authority_path, format!("{orig}\nmod exports;\npub(crate) use exports::open::{{self}};\n")).unwrap();
    let res_control = audit_crate_boundary(&tmp.root);
    fs::remove_file(&exports_child).unwrap();

    // Reviewer acceptance case 2: terminal `self` in a group re-exporting permitted `safe` under
    // a private module named `open`.
    let open_child = authority_dir.join("open.rs");
    fs::write(&open_child, "pub use std::io as safe;\n").unwrap();
    fs::write(&authority_path, format!("{orig}\nmod open;\npub(crate) use open::{{safe::self}};\n")).unwrap();
    let res_fp = audit_crate_boundary(&tmp.root);
    fs::remove_file(&open_child).unwrap();

    fs::remove_dir(&authority_dir).unwrap();
    fs::write(&authority_path, &orig).unwrap();

    assert_eq!(res_missed, Err("use open must remain private to package::authority".to_string()), "exports::{{open::self}} must fail naming open");
    assert_eq!(
        res_control,
        Err("use open must remain private to package::authority".to_string()),
        "exports::open::{{self}} control must still fail naming open"
    );
    assert_eq!(res_fp, Ok(()), "open::{{safe::self}} must pass without false-positiving on open");
}

#[test]
fn use_tree_segment_selection_resolves_effective_leaf_across_all_shapes() {
    let tmp = TempCrateCopy::from_current_crate();
    let authority_path = tmp.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();

    let expected_rejections: &[(&str, &str)] = &[
        // Top-level and root-grouped terminal `self`.
        ("pub(crate) use exports::open::self;", "use open must remain private to package::authority"),
        ("pub(crate) use {exports::open::self};", "use open must remain private to package::authority"),
        // Nested and empty-prefix groups with terminal `self`.
        ("pub(crate) use a::{b::{open::self}};", "use open must remain private to package::authority"),
        ("pub(crate) use a::{b::{c::{open::self}}};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{{open::self}};", "use open must remain private to package::authority"),
        // Mixed sibling entries with terminal `self`.
        ("pub(crate) use exports::{open::self, safe};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{safe, open::self};", "use open must remain private to package::authority"),
        // Non-terminal `self` and path roots (`::`, `self::`, `super::`, `crate::`).
        ("pub(crate) use ::exports::{open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use ::exports::open::self;", "use open must remain private to package::authority"),
        ("pub(crate) use self::exports::open::self;", "use open must remain private to package::authority"),
        ("pub(crate) use self::{open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use self::{exports::{open::self}};", "use open must remain private to package::authority"),
        ("pub(crate) use {self::exports::open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use {self::{exports::open::self}};", "use open must remain private to package::authority"),
        ("pub(crate) use super::open::self;", "use open must remain private to package::authority"),
        ("pub(crate) use super::{open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use crate::package::open::self;", "use open must remain private to package::authority"),
        ("pub(crate) use crate::package::{open::self};", "use open must remain private to package::authority"),
        // Raw-identifier segment before terminal `self`.
        ("pub(crate) use exports::{r#open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::r#open::self;", "use open must remain private to package::authority"),
        // Glob mixed with explicit terminal `self` in the same group.
        ("pub(crate) use exports::{*, open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{open::self, *};", "use open must remain private to package::authority"),
        // Renamed terminal `self` (forbidden alias after permitted leaf under forbidden parent, and forbidden source under benign alias).
        ("pub(crate) use open::{safe::self as RawZip};", "use RawZip must remain private to package::authority"),
        ("pub(crate) use open::{safe::self as r#RawZip};", "use RawZip must remain private to package::authority"),
        ("pub(crate) use a::{open::{safe::self as r#RawZip}};", "use RawZip must remain private to package::authority"),
        ("pub(crate) use exports::{open::self as PublicAlias};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{open::self as _};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::open::self as PublicAlias;", "use open must remain private to package::authority"),
        ("pub(crate) use a::{b::{open::self as PublicAlias}};", "use open must remain private to package::authority"),
        // Multi-segment terminal `self` inside a group.
        ("pub(crate) use exports::{a::open::self};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{a::b::open::self};", "use open must remain private to package::authority"),
        // Visibility variants on terminal `self`.
        ("pub use exports::{open::self};", "use open must remain private to package::authority"),
        ("pub(super) use exports::{open::self};", "use open must remain private to package::authority"),
        ("pub(in crate::package) use exports::{open::self};", "use open must remain private to package::authority"),
        // Regression controls (already rejected at base; must remain rejected).
        ("pub(crate) use exports::{open::{self}};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::open::{{self}};", "use open must remain private to package::authority"),
        ("pub(crate) use open::{safe::other, self};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::r#open::{self};", "use open must remain private to package::authority"),
        ("pub(crate) use self::{self as open};", "use open must remain private to package::authority"),
        ("pub(crate) use super::{self as open};", "use open must remain private to package::authority"),
        ("pub(crate) use super::self as open;", "use open must remain private to package::authority"),
        ("pub(crate) use super as open;", "use open must remain private to package::authority"),
        ("pub(crate) use crate::{self as open};", "use open must remain private to package::authority"),
        ("pub(crate) use crate::self as open;", "use open must remain private to package::authority"),
        ("pub(crate) use crate as open;", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{*, open};", "use open must remain private to package::authority"),
        ("pub(crate) use exports::{open::*, part_bytes};", "use part_bytes must remain private to package::authority"),
        ("pub(crate) use exports::{safe::self as r#open};", "use open must remain private to package::authority"),
        ("pub(crate) use open::{self as PublicAlias};", "use open must remain private to package::authority"),
        ("pub(crate) use open::{safe as r#RawZip};", "use RawZip must remain private to package::authority"),
        ("pub(crate) use open::{a::safe as r#RawZip};", "use RawZip must remain private to package::authority"),
        ("pub(crate) use a::{b::open};", "use open must remain private to package::authority"),
        ("pub(crate) use a::{b::{c::open}};", "use open must remain private to package::authority"),
    ];

    let expected_accepts: &[&str] = &[
        // False-positive reversals at head (rejected at base with `use open ...`).
        "pub(crate) use a::{open::{safe::self}};",
        "pub(crate) use a::{b::{open::{safe::self}}};",
        "pub(crate) use open::{{safe::self}};",
        "pub(crate) use open::{safe::self, other};",
        "pub(crate) use ::open::{safe::self};",
        "pub(crate) use self::open::{safe::self};",
        "pub(crate) use super::open::{safe::self};",
        "pub(crate) use crate::package::open::{safe::self};",
        "pub(crate) use r#open::{r#safe::self};",
        "pub(crate) use open::{*, safe::self};",
        "pub(crate) use open::{safe::self, *};",
        "pub(crate) use open::{safe::self as SafeAlias};",
        "pub(crate) use open::{safe::self as r#SafeAlias};",
        "pub(crate) use open::{safe::self as _};",
        "pub(crate) use a::{open::{safe::self as SafeAlias}};",
        "pub(crate) use open::{a::safe::self};",
        "pub(crate) use open::{a::b::safe::self};",
        // Positive controls (must remain accepted).
        "pub(crate) use open::safe::self;",
        "pub(crate) use {open::safe::self};",
        "pub(crate) use {self::open::safe::self};",
        "pub(crate) use a::{b::{c::self}};",
        "pub(crate) use open::{safe::{self}};",
        "pub(crate) use open::safe::self as SafeAlias;",
        "pub(crate) use self::open::SafeHelper as SafeAlias;",
        "pub(crate) use open::{safe as SafeAlias};",
        "pub(crate) use open::{a::safe as SafeAlias};",
        "pub(crate) use open::{b::safe};",
        "pub(crate) use a::{open::safe};",
        "pub(crate) use open::{b::{c::safe}};",
        "pub(crate) use exports::open::{};",
    ];

    let mut mismatches = Vec::new();
    for &(decl, expected_err) in expected_rejections {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let actual = audit_crate_boundary(&tmp.root);
        if actual != Err(expected_err.to_string()) {
            mismatches.push(format!("REJECT `{decl}`: expected Err({expected_err:?}), got {actual:?}"));
        }
    }
    for &decl in expected_accepts {
        let mutated = format!("{orig}\n{decl}\n");
        fs::write(&authority_path, &mutated).unwrap();
        let actual = audit_crate_boundary(&tmp.root);
        if actual != Ok(()) {
            mismatches.push(format!("ACCEPT `{decl}`: expected Ok(()), got {actual:?}"));
        }
    }

    fs::write(&authority_path, &orig).unwrap();
    assert!(mismatches.is_empty(), "use-tree segment selection mismatches:\n{}", mismatches.join("\n"));
}

struct TempCrateCopy {
    root: PathBuf,
}

impl TempCrateCopy {
    fn from_current_crate() -> Self {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("wordcraft-validate-audit-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
        for sub in ["src", "tests"] {
            let mut files = Vec::new();
            collect_rs_files(&crate_root.join(sub), &mut files);
            for src_path in files {
                let rel = src_path.strip_prefix(crate_root).unwrap();
                let dst_path = root.join(rel);
                if let Some(parent) = dst_path.parent() {
                    fs::create_dir_all(parent).unwrap();
                }
                fs::copy(&src_path, &dst_path).unwrap();
            }
        }
        Self { root }
    }
}

impl Drop for TempCrateCopy {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Default)]
struct TokenAudit {
    forbidden_authority: BTreeSet<&'static str>,
    forbidden_struct_literals: BTreeSet<&'static str>,
    zip_and_raw: BTreeSet<&'static str>,
}

struct ZipSignature {
    bytes: [u8; 4],
    le_u32: u32,
    hex_label: &'static str,
    bytes_label: &'static str,
    bstr_label: &'static str,
}

fn zip_signatures() -> [ZipSignature; 5] {
    // Construct signature bytes from scalar byte tuples rather than 4-byte array or hex u32
    // literals so this test file never triggers its own raw-header signature audit.
    let mk = |(a, b, c, d): (u8, u8, u8, u8), hex_label, bytes_label, bstr_label| {
        let bytes = [a, b, c, d];
        ZipSignature { bytes, le_u32: u32::from_le_bytes(bytes), hex_label, bytes_label, bstr_label }
    };
    [
        mk((b'P', b'K', 3, 4), "raw-lfh-hex", "raw-lfh-bytes", "raw-lfh-bstr"),
        mk((b'P', b'K', 1, 2), "raw-cdfh-hex", "raw-cdfh-bytes", "raw-cdfh-bstr"),
        mk((b'P', b'K', 5, 6), "raw-eocd-hex", "raw-eocd-bytes", "raw-eocd-bstr"),
        mk((b'P', b'K', 6, 6), "raw-zip64-eocd-hex", "raw-zip64-eocd-bytes", "raw-zip64-eocd-bstr"),
        mk((b'P', b'K', 6, 7), "raw-zip64-loc-hex", "raw-zip64-loc-bytes", "raw-zip64-loc-bstr"),
    ]
}

const FORBIDDEN_AUTHORITY_IDENTS: &[&str] = &[
    "CentralDirectory",
    "find_eocd",
    "reader_checked_directory",
    "SealedEntry",
    "RecordMeta",
    "RawDirectory",
    "RawDirectoryView",
    "UnconditionalArchiveFatalProof",
];

const FORBIDDEN_AUTHORITY_CALLS: &[(&str, &str)] = &[
    ("Withheld", "Withheld("),
    ("OpcScope", "OpcScope("),
    ("EntryScope", "EntryScope("),
    ("TransitionalScope", "TransitionalScope("),
    ("XmlPartRef", "XmlPartRef("),
    ("part_bytes", "part_bytes("),
    ("part_decoded", "part_decoded("),
    ("complete_records_sorted", "complete_records_sorted("),
    ("raw_directory_view", "raw_directory_view("),
];

const FORBIDDEN_STRUCT_LITERALS: &[&str] = &[
    "Withheld",
    "OpcScope",
    "EntryScope",
    "TransitionalScope",
    "OwnerScope",
    "PartRef",
    "XmlPartRef",
    "SelectedSupportingPart",
    "MediaMismatch",
    "ConsumedMedia",
    "RawZip",
    "SealedPackage",
];

const ZIP_CRATE_TYPES: &[&str] =
    &["ZipArchive", "ZipFile", "ZipWriter", "SimpleFileOptions", "FileOptions", "ExtendedFileOptions", "CompressionMethod"];

fn parse_tokens(src: &str, label: &str) -> Vec<TokenTree> {
    let stream: TokenStream = src.parse().unwrap_or_else(|e| panic!("failed to tokenize {label}: {e}"));
    stream.into_iter().collect()
}

fn audit_tokens(tokens: &[TokenTree]) -> TokenAudit {
    let sigs = zip_signatures();
    let mut out = TokenAudit::default();
    walk_tokens(tokens, &sigs, &mut out);
    out
}

fn normalize_ident_name(raw: &str) -> &str {
    raw.strip_prefix("r#").unwrap_or(raw)
}

fn ident_eq_normalized(ident: &proc_macro2::Ident, expected: &str) -> bool {
    let raw = ident.to_string();
    normalize_ident_name(&raw) == expected
}

fn walk_tokens(tokens: &[TokenTree], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    for (idx, tt) in tokens.iter().enumerate() {
        match tt {
            TokenTree::Ident(ident) => {
                let raw = ident.to_string();
                audit_ident(tokens, idx, normalize_ident_name(&raw), out);
            }
            TokenTree::Literal(lit) => audit_literal(&lit.to_string(), sigs, out),
            TokenTree::Group(group) => {
                let inner: Vec<TokenTree> = group.stream().into_iter().collect();
                if group.delimiter() == Delimiter::Bracket {
                    audit_byte_array_literals(&inner, sigs, out);
                } else if group.delimiter() == Delimiter::Brace && is_root_use_group(tokens, idx) {
                    audit_root_use_group(&inner, out);
                }
                walk_tokens(&inner, sigs, out);
            }
            TokenTree::Punct(_) => {}
        }
    }
}

fn audit_ident(tokens: &[TokenTree], idx: usize, name: &str, out: &mut TokenAudit) {
    let name = normalize_ident_name(name);
    if name == "zip" && (is_path_colon_colon(tokens, idx + 1) || is_zip_crate_root_import(tokens, idx)) {
        out.zip_and_raw.insert("zip::");
    }
    if let Some(&ty) = ZIP_CRATE_TYPES.iter().find(|&&candidate| candidate == name) {
        out.zip_and_raw.insert(ty);
    }
    if let Some(&forbidden) = FORBIDDEN_AUTHORITY_IDENTS.iter().find(|&&candidate| candidate == name) {
        out.forbidden_authority.insert(forbidden);
    }
    if matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis)
        && let Some(&(_, label)) = FORBIDDEN_AUTHORITY_CALLS.iter().find(|&&(candidate, _)| candidate == name)
    {
        out.forbidden_authority.insert(label);
    }
    if matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace)
        && !is_type_decl_or_return(tokens, idx)
        && let Some(&ty) = FORBIDDEN_STRUCT_LITERALS.iter().find(|&&candidate| candidate == name)
    {
        out.forbidden_struct_literals.insert(ty);
    }
}

fn is_ident(tokens: &[TokenTree], idx: usize, expected: &str) -> bool {
    matches!(tokens.get(idx), Some(TokenTree::Ident(id)) if ident_eq_normalized(id, expected))
}

fn is_keyword(tokens: &[TokenTree], idx: usize, kw: &str) -> bool {
    matches!(tokens.get(idx), Some(TokenTree::Ident(id)) if id == kw)
}

fn is_zip_crate_root_import(tokens: &[TokenTree], idx: usize) -> bool {
    (idx >= 1 && is_keyword(tokens, idx - 1, "use"))
        || (idx >= 3 && is_path_colon_colon(tokens, idx - 2) && is_keyword(tokens, idx - 3, "use"))
        || (idx >= 2 && is_keyword(tokens, idx - 2, "extern") && is_keyword(tokens, idx - 1, "crate"))
}

fn is_root_use_group(tokens: &[TokenTree], brace_idx: usize) -> bool {
    (brace_idx >= 1 && is_keyword(tokens, brace_idx - 1, "use"))
        || (brace_idx >= 3 && is_path_colon_colon(tokens, brace_idx - 2) && is_keyword(tokens, brace_idx - 3, "use"))
}

fn audit_root_use_group(inner: &[TokenTree], out: &mut TokenAudit) {
    let mut i = 0;
    let mut at_entry_start = true;
    while i < inner.len() {
        if at_entry_start {
            if is_path_colon_colon(inner, i) {
                i += 2;
            }
            if let Some(TokenTree::Group(group)) = inner.get(i)
                && group.delimiter() == Delimiter::Brace
            {
                let nested: Vec<TokenTree> = group.stream().into_iter().collect();
                audit_root_use_group(&nested, out);
            } else if is_ident(inner, i, "zip") {
                out.zip_and_raw.insert("zip::");
            }
            at_entry_start = false;
            i += 1;
            continue;
        }
        if matches!(&inner[i], TokenTree::Punct(p) if p.as_char() == ',') {
            at_entry_start = true;
        }
        i += 1;
    }
}

fn is_path_colon_colon(tokens: &[TokenTree], start: usize) -> bool {
    matches!(
        (tokens.get(start), tokens.get(start + 1)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2))) if p1.as_char() == ':' && p2.as_char() == ':'
    )
}

fn is_type_decl_or_return(tokens: &[TokenTree], idx: usize) -> bool {
    if idx == 0 {
        return false;
    }
    match &tokens[idx - 1] {
        TokenTree::Ident(prev) => matches!(prev.to_string().as_str(), "struct" | "impl" | "trait" | "enum"),
        TokenTree::Punct(p) if p.as_char() == '>' && idx >= 2 => {
            matches!(&tokens[idx - 2], TokenTree::Punct(prev) if prev.as_char() == '-')
        }
        _ => false,
    }
}

fn audit_literal(raw_lit: &str, sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    let Ok(parsed) = litrs::Literal::parse(raw_lit) else { return };
    match parsed {
        // Ordinary text string literals (`"..."`, `r#"..."#`) are ignored by construction.
        litrs::Literal::String(_) => {}
        // Byte-string literals (`b"..."`, `br#"..."#`) are decoded to their actual byte values.
        litrs::Literal::ByteString(bs) => {
            let decoded = bs.value();
            for sig in sigs {
                if decoded.windows(4).any(|w| w == sig.bytes) {
                    out.zip_and_raw.insert(sig.bstr_label);
                }
            }
        }
        // Integer literals (hex, decimal, octal, binary, with underscores or type suffixes) are
        // decoded to their numeric u32 value.
        litrs::Literal::Integer(int_lit) => {
            if let Some(val) = int_lit.value::<u32>() {
                for sig in sigs {
                    if val == sig.le_u32 {
                        out.zip_and_raw.insert(sig.hex_label);
                    }
                }
            }
        }
        _ => {}
    }
}

fn audit_byte_array_literals(inner: &[TokenTree], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    // Decode comma-separated sequences of byte or integer-u8 literals inside `[...]` into actual
    // byte values (handling `[0x50, 0x4b, 0x03, 0x04]`, `[b'P', b'K', 3, 4]`, `[80u8, ...]`, etc.).
    let mut run: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < inner.len() {
        if let TokenTree::Literal(lit) = &inner[i]
            && let Some(byte) = decode_u8_literal(&lit.to_string())
        {
            run.push(byte);
            i += 1;
            if matches!(inner.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ',') {
                i += 1;
            }
            continue;
        }
        check_byte_run(&run, sigs, out);
        run.clear();
        i += 1;
    }
    check_byte_run(&run, sigs, out);
}

fn decode_u8_literal(raw_lit: &str) -> Option<u8> {
    match litrs::Literal::parse(raw_lit).ok()? {
        litrs::Literal::Byte(b) => Some(b.value()),
        litrs::Literal::Integer(i) => i.value::<u8>(),
        _ => None,
    }
}

fn check_byte_run(bytes: &[u8], sigs: &[ZipSignature; 5], out: &mut TokenAudit) {
    if bytes.len() < 4 {
        return;
    }
    for sig in sigs {
        if bytes.windows(4).any(|w| w == sig.bytes) {
            out.zip_and_raw.insert(sig.bytes_label);
        }
    }
}

/// Remove `#[cfg(test)]` attributed items (including `mod tests { ... }` and test helper items)
/// from a tokenized module stream so production `src/` audits have zero test noise.
fn strip_cfg_test_items(tokens: &[TokenTree]) -> Vec<TokenTree> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        let attr_start = i;
        let mut is_cfg_test = false;
        while is_outer_attr_at(tokens, i) {
            if let TokenTree::Group(g) = &tokens[i + 1]
                && group_is_cfg_test(g)
            {
                is_cfg_test = true;
            }
            i += 2;
        }
        if is_cfg_test {
            i = skip_single_item(tokens, i);
            continue;
        }
        if i > attr_start {
            out.extend_from_slice(&tokens[attr_start..i]);
            continue;
        }
        match &tokens[i] {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace && is_mod_body(tokens, i) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let stripped = strip_cfg_test_items(&inner);
                let rebuilt: TokenStream = stripped.into_iter().collect();
                out.push(TokenTree::Group(proc_macro2::Group::new(Delimiter::Brace, rebuilt)));
            }
            other => out.push(other.clone()),
        }
        i += 1;
    }
    out
}

fn is_outer_attr_at(tokens: &[TokenTree], i: usize) -> bool {
    matches!(
        (tokens.get(i), tokens.get(i + 1)),
        (Some(TokenTree::Punct(p)), Some(TokenTree::Group(g))) if p.as_char() == '#' && g.delimiter() == Delimiter::Bracket
    )
}

fn group_is_cfg_test(group: &proc_macro2::Group) -> bool {
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    if let [TokenTree::Ident(cfg), TokenTree::Group(args)] = inner.as_slice()
        && cfg == "cfg"
        && args.delimiter() == Delimiter::Parenthesis
    {
        let arg_tokens: Vec<TokenTree> = args.stream().into_iter().collect();
        return matches!(arg_tokens.as_slice(), [TokenTree::Ident(id)] if id == "test");
    }
    false
}

fn is_arrow_gt(tokens: &[TokenTree], idx: usize) -> bool {
    idx > 0
        && matches!(
            &tokens[idx - 1],
            TokenTree::Punct(prev) if prev.spacing() == proc_macro2::Spacing::Joint && matches!(prev.as_char(), '-' | '=')
        )
}

fn is_braced_macro_invocation(tokens: &[TokenTree], brace_idx: usize) -> bool {
    if brace_idx < 2 {
        return false;
    }
    if !matches!(&tokens[brace_idx - 1], TokenTree::Punct(p) if p.as_char() == '!') {
        return false;
    }
    let TokenTree::Ident(id) = &tokens[brace_idx - 2] else {
        return false;
    };
    // A lifetime (`'a`, `'static`, `'r#async`) immediately before `!` introduces the never type
    // (`&'a !`), never a macro path.
    if brace_idx >= 3 && matches!(&tokens[brace_idx - 3], TokenTree::Punct(p) if p.as_char() == '\'' && p.spacing() == proc_macro2::Spacing::Joint) {
        return false;
    }
    // Unescaped keywords before `!` cannot name a macro (in type positions `mut`, `const`, `for`,
    // `impl`, etc. precede the never type `!`); raw identifiers (`r#...`) remain valid macro names.
    !matches!(
        id.to_string().as_str(),
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "type"
            | "unsafe"
            | "use"
            | "where"
            | "while"
    )
}

fn item_level_braced_macro_end(tokens: &[TokenTree], start: usize) -> Option<usize> {
    let mut i = start;
    if is_path_colon_colon(tokens, i) {
        i += 2;
    }
    let mut saw_ident = false;
    while matches!(tokens.get(i), Some(TokenTree::Ident(_))) {
        saw_ident = true;
        i += 1;
        if is_path_colon_colon(tokens, i) {
            i += 2;
        } else {
            break;
        }
    }
    if saw_ident
        && matches!(tokens.get(i), Some(TokenTree::Punct(p)) if p.as_char() == '!')
        && matches!(tokens.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Brace)
        && is_braced_macro_invocation(tokens, i + 1)
    {
        return Some(i + 2);
    }
    None
}

fn find_item_end(tokens: &[TokenTree], mut i: usize) -> Option<(usize, Option<&proc_macro2::Group>)> {
    let mut angle_depth = 0usize;
    while i < tokens.len() {
        match &tokens[i] {
            TokenTree::Punct(p) if p.as_char() == '<' => angle_depth += 1,
            TokenTree::Punct(p) if p.as_char() == '>' && !is_arrow_gt(tokens, i) => {
                angle_depth = angle_depth.saturating_sub(1);
            }
            TokenTree::Punct(p) if p.as_char() == ';' && angle_depth == 0 => return Some((i + 1, None)),
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace && angle_depth == 0 && !is_braced_macro_invocation(tokens, i) => {
                return Some((i + 1, Some(g)));
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn skip_single_item(tokens: &[TokenTree], start: usize) -> usize {
    item_level_braced_macro_end(tokens, start).unwrap_or_else(|| find_item_end(tokens, start).map_or(tokens.len(), |(next, _)| next))
}

fn is_mod_body(tokens: &[TokenTree], brace_idx: usize) -> bool {
    brace_idx >= 2 && matches!(&tokens[brace_idx - 2], TokenTree::Ident(id) if id == "mod")
}

/// Audit the `pub` / `pub(...)` surface of `src/package/authority.rs` directly from its tokenized
/// production stream. Module visibility and type privacy are the capability boundary; this check
/// verifies that private internals stay private, `Withheld` has one constructor choke point, and
/// `SealedPackage` exposes zero `pub` fields.
fn check_authority_pub_surface(prod: &[TokenTree]) -> Result<(), String> {
    let mut withheld_ctor_count = 0usize;
    count_withheld_ctors(prod, &mut withheld_ctor_count);
    if withheld_ctor_count != 1 {
        return Err(format!(
            "expected exactly 1 constructor call site `Withheld(...)` in package/authority.rs (`CheckCtx::issue_withheld`), found {withheld_ctor_count}"
        ));
    }
    let in_issue_withheld = count_withheld_ctors_in_method(prod, "CheckCtx", "issue_withheld");
    if in_issue_withheld != 1 {
        return Err(format!("sole `Withheld(...)` constructor must reside directly in `CheckCtx::issue_withheld`, found {in_issue_withheld} there"));
    }

    let forbidden_pub_types = ["RawZip", "SealedEntry", "RecordMeta", "RawDirectory", "RawDirectoryView", "UnconditionalArchiveFatalProof"];
    let forbidden_pub_fns =
        ["open", "seal", "part_bytes", "part_decoded", "part_decode_error", "complete_records_sorted", "raw_directory_view", "set_incomplete"];
    audit_authority_visibility(prod, &forbidden_pub_types, &forbidden_pub_fns)?;

    let sealed_body = find_struct_body(prod, "SealedPackage").ok_or_else(|| "SealedPackage definition not found".to_string())?;
    if sealed_body.iter().any(|tt| matches!(tt, TokenTree::Ident(id) if id == "pub")) {
        return Err("SealedPackage must not expose any pub or pub(...) fields".to_string());
    }
    Ok(())
}

fn count_withheld_ctors(tokens: &[TokenTree], count: &mut usize) {
    for (idx, tt) in tokens.iter().enumerate() {
        match tt {
            TokenTree::Ident(id) if ident_eq_normalized(id, "Withheld") => {
                if matches!(tokens.get(idx + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
                    *count += 1;
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                count_withheld_ctors(&inner, count);
            }
            _ => {}
        }
    }
}

fn count_withheld_ctors_in_method(tokens: &[TokenTree], impl_type: &str, method_name: &str) -> usize {
    let mut count = 0usize;
    let mut i = 0;
    while i < tokens.len() {
        if is_keyword(tokens, i, "impl")
            && let Some((body, next)) = inherent_impl_body(tokens, i, impl_type)
        {
            for fn_body in find_fn_bodies_in_impl(&body, method_name) {
                count_withheld_ctors_excluding_nested_fns(&fn_body, &mut count);
            }
            i = next;
            continue;
        }
        if let TokenTree::Group(g) = &tokens[i]
            && g.delimiter() == Delimiter::Brace
            && is_mod_body(tokens, i)
        {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            count += count_withheld_ctors_in_method(&inner, impl_type, method_name);
        }
        i += 1;
    }
    count
}

fn skip_angle_brackets(tokens: &[TokenTree], mut i: usize) -> usize {
    if !matches!(tokens.get(i), Some(TokenTree::Punct(p)) if p.as_char() == '<') {
        return i;
    }
    let mut depth = 0usize;
    while i < tokens.len() {
        if let TokenTree::Punct(p) = &tokens[i] {
            if p.as_char() == '<' {
                depth += 1;
            } else if p.as_char() == '>' && !is_arrow_gt(tokens, i) {
                depth -= 1;
                if depth == 0 {
                    return i + 1;
                }
            }
        }
        i += 1;
    }
    i
}

fn inherent_impl_body(tokens: &[TokenTree], impl_idx: usize, target_type: &str) -> Option<(Vec<TokenTree>, usize)> {
    let mut i = skip_angle_brackets(tokens, impl_idx + 1);
    let mut saw_target = false;
    while i < tokens.len() {
        match &tokens[i] {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => {
                return saw_target.then(|| (g.stream().into_iter().collect(), i + 1));
            }
            TokenTree::Punct(p) if p.as_char() == '<' => i = skip_angle_brackets(tokens, i),
            TokenTree::Ident(id) if id == "for" => return None,
            TokenTree::Ident(id) if id == "where" => {
                return find_item_end(tokens, i + 1).and_then(|(next, body)| {
                    let body = body?;
                    saw_target.then(|| (body.stream().into_iter().collect(), next))
                });
            }
            TokenTree::Ident(id) => {
                if !saw_target {
                    if !ident_eq_normalized(id, target_type) {
                        return None;
                    }
                    saw_target = true;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn find_fn_bodies_in_impl(tokens: &[TokenTree], method_name: &str) -> Vec<Vec<TokenTree>> {
    let mut bodies = Vec::new();
    let mut i = 0;
    while i < tokens.len() {
        if is_keyword(tokens, i, "fn") && is_ident(tokens, i + 1, method_name) {
            let Some((next, maybe_body)) = find_item_end(tokens, i + 2) else {
                break;
            };
            if let Some(body) = maybe_body {
                bodies.push(body.stream().into_iter().collect());
            }
            i = next;
            continue;
        }
        i += 1;
    }
    bodies
}

fn count_withheld_ctors_excluding_nested_fns(tokens: &[TokenTree], count: &mut usize) {
    let mut i = 0;
    while i < tokens.len() {
        if is_keyword(tokens, i, "fn") && matches!(tokens.get(i + 1), Some(TokenTree::Ident(_))) {
            i = find_item_end(tokens, i + 2).map_or(tokens.len(), |(next, _)| next);
            continue;
        }
        match &tokens[i] {
            TokenTree::Ident(id) if ident_eq_normalized(id, "Withheld") => {
                if matches!(tokens.get(i + 1), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
                    *count += 1;
                }
            }
            TokenTree::Group(g) => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                count_withheld_ctors_excluding_nested_fns(&inner, count);
            }
            _ => {}
        }
        i += 1;
    }
}

fn skip_fn_modifiers(tokens: &[TokenTree], mut next: usize) -> usize {
    loop {
        match tokens.get(next) {
            Some(TokenTree::Ident(id)) if matches!(id.to_string().as_str(), "const" | "async" | "safe" | "unsafe") => {
                next += 1;
            }
            Some(TokenTree::Ident(id)) if id == "extern" => {
                next += 1;
                if matches!(
                    tokens.get(next),
                    Some(TokenTree::Literal(lit)) if matches!(litrs::Literal::parse(lit.to_string()), Ok(litrs::Literal::String(_)))
                ) {
                    next += 1;
                }
            }
            _ => return next,
        }
    }
}

fn skip_trait_modifiers(tokens: &[TokenTree], mut next: usize) -> usize {
    while matches!(tokens.get(next), Some(TokenTree::Ident(id)) if matches!(id.to_string().as_str(), "unsafe" | "auto" | "const")) {
        next += 1;
    }
    next
}

fn normalized_ident_at(tokens: &[TokenTree], idx: usize) -> Option<String> {
    match tokens.get(idx) {
        Some(TokenTree::Ident(id)) => Some(normalize_ident_name(&id.to_string()).to_string()),
        _ => None,
    }
}

fn is_forbidden_name(name: &str, forbidden_types: &[&str], forbidden_fns: &[&str]) -> bool {
    forbidden_types.contains(&name) || forbidden_fns.contains(&name)
}

fn check_pub_type_or_mod_item(tokens: &[TokenTree], after_vis: usize, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<bool, String> {
    if let (Some(TokenTree::Ident(kw)), Some(name_s)) = (tokens.get(after_vis), normalized_ident_at(tokens, after_vis + 1)) {
        let kw_s = kw.to_string();
        if matches!(kw_s.as_str(), "struct" | "enum" | "union" | "type") {
            if forbidden_types.contains(&name_s.as_str()) {
                return Err(format!("{kw_s} {name_s} must remain private to package::authority"));
            }
            return Ok(true);
        }
        if kw_s == "mod" {
            if is_forbidden_name(&name_s, forbidden_types, forbidden_fns) {
                return Err(format!("mod {name_s} must remain private to package::authority"));
            }
            return Ok(true);
        }
    }
    let trait_kw_idx = skip_trait_modifiers(tokens, after_vis);
    if is_keyword(tokens, trait_kw_idx, "trait")
        && let Some(name_s) = normalized_ident_at(tokens, trait_kw_idx + 1)
    {
        if forbidden_types.contains(&name_s.as_str()) {
            return Err(format!("trait {name_s} must remain private to package::authority"));
        }
        return Ok(true);
    }
    Ok(false)
}

fn check_pub_fn_item(tokens: &[TokenTree], after_vis: usize, forbidden_fns: &[&str]) -> Result<bool, String> {
    let fn_kw_idx = skip_fn_modifiers(tokens, after_vis);
    if is_keyword(tokens, fn_kw_idx, "fn")
        && let Some(name_s) = normalized_ident_at(tokens, fn_kw_idx + 1)
    {
        if forbidden_fns.contains(&name_s.as_str()) {
            return Err(format!("fn {name_s} must remain private to package::authority"));
        }
        return Ok(true);
    }
    Ok(false)
}

fn check_pub_value_item(tokens: &[TokenTree], after_vis: usize, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    if is_keyword(tokens, after_vis, "const")
        && let Some(name_s) = normalized_ident_at(tokens, after_vis + 1)
    {
        if is_forbidden_name(&name_s, forbidden_types, forbidden_fns) {
            return Err(format!("const {name_s} must remain private to package::authority"));
        }
        return Ok(());
    }
    let static_kw_idx = if matches!(tokens.get(after_vis), Some(TokenTree::Ident(id)) if matches!(id.to_string().as_str(), "safe" | "unsafe")) {
        after_vis + 1
    } else {
        after_vis
    };
    if is_keyword(tokens, static_kw_idx, "static") {
        let name_idx = if is_keyword(tokens, static_kw_idx + 1, "mut") { static_kw_idx + 2 } else { static_kw_idx + 1 };
        if let Some(name_s) = normalized_ident_at(tokens, name_idx)
            && is_forbidden_name(&name_s, forbidden_types, forbidden_fns)
        {
            return Err(format!("static {name_s} must remain private to package::authority"));
        }
    }
    Ok(())
}

fn check_pub_use_tree(tokens: &[TokenTree], parent_leaf: Option<&str>, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    for entry in tokens.split(|tt| matches!(tt, TokenTree::Punct(p) if p.as_char() == ',')) {
        if !entry.is_empty() {
            check_pub_use_entry(entry, parent_leaf, forbidden_types, forbidden_fns)?;
        }
    }
    Ok(())
}

fn check_pub_use_entry(entry: &[TokenTree], parent_leaf: Option<&str>, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    let mut i = usize::from(is_path_colon_colon(entry, 0)) * 2;
    let mut last_segment: Option<String> = None;
    while i < entry.len() {
        match &entry[i] {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let next_parent = last_segment.as_deref().or(parent_leaf);
                return check_pub_use_tree(&inner, next_parent, forbidden_types, forbidden_fns);
            }
            TokenTree::Punct(p) if p.as_char() == '*' => return Ok(()),
            TokenTree::Ident(id) => {
                let raw = id.to_string();
                if is_path_colon_colon(entry, i + 1) {
                    if !matches!(raw.as_str(), "self" | "super" | "crate") {
                        last_segment = Some(normalize_ident_name(&raw).to_string());
                    }
                    i += 3;
                    continue;
                }
                let source_name = if raw == "self" {
                    last_segment.as_deref().or(parent_leaf)
                } else if matches!(raw.as_str(), "super" | "crate") {
                    None
                } else {
                    Some(normalize_ident_name(&raw))
                };
                if let Some(src) = source_name
                    && is_forbidden_name(src, forbidden_types, forbidden_fns)
                {
                    return Err(format!("use {src} must remain private to package::authority"));
                }
                if is_keyword(entry, i + 1, "as")
                    && let Some(TokenTree::Ident(alias)) = entry.get(i + 2)
                {
                    let alias_raw = alias.to_string();
                    let alias_s = normalize_ident_name(&alias_raw);
                    if alias_raw != "_" && is_forbidden_name(alias_s, forbidden_types, forbidden_fns) {
                        return Err(format!("use {alias_s} must remain private to package::authority"));
                    }
                }
                return Ok(());
            }
            _ => return Ok(()),
        }
    }
    Ok(())
}

fn check_pub_extern_crate(tokens: &[TokenTree], name_idx: usize, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    let Some(crate_s) = normalized_ident_at(tokens, name_idx) else {
        return Ok(());
    };
    if is_forbidden_name(&crate_s, forbidden_types, forbidden_fns) {
        return Err(format!("extern crate {crate_s} must remain private to package::authority"));
    }
    if is_keyword(tokens, name_idx + 1, "as")
        && let Some(TokenTree::Ident(alias)) = tokens.get(name_idx + 2)
    {
        let alias_raw = alias.to_string();
        let alias_s = normalize_ident_name(&alias_raw);
        if alias_raw != "_" && is_forbidden_name(alias_s, forbidden_types, forbidden_fns) {
            return Err(format!("extern crate {alias_s} must remain private to package::authority"));
        }
    }
    Ok(())
}

fn check_pub_item_at(tokens: &[TokenTree], pub_idx: usize, forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    let mut after_vis = pub_idx + 1;
    if matches!(tokens.get(after_vis), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
        after_vis += 1;
    }
    if is_keyword(tokens, after_vis, "use") {
        let use_start = after_vis + 1;
        let use_end = tokens[use_start..]
            .iter()
            .position(|tt| matches!(tt, TokenTree::Punct(p) if p.as_char() == ';'))
            .map_or(tokens.len(), |rel| use_start + rel);
        return check_pub_use_tree(&tokens[use_start..use_end], None, forbidden_types, forbidden_fns);
    }
    if is_keyword(tokens, after_vis, "extern") && is_keyword(tokens, after_vis + 1, "crate") {
        return check_pub_extern_crate(tokens, after_vis + 2, forbidden_types, forbidden_fns);
    }
    if check_pub_type_or_mod_item(tokens, after_vis, forbidden_types, forbidden_fns)? {
        return Ok(());
    }
    if check_pub_fn_item(tokens, after_vis, forbidden_fns)? {
        return Ok(());
    }
    check_pub_value_item(tokens, after_vis, forbidden_types, forbidden_fns)
}

fn audit_authority_visibility(tokens: &[TokenTree], forbidden_types: &[&str], forbidden_fns: &[&str]) -> Result<(), String> {
    for (i, tt) in tokens.iter().enumerate() {
        if let TokenTree::Group(g) = tt {
            let inner: Vec<TokenTree> = g.stream().into_iter().collect();
            audit_authority_visibility(&inner, forbidden_types, forbidden_fns)?;
        }
        if matches!(tt, TokenTree::Ident(id) if id == "pub") {
            check_pub_item_at(tokens, i, forbidden_types, forbidden_fns)?;
        }
    }
    Ok(())
}

fn find_struct_body(tokens: &[TokenTree], struct_name: &str) -> Option<Vec<TokenTree>> {
    for i in 0..tokens.len() {
        if is_keyword(tokens, i, "struct")
            && is_ident(tokens, i + 1, struct_name)
            && let Some((_, Some(body))) = find_item_end(tokens, i + 2)
        {
            return Some(body.stream().into_iter().collect());
        }
    }
    None
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}
