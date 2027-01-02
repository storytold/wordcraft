//! Optional craft-fonts build input (https://github.com/storytold/craft-fonts, recipe from its
//! `docs/integration.md`). With `CRAFT_FONTS_DIR=<checkout>` the fonts in its
//! `fonts/manifest.txt` are embedded as `CRAFT_FONTS`; unset, `CRAFT_FONTS` is empty. Web
//! (wasm32) builds embed only the Georgian interface face (about 230 KB), to stay within the web
//! size budget; the Japanese one is 4.7 MB. With `CRAFT_FONTS_REQUIRED` (releases), a native
//! build also fails when the checkout has no font for a CJK interface language (Japanese,
//! Simplified Chinese), as an outdated pin once did (#241), or lacks a face of the Office
//! substitutes in `fonts/latin-manifest.txt`. It only reads the local checkout: no
//! network.
use std::fmt::Write as _;
use std::path::PathBuf;

fn main() {
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_DIR");
    println!("cargo::rerun-if-env-changed=CRAFT_FONTS_REQUIRED");
    // Set for a native build that read craft-fonts' Latin manifest: its tests then check every
    // Office substitute, rather than inferring the manifest from one embedded family.
    println!("cargo::rustc-check-cfg=cfg(craft_latin_manifest)");
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    let required = std::env::var_os("CRAFT_FONTS_REQUIRED").is_some();
    let mut src = String::from("pub static CRAFT_FONTS: &[CraftFont] = &[\n");
    if let Some(dir) = std::env::var_os("CRAFT_FONTS_DIR").map(PathBuf::from) {
        match craft_fonts(&dir) {
            Ok((entries, covered)) => {
                src.push_str(&entries);
                // The metric-compatible Office substitutes, from the opt-in Latin manifest.
                match office_substitutes(&dir) {
                    Ok((latin, missing)) => {
                        if !wasm {
                            println!("cargo::rustc-cfg=craft_latin_manifest");
                        }
                        if required && !missing.is_empty() {
                            let (dir, missing) = (dir.display(), missing.join(", "));
                            println!("cargo::error=CRAFT_FONTS_DIR={dir}: no {missing} in fonts/latin-manifest.txt (craft-fonts too old?)");
                        }
                        src.push_str(&latin);
                    }
                    Err(e) if required => println!("cargo::error=CRAFT_FONTS_DIR={}: {e}", dir.display()),
                    Err(e) => println!("cargo::warning=building without the Office substitute fonts: {e}"),
                }
                // Each CJK interface language needs its own face: without the Chinese one, Chinese
                // menus fall back to the Japanese face and show boxes for simplified hanzi (#241).
                if required && !wasm {
                    for s in REQUIRED_SCRIPTS.iter().filter(|s| !covered.iter().any(|c| c == *s)) {
                        println!("cargo::error=CRAFT_FONTS_DIR={}: no {s} font in fonts/manifest.txt (craft-fonts too old?)", dir.display());
                    }
                }
            }
            Err(e) if required => {
                println!("cargo::error=CRAFT_FONTS_DIR={}: {e}", dir.display());
            }
            Err(e) => println!("cargo::warning=building without craft-fonts: CRAFT_FONTS_DIR={}: {e}", dir.display()),
        }
    }
    src.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default()).join("craft_fonts.rs");
    if let Err(e) = std::fs::write(&out, src) {
        println!("cargo::error=writing {}: {e}", out.display());
    }
}

/// Scripts a release build (`CRAFT_FONTS_REQUIRED`, native) must embed a font for: the CJK
/// interface languages' (Japanese, Simplified Chinese).
const REQUIRED_SCRIPTS: &[&str] = &["Jpan", "Hans"];

/// Families of craft-fonts' opt-in Latin manifest (`fonts/latin-manifest.txt`) a native build
/// embeds: the metric-compatible substitutes for Calibri, Cambria, Arial, Times New Roman and
/// Courier New (about 7 MB). `crate::word` already prefers them, but without them a Calibri
/// document fell back to a wider system font (Helvetica Neue on a Mac) and every line broke
/// earlier than in Word. The web build leaves them out, for its size budget.
const OFFICE_SUBSTITUTES: &[&str] = &["Carlito", "Caladea", "Liberation Sans", "Liberation Serif", "Liberation Mono"];

/// One `CraftFont { .. }` initialiser per manifest line, and the scripts the embedded fonts cover.
fn craft_fonts(dir: &std::path::Path) -> Result<(String, Vec<String>), String> {
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    // Arabic interface faces are small, so the web build keeps them too.
    manifest_fonts(dir, "fonts/manifest.txt", |_, scripts| !wasm || scripts.split(',').any(|s| matches!(s.trim(), "Arab" | "Geor")))
}

/// Regular, bold, italic and bold italic: each Office substitute has all four.
const SUBSTITUTE_STYLES: &[&str] = &["Regular", "Bold", "Italic", "Bold Italic"];

/// The Office substitutes of the Latin manifest, and the faces of them it lacks (none of either on
/// the web).
fn office_substitutes(dir: &std::path::Path) -> Result<(String, Vec<String>), String> {
    let wasm = std::env::var("CARGO_CFG_TARGET_ARCH").is_ok_and(|a| a == "wasm32");
    if wasm {
        return Ok(Default::default());
    }
    let (out, _) = manifest_fonts(dir, "fonts/latin-manifest.txt", |family, _| OFFICE_SUBSTITUTES.contains(&family))?;
    let faces = OFFICE_SUBSTITUTES.iter().flat_map(|f| SUBSTITUTE_STYLES.iter().map(move |s| (f, s)));
    let missing = faces.filter(|(f, s)| !out.contains(&format!("family: {f:?}, style: {s:?},"))).map(|(f, s)| format!("{f} {s}")).collect();
    Ok((out, missing))
}

/// One `CraftFont { .. }` initialiser per line of the manifest at `rel` that `keep(family,
/// scripts)` accepts, and the scripts those fonts cover.
fn manifest_fonts(dir: &std::path::Path, rel: &str, keep: impl Fn(&str, &str) -> bool) -> Result<(String, Vec<String>), String> {
    let manifest = dir.join(rel);
    println!("cargo::rerun-if-changed={}", manifest.display());
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("{}: {e}", manifest.display()))?;
    let mut out = String::new();
    let mut covered = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split(" | ").map(str::trim).collect();
        let [family, style, file, scripts, ..] = f.as_slice() else {
            return Err(format!("malformed manifest line: {line}"));
        };
        if !keep(family, scripts) {
            continue;
        }
        let path = dir.join(file).canonicalize().map_err(|e| format!("{file}: {e}"))?;
        println!("cargo::rerun-if-changed={}", path.display());
        covered.extend(scripts.split(',').map(|s| s.trim().to_string()));
        let scripts: Vec<String> = scripts.split(',').map(|s| format!("{:?}", s.trim())).collect();
        let _ = writeln!(
            out,
            "    CraftFont {{ family: {family:?}, style: {style:?}, scripts: &[{}], bytes: include_bytes!({:?}) }},",
            scripts.join(", "),
            path.display().to_string(),
        );
    }
    Ok((out, covered))
}
