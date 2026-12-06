//! The generated register, its rejection paths, and the sealed-authority visibility boundary run
//! with the ordinary validator tests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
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
        "XmlPartRef(",
        "part_bytes(",
        "part_decoded(",
        "complete_records_sorted(",
        "raw_directory_view(",
    ];

    // Struct-literal construction of authority-sealed types is forbidden everywhere outside
    // `src/package/authority.rs` (distinguished from `-> Type {` function signatures).
    let forbidden_struct_literals = [
        "Withheld",
        "OpcScope",
        "EntryScope",
        "TransitionalScope",
        "OwnerScope",
        "PartRef",
        "XmlPartRef",
        "SelectedSupportingPart",
        "MediaMismatch",
        "RawZip",
        "SealedPackage",
    ];

    // Reviewed token-precise exception table for test/oracle files outside `package::authority`.
    // Every entry names the EXACT ZIP reader/writer identifiers and raw-header signature tokens
    // permitted in that file:
    //   - any detected token absent from a file's permitted set FAILS the test;
    //   - any permitted token no longer present in the file FAILS as stale (substring imports such
    //     as `raw_zip::` never satisfy `zip::` or writer identifiers).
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
        let comments_stripped = strip_comments_only(&raw);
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
            let prod_comments = strip_cfg_test_modules_using(&comments_stripped, &masked);
            for needle in forbidden_authority_tokens {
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
            let prod_zip_tokens = collect_zip_and_raw_tokens(&prod, &prod_comments);
            assert!(
                prod_zip_tokens.is_empty(),
                "authority boundary violation in {rel} (production): forbidden ZIP/raw-header tokens {prod_zip_tokens:?} found outside package::authority"
            );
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

        //    - ZIP reader/writer identifiers and raw-header signatures require an exact token-precise
        //      entry in `reviewed_exceptions`.
        let actual_tokens = collect_zip_and_raw_tokens(&masked, &comments_stripped);
        let permitted_tokens: BTreeSet<&str> = reviewed_exceptions.get(rel.as_str()).map(|list| list.iter().copied().collect()).unwrap_or_default();
        if reviewed_exceptions.contains_key(rel.as_str()) {
            visited_exception_files.insert(rel.clone());
        }
        let unpermitted: Vec<&str> = actual_tokens.difference(&permitted_tokens).copied().collect();
        assert!(
            unpermitted.is_empty(),
            "authority boundary violation in {rel}: unpermitted ZIP/raw-header tokens {unpermitted:?} outside reviewed exception list"
        );
        let stale: Vec<&str> = permitted_tokens.difference(&actual_tokens).copied().collect();
        assert!(stale.is_empty(), "stale exception tokens in reviewed_exceptions for {rel}: {stale:?} are no longer present in the file");
    }

    assert!(saw_authority, "expected src/package/authority.rs to exist");
    for exc in reviewed_exceptions.keys() {
        assert!(visited_exception_files.contains(*exc), "stale file entry in reviewed_exceptions: {exc}");
    }
}

#[test]
fn token_precise_boundary_scanner_rejects_raw_zip_import_as_zip_crate_match() {
    // Astra's mutation probe: removing real ZIP/writer identifiers while leaving `use raw_zip::Record;`
    // must NOT satisfy `zip::` or writer tokens.
    let mutated = r#"
        #[path = "../common/raw_zip.rs"]
        mod raw_zip;
        use raw_zip::Record;
        fn helper(_r: &[Record]) {}
    "#;
    let tokens = collect_zip_and_raw_tokens(&strip_comments_and_strings(mutated), &strip_comments_only(mutated));
    assert!(tokens.is_empty(), "raw_zip:: import must never satisfy zip:: or writer tokens, got {tokens:?}");
}

fn collect_zip_and_raw_tokens(code_masked: &str, comments_stripped: &str) -> BTreeSet<&'static str> {
    let mut found = BTreeSet::new();

    // Standalone `zip::` crate path root (identifier-boundary checked so `raw_zip::` never matches).
    if contains_standalone_path_root(code_masked, "zip") {
        found.insert("zip::");
    }

    // Exact whole-identifier matches for `zip` crate reader and writer types.
    for ident in ["ZipArchive", "ZipFile", "ZipWriter", "SimpleFileOptions", "FileOptions", "ExtendedFileOptions", "CompressionMethod"] {
        if contains_ident(code_masked, ident) {
            found.insert(ident);
        }
    }

    // Raw ZIP signatures as hex u32 literals (e.g. `0x0403_4b50u32`).
    let code_norm = normalize_hex_tokens(code_masked);
    for (needle, label) in [
        ("0x04034b50", "raw-lfh-hex"),
        ("0x02014b50", "raw-cdfh-hex"),
        ("0x06054b50", "raw-eocd-hex"),
        ("0x06064b50", "raw-zip64-eocd-hex"),
        ("0x07064b50", "raw-zip64-loc-hex"),
    ] {
        if code_norm.contains(needle) {
            found.insert(label);
        }
    }

    // Raw ZIP signatures as 4-byte array literals (e.g. `[0x50, 0x4B, 0x03, 0x04]`).
    let code_compact: String = code_masked.bytes().filter(|b| !b.is_ascii_whitespace()).map(|b| (b as char).to_ascii_lowercase()).collect();
    for (needle, label) in [
        ("[0x50,0x4b,0x03,0x04]", "raw-lfh-bytes"),
        ("[0x50,0x4b,0x01,0x02]", "raw-cdfh-bytes"),
        ("[0x50,0x4b,0x05,0x06]", "raw-eocd-bytes"),
        ("[0x50,0x4b,0x06,0x06]", "raw-zip64-eocd-bytes"),
        ("[0x50,0x4b,0x07,0x06]", "raw-zip64-loc-bytes"),
    ] {
        if code_compact.contains(needle) {
            found.insert(label);
        }
    }

    // Raw ZIP signatures as byte-string literals (e.g. `b"PK\x03\x04"`), scanned on comment-stripped
    // source so string masking does not hide raw-header patching. Constructed with `concat!` so this
    // test file does not match itself.
    let comments_lower = comments_stripped.to_ascii_lowercase();
    for (needle, label) in [
        (concat!("b\"pk", "\\x03\\x04\""), "raw-lfh-bstr"),
        (concat!("b\"pk", "\\x01\\x02\""), "raw-cdfh-bstr"),
        (concat!("b\"pk", "\\x05\\x06\""), "raw-eocd-bstr"),
        (concat!("b\"pk", "\\x06\\x06\""), "raw-zip64-eocd-bstr"),
        (concat!("b\"pk", "\\x07\\x06\""), "raw-zip64-loc-bstr"),
    ] {
        if comments_lower.contains(needle) {
            found.insert(label);
        }
    }

    found
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn contains_ident(src: &str, ident: &str) -> bool {
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = src[pos..].find(ident) {
        let start = pos + rel;
        let end = start + ident.len();
        pos = end;
        let prev_ident = start > 0 && is_ident_byte(bytes[start - 1]);
        let next_ident = end < bytes.len() && is_ident_byte(bytes[end]);
        if !prev_ident && !next_ident {
            return true;
        }
    }
    false
}

fn contains_standalone_path_root(src: &str, root: &str) -> bool {
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = src[pos..].find(root) {
        let start = pos + rel;
        let end = start + root.len();
        pos = end;
        let prev_ident = start > 0 && is_ident_byte(bytes[start - 1]);
        if prev_ident {
            continue;
        }
        if src[end..].trim_start().starts_with("::") {
            return true;
        }
    }
    false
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

fn strip_comments_only(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'/') {
            i = skip_line_comment(bytes, i, &mut out);
        } else if bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i = skip_block_comment(bytes, i, &mut out);
        } else if let Some(next) = copy_raw_string(bytes, i, &mut out) {
            i = next;
        } else if bytes[i] == b'"' {
            i = copy_quoted_string(bytes, i, &mut out);
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

fn copy_raw_string(bytes: &[u8], i: usize, out: &mut Vec<u8>) -> Option<usize> {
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
    out.extend_from_slice(&bytes[i..j]);
    while j < bytes.len() {
        if bytes[j] == b'"' && (0..hashes).all(|k| bytes.get(j + 1 + k) == Some(&b'#')) {
            out.extend_from_slice(&bytes[j..=j + hashes]);
            return Some(j + 1 + hashes);
        }
        out.push(bytes[j]);
        j += 1;
    }
    Some(j)
}

fn copy_quoted_string(bytes: &[u8], mut i: usize, out: &mut Vec<u8>) -> usize {
    out.push(bytes[i]);
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            out.push(bytes[i]);
            out.push(bytes[i + 1]);
            i += 2;
        } else if bytes[i] == b'"' {
            out.push(bytes[i]);
            return i + 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    i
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
    strip_cfg_test_modules_using(masked, masked)
}

fn strip_cfg_test_modules_using(target: &str, masked: &str) -> String {
    debug_assert_eq!(target.len(), masked.len());
    let mut out = target.as_bytes().to_vec();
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
