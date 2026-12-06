//! The generated register, its rejection paths, and the sealed-authority visibility boundary run
//! with the ordinary validator tests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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
    let src_root = crate_root.join("src");
    let tests_root = crate_root.join("tests");

    let mut src_files = Vec::new();
    collect_rs_files(&src_root, &mut src_files);
    src_files.sort();

    let mut test_files = Vec::new();
    collect_rs_files(&tests_root, &mut test_files);
    test_files.sort();

    // Forbidden everywhere outside `src/package/authority.rs`, in both production and test code
    // (zero exceptions).
    let forbidden_authority_tokens = [
        "CentralDirectory",
        "find_eocd",
        "reader_checked_directory",
        "SealedEntry",
        "RecordMeta",
        "RawDirectory",
        "RawDirectoryView",
        "UnconditionalArchiveFatalProof",
        "Withheld(",
        "OpcScope(",
        "EntryScope(",
        "TransitionalScope(",
        "part_bytes(",
        "part_decoded(",
        "complete_records_sorted(",
        "raw_directory_view(",
    ];

    // Struct-literal construction of authority-sealed types is forbidden everywhere outside
    // `src/package/authority.rs` (distinguished from `-> Type {` function signatures).
    let forbidden_struct_literals = ["Withheld", "OpcScope", "EntryScope", "TransitionalScope", "PartRef", "RawZip", "SealedPackage"];

    // Reading ZIP archives outside authority.
    let zip_reader_tokens = ["ZipArchive", "ZipFile"];

    // Raw ZIP central/local/EOCD header signatures (matched case-insensitively with `_` stripped).
    let raw_zip_signatures = ["0x02014b50", "0x04034b50", "0x06054b50"];

    // Synthetic ZIP fixture writing (`zip::`, `ZipWriter`).
    let zip_writer_tokens = ["zip::", "ZipWriter"];

    // Reviewed exception list: independent test oracles allowed to read fixture ZIPs directly.
    let zip_reader_oracle_exceptions: BTreeSet<&str> = BTreeSet::from([
        "src/zip_name_tests.rs", // independent `zip` filename-decoding oracle included in authority::tests
        "tests/it/round21.rs",   // independent fixture ZIP oracle
        "tests/it/round22.rs",   // independent central-directory / EOCD fixture oracle
        "tests/it/round23.rs",   // independent central-directory / EOCD fixture oracle
    ]);

    // Reviewed exception list: synthetic malformed/stored raw-ZIP fixture builders.
    let raw_zip_fixture_exceptions: BTreeSet<&str> = BTreeSet::from([
        "tests/common/raw_zip.rs", // synthetic stored-ZIP fixture builder
        "tests/it/round21.rs",     // synthetic raw-ZIP EOCD/CD fixture builder
        "tests/it/round22.rs",     // synthetic malformed/EOCD ZIP fixture builder
        "tests/it/round23.rs",     // synthetic malformed/EOCD ZIP fixture builder
    ]);

    // Reviewed exception list: test files allowed to construct synthetic ZIP fixtures with `zip::`
    // (for `src/` files this exception applies strictly to `#[cfg(test)]` / `*_tests.rs`, never prod).
    let zip_test_fixture_exceptions: BTreeSet<&str> = BTreeSet::from([
        "src/lib.rs",              // #[cfg(test)] synthetic .docx fixture builders (`ZipWriter` only)
        "src/resolution_tests.rs", // synthetic .docx fixture builder (`ZipWriter` only)
        "src/zip_name_tests.rs",   // independent `zip` filename-decoding oracle
        "tests/common/mod.rs",     // shared integration test fixture builder (`ZipWriter` only)
        "tests/it/round20.rs",     // synthetic deflated-payload fixture builder (`ZipWriter` only)
        "tests/it/round21.rs",     // independent fixture ZIP oracle
        "tests/it/round22.rs",     // synthetic fixture builder + independent oracle
        "tests/it/round23.rs",     // synthetic fixture builder + independent oracle
    ]);

    let mut used_reader_exceptions: BTreeSet<String> = BTreeSet::new();
    let mut used_raw_sig_exceptions: BTreeSet<String> = BTreeSet::new();
    let mut used_writer_exceptions: BTreeSet<String> = BTreeSet::new();

    let mut saw_authority = false;

    for path in src_files.iter().chain(test_files.iter()) {
        let rel = path.strip_prefix(crate_root).unwrap().to_string_lossy().replace('\\', "/");
        if rel == "src/contracts_generated.rs" {
            continue;
        }
        let raw = fs::read_to_string(path).unwrap();
        let masked = strip_comments_and_strings(&raw);

        if rel == "src/package/authority.rs" {
            saw_authority = true;
            let prod = strip_cfg_test_modules(&masked);
            assert_authority_internal_invariants(&prod);
            continue;
        }

        // 1. Production code in `src/` (excluding `*_tests.rs` and `#[cfg(test)]` modules):
        //    zero exceptions for any raw ZIP, authority-internal, or capability token.
        if rel.starts_with("src/") && !rel.ends_with("_tests.rs") {
            let prod = strip_cfg_test_modules(&masked);
            let prod_norm = normalize_hex_tokens(&prod);
            for needle in forbidden_authority_tokens.iter().chain(&zip_reader_tokens).chain(&zip_writer_tokens) {
                assert!(
                    !prod.contains(needle),
                    "authority boundary violation in {rel} (production): forbidden token `{needle}` found outside package::authority"
                );
            }
            for ty in forbidden_struct_literals {
                assert!(
                    !contains_struct_literal(&prod, ty),
                    "authority boundary violation in {rel} (production): forbidden struct literal `{ty} {{` found outside package::authority"
                );
            }
            for sig in raw_zip_signatures {
                assert!(
                    !prod_norm.contains(sig),
                    "authority boundary violation in {rel} (production): raw ZIP signature `{sig}` found outside package::authority"
                );
            }
        }

        // 2. Full file (including `#[cfg(test)]`, `*_tests.rs`, and `tests/**`):
        //    - Authority-internal and capability tokens have ZERO exceptions.
        for needle in forbidden_authority_tokens {
            assert!(!masked.contains(needle), "authority boundary violation in {rel}: forbidden token `{needle}` found outside package::authority");
        }
        for ty in forbidden_struct_literals {
            assert!(
                !contains_struct_literal(&masked, ty),
                "authority boundary violation in {rel}: forbidden struct literal `{ty} {{` found outside package::authority"
            );
        }

        //    - ZIP reader tokens require a named entry in `zip_reader_oracle_exceptions`.
        let uses_reader = zip_reader_tokens.iter().any(|needle| masked.contains(needle));
        if uses_reader {
            assert!(
                zip_reader_oracle_exceptions.contains(rel.as_str()),
                "authority boundary violation in {rel}: ZIP reader (`ZipArchive`/`ZipFile`) outside reviewed oracle exception list"
            );
            used_reader_exceptions.insert(rel.clone());
        }

        //    - Raw ZIP signatures require a named entry in `raw_zip_fixture_exceptions`.
        let masked_norm = normalize_hex_tokens(&masked);
        let uses_raw_sig = raw_zip_signatures.iter().any(|sig| masked_norm.contains(sig));
        if uses_raw_sig {
            assert!(
                raw_zip_fixture_exceptions.contains(rel.as_str()),
                "authority boundary violation in {rel}: raw ZIP signature outside reviewed fixture exception list"
            );
            used_raw_sig_exceptions.insert(rel.clone());
        }

        //    - `zip::` / `ZipWriter` fixture helpers require a named entry in `zip_test_fixture_exceptions`.
        let uses_writer = zip_writer_tokens.iter().any(|needle| masked.contains(needle));
        if uses_writer {
            assert!(
                zip_test_fixture_exceptions.contains(rel.as_str()),
                "authority boundary violation in {rel}: `zip::`/`ZipWriter` outside reviewed test-fixture exception list"
            );
            used_writer_exceptions.insert(rel.clone());
        }
    }

    assert!(saw_authority, "expected src/package/authority.rs to exist");
    for exc in &zip_reader_oracle_exceptions {
        assert!(used_reader_exceptions.contains(*exc), "stale entry in zip_reader_oracle_exceptions: {exc}");
    }
    for exc in &raw_zip_fixture_exceptions {
        assert!(used_raw_sig_exceptions.contains(*exc), "stale entry in raw_zip_fixture_exceptions: {exc}");
    }
    for exc in &zip_test_fixture_exceptions {
        assert!(used_writer_exceptions.contains(*exc), "stale entry in zip_test_fixture_exceptions: {exc}");
    }
}

fn normalize_hex_tokens(s: &str) -> String {
    s.bytes().filter(|&b| b != b'_').map(|b| (b as char).to_ascii_lowercase()).collect()
}

fn contains_struct_literal(src: &str, name: &str) -> bool {
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = src[pos..].find(name) {
        let start = pos + rel;
        let end = start + name.len();
        pos = end;
        let prev_ident = start > 0 && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        if prev_ident {
            continue;
        }
        let after = src[end..].trim_start();
        if !after.starts_with('{') {
            continue;
        }
        let before = src[..start].trim_end();
        if before.ends_with("->") || before.ends_with("struct") || before.ends_with("impl") {
            continue;
        }
        return true;
    }
    false
}

fn assert_authority_internal_invariants(prod: &str) {
    // `Withheld` has a single private constructor choke point (`CheckCtx::issue_withheld`)
    // plus its tuple-struct declaration (`struct Withheld(...)`).
    let withheld_tokens: Vec<_> = prod.match_indices("Withheld(").collect();
    assert_eq!(
        withheld_tokens.len(),
        2,
        "expected exactly 1 struct definition + 1 constructor site for Withheld in package/authority.rs, found {}",
        withheld_tokens.len()
    );
    for private_type in
        ["struct SealedEntry", "struct RecordMeta", "struct RawDirectory", "struct RawDirectoryView", "enum UnconditionalArchiveFatalProof"]
    {
        assert!(
            !prod.contains(&format!("pub {private_type}"))
                && !prod.contains(&format!("pub(crate) {private_type}"))
                && !prod.contains(&format!("pub(super) {private_type}")),
            "{private_type} must remain private to package::authority"
        );
    }
    for private_fn in
        ["fn part_bytes", "fn part_decoded", "fn part_decode_error", "fn complete_records_sorted", "fn raw_directory_view", "fn set_incomplete"]
    {
        assert!(
            !prod.contains(&format!("pub {private_fn}"))
                && !prod.contains(&format!("pub(crate) {private_fn}"))
                && !prod.contains(&format!("pub(super) {private_fn}")),
            "{private_fn} must remain private to package::authority"
        );
    }
    let start = prod.find("pub(crate) struct SealedPackage {").expect("SealedPackage definition");
    let body_start = start + "pub(crate) struct SealedPackage {".len();
    let body_end = closing_brace(prod, body_start - 1).expect("SealedPackage closing brace");
    let body = &prod[body_start..body_end];
    assert!(!body.contains("pub "), "SealedPackage must not expose pub fields:\n{body}");
    assert!(!body.contains("pub("), "SealedPackage must not expose pub(...) fields:\n{body}");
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

fn strip_comments_and_strings(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i, &mut out);
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i, &mut out);
        } else if let Some(next) = try_skip_raw_string(bytes, i, &mut out) {
            i = next;
        } else if bytes[i] == b'"' {
            i = skip_quoted_string(bytes, i, &mut out);
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn skip_line_comment(bytes: &[u8], mut i: usize, out: &mut Vec<u8>) -> usize {
    while i < bytes.len() && bytes[i] != b'\n' {
        out.push(b' ');
        i += 1;
    }
    i
}

fn skip_block_comment(bytes: &[u8], mut i: usize, out: &mut Vec<u8>) -> usize {
    let mut depth = 1usize;
    out.extend_from_slice(b"  ");
    i += 2;
    while i < bytes.len() && depth > 0 {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            depth += 1;
            out.extend_from_slice(b"  ");
            i += 2;
        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
            depth -= 1;
            out.extend_from_slice(b"  ");
            i += 2;
        } else {
            out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
            i += 1;
        }
    }
    i
}

fn try_skip_raw_string(bytes: &[u8], i: usize, out: &mut Vec<u8>) -> Option<usize> {
    let prefix_start = if bytes[i] == b'b' && bytes.get(i + 1) == Some(&b'r') {
        i + 2
    } else if bytes[i] == b'r' {
        i + 1
    } else {
        return None;
    };
    let mut hashes = 0usize;
    let mut j = prefix_start;
    while bytes.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    for _ in i..j {
        out.push(b' ');
    }
    while j < bytes.len() {
        if bytes[j] == b'"' && (0..hashes).all(|k| bytes.get(j + 1 + k) == Some(&b'#')) {
            for _ in 0..=hashes {
                out.push(b' ');
            }
            return Some(j + 1 + hashes);
        }
        out.push(if bytes[j] == b'\n' { b'\n' } else { b' ' });
        j += 1;
    }
    Some(j)
}

fn skip_quoted_string(bytes: &[u8], mut i: usize, out: &mut Vec<u8>) -> usize {
    out.push(b' ');
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push(b' ');
            out.push(if bytes[i + 1] == b'\n' { b'\n' } else { b' ' });
            i += 2;
        } else if bytes[i] == b'"' {
            out.push(b' ');
            return i + 1;
        } else {
            out.push(if bytes[i] == b'\n' { b'\n' } else { b' ' });
            i += 1;
        }
    }
    i
}

fn strip_cfg_test_modules(masked: &str) -> String {
    let mut out = masked.as_bytes().to_vec();
    let mut pos = 0;
    while let Some(rel) = masked[pos..].find("#[cfg(test)]") {
        let start = pos + rel;
        let rest = &masked[start..];
        let Some(mod_off) = rest.find("mod ") else {
            pos = start + 12;
            continue;
        };
        let between = &rest[12..mod_off];
        if !between.chars().all(|c| c.is_whitespace() || c == '#' || c == '[' || c == ']' || c.is_alphanumeric() || "()_,:=".contains(c)) {
            pos = start + 12;
            continue;
        }
        let after_mod = &rest[mod_off..];
        let Some(brace_or_semi) = after_mod.find(['{', ';']) else {
            break;
        };
        if after_mod.as_bytes()[brace_or_semi] == b';' {
            pos = start + mod_off + brace_or_semi + 1;
            continue;
        }
        let open = start + mod_off + brace_or_semi;
        let Some(close) = closing_brace(masked, open) else {
            break;
        };
        for byte in &mut out[start..=close] {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
        pos = close + 1;
    }
    String::from_utf8(out).unwrap()
}

fn closing_brace(s: &str, open: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (offset, b) in s.as_bytes()[open..].iter().enumerate() {
        match b {
            b'{' => depth += 1,
            b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}
