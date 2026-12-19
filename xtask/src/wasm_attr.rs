//! Attribute a linker's unstripped WebAssembly code section by its function name subsection.
//! Generic instantiations and LTO can move code between crates, so this is a symbol-based estimate.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs::File;
use std::io::Read as _;
use std::path::Path;
use wasmparser::{Encoding, KnownCustom, Name, Parser, Payload, TypeRef};

const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_FUNCTIONS: u32 = 1_000_000;
const MAX_SYMBOL_BYTES: usize = 16 * 1024;
const UNATTRIBUTED: &str = "<unattributed>";
const USAGE: &str = "usage: cargo xtask wasm-attr <unstripped-module.wasm>";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Totals {
    bytes: u64,
    functions: u32,
}

impl Totals {
    fn add(&mut self, bytes: u64) {
        self.bytes += bytes;
        self.functions += 1;
    }
}

#[derive(Debug)]
struct Report {
    file_bytes: u64,
    code_bytes: u64,
    total: Totals,
    named: Totals,
    imported_functions: u32,
    rows: Vec<(String, Totals)>,
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(format!("{}: expected a regular WASM file of at most {MAX_FILE_BYTES} bytes", path.display()));
    }
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("{}: WASM file exceeds {MAX_FILE_BYTES} bytes", path.display()));
    }
    Ok(bytes)
}

/// A Rust name's leading crate namespace, or the leading namespace of a named receiver in a
/// qualified impl (`<crate::Type as other::Trait>::method`). Names without a usable leading
/// namespace stay unattributed; a generic argument's namespace is never used as a fallback.
fn crate_name(symbol: &str) -> Option<String> {
    if symbol.len() > MAX_SYMBOL_BYTES {
        return None;
    }
    let mut demangled = String::new();
    let symbol = match rustc_demangle::try_demangle(symbol) {
        Ok(name) => {
            write!(&mut demangled, "{name:#}").ok()?;
            demangled.as_str()
        }
        Err(_) => symbol,
    };
    let prefix = symbol.strip_prefix('<').unwrap_or(symbol).split_once("::")?.0;
    let mut chars = prefix.chars();
    if prefix.len() > 128
        || !chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return None;
    }
    Some(prefix.to_string())
}

fn analyze(bytes: &[u8]) -> Result<Report, String> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("WASM file exceeds {MAX_FILE_BYTES} bytes"));
    }
    let mut imports = 0u32;
    let mut code = None;
    let mut bodies = Vec::new();
    let mut names = BTreeMap::new();
    let malformed = |error: wasmparser::BinaryReaderError| format!("invalid WASM: {error}");
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(malformed)? {
            Payload::Version { encoding, .. } if encoding != Encoding::Module => return Err("expected a core WebAssembly module".into()),
            Payload::ImportSection(section) => {
                for item in section.into_imports() {
                    if matches!(item.map_err(malformed)?.ty, TypeRef::Func(_) | TypeRef::FuncExact(_)) {
                        imports = imports.checked_add(1).filter(|n| *n <= MAX_FUNCTIONS).ok_or("too many WASM function imports")?;
                    }
                }
            }
            Payload::CodeSectionStart { count, unchecked_range, .. } => {
                if imports.checked_add(count).is_none_or(|n| n > MAX_FUNCTIONS) {
                    return Err("too many WASM functions".into());
                }
                code = Some(unchecked_range.end - unchecked_range.start);
            }
            Payload::CodeSectionEntry(body) => bodies.push(body.as_bytes().len() as u64),
            Payload::CustomSection(section) => {
                if let KnownCustom::Name(subsections) = section.as_known() {
                    for subsection in subsections {
                        if let Name::Function(map) = subsection.map_err(malformed)? {
                            for item in map {
                                let item = item.map_err(malformed)?;
                                if names.len() >= MAX_FUNCTIONS as usize || names.insert(item.index, item.name).is_some() {
                                    return Err("too many or duplicate WASM function names".into());
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    let code_bytes = code.ok_or("WASM module has no code section")?;
    let functions =
        imports.checked_add(u32::try_from(bodies.len()).map_err(|_| "too many WASM function bodies")?).ok_or("too many WASM functions")?;
    if names.last_key_value().is_some_and(|(index, _)| *index >= functions) {
        return Err("WASM name section refers to a nonexistent function".into());
    }
    let mut total = Totals::default();
    let mut named = Totals::default();
    let mut by_crate: BTreeMap<String, Totals> = BTreeMap::new();
    for (index, size) in (imports..).zip(bodies) {
        total.add(size);
        let name = names.get(&index).filter(|name| !name.is_empty());
        if name.is_some() {
            named.add(size);
        }
        let owner = name.and_then(|symbol| crate_name(symbol)).unwrap_or_else(|| UNATTRIBUTED.into());
        by_crate.entry(owner).or_default().add(size);
    }
    if total.bytes > code_bytes {
        return Err("WASM function bodies exceed the code section".into());
    }
    if named.functions == 0 {
        return Err(
            "no defined function names in the WASM name section; analyze the unstripped linker output (CARGO_PROFILE_RELEASE_STRIP=none)".into()
        );
    }
    let mut rows: Vec<_> = by_crate.into_iter().collect();
    rows.sort_by(|(a, x), (b, y)| y.bytes.cmp(&x.bytes).then_with(|| a.cmp(b)));
    Ok(Report { file_bytes: bytes.len() as u64, code_bytes, total, named, imported_functions: imports, rows })
}

impl Report {
    fn print(&self) {
        println!("Module bytes:           {}", self.file_bytes);
        println!("Code section payload:   {}", self.code_bytes);
        println!("Function body bytes:    {} ({} defined functions)", self.total.bytes, self.total.functions);
        println!("Code section overhead:  {} (function count and body lengths)", self.code_bytes - self.total.bytes);
        println!("Named body bytes:       {} ({} named defined functions)", self.named.bytes, self.named.functions);
        println!("Imported functions:     {} (no code bodies)\n", self.imported_functions);
        println!("{:>12} {:>9} {:>11}  Rust symbol namespace", "Body bytes", "% of body", "Functions");
        for (name, totals) in &self.rows {
            let percent = 100.0 * totals.bytes as f64 / self.total.bytes.max(1) as f64;
            println!("{:>12} {:>8.2}% {:>11}  {name}", totals.bytes, percent, totals.functions);
        }
        println!("\nAttribution is an estimate based on function names. Inlining and generic instantiation affect the totals.");
    }
}

pub(super) fn run(args: &[&str]) -> Result<(), String> {
    match args {
        ["--help" | "-h"] => {
            println!("{USAGE}");
            Ok(())
        }
        [path] => {
            let bytes = read(Path::new(path))?;
            analyze(&bytes)?.print();
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture sections and strings all fit in a one-byte unsigned LEB128 length.
    fn part(id: u8, payload: &[u8], out: &mut Vec<u8>) {
        assert!(payload.len() < 128);
        out.extend([id, payload.len() as u8]);
        out.extend(payload);
    }

    fn name(index: u8, value: &str, out: &mut Vec<u8>) {
        assert!(index < 128 && value.len() < 128);
        out.extend([index, value.len() as u8]);
        out.extend(value.as_bytes());
    }

    fn fixture(names_before_code: bool, names: bool) -> Vec<u8> {
        let mut module = b"\0asm\x01\0\0\0".to_vec();
        part(1, &[1, 0x60, 0, 0], &mut module); // () -> ()
        // One imported function and one imported immutable i32 global. Only the function
        // shifts the index of the first locally defined function to 1.
        part(2, &[2, 1, b'e', 1, b'f', 0, 0, 1, b'e', 1, b'g', 3, 0x7f, 0], &mut module);
        part(3, &[4, 0, 0, 0, 0], &mut module);
        let mut function_names = vec![4];
        name(0, "host::imported", &mut function_names);
        name(1, "_ZN3foo3run17h0123456789abcdefE", &mut function_names);
        name(2, "bar::draw", &mut function_names);
        name(3, "memcpy", &mut function_names);
        // Function 4 has no name. Function 3 has a non-Rust name.
        let mut custom = b"\x04name".to_vec();
        part(1, &function_names, &mut custom);
        if names && names_before_code {
            part(0, &custom, &mut module);
        }
        // Each body begins with the number of local declarations (0), then zero or more
        // nop instructions (0x01), then end (0x0b). The individual body lengths are 2, 3, 4, 5.
        part(10, &[4, 2, 0, 0x0b, 3, 0, 1, 0x0b, 4, 0, 1, 1, 0x0b, 5, 0, 1, 1, 1, 0x0b], &mut module);
        if names && !names_before_code {
            part(0, &custom, &mut module);
        }
        module
    }

    #[test]
    fn attributes_code_using_function_indices_and_accounts_for_every_byte() {
        for before in [true, false] {
            let module = fixture(before, true);
            let report = analyze(&module).unwrap();
            assert_eq!(report.file_bytes, module.len() as u64);
            assert_eq!(report.imported_functions, 1);
            assert_eq!(report.code_bytes, 19);
            assert_eq!(report.total, Totals { bytes: 14, functions: 4 });
            assert_eq!(report.named, Totals { bytes: 9, functions: 3 });
            assert_eq!(
                report.rows,
                vec![
                    (UNATTRIBUTED.into(), Totals { bytes: 9, functions: 2 }),
                    ("bar".into(), Totals { bytes: 3, functions: 1 }),
                    ("foo".into(), Totals { bytes: 2, functions: 1 }),
                ]
            );
        }
    }

    #[test]
    fn rejects_stripped_truncated_and_malformed_modules() {
        let stripped = fixture(false, false);
        assert!(analyze(&stripped).unwrap_err().contains("unstripped"));
        let mut truncated = fixture(true, true);
        truncated.pop();
        assert!(analyze(&truncated).is_err());
        assert!(analyze(b"not a WASM module").is_err());

        let mut duplicate = fixture(false, true);
        let mut custom = b"\x04name".to_vec();
        let mut names = vec![1];
        name(1, "other::duplicate", &mut names);
        part(1, &names, &mut custom);
        part(0, &custom, &mut duplicate);
        assert!(analyze(&duplicate).unwrap_err().contains("duplicate"));
    }

    #[test]
    fn crate_attribution_uses_the_leading_namespace() {
        for (symbol, expected) in [
            ("_ZN3foo3run17h0123456789abcdefE", Some("foo")),
            ("_RNvC3foo3run", Some("foo")), // Rust v0 symbol
            ("wordcraft_layout::line::break_lines", Some("wordcraft_layout")),
            ("<wordcraft_engine::Session as core::fmt::Debug>::fmt", Some("wordcraft_engine")),
            ("core::ptr::drop_in_place<wordcraft_doc::Document>", Some("core")),
            ("<&wordcraft_engine::Session as core::fmt::Debug>::fmt", None),
            ("__heap_base", None),
            ("func[123]", None),
            ("", None),
        ] {
            assert_eq!(crate_name(symbol).as_deref(), expected, "{symbol}");
        }
        assert!(crate_name(&"a".repeat(MAX_SYMBOL_BYTES + 1)).is_none());
    }
}
