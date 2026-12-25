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

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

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
    let collected = collect_crate_rs_files(crate_root)?;
    let canon_crate_root = collected.canon_crate_root;
    let src_files = collected.src_files;
    let test_files = collected.test_files;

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
    let mut canon_authority: Option<PathBuf> = None;
    let mut canon_contracts_generated: Option<PathBuf> = None;
    let mut audited_full_canonical: BTreeSet<PathBuf> = BTreeSet::new();
    let mut audited_prod_canonical: BTreeSet<PathBuf> = BTreeSet::new();
    let mut mod_queue: VecDeque<PendingModuleFile> = VecDeque::new();

    for path in src_files.iter().chain(test_files.iter()) {
        let rel = path
            .strip_prefix(crate_root)
            .map_err(|e| format!("failed to strip crate root {} from {}: {e}", crate_root.display(), path.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        if rel == "src/contracts_generated.rs" {
            canon_contracts_generated = Some(fs::canonicalize(path).map_err(|e| format!("failed to canonicalize {rel}: {e}"))?);
            continue;
        }
        let raw = fs::read_to_string(path).map_err(|e| format!("failed to read {rel}: {e}"))?;
        let all_tokens = try_parse_tokens(&raw, &rel)?;
        let canon = fs::canonicalize(path).map_err(|e| format!("failed to canonicalize {rel}: {e}"))?;

        if rel == "src/package/authority.rs" {
            saw_authority = true;
            canon_authority = Some(canon);
            let prod_tokens = strip_cfg_test_items(&all_tokens);
            check_authority_pub_surface(&prod_tokens)?;
            mod_queue.push_back(PendingModuleFile { path: path.clone(), rel, owns_dir: false, is_prod_src: true, tokens: all_tokens });
            continue;
        }

        let is_prod_src = rel.starts_with("src/") && !rel.ends_with("_tests.rs");
        // 1. Production code in `src/` (excluding `*_tests.rs` and `#[cfg(test)]` items):
        //    zero exceptions for any raw ZIP, authority-internal, or capability token.
        if is_prod_src {
            audit_production_tokens(&all_tokens, &rel)?;
            audited_prod_canonical.insert(canon.clone());
        }

        // 2. Full file (including `#[cfg(test)]`, `*_tests.rs`, and `tests/**`):
        audit_full_tokens(&all_tokens, &rel, &reviewed_exceptions, Some(&mut visited_exception_files))?;
        audited_full_canonical.insert(canon);

        mod_queue.push_back(PendingModuleFile {
            path: path.clone(),
            owns_dir: default_module_owns_dir(&rel, path),
            rel,
            is_prod_src,
            tokens: all_tokens,
        });
    }

    if !saw_authority {
        return Err("expected src/package/authority.rs to exist".to_string());
    }
    for exc in reviewed_exceptions.keys() {
        if !visited_exception_files.contains(*exc) {
            return Err(format!("stale file entry in reviewed_exceptions: {exc}"));
        }
    }

    // 3. Follow referenced external `mod` / `#[path = "..."]` declarations so modules reached
    //    through out-of-crate directory symlinks, `..` escapes, non-`.rs` `#[path]` targets, or
    //    uninspectable targets can never escape the boundary audit.
    let mut ref_ctx = ReferencedModAuditCtx {
        crate_root,
        canon_crate_root: &canon_crate_root,
        canon_authority: canon_authority.as_deref(),
        canon_contracts_generated: canon_contracts_generated.as_deref(),
        reviewed_exceptions: &reviewed_exceptions,
        audited_full_canonical: &mut audited_full_canonical,
        audited_prod_canonical: &mut audited_prod_canonical,
    };
    audit_referenced_external_modules(&mut ref_ctx, &mut mod_queue)?;

    Ok(())
}

fn audit_production_tokens(all_tokens: &[TokenTree], rel: &str) -> Result<(), String> {
    let prod_tokens = strip_cfg_test_items(all_tokens);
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
    Ok(())
}

fn audit_full_tokens(
    all_tokens: &[TokenTree],
    rel: &str,
    reviewed_exceptions: &BTreeMap<&str, &[&str]>,
    visited_exception_files: Option<&mut BTreeSet<String>>,
) -> Result<(), String> {
    // Authority-internal and capability tokens have ZERO exceptions.
    let full_audit = audit_tokens(all_tokens);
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

    // ZIP reader/writer identifiers and decoded raw-header signatures require an exact
    // token-precise entry in `reviewed_exceptions`.
    let permitted_tokens: BTreeSet<&str> = reviewed_exceptions.get(rel).map(|list| list.iter().copied().collect()).unwrap_or_default();
    if let Some(visited) = visited_exception_files
        && reviewed_exceptions.contains_key(rel)
    {
        visited.insert(rel.to_string());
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

    run_raw_identifier_mutation_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_raw_identifier_mutation_checks(crate_root: &Path) {
    // Full temporary-copy audit covering Astra's raw-identifier mutation in an unlisted test file
    // and raw spellings of private authority identifiers in the visibility audit.
    let tmp_unlisted = TempCrateCopy::from_crate_root(crate_root);
    audit_crate_boundary(&tmp_unlisted.root).expect("unmodified temporary copy must pass full audit");

    // Mutation 1: unlisted test file with `use r#zip::r#ZipArchive as ReviewZipArchive;`.
    let unlisted_test = tmp_unlisted.create_unused_rs_file(
        "tests/it",
        "raw_ident_mutation_probe",
        "use r#zip::r#ZipArchive as ReviewZipArchive;\n",
        false,
        &BTreeSet::new(),
    );
    let err = audit_crate_boundary(&tmp_unlisted.root).expect_err("raw-identifier ZIP import in unlisted test file must fail audit");
    assert!(
        err.contains(&unlisted_test.rel_path) && err.contains("zip::") && err.contains("ZipArchive"),
        "expected audit error to flag raw ZIP import at {}, got: {err}",
        unlisted_test.rel_path
    );

    // Mutation 2: raw private authority type, function, and Withheld constructor in `authority.rs`.
    let tmp = TempCrateCopy::from_crate_root(crate_root);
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

    run_aliased_zip_import_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_aliased_zip_import_checks(crate_root: &Path) {
    let tmp_test = TempCrateCopy::from_crate_root(crate_root);
    let probe = tmp_test.create_unused_rs_file("tests/it", "zip_alias_mutation_probe", "", false, &BTreeSet::new());

    for control in ["use std::iter::zip as z;\n", "use std::{iter::zip, fmt};\n", "use {{crate::local::zip}};\n"] {
        fs::write(&probe.path, control).unwrap();
        audit_crate_boundary(&tmp_test.root).unwrap_or_else(|e| panic!("control `{control}` must pass full crate boundary audit: {e}"));
    }

    for src in ["use zip as zip_dep;\n", "extern crate zip as z;\n", "use {{zip as z}};\n", "use {{{zip}}};\n", "use {std::fmt, {zip as z}};\n"] {
        fs::write(&probe.path, src).unwrap();
        let err = audit_crate_boundary(&tmp_test.root).expect_err("aliased zip crate import must fail full crate boundary audit");
        assert!(err.contains(&probe.rel_path) && err.contains("zip::"), "expected audit error to flag `{src}` at {}, got: {err}", probe.rel_path);
    }

    // Production file mutation (Astra Finding 2): `use {{zip as z}};` in `src/` must fail.
    let tmp_prod = TempCrateCopy::from_crate_root(crate_root);
    let prod_probe = tmp_prod.create_unused_rs_file("src", "nested_zip_alias_probe", "use {{zip as z}};\n", false, &BTreeSet::new());
    let err = audit_crate_boundary(&tmp_prod.root).expect_err("nested root use group `use {{zip as z}};` in production src/ must fail");
    assert!(
        err.contains(&prod_probe.rel_path) && err.contains("production") && err.contains("zip::"),
        "expected production audit error for nested root use group at {}, got: {err}",
        prod_probe.rel_path
    );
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

    run_raw_use_mod_probe_check(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_raw_use_mod_probe_check(crate_root: &Path) {
    let tmp = TempCrateCopy::from_crate_root(crate_root);
    let _prod_probe = tmp.create_unused_rs_file(
        "src",
        "raw_use_mod_probe",
        "mod r#use { pub fn zip() {} }\nuse crate::r#use::zip as z;\n",
        false,
        &BTreeSet::new(),
    );
    audit_crate_boundary(&tmp.root).expect("`use crate::r#use::zip as z;` in production src/ must stay clean");
}

#[test]
fn moved_sole_withheld_constructor_is_rejected_by_surface_audit() {
    run_moved_withheld_constructor_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_moved_withheld_constructor_checks(crate_root: &Path) {
    let tmp = TempCrateCopy::from_crate_root(crate_root);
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
    run_forbidden_authority_types_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_forbidden_authority_types_checks(crate_root: &Path) {
    let tmp = TempCrateCopy::from_crate_root(crate_root);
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
    run_grouped_use_tree_terminal_self_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_grouped_use_tree_terminal_self_checks(crate_root: &Path) {
    // Reviewer acceptance case 1 + control in an isolated TempCrateCopy (cleanup owned by Drop).
    let tmp_exports = TempCrateCopy::from_crate_root(crate_root);
    let authority_path = tmp_exports.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();
    let existing_mods = collect_declared_mod_names(&orig);
    let exports_child = tmp_exports.create_unused_rs_file("src/package/authority", "exports", "pub use std::io as open;\n", true, &existing_mods);
    let exports_mod = &exports_child.stem;

    // Reviewer acceptance case 1: terminal `self` in a group re-exporting forbidden `open`.
    fs::write(&authority_path, format!("{orig}\nmod {exports_mod};\npub(crate) use {exports_mod}::{{open::self}};\n")).unwrap();
    let res_missed = audit_crate_boundary(&tmp_exports.root);

    // Control: `<exports>::open::{self}` must remain rejected.
    fs::write(&authority_path, format!("{orig}\nmod {exports_mod};\npub(crate) use {exports_mod}::open::{{self}};\n")).unwrap();
    let res_control = audit_crate_boundary(&tmp_exports.root);

    // Reviewer acceptance case 2 in its own isolated TempCrateCopy: terminal `self` in a group
    // re-exporting permitted `safe` under a private module named `open`.
    let tmp_open = TempCrateCopy::from_crate_root(crate_root);
    let open_authority_path = tmp_open.root.join("src/package/authority.rs");
    let open_orig = fs::read_to_string(&open_authority_path).unwrap();
    let open_child = tmp_open.create_unused_rs_file("src/package/authority", "open", "pub use std::io as safe;\n", true, &BTreeSet::new());
    let open_mod_decl =
        if open_child.stem == "open" { "mod open;".to_string() } else { format!("#[path = \"authority/{}.rs\"]\nmod open;", open_child.stem) };
    fs::write(&open_authority_path, format!("{open_orig}\n{open_mod_decl}\npub(crate) use open::{{safe::self}};\n")).unwrap();
    let res_fp = audit_crate_boundary(&tmp_open.root);

    assert_eq!(
        res_missed,
        Err("use open must remain private to package::authority".to_string()),
        "{exports_mod}::{{open::self}} must fail naming open"
    );
    assert_eq!(
        res_control,
        Err("use open must remain private to package::authority".to_string()),
        "{exports_mod}::open::{{self}} control must still fail naming open"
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

#[test]
fn grouped_use_tree_terminal_self_survives_extra_authority_child_module() {
    // Regression control for fix8 Item 1 (Astra fix7 review charge 4, Low 1):
    // A valid `#[cfg(test)]` external child module under `src/package/authority/` must pass the
    // boundary audit and must not cause `grouped_use_tree_terminal_self_reproductions_and_controls`
    // to panic during cleanup. (At base 0e565ba87 this layout panicked with DirectoryNotEmpty.)
    let seed = TempCrateCopy::from_current_crate();
    let authority_path = seed.root.join("src/package/authority.rs");
    let orig = fs::read_to_string(&authority_path).unwrap();
    let existing_mods = collect_declared_mod_names(&orig);
    let extra = seed.create_unused_rs_file("src/package/authority", "extra_tests", "", true, &existing_mods);
    fs::write(&authority_path, format!("{orig}\n#[cfg(test)]\nmod {};\n", extra.stem)).unwrap();

    audit_crate_boundary(&seed.root).expect("extra #[cfg(test)] authority child module must pass boundary audit");
    run_grouped_use_tree_terminal_self_checks(&seed.root);
    assert!(extra.path.is_file(), "seeded {} must remain intact", extra.rel_path);
}

#[test]
fn harness_probe_tests_survive_colliding_files_case_aliases_and_directories() {
    run_harness_probe_collision_checks(Path::new(env!("CARGO_MANIFEST_DIR")));
}

fn run_harness_probe_collision_checks(crate_root: &Path) {
    // Part A: directories placed at every formerly hardcoded probe/child path must not cause
    // `IsADirectory` panics or clobbering across any of the four file-creating harness tests.
    let seed_dirs = TempCrateCopy::from_crate_root(crate_root);
    for colliding_dir in [
        "src/package/authority/exports.rs",
        "src/package/authority/open.rs",
        "tests/it/raw_ident_mutation_probe.rs",
        "tests/it/zip_alias_mutation_probe.rs",
        "src/nested_zip_alias_probe.rs",
        "src/raw_use_mod_probe.rs",
    ] {
        let dir_path = seed_dirs.root.join(colliding_dir);
        if fs::symlink_metadata(&dir_path).is_ok_and(|m| !m.is_dir()) {
            fs::remove_file(&dir_path).unwrap();
        }
        seed_dirs.create_unused_rs_file(colliding_dir, "keep", "pub fn keep() {}\n", false, &BTreeSet::new());
    }
    audit_crate_boundary(&seed_dirs.root).expect("seeded colliding probe directories must pass boundary audit");
    run_grouped_use_tree_terminal_self_checks(&seed_dirs.root);
    run_raw_identifier_mutation_checks(&seed_dirs.root);
    run_aliased_zip_import_checks(&seed_dirs.root);
    run_raw_use_mod_probe_check(&seed_dirs.root);

    // Part B: mixed-case files colliding with the base probe stems must never be overwritten or
    // deleted on either case-sensitive (Linux) or case-insensitive (macOS) filesystems.
    let seed_files = TempCrateCopy::from_crate_root(crate_root);
    let sentinels = [
        ("src/package/authority", "Exports.rs", "exports", true, "// sentinel exports\n"),
        ("src/package/authority", "Open.rs", "open", true, "// sentinel open\n"),
        ("tests/it", "Raw_Ident_Mutation_Probe.rs", "raw_ident_mutation_probe", false, "// sentinel raw_ident\n"),
        ("tests/it", "Zip_Alias_Mutation_Probe.rs", "zip_alias_mutation_probe", false, "// sentinel zip_alias\n"),
        ("src", "Nested_Zip_Alias_Probe.rs", "nested_zip_alias_probe", false, "// sentinel nested_zip\n"),
        ("src", "Raw_Use_Mod_Probe.rs", "raw_use_mod_probe", false, "// sentinel raw_use\n"),
    ];
    for &(dir, filename, stem, avoid_dir, sentinel) in &sentinels {
        let dir_path = seed_files.root.join(dir);
        fs::create_dir_all(&dir_path).unwrap();
        let file_path = dir_path.join(filename);
        if fs::symlink_metadata(&file_path).is_ok_and(|m| m.is_dir()) {
            fs::remove_dir_all(&file_path).unwrap();
        }
        fs::write(&file_path, sentinel).unwrap();
        let created = seed_files.create_unused_rs_file(dir, stem, "// fresh probe\n", avoid_dir, &BTreeSet::new());
        assert_ne!(created.stem, stem, "probe creator must skip case-aliased {filename} for stem `{stem}`");
        assert_eq!(fs::read_to_string(&file_path).unwrap(), sentinel, "case-aliased {filename} must remain untouched");
    }
    audit_crate_boundary(&seed_files.root).expect("seeded case-aliased files and shifted probes must pass boundary audit");
    run_grouped_use_tree_terminal_self_checks(&seed_files.root);
    run_raw_identifier_mutation_checks(&seed_files.root);
    run_aliased_zip_import_checks(&seed_files.root);
    run_raw_use_mod_probe_check(&seed_files.root);

    // Part C: creating a probe under a missing parent directory creates the directory rather than
    // assuming the copied tree already contained it.
    let empty_copy = TempCrateCopy::empty();
    let created = empty_copy.create_unused_rs_file("tests/it", "probe", "fn ok() {}\n", false, &BTreeSet::new());
    assert_eq!(created.rel_path, "tests/it/probe.rs");
    assert_eq!(fs::read_to_string(&created.path).unwrap(), "fn ok() {}\n");
}

#[test]
fn temp_crate_copy_avoids_leftover_temp_entries_without_clobbering() {
    let parent = TempCrateCopy::empty();
    let pid = std::process::id();
    let prefix = "wordcraft-validate-leftover-test";

    // Slot 0: pre-existing regular file (caused ENOTDIR/AlreadyExists panic in remove_dir_all + create_dir_all).
    let slot0 = parent.root.join(format!("{prefix}-{pid}-0"));
    fs::write(&slot0, "keep file\n").unwrap();

    // Slot 1: pre-existing non-empty directory (must never be deleted or reused as dirty state).
    let slot1 = parent.root.join(format!("{prefix}-{pid}-1"));
    fs::create_dir(&slot1).unwrap();
    let slot1_sentinel = slot1.join("sentinel.txt");
    fs::write(&slot1_sentinel, "keep dir\n").unwrap();

    // Slot 2 (Unix): dangling symlink at the candidate path.
    #[cfg(unix)]
    let expected_slot = {
        let slot2 = parent.root.join(format!("{prefix}-{pid}-2"));
        std::os::unix::fs::symlink(parent.root.join("nonexistent-target"), &slot2).unwrap();
        3usize
    };
    #[cfg(not(unix))]
    let expected_slot = 2usize;

    let counter = AtomicUsize::new(0);
    let created = create_unique_temp_dir_with_counter(&parent.root, prefix, &counter);
    assert_eq!(created, parent.root.join(format!("{prefix}-{pid}-{expected_slot}")));
    assert!(created.is_dir());
    assert_eq!(fs::read_dir(&created).unwrap().count(), 0, "fresh temp dir must be empty");
    assert_eq!(fs::read_to_string(&slot0).unwrap(), "keep file\n", "pre-existing file at slot 0 must remain intact");
    assert_eq!(fs::read_to_string(&slot1_sentinel).unwrap(), "keep dir\n", "pre-existing dir at slot 1 must remain intact");
}

#[test]
fn boundary_audit_and_temp_copy_handle_symlinks_uppercase_rs_and_missing_dirs() {
    // Missing `tests/` directory returns an Err instead of panicking in `audit_crate_boundary`.
    let missing_tests = TempCrateCopy::empty();
    fs::create_dir_all(missing_tests.root.join("src")).unwrap();
    let err = audit_crate_boundary(&missing_tests.root).expect_err("missing tests/ directory must return Err, not panic");
    assert!(err.contains("failed to read directory"), "expected readable dir error, got: {err}");

    // Case-sensitivity: uppercase `.RS` files are audited (cannot slip past on case-insensitive FS).
    let upper_case = TempCrateCopy::from_current_crate();
    let _upper_clean =
        upper_case.create_unused_file_with_ext("tests/it", "uppercase_clean_control", Some("RS"), "pub fn ok() {}\n", false, &BTreeSet::new());
    audit_crate_boundary(&upper_case.root).expect("clean uppercase .RS file must pass boundary audit");

    let upper_leak =
        upper_case.create_unused_file_with_ext("tests/it", "uppercase_leak_probe", Some("RS"), "use zip::ZipArchive;\n", false, &BTreeSet::new());
    let err = audit_crate_boundary(&upper_case.root).expect_err("uppercase .RS ZIP leak must be rejected");
    assert!(err.contains(&upper_leak.rel_path) && err.contains("ZipArchive"), "unexpected uppercase .RS error: {err}");

    // Symlink safety: directory symlink loops, directory symlinks pointing to `src/package`,
    // directory symlinks named `*.rs`, 2-node symlink cycles, and dangling symlinks (`.rs` and
    // non-`.rs`) must never recurse infinitely, panic, or cause false-positive authority failures,
    // while live symlinks to regular `.rs` files remain audited.
    #[cfg(unix)]
    {
        let seed = TempCrateCopy::from_current_crate();
        let external = TempCrateCopy::empty();
        let clean_target = seed.create_unused_rs_file("src", "symlink_clean_target", "pub fn ok() {}\n", false, &BTreeSet::new());

        let (dangling_rs, _) = seed.choose_unused_entry_path("src", "dangling_probe", Some("rs"));
        std::os::unix::fs::symlink(external.root.join("nonexistent.rs"), &dangling_rs).unwrap();

        let (broken_link, _) = seed.choose_unused_entry_path("src", "broken_link", None);
        std::os::unix::fs::symlink(external.root.join("nonexistent"), &broken_link).unwrap();

        let (loop_dir, _) = seed.choose_unused_entry_path("src", "loop_dir", None);
        std::os::unix::fs::symlink(Path::new(".."), &loop_dir).unwrap();

        let (dir_link, _) = seed.choose_unused_entry_path("src", "dir_link", None);
        std::os::unix::fs::symlink(Path::new("package"), &dir_link).unwrap();

        let (dir_link_rs, _) = seed.choose_unused_entry_path("src", "dir_link_rs", Some("rs"));
        std::os::unix::fs::symlink(Path::new("package"), &dir_link_rs).unwrap();

        let (cycle_a, _) = seed.choose_unused_entry_path("src", "cycle_a", Some("rs"));
        let (cycle_b, _) = seed.choose_unused_entry_path("src", "cycle_b", Some("rs"));
        std::os::unix::fs::symlink(&cycle_b, &cycle_a).unwrap();
        std::os::unix::fs::symlink(&cycle_a, &cycle_b).unwrap();

        let (clean_link, _) = seed.choose_unused_entry_path("src", "clean_link", Some("rs"));
        std::os::unix::fs::symlink(&clean_target.path, &clean_link).unwrap();

        audit_crate_boundary(&seed.root).expect("dangling, cyclic, and dir symlinks must not break boundary audit");
        let recopied = TempCrateCopy::from_crate_root(&seed.root);
        audit_crate_boundary(&recopied.root).expect("TempCrateCopy from tree with symlinks must succeed and pass boundary audit");

        // Live symlink to a regular file leaking `zip::ZipArchive` must still be caught.
        let payload = external.root.join("leak_payload.txt");
        fs::write(&payload, "use zip::ZipArchive;\n").unwrap();
        let (leak_link, leak_rel) = seed.choose_unused_entry_path("tests/it", "leak_link", Some("rs"));
        std::os::unix::fs::symlink(&payload, &leak_link).unwrap();
        let err = audit_crate_boundary(&seed.root).expect_err("live .rs symlink to leaking file must still be rejected");
        assert!(err.contains(&leak_rel) && err.contains("ZipArchive"), "unexpected symlink leak error: {err}");
    }
}

#[cfg(unix)]
#[test]
fn boundary_audit_covers_compiled_modules_behind_directory_symlinks() {
    // Low 1 acceptance case: compiled test module reached through a directory symlink
    // (`tests/it/linked_dir -> ../../fixtures`, `#[path = "linked_dir/linked.rs"] mod linked;`)
    // must be audited and rejected when it imports `zip::ZipArchive`.
    let seed = TempCrateCopy::from_current_crate();
    let fixtures_dir = seed.root.join("fixtures");
    fs::create_dir_all(&fixtures_dir).unwrap();
    let linked_target = fixtures_dir.join("linked.rs");
    fs::write(
        &linked_target,
        "use zip::ZipArchive;\n#[test]\nfn linked_zip_test() {\n    assert!(ZipArchive::new(std::io::Cursor::new(&b\"\"[..])).is_err());\n}\n",
    )
    .unwrap();
    let (linked_dir, linked_dir_rel) = seed.choose_unused_entry_path("tests/it", "linked_dir", None);
    let linked_dir_name = linked_dir.file_name().unwrap().to_string_lossy().into_owned();
    std::os::unix::fs::symlink(Path::new("../../fixtures"), &linked_dir).unwrap();
    let main_rs = seed.root.join("tests/it/main.rs");
    let orig_main = fs::read_to_string(&main_rs).unwrap();
    let existing_main_mods = collect_declared_mod_names(&orig_main);
    let linked_mod = choose_unused_ident_name("linked", &existing_main_mods);
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"{linked_dir_name}/linked.rs\"]\nmod {linked_mod};\n")).unwrap();

    // Retain harmless directory-symlink controls alongside the compiled symlinked module.
    let (dir_link, _) = seed.choose_unused_entry_path("src", "dir_link", None);
    std::os::unix::fs::symlink(Path::new("package"), &dir_link).unwrap();
    let (dir_link_rs, _) = seed.choose_unused_entry_path("src", "dir_link_rs", Some("rs"));
    std::os::unix::fs::symlink(Path::new("package"), &dir_link_rs).unwrap();
    let (loop_dir, _) = seed.choose_unused_entry_path("src", "loop_dir", None);
    std::os::unix::fs::symlink(Path::new(".."), &loop_dir).unwrap();

    let expected_linked_rel = format!("{linked_dir_rel}/linked.rs");
    let err = audit_crate_boundary(&seed.root).expect_err("compiled module behind directory symlink must fail boundary audit");
    assert!(
        err.contains(&expected_linked_rel) && err.contains("ZipArchive") && err.contains("zip::"),
        "expected Low 1 directory-symlink violation at {expected_linked_rel}, got: {err}"
    );

    // Clean module behind the directory symlink passes both real audit and TempCrateCopy audit.
    fs::write(&linked_target, "pub fn clean_linked() {}\n").unwrap();
    audit_crate_boundary(&seed.root).expect("clean compiled module behind directory symlink must pass");
    let copied = TempCrateCopy::from_crate_root(&seed.root);
    audit_crate_boundary(&copied.root).expect("TempCrateCopy from tree with linked_dir must pass");

    // Unreferenced directory symlink inside crate + directory symlink named `*.rs` + mutual dir cycle.
    let cyc_a = seed.root.join("fixtures_a");
    let cyc_b = seed.root.join("fixtures_b");
    fs::create_dir_all(cyc_a.join("nested")).unwrap();
    fs::create_dir_all(&cyc_b).unwrap();
    std::os::unix::fs::symlink(Path::new("../fixtures_b"), cyc_a.join("to_b")).unwrap();
    std::os::unix::fs::symlink(Path::new("../fixtures_a"), cyc_b.join("to_a")).unwrap();
    let cyc_leak = cyc_b.join("nested_leak.rs");
    fs::write(&cyc_leak, "use zip::ZipArchive;\n").unwrap();
    let (rs_dir_link, _) = seed.choose_unused_entry_path("tests/it", "linked_dir_rs", Some("rs"));
    std::os::unix::fs::symlink(Path::new("../../fixtures_a"), &rs_dir_link).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("leak reached through *.rs dir symlink + mutual cycle must be caught");
    assert!(err.contains("ZipArchive"), "unexpected mutual-cycle dir symlink error: {err}");
    fs::write(&cyc_leak, "pub fn ok() {}\n").unwrap();
    audit_crate_boundary(&seed.root).expect("clean mutual dir symlink cycle must terminate and pass");

    // Multi-hop symlink chain: dir hop1 -> hop2 -> ../../fixtures_chain, file f1.rs -> f2.rs -> payload.txt.
    let chain_dir = seed.root.join("fixtures_chain");
    fs::create_dir_all(&chain_dir).unwrap();
    let chain_payload = chain_dir.join("payload.txt");
    fs::write(&chain_payload, "use zip::ZipArchive;\n").unwrap();
    std::os::unix::fs::symlink(Path::new("payload.txt"), chain_dir.join("f2.rs")).unwrap();
    std::os::unix::fs::symlink(Path::new("f2.rs"), chain_dir.join("f1.rs")).unwrap();
    let (hop2_path, _) = seed.choose_unused_entry_path("tests/it", "hop2", None);
    let hop2_name = hop2_path.file_name().unwrap().to_string_lossy().into_owned();
    std::os::unix::fs::symlink(Path::new("../../fixtures_chain"), &hop2_path).unwrap();
    let (hop1_path, _) = seed.choose_unused_entry_path("tests/it", "hop1", None);
    std::os::unix::fs::symlink(Path::new(&hop2_name), &hop1_path).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("multi-hop dir+file symlink chain leak must be caught");
    assert!(err.contains("ZipArchive"), "unexpected multi-hop symlink error: {err}");
    fs::write(&chain_payload, "pub fn ok() {}\n").unwrap();
    audit_crate_boundary(&seed.root).expect("clean multi-hop symlink chain must pass");

    // Out-of-crate directory symlink: unreferenced does not walk external tree, but referenced #[path]
    // module through it is audited and rejected.
    let external = TempCrateCopy::empty();
    let ext_leak = external.root.join("ext_leak.rs");
    fs::write(&ext_leak, "use zip::ZipArchive;\n").unwrap();
    let (ext_link, _) = seed.choose_unused_entry_path("tests/it", "ext_dir", None);
    let ext_link_name = ext_link.file_name().unwrap().to_string_lossy().into_owned();
    std::os::unix::fs::symlink(&external.root, &ext_link).unwrap();
    audit_crate_boundary(&seed.root).expect("unreferenced out-of-crate dir symlink must not walk external filesystem");
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"{ext_link_name}/ext_leak.rs\"]\nmod ext_leak;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("referenced module behind out-of-crate dir symlink must be rejected");
    assert!(err.contains("ZipArchive"), "unexpected out-of-crate referenced module error: {err}");

    fs::write(&main_rs, format!("{orig_main}\n#[cfg_attr(all(), path = \"{ext_link_name}/ext_leak.rs\")]\nmod ext_cfg_leak;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("cfg_attr-referenced module behind out-of-crate dir symlink must be rejected");
    assert!(err.contains("ZipArchive"), "unexpected cfg_attr out-of-crate referenced module error: {err}");

    // Non-`.rs` target referenced via `#[path = "<linked_dir>/leak.txt"]` and direct `..` escape.
    let txt_leak = fixtures_dir.join("leak.txt");
    fs::write(&txt_leak, "use zip::ZipArchive;\n").unwrap();
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"{linked_dir_name}/leak.txt\"]\nmod txt_leak;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("non-.rs module referenced via #[path] must be rejected");
    assert!(err.contains("ZipArchive"), "unexpected non-.rs #[path] error: {err}");

    let escape_dir = seed.root.join("outside_tests");
    fs::create_dir_all(&escape_dir).unwrap();
    fs::write(escape_dir.join("escape_leak.rs"), "use zip::ZipArchive;\n").unwrap();
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"../../outside_tests/escape_leak.rs\"]\nmod escape_leak;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("direct .. #[path] module outside tests/ must be rejected");
    assert!(err.contains("ZipArchive"), "unexpected direct .. #[path] error: {err}");

    // Loading `src/package/authority.rs` from `tests/` via `#[path]` must be rejected.
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"../../src/package/authority.rs\"]\nmod auth_alias;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("loading authority.rs from tests/ via #[path] must be rejected");
    assert!(err.contains("outside package::authority"), "unexpected authority-alias error: {err}");

    // Explicit `#[path]` pointing to a dangling symlink must be diagnosed as uninspectable.
    let (dangling_ref, _) = seed.choose_unused_entry_path("tests/it", "dangling_ref", Some("rs"));
    let dangling_ref_name = dangling_ref.file_name().unwrap().to_string_lossy().into_owned();
    std::os::unix::fs::symlink(Path::new("does_not_exist.rs"), &dangling_ref).unwrap();
    fs::write(&main_rs, format!("{orig_main}\n#[path = \"{dangling_ref_name}\"]\nmod dangling_ref;\n")).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("dangling #[path] module must be diagnosed");
    assert!(err.contains("cannot inspect referenced module"), "unexpected dangling #[path] error: {err}");
}

#[cfg(unix)]
#[test]
fn temp_crate_copy_and_real_audit_handle_symlinked_input_roots_consistently() {
    // Low 3 acceptance case: rename `tests` to `test-dir` and create `tests -> test-dir`.
    let seed = TempCrateCopy::from_current_crate();
    let real_tests = seed.root.join("test-dir");
    fs::rename(seed.root.join("tests"), &real_tests).unwrap();
    std::os::unix::fs::symlink(Path::new("test-dir"), seed.root.join("tests")).unwrap();

    audit_crate_boundary(&seed.root).expect("real audit must accept symlinked tests -> test-dir root");
    let copied = TempCrateCopy::from_crate_root(&seed.root);
    audit_crate_boundary(&copied.root).expect("TempCrateCopy from symlinked tests -> test-dir root must pass audit");

    // Run mutation harnesses against the symlinked-`tests` crate root.
    run_raw_identifier_mutation_checks(&seed.root);
    run_aliased_zip_import_checks(&seed.root);
    run_raw_use_mod_probe_check(&seed.root);
    run_grouped_use_tree_terminal_self_checks(&seed.root);
    run_moved_withheld_constructor_checks(&seed.root);
    run_forbidden_authority_types_checks(&seed.root);
    run_harness_probe_collision_checks(&seed.root);

    // Combine Low 1 + Low 3: symlinked `tests` root containing `it/<linked_dir> -> ../../fixtures`.
    let fixtures_dir = seed.root.join("fixtures");
    fs::create_dir_all(&fixtures_dir).unwrap();
    let linked_rs = fixtures_dir.join("linked.rs");
    fs::write(&linked_rs, "use zip::ZipArchive;\n").unwrap();
    let (linked_dir_path, _) = seed.choose_unused_entry_path("test-dir/it", "linked_dir", None);
    std::os::unix::fs::symlink(Path::new("../../fixtures"), &linked_dir_path).unwrap();
    let err = audit_crate_boundary(&seed.root).expect_err("leak behind linked_dir under symlinked tests root must be caught");
    assert!(err.contains("ZipArchive"), "unexpected combined Low 1+3 error: {err}");
    let copied_leak = TempCrateCopy::from_crate_root(&seed.root);
    let copied_err = audit_crate_boundary(&copied_leak.root).expect_err("TempCrateCopy must preserve linked_dir leak under symlinked tests root");
    assert!(copied_err.contains("ZipArchive"), "unexpected copied Low 1+3 error: {copied_err}");
    fs::write(&linked_rs, "pub fn clean() {}\n").unwrap();
    audit_crate_boundary(&seed.root).expect("clean combined Low 1+3 layout must pass");

    // Symlinked `src` root (`src -> src-dir`) and absolute symlinked `tests` root.
    let src_linked = TempCrateCopy::from_current_crate();
    let real_src = src_linked.root.join("src-dir");
    fs::rename(src_linked.root.join("src"), &real_src).unwrap();
    std::os::unix::fs::symlink(Path::new("src-dir"), src_linked.root.join("src")).unwrap();
    let abs_tests = src_linked.root.join("abs-tests-dir");
    fs::rename(src_linked.root.join("tests"), &abs_tests).unwrap();
    std::os::unix::fs::symlink(&abs_tests, src_linked.root.join("tests")).unwrap();
    audit_crate_boundary(&src_linked.root).expect("symlinked src and absolute symlinked tests roots must pass");
    let copied_both = TempCrateCopy::from_crate_root(&src_linked.root);
    audit_crate_boundary(&copied_both.root).expect("TempCrateCopy from symlinked src + abs tests roots must pass");

    // Invalid roots (dangling symlink, file where directory expected) must fail consistently in
    // BOTH `audit_crate_boundary` and `TempCrateCopy::try_from_crate_root`.
    let dangling = TempCrateCopy::from_current_crate();
    fs::remove_dir_all(dangling.root.join("tests")).unwrap();
    std::os::unix::fs::symlink(Path::new("nonexistent-tests"), dangling.root.join("tests")).unwrap();
    assert!(audit_crate_boundary(&dangling.root).is_err(), "dangling tests root must fail real audit");
    assert!(TempCrateCopy::try_from_crate_root(&dangling.root).is_err(), "dangling tests root must fail TempCrateCopy");

    let file_as_dir = TempCrateCopy::from_current_crate();
    fs::remove_dir_all(file_as_dir.root.join("tests")).unwrap();
    fs::write(file_as_dir.root.join("tests"), "not a dir\n").unwrap();
    assert!(audit_crate_boundary(&file_as_dir.root).is_err(), "regular file at tests root must fail real audit");
    assert!(TempCrateCopy::try_from_crate_root(&file_as_dir.root).is_err(), "regular file at tests root must fail TempCrateCopy");
}

#[cfg(unix)]
#[test]
fn temp_crate_copy_handles_readonly_files_dirs_and_preserves_source_modes() {
    use std::os::unix::fs::PermissionsExt as _;

    // Low 4 acceptance case 1: `src/package/authority.rs` at mode 0444.
    let ro_auth = TempCrateCopy::from_current_crate();
    let auth_path = ro_auth.root.join("src/package/authority.rs");
    let orig_auth = fs::read_to_string(&auth_path).unwrap();
    fs::set_permissions(&auth_path, fs::Permissions::from_mode(0o444)).unwrap();
    let dac_enforced = fs::OpenOptions::new().write(true).open(&auth_path).is_err();

    audit_crate_boundary(&ro_auth.root).expect("real audit must pass with mode-0444 authority.rs");
    run_moved_withheld_constructor_checks(&ro_auth.root);
    run_forbidden_authority_types_checks(&ro_auth.root);
    run_raw_identifier_mutation_checks(&ro_auth.root);
    run_grouped_use_tree_terminal_self_checks(&ro_auth.root);
    assert_eq!(fs::symlink_metadata(&auth_path).unwrap().permissions().mode() & 0o777, 0o444, "source authority.rs mode must remain 0444");
    assert_eq!(fs::read_to_string(&auth_path).unwrap(), orig_auth, "source authority.rs content must remain intact");

    // Low 4 acceptance case 2: mode-0444 `tests/it/Raw_Ident_Mutation_Probe.rs` containing only a comment.
    let ro_probe = TempCrateCopy::from_current_crate();
    let probe_path = ro_probe.root.join("tests/it/Raw_Ident_Mutation_Probe.rs");
    if fs::symlink_metadata(&probe_path).is_ok_and(|m| m.is_dir()) {
        fs::remove_dir_all(&probe_path).unwrap();
    }
    let probe_content = "// read-only comment probe\n";
    fs::write(&probe_path, probe_content).unwrap();
    fs::set_permissions(&probe_path, fs::Permissions::from_mode(0o444)).unwrap();

    audit_crate_boundary(&ro_probe.root).expect("real audit must pass with mode-0444 Raw_Ident_Mutation_Probe.rs");
    run_harness_probe_collision_checks(&ro_probe.root);
    assert_eq!(
        fs::symlink_metadata(&probe_path).unwrap().permissions().mode() & 0o777,
        0o444,
        "source Raw_Ident_Mutation_Probe.rs mode must remain 0444"
    );
    assert_eq!(fs::read_to_string(&probe_path).unwrap(), probe_content, "source Raw_Ident_Mutation_Probe.rs content must remain intact");

    // Read-only directories (0555) and read-only symlinked `authority.rs` target.
    let ro_dirs = TempCrateCopy::from_current_crate();
    let ext_dir = ro_dirs.root.join("fixtures");
    fs::create_dir_all(&ext_dir).unwrap();
    let ext_auth = ext_dir.join("ro_authority.rs");
    fs::rename(ro_dirs.root.join("src/package/authority.rs"), &ext_auth).unwrap();
    fs::set_permissions(&ext_auth, fs::Permissions::from_mode(0o444)).unwrap();
    std::os::unix::fs::symlink(Path::new("../../fixtures/ro_authority.rs"), ro_dirs.root.join("src/package/authority.rs")).unwrap();
    let pkg_dir = ro_dirs.root.join("src/package");
    let it_dir = ro_dirs.root.join("tests/it");
    fs::set_permissions(&pkg_dir, fs::Permissions::from_mode(0o555)).unwrap();
    fs::set_permissions(&it_dir, fs::Permissions::from_mode(0o555)).unwrap();

    audit_crate_boundary(&ro_dirs.root).expect("real audit must pass with 0555 dirs and 0444 symlinked authority.rs");
    run_moved_withheld_constructor_checks(&ro_dirs.root);
    run_raw_identifier_mutation_checks(&ro_dirs.root);
    assert_eq!(fs::symlink_metadata(&pkg_dir).unwrap().permissions().mode() & 0o777, 0o555);
    assert_eq!(fs::symlink_metadata(&it_dir).unwrap().permissions().mode() & 0o777, 0o555);
    assert_eq!(fs::symlink_metadata(&ext_auth).unwrap().permissions().mode() & 0o777, 0o444);

    // Unreadable `.rs` file (0000), unreadable directory (0000), unsearchable directory (0444),
    // and symlink into unreadable directory must all fail closed when DAC is enforced.
    if dac_enforced {
        let unreadable_file = TempCrateCopy::from_current_crate();
        let secret_rs = unreadable_file.create_unused_rs_file("tests/it", "unreadable_probe", "use zip::ZipArchive;\n", false, &BTreeSet::new());
        fs::set_permissions(&secret_rs.path, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(audit_crate_boundary(&unreadable_file.root).is_err(), "unreadable 0000 .rs file must fail closed");

        let unreadable_dir = TempCrateCopy::from_current_crate();
        let (locked_dir, _) = unreadable_dir.choose_unused_entry_path("tests/it", "locked_dir", None);
        fs::create_dir(&locked_dir).unwrap();
        fs::write(locked_dir.join("leak.rs"), "use zip::ZipArchive;\n").unwrap();
        fs::set_permissions(&locked_dir, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(audit_crate_boundary(&unreadable_dir.root).is_err(), "unreadable 0000 directory must fail closed");

        let unsearchable_dir = TempCrateCopy::from_current_crate();
        let (noexec_dir, _) = unsearchable_dir.choose_unused_entry_path("tests/it", "noexec_dir", None);
        fs::create_dir(&noexec_dir).unwrap();
        fs::write(noexec_dir.join("leak.rs"), "use zip::ZipArchive;\n").unwrap();
        fs::set_permissions(&noexec_dir, fs::Permissions::from_mode(0o444)).unwrap();
        assert!(audit_crate_boundary(&unsearchable_dir.root).is_err(), "unsearchable 0444 directory must fail closed");

        let locked_target = TempCrateCopy::from_current_crate();
        let hidden_dir = locked_target.root.join("fixtures_locked");
        fs::create_dir(&hidden_dir).unwrap();
        fs::write(hidden_dir.join("leak.rs"), "use zip::ZipArchive;\n").unwrap();
        let (locked_link, _) = locked_target.choose_unused_entry_path("tests/it", "locked_link", Some("rs"));
        std::os::unix::fs::symlink(Path::new("../../fixtures_locked/leak.rs"), &locked_link).unwrap();
        fs::set_permissions(&hidden_dir, fs::Permissions::from_mode(0o000)).unwrap();
        assert!(audit_crate_boundary(&locked_target.root).is_err(), "symlink into 0000 directory must fail closed");
    }
}

#[test]
fn boundary_audit_filesystem_matrix_edge_cases() {
    // Unicode filenames, spaces/punctuation, hidden files & directories, non-UTF8 bytes, empty files,
    // deep nesting, long filenames, missing/empty roots, dirs-as-files, and relative crate_root.
    let seed = TempCrateCopy::from_current_crate();

    // Clean Unicode, spaces, hidden dotfile without .rs, hidden .rs file, non-UTF8 non-.rs file, empty .rs file.
    let unicode_rs = seed.create_unused_rs_file("tests/it", "naïve_café", "pub fn ok() {}\n", false, &BTreeSet::new()).path;
    let _space_rs = seed.create_unused_rs_file("tests/it", "my probe #1", "pub fn ok_space() {}\n", false, &BTreeSet::new());
    let (ds_store, _) = seed.choose_unused_entry_path("tests/it", ".DS_Store", None);
    fs::write(&ds_store, b"\x00\xffbinary").unwrap();
    let (blob_bin, _) = seed.choose_unused_entry_path("src", "blob", Some("bin"));
    fs::write(&blob_bin, b"\xff\xfe\x00\x01").unwrap();
    let hidden_rs = seed.create_unused_rs_file("tests/it", ".hidden_probe", "pub fn ok_hidden() {}\n", false, &BTreeSet::new()).path;
    let (hidden_dir, _) = seed.choose_unused_entry_path("tests/it", ".hidden_dir", None);
    fs::create_dir(&hidden_dir).unwrap();
    let hidden_dir_rs = hidden_dir.join("inside.rs");
    fs::write(&hidden_dir_rs, "pub fn ok_dir() {}\n").unwrap();
    let _empty_rs = seed.create_unused_rs_file("tests/it", "empty_clean", "", false, &BTreeSet::new());

    // Deep nesting (25 levels) and long filename (200 chars).
    let (mut deep_dir, _) = seed.choose_unused_entry_path("tests/it", "deep_root", None);
    for level in 0..25 {
        deep_dir.push(format!("d{level}"));
    }
    fs::create_dir_all(&deep_dir).unwrap();
    let deep_rs = deep_dir.join("deep.rs");
    fs::write(&deep_rs, "pub fn deep_ok() {}\n").unwrap();
    let long_stem = "long_probe_".repeat(17);
    let long_rs = seed.create_unused_rs_file("tests/it", &long_stem, "pub fn long_ok() {}\n", false, &BTreeSet::new()).path;

    audit_crate_boundary(&seed.root).expect("clean Unicode, hidden, binary non-.rs, empty, deep, and long-name files must pass");

    // Leaks in Unicode, hidden file, hidden dir, deep dir, and long filename must all be caught.
    for (label, path) in [
        ("unicode", &unicode_rs),
        ("hidden file", &hidden_rs),
        ("hidden dir", &hidden_dir_rs),
        ("deep nesting", &deep_rs),
        ("long filename", &long_rs),
    ] {
        fs::write(path, "use zip::ZipArchive;\n").unwrap();
        let err = audit_crate_boundary(&seed.root).unwrap_err();
        assert!(err.contains("ZipArchive"), "expected leak detection for {label}, got: {err}");
        fs::write(path, "pub fn ok() {}\n").unwrap();
    }

    // Invalid UTF-8 inside a `.rs` file fails closed with Err (never panics).
    let (bad_utf8, _) = seed.choose_unused_entry_path("tests/it", "bad_utf8", Some("rs"));
    fs::write(&bad_utf8, b"\xff\xfe\x00").unwrap();
    assert!(audit_crate_boundary(&seed.root).is_err(), "non-UTF-8 .rs file must fail closed");
    fs::remove_file(&bad_utf8).unwrap();

    // Dotfile literally named `.rs` referenced via `#[path = ".rs"]` is audited and rejected.
    let main_rs = seed.root.join("tests/it/main.rs");
    let orig_main = fs::read_to_string(&main_rs).unwrap();
    let dot_rs = seed.root.join("tests/it/.rs");
    if fs::symlink_metadata(&dot_rs).is_err() {
        fs::write(&dot_rs, "use zip::ZipArchive;\n").unwrap();
        fs::write(&main_rs, format!("{orig_main}\n#[path = \".rs\"]\nmod dot_rs;\n")).unwrap();
        let err = audit_crate_boundary(&seed.root).expect_err("referenced `.rs` dotfile leak must be caught");
        assert!(err.contains("ZipArchive"), "unexpected `.rs` dotfile error: {err}");
        fs::write(&main_rs, &orig_main).unwrap();
        fs::remove_file(&dot_rs).unwrap();
    }

    // Hardlinks: clean hardlink passes, leaking hardlink rejected, hardlink to authority.rs rejected,
    // and mutating TempCrateCopy never mutates an external hardlink peer.
    let hard_clean_src = seed.create_unused_rs_file("tests/it", "hard_clean_src", "pub fn ok() {}\n", false, &BTreeSet::new()).path;
    let (hard_clean_dst, _) = seed.choose_unused_entry_path("tests/it", "hard_clean_dst", Some("rs"));
    fs::hard_link(&hard_clean_src, &hard_clean_dst).unwrap();
    audit_crate_boundary(&seed.root).expect("clean hardlinked .rs file must pass");
    fs::write(&hard_clean_src, "use zip::ZipArchive;\n").unwrap();
    assert!(audit_crate_boundary(&seed.root).is_err(), "leaking hardlinked .rs file must fail");
    fs::remove_file(&hard_clean_src).unwrap();
    fs::remove_file(&hard_clean_dst).unwrap();

    let (hard_auth_leak, _) = seed.choose_unused_entry_path("src", "hard_auth_alias", Some("rs"));
    fs::hard_link(seed.root.join("src/package/authority.rs"), &hard_auth_leak).unwrap();
    assert!(audit_crate_boundary(&seed.root).is_err(), "hardlink to authority.rs outside package::authority must fail");
    fs::remove_file(&hard_auth_leak).unwrap();

    let peer_dir = TempCrateCopy::empty();
    let auth_peer = peer_dir.root.join("authority_peer.rs");
    let orig_auth = fs::read_to_string(seed.root.join("src/package/authority.rs")).unwrap();
    fs::hard_link(seed.root.join("src/package/authority.rs"), &auth_peer).unwrap();
    run_moved_withheld_constructor_checks(&seed.root);
    assert_eq!(fs::read_to_string(&auth_peer).unwrap(), orig_auth, "TempCrateCopy mutations must never alter hardlink peer");

    // Special files (Unix): Unix domain socket, FIFO (if mkfifo available), and symlink to /dev/null
    // must never hang when unreferenced, and must fail closed without opening if referenced via #[path].
    #[cfg(unix)]
    {
        let (sock_path, _) = seed.choose_unused_entry_path("tests/it", "sock_probe", Some("rs"));
        let sock_name = sock_path.file_name().unwrap().to_string_lossy().into_owned();
        // macOS limits `sockaddr_un.sun_path` to 104 bytes (`SUN_LEN`); bind in a short `/tmp`
        // directory and move into place when the test path exceeds that limit.
        let sock_tmp = PathBuf::from(format!("/tmp/wc-sock-{}.sock", std::process::id()));
        let _ = fs::remove_file(&sock_tmp);
        let sock_listener = std::os::unix::net::UnixListener::bind(&sock_path)
            .or_else(|_| {
                let listener = std::os::unix::net::UnixListener::bind(&sock_tmp)?;
                if fs::rename(&sock_tmp, &sock_path).is_err() {
                    std::os::unix::fs::symlink(&sock_tmp, &sock_path)?;
                }
                Ok::<_, std::io::Error>(listener)
            })
            .unwrap();
        let (devnull_link, _) = seed.choose_unused_entry_path("tests/it", "devnull_probe", Some("rs"));
        let devnull_name = devnull_link.file_name().unwrap().to_string_lossy().into_owned();
        std::os::unix::fs::symlink(Path::new("/dev/null"), &devnull_link).unwrap();
        let (fifo_path, _) = seed.choose_unused_entry_path("tests/it", "fifo_probe", Some("rs"));
        let fifo_name = fifo_path.file_name().unwrap().to_string_lossy().into_owned();
        let has_fifo = std::process::Command::new("mkfifo").arg(&fifo_path).status().is_ok_and(|s| s.success());

        audit_crate_boundary(&seed.root).expect("unreferenced socket, FIFO, and /dev/null symlink must not hang or fail");

        for (label, target) in [("socket", sock_name.as_str()), ("/dev/null symlink", devnull_name.as_str())] {
            fs::write(&main_rs, format!("{orig_main}\n#[path = \"{target}\"]\nmod special_ref;\n")).unwrap();
            let err = audit_crate_boundary(&seed.root).expect_err("referenced special file must fail closed");
            assert!(err.contains("is not a regular file"), "unexpected {label} referenced-mod error: {err}");
        }
        if has_fifo {
            fs::write(&main_rs, format!("{orig_main}\n#[path = \"{fifo_name}\"]\nmod fifo_ref;\n")).unwrap();
            let err = audit_crate_boundary(&seed.root).expect_err("referenced FIFO must fail closed without blocking");
            assert!(err.contains("is not a regular file"), "unexpected FIFO referenced-mod error: {err}");
        }
        fs::write(&main_rs, &orig_main).unwrap();
        drop(sock_listener);
        let _ = fs::remove_file(&sock_tmp);
    }

    // Empty vs missing & dirs-as-files checks.
    let empty_root = TempCrateCopy::empty();
    assert!(audit_crate_boundary(&empty_root.root).is_err(), "empty crate root must fail");
    fs::create_dir(empty_root.root.join("src")).unwrap();
    fs::create_dir(empty_root.root.join("tests")).unwrap();
    assert!(audit_crate_boundary(&empty_root.root).is_err(), "empty src/ and tests/ must fail");

    let auth_as_dir = TempCrateCopy::from_current_crate();
    let auth_file = auth_as_dir.root.join("src/package/authority.rs");
    fs::remove_file(&auth_file).unwrap();
    fs::create_dir(&auth_file).unwrap();
    let err = audit_crate_boundary(&auth_as_dir.root).expect_err("authority.rs as directory must fail");
    assert!(err.contains("expected src/package/authority.rs to exist"), "unexpected authority-as-dir error: {err}");

    let empty_auth = TempCrateCopy::from_current_crate();
    fs::write(empty_auth.root.join("src/package/authority.rs"), "").unwrap();
    assert!(audit_crate_boundary(&empty_auth.root).is_err(), "empty authority.rs must fail");

    // Path containing `..` (non-canonical crate_root) passes cleanly.
    let non_canon = seed.root.join("src").join("..");
    audit_crate_boundary(&non_canon).expect("non-canonical crate_root path must pass");
}

struct ProbeFile {
    path: PathBuf,
    rel_path: String,
    stem: String,
}

fn create_unique_temp_dir_with_counter(parent: &Path, prefix: &str, counter: &AtomicUsize) -> PathBuf {
    let pid = std::process::id();
    loop {
        let id = counter.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!("{prefix}-{pid}-{id}"));
        match fs::create_dir(&candidate) {
            Ok(()) => return candidate,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => panic!("failed to create unique temp directory {}: {err}", candidate.display()),
        }
    }
}

fn collect_declared_mod_names(src: &str) -> BTreeSet<String> {
    let Ok(tokens) = try_parse_tokens(src, "mod scan") else {
        return BTreeSet::new();
    };
    let mut out = BTreeSet::new();
    fn walk(tokens: &[TokenTree], out: &mut BTreeSet<String>) {
        for (i, tt) in tokens.iter().enumerate() {
            if is_keyword(tokens, i, "mod")
                && let Some(name) = normalized_ident_at(tokens, i + 1)
            {
                out.insert(name);
            }
            if let TokenTree::Group(g) = tt {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                walk(&inner, out);
            }
        }
    }
    walk(&tokens, &mut out);
    out
}

struct TempCrateCopy {
    root: PathBuf,
}

impl TempCrateCopy {
    fn empty() -> Self {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let root = create_unique_temp_dir_with_counter(&std::env::temp_dir(), "wordcraft-validate-audit", &COUNTER);
        Self { root }
    }

    fn from_current_crate() -> Self {
        Self::from_crate_root(Path::new(env!("CARGO_MANIFEST_DIR")))
    }

    fn from_crate_root(crate_root: &Path) -> Self {
        Self::try_from_crate_root(crate_root)
            .unwrap_or_else(|e| panic!("failed to construct temporary crate copy from {}: {e}", crate_root.display()))
    }

    fn try_from_crate_root(crate_root: &Path) -> Result<Self, String> {
        let collected = collect_crate_rs_files(crate_root)?;
        let copy = Self::empty();
        for src_path in collected.src_files.iter().chain(collected.test_files.iter()) {
            let rel = src_path
                .strip_prefix(crate_root)
                .map_err(|e| format!("failed to strip prefix {} from {}: {e}", crate_root.display(), src_path.display()))?;
            let dst_path = copy.root.join(rel);
            if let Some(parent) = dst_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
            }
            copy_file_writable(src_path, &dst_path).map_err(|e| format!("failed to copy {} to {}: {e}", src_path.display(), dst_path.display()))?;
        }
        Ok(copy)
    }

    fn create_unused_rs_file(
        &self,
        rel_dir: &str,
        base_stem: &str,
        content: &str,
        avoid_dir_name: bool,
        avoid_idents: &BTreeSet<String>,
    ) -> ProbeFile {
        self.create_unused_file_with_ext(rel_dir, base_stem, Some("rs"), content, avoid_dir_name, avoid_idents)
    }

    fn create_unused_file_with_ext(
        &self,
        rel_dir: &str,
        base_stem: &str,
        ext: Option<&str>,
        content: &str,
        avoid_dir_name: bool,
        avoid_idents: &BTreeSet<String>,
    ) -> ProbeFile {
        let dir = self.root.join(rel_dir);
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("failed to create probe directory {}: {e}", dir.display()));
        let mut existing_folded = BTreeSet::new();
        for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("failed to read probe directory {}: {e}", dir.display())) {
            let entry = entry.unwrap_or_else(|e| panic!("failed to read entry in {}: {e}", dir.display()));
            existing_folded.insert(entry.file_name().to_string_lossy().to_lowercase());
        }
        let avoid_folded: BTreeSet<String> = avoid_idents.iter().map(|s| s.to_lowercase()).collect();
        let mut index = 0usize;
        loop {
            let stem = if index == 0 { base_stem.to_string() } else { format!("{base_stem}_{index}") };
            index += 1;
            let file_name = match ext {
                Some(ext) => format!("{stem}.{ext}"),
                None => stem.clone(),
            };
            let stem_lower = stem.to_lowercase();
            let file_lower = file_name.to_lowercase();
            if existing_folded.contains(&file_lower)
                || (avoid_dir_name && existing_folded.contains(&stem_lower))
                || avoid_folded.contains(&stem_lower)
            {
                continue;
            }
            let candidate = dir.join(&file_name);
            if fs::symlink_metadata(&candidate).is_ok() || (avoid_dir_name && fs::symlink_metadata(dir.join(&stem)).is_ok()) {
                continue;
            }
            match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
                Ok(mut file) => {
                    file.write_all(content.as_bytes()).unwrap_or_else(|e| panic!("failed to write probe file {}: {e}", candidate.display()));
                    let rel_path = if rel_dir.is_empty() { file_name } else { format!("{rel_dir}/{file_name}") };
                    return ProbeFile { path: candidate, rel_path, stem };
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("failed to create probe file {}: {err}", candidate.display()),
            }
        }
    }

    fn choose_unused_entry_path(&self, rel_dir: &str, base_stem: &str, ext: Option<&str>) -> (PathBuf, String) {
        let dir = self.root.join(rel_dir);
        fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("failed to create probe directory {}: {e}", dir.display()));
        let mut existing_folded = BTreeSet::new();
        for entry in fs::read_dir(&dir).unwrap_or_else(|e| panic!("failed to read probe directory {}: {e}", dir.display())) {
            let entry = entry.unwrap_or_else(|e| panic!("failed to read entry in {}: {e}", dir.display()));
            existing_folded.insert(entry.file_name().to_string_lossy().to_lowercase());
        }
        let mut index = 0usize;
        loop {
            let stem = if index == 0 { base_stem.to_string() } else { format!("{base_stem}_{index}") };
            index += 1;
            let file_name = match ext {
                Some(ext) => format!("{stem}.{ext}"),
                None => stem.clone(),
            };
            if existing_folded.contains(&file_name.to_lowercase()) {
                continue;
            }
            let candidate = dir.join(&file_name);
            if fs::symlink_metadata(&candidate).is_ok() {
                continue;
            }
            let rel_path = if rel_dir.is_empty() { file_name } else { format!("{rel_dir}/{file_name}") };
            return (candidate, rel_path);
        }
    }
}

#[cfg(unix)]
fn choose_unused_ident_name(base: &str, existing: &BTreeSet<String>) -> String {
    let existing_folded: BTreeSet<String> = existing.iter().map(|s| s.to_lowercase()).collect();
    let mut index = 0usize;
    loop {
        let cand = if index == 0 { base.to_string() } else { format!("{base}_{index}") };
        index += 1;
        if !existing_folded.contains(&cand.to_lowercase()) {
            return cand;
        }
    }
}

impl Drop for TempCrateCopy {
    fn drop(&mut self) {
        #[cfg(unix)]
        make_dirs_writable_best_effort(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn copy_file_writable(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut reader = fs::File::open(src)?;
    let mut writer = fs::File::create(dst)?;
    std::io::copy(&mut reader, &mut writer)?;
    Ok(())
}

#[cfg(unix)]
fn make_dirs_writable_best_effort(root: &Path) {
    use std::os::unix::fs::PermissionsExt as _;

    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(meta) = fs::symlink_metadata(&dir) else { continue };
        if !meta.is_dir() {
            continue;
        }
        let mode = meta.permissions().mode();
        if mode & 0o700 != 0o700 {
            let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(mode | 0o700));
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                stack.push(entry.path());
            }
        }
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

fn try_parse_tokens(src: &str, label: &str) -> Result<Vec<TokenTree>, String> {
    let stream: TokenStream = src.parse().map_err(|e| format!("failed to tokenize {label}: {e}"))?;
    Ok(stream.into_iter().collect())
}

fn parse_tokens(src: &str, label: &str) -> Vec<TokenTree> {
    try_parse_tokens(src, label).unwrap_or_else(|e| panic!("{e}"))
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

fn is_rs_file_name(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("rs"))
}

fn is_broken_symlink_error(err: &std::io::Error) -> bool {
    if matches!(err.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) {
        return true;
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "netbsd", target_os = "openbsd", target_os = "dragonfly"))]
    if err.raw_os_error() == Some(62) {
        return true;
    }
    #[cfg(target_os = "linux")]
    if err.raw_os_error() == Some(40) {
        return true;
    }
    #[cfg(target_os = "windows")]
    if err.raw_os_error() == Some(1921) {
        return true;
    }
    false
}

fn validate_crate_input_root(root: &Path) -> Result<PathBuf, String> {
    let meta = fs::metadata(root).map_err(|e| format!("failed to read directory {}: {e}", root.display()))?;
    if !meta.is_dir() {
        return Err(format!("failed to read directory {}: expected a directory", root.display()));
    }
    fs::canonicalize(root).map_err(|e| format!("failed to canonicalize directory {}: {e}", root.display()))
}

struct CrateRsFiles {
    canon_crate_root: PathBuf,
    src_files: Vec<PathBuf>,
    test_files: Vec<PathBuf>,
}

#[derive(Clone, Copy)]
enum RootKind {
    Src,
    Tests,
}

fn walk_real_dirs(
    root_kind: RootKind,
    start_dir: PathBuf,
    visited_dirs: &mut BTreeSet<PathBuf>,
    pending_dir_links: &mut Vec<(RootKind, PathBuf)>,
    src_files: &mut Vec<PathBuf>,
    test_files: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let mut stack = vec![start_dir];
    while let Some(dir) = stack.pop() {
        let read = fs::read_dir(&dir).map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
        let mut entries = Vec::new();
        for entry in read {
            entries.push(entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?);
        }
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let ft = entry.file_type().map_err(|e| format!("failed to inspect entry in {}: {e}", dir.display()))?;
            let path = entry.path();
            if ft.is_dir() {
                let canon = fs::canonicalize(&path).map_err(|e| format!("failed to canonicalize directory {}: {e}", path.display()))?;
                if visited_dirs.insert(canon) {
                    stack.push(path);
                }
            } else if ft.is_file() {
                if is_rs_file_name(&path) {
                    match root_kind {
                        RootKind::Src => src_files.push(path),
                        RootKind::Tests => test_files.push(path),
                    }
                }
            } else if ft.is_symlink() {
                match fs::metadata(&path) {
                    Ok(meta) if meta.is_file() => {
                        if is_rs_file_name(&path) {
                            match root_kind {
                                RootKind::Src => src_files.push(path),
                                RootKind::Tests => test_files.push(path),
                            }
                        }
                    }
                    Ok(meta) if meta.is_dir() => {
                        pending_dir_links.push((root_kind, path));
                    }
                    Ok(_) => {
                        // Symlink to non-regular, non-directory node (FIFO/socket/device): never open.
                    }
                    Err(err) if is_broken_symlink_error(&err) => {
                        // Dangling symlink or symlink cycle: cannot compile, never panic.
                    }
                    Err(err) => {
                        return Err(format!("failed to inspect symlink {}: {err}", path.display()));
                    }
                }
            }
        }
    }
    Ok(())
}

fn collect_crate_rs_files(crate_root: &Path) -> Result<CrateRsFiles, String> {
    let canon_crate_root = fs::canonicalize(crate_root).map_err(|e| format!("failed to canonicalize crate root {}: {e}", crate_root.display()))?;
    let src_root = crate_root.join("src");
    let tests_root = crate_root.join("tests");
    let canon_src = validate_crate_input_root(&src_root)?;
    let canon_tests = validate_crate_input_root(&tests_root)?;

    let mut ancestors: BTreeSet<PathBuf> = canon_crate_root.ancestors().map(Path::to_path_buf).collect();
    for anc in canon_src.ancestors().skip(1).chain(canon_tests.ancestors().skip(1)) {
        ancestors.insert(anc.to_path_buf());
    }

    let mut visited_dirs: BTreeSet<PathBuf> = BTreeSet::from([canon_src, canon_tests]);
    let mut pending_dir_links: Vec<(RootKind, PathBuf)> = Vec::new();
    let mut src_files = Vec::new();
    let mut test_files = Vec::new();

    // Phase 1: walk real subdirectories under both explicit input roots first so real canonical
    // paths (e.g. `src/package/authority.rs`, `tests/common/mod.rs`) always take precedence over
    // harmless directory symlinks pointing to already-covered directories (`dir_link -> package`).
    walk_real_dirs(RootKind::Src, src_root, &mut visited_dirs, &mut pending_dir_links, &mut src_files, &mut test_files)?;
    walk_real_dirs(RootKind::Tests, tests_root, &mut visited_dirs, &mut pending_dir_links, &mut src_files, &mut test_files)?;

    // Phase 2: follow live in-crate, non-ancestor directory symlinks deduplicated by canonical
    // directory target so compiled modules reached through directory symlinks inside the crate
    // (e.g. `tests/it/linked_dir -> ../../fixtures`) are audited without looping or duplicating.
    while !pending_dir_links.is_empty() {
        let mut wave = std::mem::take(&mut pending_dir_links);
        wave.sort_by(|a, b| a.1.cmp(&b.1));
        for (root_kind, link_path) in wave {
            match fs::canonicalize(&link_path) {
                Ok(canon_target) => {
                    if ancestors.contains(&canon_target) || !canon_target.starts_with(&canon_crate_root) {
                        continue;
                    }
                    if visited_dirs.insert(canon_target) {
                        walk_real_dirs(root_kind, link_path, &mut visited_dirs, &mut pending_dir_links, &mut src_files, &mut test_files)?;
                    }
                }
                Err(err) if is_broken_symlink_error(&err) => {}
                Err(err) => {
                    return Err(format!("failed to canonicalize symlink directory {}: {err}", link_path.display()));
                }
            }
        }
    }

    src_files.sort();
    test_files.sort();
    Ok(CrateRsFiles { canon_crate_root, src_files, test_files })
}

struct PendingModuleFile {
    path: PathBuf,
    rel: String,
    owns_dir: bool,
    is_prod_src: bool,
    tokens: Vec<TokenTree>,
}

struct ExternalModRef {
    inline_segments: Vec<(String, Option<String>)>,
    leaf_name: String,
    leaf_path: Option<String>,
    is_cfg_test: bool,
}

fn default_module_owns_dir(rel: &str, path: &Path) -> bool {
    rel == "src/lib.rs"
        || rel == "src/main.rs"
        || path.file_name() == Some(OsStr::new("mod.rs"))
        || path.file_name() == Some(OsStr::new("main.rs"))
        || (rel.starts_with("tests/") && rel.matches('/').count() == 1)
}

fn is_inner_attr_at(tokens: &[TokenTree], i: usize) -> bool {
    matches!(
        (tokens.get(i), tokens.get(i + 1), tokens.get(i + 2)),
        (Some(TokenTree::Punct(p1)), Some(TokenTree::Punct(p2)), Some(TokenTree::Group(g)))
            if p1.as_char() == '#' && p2.as_char() == '!' && g.delimiter() == Delimiter::Bracket
    )
}

fn extract_path_attr_values(group: &proc_macro2::Group, out: &mut Vec<String>) {
    let inner: Vec<TokenTree> = group.stream().into_iter().collect();
    if let [TokenTree::Ident(id), TokenTree::Punct(eq), TokenTree::Literal(lit)] = inner.as_slice()
        && ident_eq_normalized(id, "path")
        && eq.as_char() == '='
        && let Ok(litrs::Literal::String(s)) = litrs::Literal::parse(lit.to_string())
    {
        out.push(s.into_value());
        return;
    }
    if let [TokenTree::Ident(id), TokenTree::Group(args)] = inner.as_slice()
        && ident_eq_normalized(id, "cfg_attr")
        && args.delimiter() == Delimiter::Parenthesis
    {
        let arg_tokens: Vec<TokenTree> = args.stream().into_iter().collect();
        for item in arg_tokens.split(|tt| matches!(tt, TokenTree::Punct(p) if p.as_char() == ',')).skip(1) {
            if let [TokenTree::Ident(aid), TokenTree::Punct(eq), TokenTree::Literal(lit)] = item
                && ident_eq_normalized(aid, "path")
                && eq.as_char() == '='
                && let Ok(litrs::Literal::String(s)) = litrs::Literal::parse(lit.to_string())
            {
                out.push(s.into_value());
            } else if let [TokenTree::Ident(aid), TokenTree::Group(nested)] = item
                && ident_eq_normalized(aid, "cfg_attr")
                && nested.delimiter() == Delimiter::Parenthesis
            {
                let rebuilt = proc_macro2::Group::new(Delimiter::Bracket, item.iter().cloned().collect());
                extract_path_attr_values(&rebuilt, out);
            }
        }
    }
}

fn extract_leading_inner_path_attr(tokens: &[TokenTree]) -> Option<String> {
    let mut i = 0;
    let mut found = None;
    while is_inner_attr_at(tokens, i) {
        if let TokenTree::Group(g) = &tokens[i + 2] {
            let mut paths = Vec::new();
            extract_path_attr_values(g, &mut paths);
            if let Some(p) = paths.pop() {
                found = Some(p);
            }
        }
        i += 3;
    }
    found
}

fn extract_external_mod_refs(
    tokens: &[TokenTree],
    parent_cfg_test: bool,
    inline_stack: &mut Vec<(String, Option<String>)>,
    out: &mut Vec<ExternalModRef>,
) {
    let mut i = 0;
    let mut pending_cfg_test = false;
    let mut pending_path: Option<String> = None;
    while i < tokens.len() {
        if is_inner_attr_at(tokens, i) {
            i += 3;
            continue;
        }
        if is_outer_attr_at(tokens, i) {
            if let TokenTree::Group(g) = &tokens[i + 1] {
                if group_is_cfg_test(g) {
                    pending_cfg_test = true;
                }
                let mut paths = Vec::new();
                extract_path_attr_values(g, &mut paths);
                if let Some(p) = paths.pop() {
                    pending_path = Some(p);
                }
            }
            i += 2;
            continue;
        }
        if is_keyword(tokens, i, "pub") {
            i += 1;
            if matches!(tokens.get(i), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) {
                i += 1;
            }
            continue;
        }
        if is_keyword(tokens, i, "unsafe") {
            i += 1;
            continue;
        }
        if is_keyword(tokens, i, "macro_rules") && matches!(tokens.get(i + 1), Some(TokenTree::Punct(p)) if p.as_char() == '!') {
            pending_cfg_test = false;
            pending_path = None;
            i += 2;
            if matches!(tokens.get(i), Some(TokenTree::Ident(_))) {
                i += 1;
            }
            if matches!(tokens.get(i), Some(TokenTree::Group(_))) {
                i += 1;
            }
            if matches!(tokens.get(i), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                i += 1;
            }
            continue;
        }
        if is_keyword(tokens, i, "mod")
            && let Some(leaf_name) = normalized_ident_at(tokens, i + 1)
        {
            let mod_cfg_test = parent_cfg_test || pending_cfg_test;
            let mod_path = pending_path.take();
            pending_cfg_test = false;
            if matches!(tokens.get(i + 2), Some(TokenTree::Punct(p)) if p.as_char() == ';') {
                out.push(ExternalModRef { inline_segments: inline_stack.clone(), leaf_name, leaf_path: mod_path, is_cfg_test: mod_cfg_test });
                i += 3;
                continue;
            }
            if let Some(TokenTree::Group(g)) = tokens.get(i + 2)
                && g.delimiter() == Delimiter::Brace
            {
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                let effective_path = mod_path.or_else(|| extract_leading_inner_path_attr(&inner));
                inline_stack.push((leaf_name, effective_path));
                extract_external_mod_refs(&inner, mod_cfg_test, inline_stack, out);
                inline_stack.pop();
                i += 3;
                continue;
            }
        }
        match &tokens[i] {
            TokenTree::Group(g) if g.delimiter() == Delimiter::Brace => {
                let inner_cfg_test = parent_cfg_test || pending_cfg_test;
                pending_cfg_test = false;
                pending_path = None;
                let inner: Vec<TokenTree> = g.stream().into_iter().collect();
                extract_external_mod_refs(&inner, inner_cfg_test, inline_stack, out);
            }
            TokenTree::Punct(p) if p.as_char() == ';' => {
                pending_cfg_test = false;
                pending_path = None;
            }
            _ => {}
        }
        i += 1;
    }
}

fn display_referenced_path(crate_root: &Path, canon_crate_root: &Path, cand_path: &Path, canon_target: &Path) -> String {
    if let Ok(rel) = cand_path.strip_prefix(crate_root)
        && !rel.components().any(|c| matches!(c, Component::ParentDir))
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    if let Ok(rel) = canon_target.strip_prefix(canon_crate_root) {
        return rel.to_string_lossy().replace('\\', "/");
    }
    canon_target.to_string_lossy().replace('\\', "/")
}

struct ReferencedModAuditCtx<'a> {
    crate_root: &'a Path,
    canon_crate_root: &'a Path,
    canon_authority: Option<&'a Path>,
    canon_contracts_generated: Option<&'a Path>,
    reviewed_exceptions: &'a BTreeMap<&'a str, &'a [&'a str]>,
    audited_full_canonical: &'a mut BTreeSet<PathBuf>,
    audited_prod_canonical: &'a mut BTreeSet<PathBuf>,
}

fn audit_referenced_external_modules(ctx: &mut ReferencedModAuditCtx<'_>, mod_queue: &mut VecDeque<PendingModuleFile>) -> Result<(), String> {
    while let Some(file) = mod_queue.pop_front() {
        let mut refs = Vec::new();
        let mut inline_stack = Vec::new();
        extract_external_mod_refs(&file.tokens, false, &mut inline_stack, &mut refs);
        for ext_ref in refs {
            let mut dir = file.path.parent().unwrap_or_else(|| Path::new(".")).to_path_buf();
            let mut unowned_stem = if file.owns_dir { None } else { file.path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) };
            for (seg_name, seg_path) in &ext_ref.inline_segments {
                if let Some(raw) = seg_path {
                    dir = dir.join(raw);
                    unowned_stem = None;
                } else {
                    if let Some(stem) = unowned_stem.take() {
                        dir.push(stem);
                    }
                    dir.push(seg_name);
                }
            }
            let candidates: Vec<(PathBuf, bool)> = if let Some(raw) = &ext_ref.leaf_path {
                vec![(dir.join(raw), true)]
            } else {
                if let Some(stem) = unowned_stem {
                    dir.push(stem);
                }
                vec![(dir.join(format!("{}.rs", ext_ref.leaf_name)), false), (dir.join(&ext_ref.leaf_name).join("mod.rs"), false)]
            };

            for (cand_path, is_explicit_path) in candidates {
                match fs::metadata(&cand_path) {
                    Ok(meta) => {
                        if !meta.is_file() {
                            if is_explicit_path {
                                return Err(format!(
                                    "cannot inspect referenced module `{}` in {}: {} is not a regular file",
                                    ext_ref.leaf_name,
                                    file.rel,
                                    cand_path.display()
                                ));
                            }
                            continue;
                        }
                        let canon = fs::canonicalize(&cand_path)
                            .map_err(|e| format!("failed to canonicalize referenced module `{}` in {}: {e}", ext_ref.leaf_name, file.rel))?;
                        if ctx.canon_contracts_generated == Some(canon.as_path()) {
                            continue;
                        }
                        if ctx.canon_authority == Some(canon.as_path()) {
                            if file.rel == "src/package.rs" && ext_ref.leaf_name == "authority" && !is_explicit_path {
                                continue;
                            }
                            return Err(format!(
                                "authority boundary violation in {}: external module `{}` loads src/package/authority.rs outside package::authority",
                                file.rel, ext_ref.leaf_name
                            ));
                        }
                        let needs_prod = file.is_prod_src && !ext_ref.is_cfg_test;
                        let need_full = !ctx.audited_full_canonical.contains(&canon);
                        let need_prod = needs_prod && !ctx.audited_prod_canonical.contains(&canon);
                        if !need_full && !need_prod {
                            continue;
                        }
                        let target_rel = display_referenced_path(ctx.crate_root, ctx.canon_crate_root, &cand_path, &canon);
                        let raw = fs::read_to_string(&cand_path).map_err(|e| format!("failed to read referenced module {target_rel}: {e}"))?;
                        let tokens = try_parse_tokens(&raw, &target_rel)?;
                        if need_prod {
                            audit_production_tokens(&tokens, &target_rel)?;
                            ctx.audited_prod_canonical.insert(canon.clone());
                        }
                        if need_full {
                            audit_full_tokens(&tokens, &target_rel, ctx.reviewed_exceptions, None)?;
                            ctx.audited_full_canonical.insert(canon);
                        }
                        mod_queue.push_back(PendingModuleFile {
                            owns_dir: is_explicit_path || cand_path.file_name() == Some(OsStr::new("mod.rs")),
                            path: cand_path,
                            rel: target_rel,
                            is_prod_src: needs_prod,
                            tokens,
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                        return Err(format!(
                            "cannot inspect referenced module `{}` in {} ({}): {err}",
                            ext_ref.leaf_name,
                            file.rel,
                            cand_path.display()
                        ));
                    }
                    Err(err) if is_explicit_path && fs::symlink_metadata(&cand_path).is_ok() => {
                        return Err(format!(
                            "cannot inspect referenced module `{}` in {} ({}): {err}",
                            ext_ref.leaf_name,
                            file.rel,
                            cand_path.display()
                        ));
                    }
                    Err(_) => {}
                }
            }
        }
    }
    Ok(())
}
