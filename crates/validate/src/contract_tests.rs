//! The generated register, its rejection paths, and the sealed-authority visibility boundary run
//! with the ordinary validator tests.
#![allow(clippy::unwrap_used, clippy::expect_used)]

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
    let src_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    collect_rs_files(&src_root, &mut files);
    files.sort();

    let forbidden_outside_authority = [
        "zip::",
        "ZipArchive",
        "ZipFile",
        "ZipWriter",
        "CentralDirectory",
        "find_eocd",
        "reader_checked_directory",
        "0x0201_4B50",
        "0x0403_4B50",
        "0x0605_4B50",
        "SealedEntry",
        "Withheld(",
        "OpcScope(",
        "EntryScope(",
        "TransitionalScope(",
        "PartRef {",
        "RawZip {",
        "SealedPackage {",
    ];

    let mut saw_authority = false;
    for path in files {
        let rel = path.strip_prefix(&src_root).unwrap().to_string_lossy().replace('\\', "/");
        if rel.ends_with("_tests.rs") || rel == "contracts_generated.rs" {
            continue;
        }
        let raw = fs::read_to_string(&path).unwrap();
        let prod = strip_cfg_test_modules(&strip_comments_and_strings(&raw));

        if rel == "package/authority.rs" {
            saw_authority = true;
            assert_authority_internal_invariants(&prod);
            continue;
        }
        for needle in forbidden_outside_authority {
            assert!(!prod.contains(needle), "authority boundary violation in {rel}: forbidden token `{needle}` found outside package::authority");
        }
    }
    assert!(saw_authority, "expected src/package/authority.rs to exist");
}

fn assert_authority_internal_invariants(prod: &str) {
    // `Withheld` has a single private constructor choke point (`CheckCtx::issue_withheld`)
    // plus its tuple-struct declaration (`struct Withheld(())`).
    let withheld_tokens: Vec<_> = prod.match_indices("Withheld(").collect();
    assert_eq!(
        withheld_tokens.len(),
        2,
        "expected exactly 1 struct definition + 1 constructor site for Withheld in package/authority.rs, found {}",
        withheld_tokens.len()
    );
    assert!(
        !prod.contains("pub struct SealedEntry")
            && !prod.contains("pub(crate) struct SealedEntry")
            && !prod.contains("pub(super) struct SealedEntry"),
        "SealedEntry must remain private to package::authority"
    );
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
