//! Tests for saving an embedded object's file (#8823).

use wordcraft_doc::Pos;

use super::*;
use crate::Selection;

/// A document whose only paragraph holds one OLE object drawn as `preview.png`: `rel` is the
/// object's relationship (type, target, external) and `parts` the package parts besides the
/// document's own. Built here, as Word and LibreOffice write an embedded object (#8823).
fn ole_docx(rel: (&str, &str, bool), parts: &[(&str, &[u8])]) -> Vec<u8> {
    const REL: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
    let doc = r##"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships" xmlns:v="urn:schemas-microsoft-com:vml" xmlns:o="urn:schemas-microsoft-com:office:office"><w:body><w:p><w:r><w:object w:dxaOrig="1440" w:dyaOrig="720"><v:shape id="ole_rId2" style="width:72pt;height:36pt" o:ole=""><v:imagedata r:id="rId3" o:title=""/></v:shape><o:OLEObject Type="Embed" ProgID="Excel.Sheet.12" ShapeID="ole_rId2" DrawAspect="Icon" ObjectID="_1000000001" r:id="rId2"/></w:object></w:r></w:p></w:body></w:document>"##;
    let (kind, target, external) = rel;
    let mode = if external { r#" TargetMode="External""# } else { "" };
    let drels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId2" Type="{REL}/{kind}" Target="{target}"{mode}/><Relationship Id="rId3" Type="{REL}/image" Target="media/preview.png"/></Relationships>"#
    );
    let rels = format!(
        r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL}/officeDocument" Target="word/document.xml"/></Relationships>"#
    );
    let types = r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/><Default Extension="png" ContentType="image/png"/><Default Extension="bin" ContentType="application/vnd.openxmlformats-officedocument.oleObject"/><Default Extension="xlsx" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"/><Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/></Types>"#;
    let preview = crate::tests::tiny_png();
    let mut zip = craft_zip::Writer::new();
    let own: [(&str, &[u8]); 5] = [
        ("[Content_Types].xml", types.as_bytes()),
        ("_rels/.rels", rels.as_bytes()),
        ("word/document.xml", doc.as_bytes()),
        ("word/_rels/document.xml.rels", drels.as_bytes()),
        ("word/media/preview.png", &preview),
    ];
    for (name, bytes) in own.into_iter().chain(parts.iter().copied()) {
        zip.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    zip.finish().unwrap()
}

/// A session showing `docx` with its first object selected, as a click on it leaves it.
fn with_object_selected(docx: &[u8]) -> Session {
    let mut s = Session::new(wordcraft_docx::read(docx).unwrap());
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, wordcraft_doc::para::OBJ.len_utf8()) };
    s
}

/// A new folder of its own in the system's temporary folder, removed when the test ends, even when
/// it fails.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("wc-embedded-{}-{stamp}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        // `create_dir`, not `create_dir_all`: a folder already there is someone else's.
        std::fs::create_dir(&dir).unwrap();
        Scratch(std::path::absolute(dir).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// #8823: the workbook an embedded spreadsheet holds is saved byte for byte, under its own name,
/// and saving it leaves the document as it was.
#[test]
fn an_embedded_workbook_is_saved_as_it_is_stored() {
    let workbook: &[u8] = b"PK\x03\x04 stand-in workbook bytes";
    let mut s = with_object_selected(&ole_docx(("package", "embeddings/oleObject1.xlsx", false), &[("word/embeddings/oleObject1.xlsx", workbook)]));
    assert_eq!(s.why_disabled("object.saveEmbedded"), None);
    let dir = Scratch::new();
    let path = dir.0.join("oleObject1.xlsx");
    let r = s.run("object.saveEmbedded", &json!({"path": path.to_string_lossy()})).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), workbook);
    assert_eq!(r["name"], "oleObject1.xlsx");
    assert!(!s.dirty, "saving a copy of the file doesn't change the document");
}

/// #8823: without a path the app is asked where to save the file, under its own name.
#[test]
fn saving_an_embedded_file_without_a_path_asks_where() {
    let mut s = with_object_selected(&ole_docx(("package", "embeddings/oleObject1.xlsx", false), &[("word/embeddings/oleObject1.xlsx", b"PK")]));
    let r = s.run("object.saveEmbedded", &json!({})).unwrap();
    assert_eq!(r["saved"], false);
    let asked = s.ui_requests.last().unwrap();
    assert_eq!((&asked["open"], &asked["name"]), (&json!("saveEmbedded"), &json!("oleObject1.xlsx")));
    let part = super::embedded_file(&s).unwrap().part;
    assert_eq!(asked["part"], json!(part), "it names the file's part, so a later dialog saves this file");
}

/// #11902: an older Office file is its OLE storage, so it is saved byte for byte, under the extension
/// it needs to open, whatever the part is called. Saving it leaves the document as it was.
#[test]
fn older_office_files_are_saved_as_they_are_stored() {
    let cases = [
        ("Old_Worksheet.xls", "Workbook", "Old_Worksheet.xls"),
        ("oleObject1.bin", "Workbook", "oleObject1.xls"),
        ("oleObject1.bin", "WordDocument", "oleObject1.doc"),
        ("oleObject1.bin", "PowerPoint Document", "oleObject1.ppt"),
    ];
    let dir = Scratch::new();
    for (i, (part, stream, name)) in cases.into_iter().enumerate() {
        let file = older_file(stream, b"the author's work");
        let mut s = with_object_selected(&stored_docx(part, &file));
        assert_eq!(s.why_disabled("object.saveEmbedded"), None, "{stream}");
        let path = dir.0.join(format!("{i}-{name}"));
        let r = s.run("object.saveEmbedded", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(r["name"], name);
        assert_eq!(std::fs::read(&path).unwrap(), file, "{stream}");
        assert!(!s.dirty);
    }
}

/// #11902: other programs' objects in OLE storage are still refused, a Microsoft Graph chart among
/// them: only the version in its first record tells it from a workbook.
#[test]
fn only_older_office_files_are_saved_from_ole_storage() {
    let bof = |version: u16| [&[0x09, 0x08, 16, 0][..], &version.to_le_bytes(), &[5, 0], &[0; 12]].concat();
    let extension = |stream, content: &[u8]| older_office_extension(&older_file(stream, content));
    assert_eq!(extension("Workbook", &bof(0x0600)), Some("xls"));
    assert_eq!(extension("Workbook", &bof(0x0680)), None);
    // Too short to have a version: a damaged workbook is still the author's file.
    assert_eq!(extension("Workbook", &bof(0x0680)[..5]), Some("xls"));
    assert_eq!(extension("Workbook", b""), Some("xls"));
    let mut s = with_object_selected(&stored_docx("oleObject1.bin", &older_file("CONTENTS", b"another program's data")));
    let err = s.run("object.saveEmbedded", &json!({"path": "unused.bin"})).unwrap_err().to_string();
    assert!(err.contains("older format"), "{err}");
}

/// The storage of an older file whose main stream is `stream`, beside one that Word adds.
fn older_file(stream: &str, content: &[u8]) -> Vec<u8> {
    craft_cfb::write_streams(craft_cfb::Version::V3, &[("\u{3}ObjInfo", &[0; 6]), (stream, content)]).unwrap()
}

/// A document whose object is kept in OLE storage: `part`, in `word/embeddings`, holds `storage`.
fn stored_docx(part: &str, storage: &[u8]) -> Vec<u8> {
    ole_docx(("oleObject", &format!("embeddings/{part}"), false), &[(&format!("word/embeddings/{part}"), storage)])
}

/// #8823: an object whose OLE storage can't be read, a linked object and a plain picture have no
/// file to save, and say so rather than writing something else.
#[test]
fn objects_without_a_stored_file_refuse_to_save_one() {
    let storage = ole_docx(("oleObject", "embeddings/oleObject1.bin", false), &[("word/embeddings/oleObject1.bin", b"\xd0\xcf opaque OLE storage")]);
    let linked = ole_docx(("oleObject", "file:///C:/Budget.xlsx", true), &[]);
    for (docx, why) in [(storage, "older format"), (linked, "linked")] {
        let mut s = with_object_selected(&docx);
        assert!(s.why_disabled("object.saveEmbedded").is_some());
        let err = s.run("object.saveEmbedded", &json!({"path": "unused.xlsx"})).unwrap_err().to_string();
        assert!(err.contains(why), "{err}");
    }
    // An object read from an OpenDocument file, even one that also names a stored file.
    let mut s = with_object_selected(&ole_docx(("package", "embeddings/oleObject1.xlsx", false), &[("word/embeddings/oleObject1.xlsx", b"PK")]));
    s.doc.objects_mut(&|o| matches!(o, InlineObject::Image { ole: Some(_), .. }), &mut |o| {
        if let InlineObject::Image { ole: Some(object), .. } = o {
            let odf = wordcraft_doc::graphic::Embedded {
                xml: format!("{} mime=\"x\" ole=\"false\"/>", wordcraft_doc::graphic::Embedded::ODF_OBJECT),
                refs: object.refs.clone(),
            };
            *object = std::sync::Arc::new(odf);
        }
    });
    let err = s.run("object.saveEmbedded", &json!({"path": "unused.xlsx"})).unwrap_err().to_string();
    assert!(err.contains("OpenDocument"), "{err}");
    let mut s = Session::new(wordcraft_doc::Document::new());
    let data = crate::cmd::insert::base64_encode(&crate::tests::tiny_png());
    s.run("insert.picture", &json!({"data": data})).unwrap();
    assert!(s.why_disabled("object.saveEmbedded").is_some());
}

/// A session with `open` open in another window (its file holds "the other document") and, in
/// front, a document whose embedded workbook is selected.
fn embedded_beside(open: &std::path::Path) -> Session {
    std::fs::write(open, b"the other document").unwrap();
    let mut s = Session::new(wordcraft_doc::Document::new());
    s.path = Some(open.to_path_buf());
    let docx = ole_docx(("package", "embeddings/oleObject1.xlsx", false), &[("word/embeddings/oleObject1.xlsx", b"workbook")]);
    s.add_document(wordcraft_docx::read(&docx).unwrap());
    s.sel = Selection { anchor: Pos::body(0, 0), focus: Pos::body(0, wordcraft_doc::para::OBJ.len_utf8()) };
    s
}

/// Every other name the open document `open`'s file can be reached by in its folder: `.` and
/// `..`, a second (hard) link, and where the system has them, a symbolic link and its name in
/// other letter case (when the disk ignores case).
fn other_names(open: &std::path::Path) -> Vec<std::path::PathBuf> {
    let dir = open.parent().unwrap();
    let name = open.file_name().unwrap();
    std::fs::create_dir(dir.join("sub")).unwrap();
    let mut names = vec![open.to_path_buf(), dir.join(".").join(name), dir.join("sub").join("..").join(name), dir.join("Hard link.docx")];
    std::fs::hard_link(open, dir.join("Hard link.docx")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(open, dir.join("Symbolic link.docx")).unwrap();
        names.push(dir.join("Symbolic link.docx"));
    }
    let upper = dir.join(name.to_string_lossy().to_uppercase());
    if upper.exists() {
        names.push(upper);
    }
    names
}

/// #8823 review: the embedded file is never saved over a document open in the session, even one
/// shown in another window, by any other name for its file; any other path still saves.
#[test]
fn an_embedded_file_is_never_saved_over_an_open_document() {
    let dir = Scratch::new();
    let open = dir.0.join("Other.docx");
    let mut s = embedded_beside(&open);
    for name in other_names(&open) {
        let err = s.run("object.saveEmbedded", &json!({"path": name.to_string_lossy()})).unwrap_err().to_string();
        assert!(err.contains("open document"), "{}: {err}", name.display());
        assert_eq!(std::fs::read(&open).unwrap(), b"the other document", "{}", name.display());
    }
    let free = dir.0.join("Budget.xlsx");
    s.run("object.saveEmbedded", &json!({"path": free.to_string_lossy()})).unwrap();
    assert_eq!(std::fs::read(&free).unwrap(), b"workbook");
}

/// #8823 review: an agent that may write in the open document's folder but not read it can't
/// save over that document by another name for its file either: the check doesn't depend on
/// what the agent may read.
#[test]
fn an_agent_never_saves_an_embedded_file_over_an_open_document_it_cannot_read() {
    use crate::file_access::{AutomationRoots, confine};
    let dir = Scratch::new();
    let (input, output) = (dir.0.join("input"), dir.0.join("output"));
    std::fs::create_dir(&input).unwrap();
    std::fs::create_dir(&output).unwrap();
    let open = output.join("Report.docx");
    let mut s = embedded_beside(&open);
    let names = other_names(&open);
    let roots = AutomationRoots::new(Some(&input), Some(&output)).unwrap().unwrap();
    confine(Some(&roots), || {
        for name in &names {
            let err = s.run("object.saveEmbedded", &json!({"path": name.to_string_lossy()})).unwrap_err().to_string();
            assert!(err.contains("open document"), "{}: {err}", name.display());
        }
        s.run("object.saveEmbedded", &json!({"path": output.join("Budget.xlsx").to_string_lossy()})).unwrap();
    });
    assert_eq!(std::fs::read(&open).unwrap(), b"the other document");
    assert_eq!(std::fs::read(output.join("Budget.xlsx")).unwrap(), b"workbook");
}

/// #11482: an open document whose file is missing (moved, deleted) still owns its path: an
/// embedded file is refused there by any name that leads to it, and saves anywhere else.
#[test]
fn an_embedded_file_is_never_saved_where_an_open_documents_missing_file_was() {
    let dir = Scratch::new();
    let open = dir.0.join("Other.docx");
    let mut s = embedded_beside(&open);
    std::fs::create_dir(dir.0.join("sub")).unwrap();
    std::fs::remove_file(&open).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&dir.0, dir.0.join("linked")).unwrap();
        std::os::unix::fs::symlink("Other.docx", dir.0.join("Link.docx")).unwrap();
    }
    let names = [
        open.clone(),
        dir.0.join("sub").join("..").join("Other.docx"),
        dir.0.join("OTHER.DOCX"),
        #[cfg(unix)]
        dir.0.join("linked").join("Other.docx"),
        #[cfg(unix)]
        dir.0.join("Link.docx"),
    ];
    for name in names {
        let err = s.run("object.saveEmbedded", &json!({"path": name.to_string_lossy()})).map_err(|e| e.to_string());
        assert!(err.as_ref().is_err_and(|e| e.contains("open document")), "{}: {err:?}", name.display());
        assert!(!open.exists(), "{}", name.display());
    }
    // The same name in another folder, and another name in the same folder, are free.
    for free in [dir.0.join("sub").join("Other.docx"), dir.0.join("Budget.xlsx")] {
        s.run("object.saveEmbedded", &json!({"path": free.to_string_lossy()})).unwrap();
        assert_eq!(std::fs::read(&free).unwrap(), b"workbook");
    }
}

/// #11482: a document opened through a link whose file is missing owns the place the link leads to.
#[cfg(unix)]
#[test]
fn an_embedded_file_is_never_saved_where_an_open_documents_link_leads() {
    let dir = Scratch::new();
    let (link, file) = (dir.0.join("Link.docx"), dir.0.join("Other.docx"));
    std::os::unix::fs::symlink("Other.docx", &link).unwrap();
    let mut s = embedded_beside(&link);
    std::fs::remove_file(&file).unwrap();
    let err = s.run("object.saveEmbedded", &json!({"path": file.to_string_lossy()})).map_err(|e| e.to_string());
    assert!(err.as_ref().is_err_and(|e| e.contains("open document")), "{err:?}");
    assert!(!file.exists());
}
