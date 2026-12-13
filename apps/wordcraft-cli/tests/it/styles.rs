use std::process::Command;

use serde_json::Value;
use wordcraft_doc::Document;

#[test]
fn cli_can_change_a_styles_paragraph_and_character_properties_together() {
    let dir = std::env::temp_dir().join(format!("wc-cli-style-props-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("book.md"), "Opening.\n\n# First chapter\n\nFirst body.\n\n# Second chapter\n\nSecond body.\n").unwrap();
    let cli = |args: &[&str]| {
        let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).current_dir(&dir).args(args).output().unwrap();
        assert!(run.status.success(), "{args:?}: {}", String::from_utf8_lossy(&run.stderr));
        run.stdout
    };

    cli(&["convert", "book.md", "book.docx"]);
    cli(&["convert", "book.docx", "before.json"]);
    cli(&[
        "run",
        "--file",
        "book.docx",
        "--cmd",
        r#"styles.modify={"style":"Heading1","para":{"spaceBefore":123,"pageBreakBefore":true},"chr":{"size":33,"bold":false}}"#,
        "--save",
        "out.docx",
    ]);
    cli(&["convert", "out.docx", "after.json"]);

    let read = |name| serde_json::from_slice::<Document>(&std::fs::read(dir.join(name)).unwrap()).unwrap();
    let before_doc = read("before.json");
    let after_doc = read("after.json");
    let before = before_doc.styles.get("Heading1").unwrap();
    let after = after_doc.styles.get("Heading1").unwrap();
    let mut expected = before.para.clone();
    expected.space_before = Some(123.0);
    expected.page_break_before = Some(true);
    assert_eq!(after.para, expected);
    assert_eq!(after.chr.size, Some(33.0));
    assert_eq!(after.chr.bold, Some(false));
    assert_eq!(after.chr.font, before.chr.font);
    assert_eq!(after.chr.color, before.chr.color);
    assert_eq!(after.chr.italic, before.chr.italic);

    let pages = |file| {
        let report: Value = serde_json::from_slice(&cli(&["inspect", file])).unwrap();
        report["pages"].as_u64().unwrap()
    };
    assert_eq!(pages("book.docx"), 1);
    assert_eq!(pages("out.docx"), 3);
    std::fs::remove_dir_all(dir).unwrap();
}
