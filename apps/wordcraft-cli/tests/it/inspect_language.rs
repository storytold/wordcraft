//! Original synthetic DOCX fixtures for effective language in the inspect command.

use std::{path::Path, process::Command};

use serde_json::{Value, json};

fn inspect(dir: &Path, name: &str, styles: &str, body: &str) -> Value {
    const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    const PKG_REL: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
    const TYPES: &str = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
      <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
      <Default Extension="xml" ContentType="application/xml"/>
      <Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>
      <Override PartName="/word/styles.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml"/>
    </Types>"#;
    let rels = format!(
        r#"<Relationships xmlns="{PKG_REL}"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let document_rels =
        format!(r#"<Relationships xmlns="{PKG_REL}"><Relationship Id="rId1" Type="{REL}/styles" Target="styles.xml"/></Relationships>"#);
    let document = format!(r#"<w:document xmlns:w="{W}"><w:body>{body}<w:sectPr/></w:body></w:document>"#);
    let styles = format!(r#"<w:styles xmlns:w="{W}">{styles}</w:styles>"#);
    let mut zip = craft_zip::Writer::new();
    for (part, contents) in [
        ("[Content_Types].xml", TYPES),
        ("_rels/.rels", &rels),
        ("word/_rels/document.xml.rels", &document_rels),
        ("word/document.xml", &document),
        ("word/styles.xml", &styles),
    ] {
        zip.add(part, contents.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    }
    let file = dir.join(name);
    std::fs::write(&file, zip.finish().unwrap()).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("inspect").arg(file).env("WORDCRAFT_NO_PREFS", "1").output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn inspect_resolves_run_language_without_changing_raw_props() {
    let dir = std::env::temp_dir().join(format!("wc-cli-inspect-lang-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let styles = r#"
      <w:docDefaults><w:rPrDefault><w:rPr><w:lang w:val="pt-BR"/></w:rPr></w:rPrDefault></w:docDefaults>
      <w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>
      <w:style w:type="paragraph" w:styleId="FrenchBase"><w:name w:val="FrenchBase"/>
        <w:basedOn w:val="Normal"/><w:rPr><w:lang w:val="fr-FR"/></w:rPr></w:style>
      <w:style w:type="paragraph" w:styleId="FrenchChild"><w:name w:val="FrenchChild"/><w:basedOn w:val="FrenchBase"/></w:style>
      <w:style w:type="character" w:styleId="GermanNote"><w:name w:val="GermanNote"/><w:rPr><w:lang w:val="de-DE"/></w:rPr></w:style>
    "#;
    let body = r#"
      <w:p><w:r><w:t>Defaults</w:t></w:r></w:p>
      <w:p><w:pPr><w:pStyle w:val="FrenchChild"/></w:pPr><w:r><w:t>Based on</w:t></w:r></w:p>
      <w:p><w:r><w:rPr><w:rStyle w:val="GermanNote"/></w:rPr><w:t>Character</w:t></w:r></w:p>
      <w:p><w:pPr><w:pStyle w:val="FrenchChild"/></w:pPr>
        <w:r><w:rPr><w:rStyle w:val="GermanNote"/><w:lang w:val="es-ES"/></w:rPr><w:t>Direct</w:t></w:r></w:p>
      <w:p><w:r><w:t>é</w:t></w:r>
        <w:r><w:rPr><w:rStyle w:val="GermanNote"/></w:rPr><w:t>W</w:t></w:r>
        <w:r><w:rPr><w:rStyle w:val="GermanNote"/><w:lang w:val="es-ES"/></w:rPr><w:t>X</w:t></w:r></w:p>
    "#;
    let bounded = r#"<w:r><w:t>a</w:t></w:r><w:r><w:rPr><w:rStyle w:val="GermanNote"/></w:rPr><w:t>b</w:t></w:r>"#.repeat(26);
    let out = inspect(&dir, "languages.docx", styles, &format!("{body}<w:p>{bounded}</w:p>"));
    assert_eq!(out["defaultLanguage"], "pt-BR");
    let blocks = out["blocks"].as_array().unwrap();
    for (block, (text, lang)) in blocks.iter().zip([("Defaults", "pt-BR"), ("Based on", "fr-FR"), ("Character", "de-DE"), ("Direct", "es-ES")]) {
        assert_eq!(block["text"], text);
        assert_eq!(block["languageRuns"], json!([{"start": 0, "end": text.len(), "lang": lang}]));
    }
    assert!(blocks[0].get("runs").is_none() && blocks[1].get("runs").is_none());
    assert_eq!(blocks[2]["runs"][0]["props"], json!({"style": "GermanNote"}));
    assert_eq!(blocks[3]["runs"][0]["props"], json!({"style": "GermanNote", "lang": "es-ES"}));
    assert_eq!(
        blocks[4]["languageRuns"],
        json!([{"start": 0, "end": 2, "lang": "pt-BR"}, {"start": 2, "end": 3, "lang": "de-DE"}, {"start": 3, "end": 4, "lang": "es-ES"}])
    );
    assert!(blocks[4].get("languageRunsTruncated").is_none());
    assert_eq!(blocks[5]["languageRuns"].as_array().unwrap().len(), 50);
    assert_eq!(blocks[5]["languageRunsTruncated"], true);

    let normal = r#"<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/></w:style>"#;
    let no_lang = inspect(&dir, "unset.docx", normal, "<w:p><w:r><w:t>No language</w:t></w:r></w:p>");
    assert_eq!(no_lang.get("defaultLanguage"), Some(&Value::Null));
    assert!(no_lang["blocks"][0].get("languageRuns").is_none());
    std::fs::remove_dir_all(dir).unwrap();
}
