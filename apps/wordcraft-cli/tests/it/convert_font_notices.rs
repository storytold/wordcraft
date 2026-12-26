//! Conversion notes are scoped to rendered output and to the core fonts it uses.

use std::path::Path;
use std::process::Command;
use wordcraft_doc::{Document, Paragraph, para_block};

const NOTE: &str = "lines and pages may not match Word's";

fn convert(input: &Path, output: &Path, flags: &[&str]) -> String {
    // The expected substitution is chosen in this process, which reads no profile fonts.
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .env("WORDCRAFT_NO_PREFS", "1")
        .arg("convert")
        .arg(input)
        .arg(output)
        .args(flags)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(run.status.success(), "{output:?}: {stderr}");
    assert!(output.is_file(), "{output:?}");
    assert_eq!(String::from_utf8_lossy(&run.stdout).trim_end(), format!("wrote {}", output.display()));
    stderr.into_owned()
}

#[test]
fn conversion_font_notes_follow_the_output_format_and_pages() {
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("wc-cli-convert-font-notices-{}-{unique}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let input = dir.join("input.json");
    let mut doc = Document::new();

    // Pick a real non-metric core substitution available on this runner, when there is one.
    // WordCraft's own bundled Source Sans 3 is the font on the first page.
    let (font, expected) = ["Cambria", "Calibri", "Arial", "Times New Roman", "Courier New"]
        .into_iter()
        .find_map(|font| {
            let primary = wordcraft_engine::cmd::font::shown_as(&doc, font)?;
            wordcraft_engine::cmd::font::warns(font, &primary).then_some((font, Some(format!("note: {font} is drawn in {primary},"))))
        })
        .unwrap_or(("Arial", None));
    let paragraph =
        |text: &str, family: &str| Paragraph::with_text(text, wordcraft_doc::CharProps { font: Some(family.into()), ..Default::default() });
    let mut later_page = paragraph("This uses an Office family", font);
    later_page.props.page_break_before = Some(true);
    doc.body = vec![para_block(paragraph("Bundled font only", "Source Sans 3")), para_block(later_page)];
    std::fs::write(&input, serde_json::to_vec(&doc).unwrap()).unwrap();

    for (target, flags) in [
        ("out.docx", &[][..]),
        ("out.odt", &[][..]),
        ("out.rtf", &[][..]),
        ("out.txt", &[][..]),
        ("out.xml", &["--format", "wordml2003"][..]),
        ("flat.xml", &["--format", "flatopc"][..]),
        ("first.PNG", &[][..]),
    ] {
        let stderr = convert(&input, &dir.join(target), flags);
        assert!(!stderr.contains(NOTE), "{target}: {stderr}");
    }
    let xml = std::fs::read_to_string(dir.join("out.xml")).unwrap();
    assert!(xml.contains("http://schemas.microsoft.com/office/word/2003/wordml"));
    let flat = std::fs::read_to_string(dir.join("flat.xml")).unwrap();
    assert!(flat.contains("http://schemas.microsoft.com/office/2006/xmlPackage"));
    assert!(std::fs::read(dir.join("first.PNG")).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));

    let whole = dir.join("whole.PDF");
    let stderr = convert(&input, &whole, &["--update-fields"]);
    assert!(std::fs::read(&whole).unwrap().starts_with(b"%PDF-"));
    let notes: Vec<_> = stderr.lines().filter(|line| line.contains(NOTE)).collect();
    let strict_pdf = dir.join(".pdf");
    let strict_stderr = convert(&input, &strict_pdf, &["--update-fields", "--strict"]);
    assert!(std::fs::read(&strict_pdf).unwrap().starts_with(b"%PDF-"));
    assert_eq!(strict_stderr.lines().filter(|line| line.contains(NOTE)).collect::<Vec<_>>(), notes);
    if let Some(prefix) = expected {
        assert_eq!(notes.len(), 1, "{stderr}");
        assert!(notes[0].starts_with(&prefix), "{stderr}");

        // A one-page image does report a non-metric core font when that page uses it.
        doc.body = vec![para_block(paragraph("This uses an Office family", font))];
        std::fs::write(&input, serde_json::to_vec(&doc).unwrap()).unwrap();
        let stderr = convert(&input, &dir.join("used.png"), &[]);
        assert_eq!(stderr.lines().filter(|line| line.starts_with(&prefix)).count(), 1, "{stderr}");

        // The two pages can share a single shaped paragraph. Its later font must still
        // stay out of a first-page image's notices, but appear in the complete PDF.
        let mut split = paragraph(&"Bundled line\n".repeat(16), "Source Sans 3");
        split
            .insert_text(split.len(), "Office family only on page two", &wordcraft_doc::CharProps { font: Some(font.into()), ..Default::default() })
            .unwrap();
        split.props.line_spacing = Some(wordcraft_doc::props::LineSpacing::Exactly(17.0));
        let section = doc.last_section.clone();
        doc.last_section.page_h = 240.0;
        doc.last_section.margin_top = 24.0;
        doc.last_section.margin_bottom = 24.0;
        doc.body = vec![para_block(split)];
        std::fs::write(&input, serde_json::to_vec(&doc).unwrap()).unwrap();
        let stderr = convert(&input, &dir.join("split.png"), &[]);
        assert!(!stderr.contains(NOTE), "{stderr}");
        let stderr = convert(&input, &dir.join("split.pdf"), &[]);
        assert_eq!(stderr.lines().filter(|line| line.starts_with(&prefix)).count(), 1, "{stderr}");
        doc.last_section = section;
    } else {
        assert!(notes.is_empty(), "{stderr}");
    }

    doc.body = vec![para_block(paragraph("Bundled font only", "Source Sans 3"))];
    std::fs::write(&input, serde_json::to_vec(&doc).unwrap()).unwrap();
    let stderr = convert(&input, &dir.join("unused.pdf"), &["--strict"]);
    assert!(!stderr.contains(NOTE), "{stderr}");

    let invalid = dir.join("invalid.pdf");
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .env("WORDCRAFT_NO_PREFS", "1")
        .arg("convert")
        .arg(&input)
        .arg(&invalid)
        .args(["--format", "wordml2003"])
        .output()
        .unwrap();
    assert!(!run.status.success());
    assert!(!invalid.exists());
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(stderr.contains("only for an .xml file") && !stderr.contains(NOTE), "{stderr}");
    assert!(run.stdout.is_empty());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cli_uses_profile_fonts_without_changing_the_store() {
    // Give the bundled test face a unique family, so no installed substitute can satisfy the test.
    let mut font = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/SourceSans3-Regular.ttf")).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>();
    let family = "Cli Face Test";
    let name = "Source Sans 3";
    for (from, to) in [(utf16(name), utf16(family)), (name.as_bytes().to_vec(), family.as_bytes().to_vec())] {
        while let Some(at) = font.windows(from.len()).position(|w| w == from) {
            font[at..at + from.len()].copy_from_slice(&to);
        }
    }
    let profile = tempfile::tempdir().unwrap();
    let dir = profile.path().join("fonts");
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("added.ttf");
    std::fs::write(&file, &font).unwrap();
    let input = profile.path().join("input.json");
    let mut doc = Document::new();
    doc.body = vec![para_block(Paragraph::with_text("Sample", wordcraft_doc::CharProps { font: Some(family.into()), ..Default::default() }))];
    std::fs::write(&input, serde_json::to_vec(&doc).unwrap()).unwrap();
    let missing = |prefs: bool, remove: bool| {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"));
        cli.env("WORDCRAFT_PROFILE_DIR", profile.path()).env_remove("WORDCRAFT_NO_PREFS");
        if !prefs {
            cli.env("WORDCRAFT_NO_PREFS", "1");
        }
        cli.args(["run", "--file"]).arg(&input).args(["--print", "--cmd", "font.missing"]);
        if remove {
            cli.args(["--cmd", r#"font.remove={"family":"Cli Face Test"}"#, "--cmd", "font.missing"]);
        }
        let report = cli.output().unwrap();
        assert!(report.status.success(), "{}", String::from_utf8_lossy(&report.stderr));
        String::from_utf8(report.stdout)
            .unwrap()
            .lines()
            .filter_map(|line| line.strip_prefix("font.missing: "))
            .map(|line| line.contains(family))
            .collect::<Vec<_>>()
    };
    assert_eq!(missing(false, false), [true]);
    assert_eq!(missing(true, false), [false]);
    assert_eq!(missing(true, true), [false, true]);
    assert_eq!(std::fs::read(file).unwrap(), font);
}
