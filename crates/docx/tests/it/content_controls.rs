//! Content controls (`w:sdt`) keep their properties, levels and nesting through a round trip.
//! All markup here is synthetic, written from ECMA-376 §17.5.2 and the [MS-DOCX] `w14`/`w15`
//! extensions.

use wordcraft_doc::control::{ControlKind, ControlLock, ListItem};
use wordcraft_doc::{Block, ContentControl, Document, StoryRef};
use wordcraft_docx::{read, write};

const NS: &str = r#"xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:w15="http://schemas.microsoft.com/office/word/2012/wordml""#;
const ROOT_RELS: &str = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;

fn package(body: &str) -> Vec<u8> {
    let doc = format!(r#"<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [("_rels/.rels", ROOT_RELS.as_bytes()), ("word/document.xml", doc.as_bytes())] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    zw.finish().unwrap()
}

fn t(s: &str) -> String {
    format!(r#"<w:r><w:t xml:space="preserve">{s}</w:t></w:r>"#)
}
fn p(inner: &str) -> String {
    format!("<w:p>{inner}</w:p>")
}
fn sdt(pr: &str, content: &str) -> String {
    format!("<w:sdt><w:sdtPr>{pr}</w:sdtPr><w:sdtContent>{content}</w:sdtContent></w:sdt>")
}
fn cell(text: &str) -> String {
    format!("<w:tc>{}</w:tc>", p(&t(text)))
}

/// Every kind of control, at every level, with nesting.
fn form() -> Vec<u8> {
    let block = sdt(
        r#"<w:rPr><w:b/></w:rPr><w:alias w:val="Intro"/><w:tag w:val="intro"/><w:id w:val="-1201"/><w:lock w:val="sdtLocked"/><w:placeholder><w:docPart w:val="DefaultPlaceholder_1"/></w:placeholder><w:showingPlcHdr/><w15:appearance w15:val="tags"/>"#,
        &format!("{}{}", p(&t("Write the introduction.")), p(&t("Second paragraph"))),
    );
    let inline = p(&format!(
        "{}{}{}{}{}{}",
        t("Name: "),
        sdt(r#"<w:alias w:val="Name"/><w:id w:val="7"/><w:text w:multiLine="1"/>"#, &t("Ada")),
        t(" Agree: "),
        sdt(
            r#"<w:id w:val="8"/><w14:checkbox><w14:checked w14:val="1"/><w14:checkedState w14:val="2612" w14:font="Symbola"/><w14:uncheckedState w14:val="2610" w14:font="Symbola"/></w14:checkbox>"#,
            &t("\u{2612}")
        ),
        sdt(
            r#"<w:id w:val="9"/><w:lock w:val="contentLocked"/><w:dropDownList w:lastValue="b"><w:listItem w:displayText="Alpha" w:value="a"/><w:listItem w:displayText="Beta" w:value="b"/></w:dropDownList>"#,
            &t("Beta")
        ),
        sdt(
            r#"<w:id w:val="10"/><w:dataBinding w:xpath="/root/when" w:storeItemID="{00000000-0000-0000-0000-000000000001}"/><w:date w:fullDate="2026-10-11T00:00:00Z"><w:dateFormat w:val="d.M.yyyy"/><w:lid w:val="de-DE"/><w:storeMappedDataAs w:val="dateTime"/><w:calendar w:val="gregorian"/></w:date>"#,
            &t("11.10.2026")
        ),
    ));
    // A combo box holding a nested rich text control.
    let nested = p(&sdt(
        r#"<w:id w:val="11"/><w:comboBox><w:listItem w:displayText="One" w:value="1"/></w:comboBox>"#,
        &format!("{}{}", t("Pick "), sdt(r#"<w:id w:val="12"/><w:richText/>"#, &t("inner"))),
    ));
    let gallery = sdt(r#"<w:id w:val="13"/><w:docPartObj><w:docPartGallery w:val="Cover Pages"/><w:docPartUnique/></w:docPartObj>"#, &p(&t("Cover")));
    // A repeating section around table rows, each row an item; a control around one cell; a
    // picture control holding nothing but a paragraph mark's worth of text.
    let row = |a: &str, b: &str| format!("<w:tr>{}{}</w:tr>", cell(a), cell(b));
    let table = format!(
        "<w:tbl><w:tblGrid><w:gridCol w:w=\"2000\"/><w:gridCol w:w=\"2000\"/></w:tblGrid>{}</w:tbl>",
        sdt(
            r#"<w:id w:val="20"/><w15:repeatingSection><w15:sectionTitle w:val="Items"/></w15:repeatingSection>"#,
            &format!(
                "{}{}",
                sdt(r#"<w:id w:val="21"/><w15:repeatingSectionItem/>"#, &row("x", "y")),
                sdt(
                    r#"<w:id w:val="22"/><w15:repeatingSectionItem/>"#,
                    &format!("<w:tr>{}{}</w:tr>", cell("z"), sdt(r#"<w:id w:val="23"/><w:picture/>"#, &cell("pic")))
                )
            )
        )
    );
    // A block control whose content is a table.
    let around_table = sdt(
        r#"<w:id w:val="30"/><w:tag w:val="grid"/>"#,
        &format!("<w:tbl><w:tblGrid><w:gridCol w:w=\"2000\"/></w:tblGrid>{}</w:tbl>", format_args!("<w:tr>{}</w:tr>", cell("t"))),
    );
    package(&format!("{block}{inline}{nested}{gallery}{table}{around_table}{}", p(&t("End"))))
}

fn document_xml(docx: &[u8]) -> String {
    let mut z = craft_zip::Archive::open(docx, craft_zip::Limits { max_entries: 10_000, max_total_bytes: 64 << 20 }).unwrap();

    String::from_utf8(z.read("word/document.xml", 16 << 20).unwrap().unwrap()).unwrap()
}

fn controls(d: &Document) -> Vec<ContentControl> {
    let mut out = Vec::new();
    wordcraft_doc::control::walk_controls(&d.body, &mut |c| out.push(c.clone()));
    out
}

fn by_id(d: &Document, id: i64) -> ContentControl {
    controls(d).into_iter().find(|c| c.id == Some(id)).unwrap_or_else(|| panic!("control {id}"))
}

#[test]
fn every_kind_reads_with_its_properties() {
    let d = read(&form()).unwrap();
    assert_intro_control(&d);
    assert_control_kinds(&d);
    assert_table_controls(&d);
}

fn assert_intro_control(d: &Document) {
    let intro = controls(d).into_iter().find(|c| c.title == "Intro").unwrap();
    assert!(intro.block && intro.showing_placeholder);
    assert_eq!((intro.tag.as_str(), intro.id, intro.lock), ("intro", Some(-1201), ControlLock::SdtLocked));
    assert_eq!(intro.placeholder, "DefaultPlaceholder_1");
    assert_eq!(intro.placeholder_text, "Write the introduction.");
    assert!(intro.rpr_xml.contains("w:b"));
    assert_eq!(intro.extra, vec![r#"<w15:appearance w15:val="tags"/>"#.to_string()]);
    let ranges = d.control_ranges(StoryRef::Body);
    let r = ranges.iter().find(|r| r.control.title == "Intro").unwrap();
    assert_eq!(d.control_text(r), "Write the introduction.\nSecond paragraph");
}

fn assert_control_kinds(d: &Document) {
    assert_eq!(by_id(d, 7).kind, ControlKind::Text { multi_line: true });
    assert!(!by_id(d, 7).block);
    assert!(
        matches!(by_id(d, 8).kind, ControlKind::CheckBox { checked: true, checked_char: '\u{2612}', ref checked_font, .. } if checked_font == "Symbola")
    );
    let dd = by_id(d, 9);
    assert_eq!(dd.lock, ControlLock::ContentLocked);
    assert_eq!(
        dd.kind,
        ControlKind::DropDown {
            items: vec![ListItem { display: "Alpha".into(), value: "a".into() }, ListItem { display: "Beta".into(), value: "b".into() }],
            last_value: "b".into()
        }
    );
    assert!(
        matches!(by_id(d, 10).kind, ControlKind::Date { ref full_date, ref format, .. } if full_date == "2026-10-11T00:00:00Z" && format == "d.M.yyyy")
    );
    assert_eq!(by_id(d, 10).extra.len(), 1, "data binding kept");
    assert_eq!(by_id(d, 12).kind, ControlKind::RichText);
    assert!(matches!(by_id(d, 13).kind, ControlKind::Gallery { list: false, ref gallery, unique: true, .. } if gallery == "Cover Pages"));
    assert!(matches!(by_id(d, 20).kind, ControlKind::RepeatingSection { ref title, .. } if title == "Items"));
    assert_eq!(by_id(d, 21).kind, ControlKind::RepeatingSectionItem);
    assert_eq!(by_id(d, 23).kind, ControlKind::Picture);
}

fn assert_table_controls(d: &Document) {
    // Row-level controls sit on the rows, the cell-level one on its cell, the table's on the table.
    let tables: Vec<_> = d.body.iter().filter_map(|b| b.as_table()).collect();
    assert_eq!(tables.len(), 2);
    let rows = &tables[0].rows;
    assert_eq!(rows[0].controls.open.iter().map(|c| c.id).collect::<Vec<_>>(), vec![Some(20), Some(21)]);
    assert_eq!((rows[0].controls.close, rows[1].controls.close), (1, 2));
    assert_eq!(rows[1].cells[1].controls.open[0].id, Some(23));
    assert_eq!(tables[1].controls.open[0].tag, "grid");
    assert_eq!(tables[1].controls.close, 1);
    // The text reads as before.
    assert!(d.plain_text(StoryRef::Body).contains("Name: Ada Agree: \u{2612}Beta11.10.2026"));
}

#[test]
fn controls_round_trip() {
    let d = read(&form()).unwrap();
    let bytes = write(&d).unwrap();
    let back = read(&bytes).unwrap();
    assert_eq!(controls(&back), controls(&d));
    assert_eq!(back.plain_text(StoryRef::Body), d.plain_text(StoryRef::Body));
    assert_eq!(back.body.len(), d.body.len());
    let names: Vec<_> = back.control_ranges(StoryRef::Body).iter().map(|r| (r.control.id, r.start.path.clone(), r.end.path.clone())).collect();
    let before: Vec<_> = d.control_ranges(StoryRef::Body).iter().map(|r| (r.control.id, r.start.path.clone(), r.end.path.clone())).collect();
    assert_eq!(names, before);
    // Written in schema order, with the extension elements the file had.
    let xml = document_xml(&bytes);
    assert!(xml.contains(
        r#"<w:sdtPr><w:rPr><w:b/></w:rPr><w:alias w:val="Intro"/><w:tag w:val="intro"/><w:id w:val="-1201"/><w:lock w:val="sdtLocked"/><w:placeholder><w:docPart w:val="DefaultPlaceholder_1"/></w:placeholder><w:showingPlcHdr/><w15:appearance w15:val="tags"/></w:sdtPr>"#
    ));
    assert!(xml.contains(r#"<w14:checkbox><w14:checked w14:val="1"/><w14:checkedState w14:val="2612" w14:font="Symbola"/>"#));
    // The block control is around the paragraphs, the inline ones inside theirs.
    assert!(xml.contains("<w:sdtContent><w:p>"));
    assert!(xml.contains(r#"<w:dataBinding w:xpath="/root/when" w:storeItemID="{00000000-0000-0000-0000-000000000001}"/><w:date"#));
}

#[test]
fn edited_documents_still_write_whole_controls() {
    let mut d = read(&form()).unwrap();
    // Merge the block control's first paragraph into the one before nothing: delete across the
    // start of the inline name control and the end of the block control.
    let ranges = d.control_ranges(StoryRef::Body);
    let name = ranges.iter().find(|r| r.control.id == Some(7)).unwrap().clone();
    let intro = ranges.iter().find(|r| r.control.title == "Intro").unwrap().clone();
    let from = wordcraft_doc::Pos { off: 3, ..intro.end.clone() };
    let to = wordcraft_doc::Pos { off: name.start.off + 4, ..name.start.clone() };
    d.delete_range(&from, &to).unwrap();
    // Both controls are still there, emptied where the deletion went through them.
    let after = d.control_ranges(StoryRef::Body);
    assert!(after.iter().any(|r| r.control.id == Some(7)));
    assert!(after.iter().any(|r| r.control.title == "Intro"));
    let back = read(&write(&d).unwrap()).unwrap();
    assert_eq!(controls(&back).len(), controls(&d).len());
    // An orphan marker (a table carrying an open that lost its table) is dropped on save.
    if let Some(Block::Table(t)) = d.body.iter_mut().rev().find(|b| b.as_table().is_some()).map(std::sync::Arc::make_mut) {
        t.controls.close = 0;
    }
    assert!(d.has_unbalanced_controls());
    let back = read(&write(&d).unwrap()).unwrap();
    assert!(!back.has_unbalanced_controls());
}

#[test]
fn deeply_nested_controls_are_bounded() {
    let mut s = t("core");
    for i in 0..400 {
        s = sdt(&format!(r#"<w:id w:val="{i}"/>"#), &s);
    }
    let mut b = p(&t("x"));
    for i in 0..400 {
        b = sdt(&format!(r#"<w:id w:val="{i}"/>"#), &b);
    }
    for body in [p(&s), b] {
        // Too deep for the parser: an error or a document, never a panic or a hang.
        if let Ok(d) = read(&package(&body)) {
            let _ = write(&d).unwrap();
        }
    }
    let mut s = t("core");
    for i in 0..60 {
        s = sdt(&format!(r#"<w:id w:val="{i}"/>"#), &s);
    }
    let d = read(&package(&p(&s))).unwrap();
    let back = read(&write(&d).unwrap()).unwrap();
    assert_eq!(controls(&back).len(), 60);
}

/// A control's `w:rPr` (ECMA-376 §17.5.2.27) is read as the formatting entered text takes, and
/// still written back as it was.
#[test]
fn a_controls_run_properties_are_read_and_kept() {
    let docx = package(&p(&format!(
        "{}{}",
        t("Name: "),
        sdt(r#"<w:rPr><w:rStyle w:val="Eingabe"/><w:sz w:val="20"/></w:rPr><w:id w:val="11"/><w:showingPlcHdr/>"#, &t("Eingabe"))
    )));
    let d = read(&docx).unwrap();
    let c = by_id(&d, 11);
    let rp = c.run_props.expect("run properties read");
    assert_eq!((rp.style.as_deref(), rp.size), (Some("Eingabe"), Some(10.0)));
    let out = document_xml(&write(&d).unwrap());
    assert!(out.contains(r#"<w:rPr><w:rStyle w:val="Eingabe"/><w:sz w:val="20"/></w:rPr>"#), "{out}");
}

/// Word's Table of Contents control (`w:docPartObj`, #2427) around a TOC the engine's
/// heading/entry form doesn't cover (no `TOCHeading`, unstyled entries, the field ending in a
/// paragraph of its own) is kept as read: nothing rebuilds it on save.
#[test]
fn toc_gallery_around_a_free_form_toc_round_trips() {
    let pr = r#"<w:sdtPr><w:id w:val="-1234567"/><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj></w:sdtPr><w:sdtEndPr/><w:sdtContent>"#;
    let field = format!(
        r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>{}<w:r><w:tab/></w:r>{}"#,
        t("Chapter One"),
        t("1")
    );
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let body = format!("<w:sdt>{pr}{}{}{}</w:sdtContent></w:sdt>{}", p(&t("Contents")), p(&field), p(end), p(&t("Chapter One")));
    let mut bytes = package(&body);
    for pass in 0..2 {
        let d = read(&bytes).unwrap();
        bytes = write(&d).unwrap();
        let xml = document_xml(&bytes);
        assert_eq!(xml.matches("<w:sdt>").count(), 1, "pass {pass}: {xml}");
        let open = xml.find(pr).unwrap_or_else(|| panic!("pass {pass}: {xml}"));
        let close = xml.find("</w:sdtContent></w:sdt>").unwrap();
        let (contents, fend) = (xml.find(">Contents<").unwrap(), xml.find(r#"w:fldCharType="end""#).unwrap());
        assert!(open < contents && fend < close, "pass {pass}: {xml}");
        assert!(close < xml.rfind(">Chapter One<").unwrap(), "the body paragraph stays outside: {xml}");
    }
}

/// The control around a TOC in the engine's form (a `TOCHeading`, then TOC-styled entries the
/// field spans) still goes to the TOC: written once, around the heading and the entries, and the
/// field opens in the heading as References › Update Table expects.
#[test]
fn toc_gallery_around_the_engine_form_goes_to_the_toc() {
    let style = |s: &str, inner: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{s}"/></w:pPr>{inner}</w:p>"#);
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let content = format!(
        "{}{}{}",
        style("TOCHeading", &t("Contents")),
        style("TOC1", &format!("{begin}{}", t("Chapter One\t1"))),
        style("TOC2", &format!("{}{end}", t("Section\t2")))
    );
    let pr = r#"<w:id w:val="-1234567"/><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj>"#;
    let mut bytes = package(&format!("{}{}", sdt(pr, &content), p(&t("Chapter One"))));
    for pass in 0..2 {
        let d = read(&bytes).unwrap();
        assert!(controls(&d).is_empty(), "pass {pass}");
        let heading = d.body[0].as_para().unwrap();
        assert!(heading.objects.iter().any(|o| matches!(o, wordcraft_doc::InlineObject::Field { instr, .. } if instr.trim().starts_with("TOC"))));
        bytes = write(&d).unwrap();
        let xml = document_xml(&bytes);
        assert_eq!(xml.matches("<w:sdt>").count(), 1, "pass {pass}: {xml}");
        assert!(xml.contains(r#"<w:docPartGallery w:val="Table of Contents"/>"#), "pass {pass}: {xml}");
        assert!(xml.find("</w:sdt>").unwrap() < xml.rfind(">Chapter One<").unwrap(), "pass {pass}: {xml}");
    }
}

/// A rich text control around the heading and the first entry of a TOC in the engine's form,
/// inside Word's Table of Contents control: the writer doesn't put a TOC control around a heading
/// already in a block control, so the outer one is kept as read rather than lost on save.
#[test]
fn toc_gallery_around_a_toc_whose_heading_is_in_a_block_control_round_trips() {
    let style = |s: &str, inner: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{s}"/></w:pPr>{inner}</w:p>"#);
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let end = r#"<w:r><w:fldChar w:fldCharType="end"/></w:r>"#;
    let content = format!(
        "{}{}",
        sdt(
            r#"<w:id w:val="31"/><w:richText/>"#,
            &format!("{}{}", style("TOCHeading", &t("Contents")), style("TOC1", &format!("{begin}{}", t("Chapter One\t1"))))
        ),
        style("TOC2", &format!("{}{end}", t("Section\t2")))
    );
    let pr = r#"<w:id w:val="-1234567"/><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj>"#;
    let mut bytes = package(&format!("{}{}", sdt(pr, &content), p(&t("Chapter One"))));
    for pass in 0..2 {
        let d = read(&bytes).unwrap();
        bytes = write(&d).unwrap();
        let xml = document_xml(&bytes);
        assert_eq!(xml.matches("<w:sdt>").count(), 2, "pass {pass}: {xml}");
        let (gallery, rich) =
            (xml.find(&format!("<w:sdtPr>{pr}")).unwrap_or_else(|| panic!("pass {pass}: {xml}")), xml.find(r#"<w:id w:val="31"/>"#).unwrap());
        assert!(gallery < rich && rich < xml.find(">Contents<").unwrap(), "pass {pass}: {xml}");
        assert!(xml.rfind("</w:sdt>").unwrap() < xml.rfind(">Chapter One<").unwrap(), "pass {pass}: {xml}");
    }
}

#[test]
fn word_toc_gallery_with_field_end_after_entries_round_trips_without_update() {
    let style = |s: &str, inner: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{s}"/></w:pPr>{inner}</w:p>"#);
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    let content = format!(
        "{}{}{}<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>",
        style("TOCHeading", &t("Contents")),
        style("TOC1", &format!("{begin}{}", t("Chapter One\t1"))),
        style("TOC2", &t("Section\t2"))
    );
    let pr = r#"<w:id w:val="-1234567"/><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj>"#;
    let mut bytes = package(&format!("{}{}", sdt(pr, &content), p(&t("Chapter One"))));
    for pass in 0..2 {
        let d = read(&bytes).unwrap();
        bytes = write(&d).unwrap();
        let xml = document_xml(&bytes);
        assert_eq!(xml.matches("<w:sdt>").count(), 1, "pass {pass}: {xml}");
        assert!(xml.contains(r#"<w:docPartGallery w:val="Table of Contents"/>"#), "pass {pass}: {xml}");
        assert!(xml.find("</w:sdt>").unwrap() < xml.rfind(">Chapter One<").unwrap(), "pass {pass}: {xml}");
    }
}

#[test]
fn range_toc_without_control_stays_unwrapped_and_section_break_toc_control_hands_over() {
    let style = |s: &str, inner: &str| format!(r#"<w:p><w:pPr><w:pStyle w:val="{s}"/></w:pPr>{inner}</w:p>"#);
    let begin = r#"<w:r><w:fldChar w:fldCharType="begin"/></w:r><w:r><w:instrText xml:space="preserve"> TOC \o "1-3" \h \z \u </w:instrText></w:r><w:r><w:fldChar w:fldCharType="separate"/></w:r>"#;
    // A range TOC that was never in a content control (with FieldEnd in its own paragraph) must
    // not gain a Table of Contents w:sdt on save.
    let bare = format!(
        "{}{}{}<w:p><w:r><w:fldChar w:fldCharType=\"end\"/></w:r></w:p>{}",
        style("TOCHeading", &t("Contents")),
        style("TOC1", &format!("{begin}{}", t("Chapter One\t1"))),
        style("TOC2", &t("Section\t2")),
        p(&t("Chapter One")),
    );
    let d_bare = read(&package(&bare)).unwrap();
    let xml_bare = document_xml(&write(&d_bare).unwrap());
    assert_eq!(xml_bare.matches("<w:sdt>").count(), 0, "{xml_bare}");

    // #3889: a Table of Contents control opening on an empty paragraph that ends a section above
    // the entries hands its control over on read so Update Table reuses the section-break paragraph.
    let sect_toc = format!(
        r#"<w:p><w:pPr><w:sectPr><w:pgSz w:w="11906" w:h="16838"/></w:sectPr></w:pPr></w:p>{}{}<w:p><w:r><w:fldChar w:fldCharType="end"/></w:r></w:p>"#,
        style("TOC1", &format!("{begin}{}", t("Chapter One\t1"))),
        style("TOC2", &t("Section\t2")),
    );
    let pr = r#"<w:id w:val="-1234567"/><w:docPartObj><w:docPartGallery w:val="Table of Contents"/><w:docPartUnique/></w:docPartObj>"#;
    let d_sect = read(&package(&format!("{}{}", sdt(pr, &sect_toc), p(&t("Chapter One"))))).unwrap();
    assert!(controls(&d_sect).is_empty());
    assert!(d_sect.body[0].as_para().unwrap().section.is_some());
    let xml_sect = document_xml(&write(&d_sect).unwrap());
    assert!(xml_sect.contains("Chapter One") && xml_sect.contains("Section"), "{xml_sect}");
}

/// Word-tolerated schema-invalid markup where `<w:p>` is nested inside `<w:t>` (#6291):
/// content in cell-level, body-level, inline, multi-paragraph, and doubly-nested SDTs is
/// recovered on read and emitted in schema-valid form on save.
#[test]
fn wrapped_paragraph_inside_text_run_survives_in_cell_and_body_sdt() {
    let wrap_p = |inner: &str| format!(r#"<w:p><w:r><w:t xml:space="preserve">{inner}</w:t></w:r></w:p>"#);
    let cell_sdt =
        sdt(r#"<w:id w:val="101"/><w:tag w:val="clause"/><w:alias w:val="Clause"/>"#, &wrap_p(&p(&t("Payment is due within thirty days."))));
    let table = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="2000"/><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc>{}</w:tc><w:tc>{cell_sdt}</w:tc></w:tr></w:tbl>"#,
        p(&t("Terms")),
    );
    let body_sdt = sdt(r#"<w:id w:val="102"/><w:tag w:val="notice"/><w:alias w:val="Notice"/>"#, &wrap_p(&p(&t("Body clause text."))));
    let multi_sdt = sdt(r#"<w:id w:val="103"/>"#, &wrap_p(&format!("{}{}", p(&t("First line.")), p(&t("Second line.")))));
    let double_wrapped = sdt(r#"<w:id w:val="104"/>"#, &wrap_p(&wrap_p(&p(&t("Doubly wrapped.")))));
    let inline_sdt = p(&format!(
        "{}{}",
        t("Before "),
        sdt(r#"<w:id w:val="105"/>"#, &format!(r#"<w:r><w:t xml:space="preserve">{}</w:t></w:r>"#, p(&t("inline wrapped")))),
    ));

    let bytes = package(&format!("{table}{body_sdt}{multi_sdt}{double_wrapped}{inline_sdt}"));
    let d = read(&bytes).unwrap();

    // Cell-level SDT recovered with its metadata and text.
    let tbl = d.body[0].as_table().expect("table block");
    assert_eq!(tbl.rows[0].cells[0].blocks[0].as_para().unwrap().plain_text(), "Terms");
    assert_eq!(tbl.rows[0].cells[1].blocks.len(), 1, "no spurious empty wrapper paragraph");
    assert_eq!(tbl.rows[0].cells[1].blocks[0].as_para().unwrap().plain_text(), "Payment is due within thirty days.");
    let c101 = by_id(&d, 101);
    assert_eq!(c101.tag, "clause");
    assert_eq!(c101.title, "Clause");

    // Body-level, multi-paragraph, doubly-nested, and inline SDTs all recover without loss.
    let all_text = d.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(all_text.contains("Body clause text."), "{all_text}");
    assert!(all_text.contains("First line.\nSecond line."), "{all_text}");
    assert!(all_text.contains("Doubly wrapped."), "{all_text}");
    assert!(all_text.contains("Before inline wrapped"), "{all_text}");
    assert_eq!(by_id(&d, 102).tag, "notice");

    // Saved XML is schema-sane (no <w:p> inside <w:t>) and round-trips identically.
    let saved = write(&d).unwrap();
    let xml = document_xml(&saved);
    assert!(!xml.contains("<w:t><w:p") && !xml.contains(r#"<w:t xml:space="preserve"><w:p"#), "schema-invalid wrapper leaked into output: {xml}");
    assert!(xml.contains("Payment is due within thirty days."), "{xml}");
    let back = read(&saved).unwrap();
    assert_eq!(back.plain_text(wordcraft_doc::StoryRef::Body), all_text);
    assert_eq!(controls(&back).len(), controls(&d).len());
}

/// Deeply nested `<w:p><w:r><w:t>` wrappers stay bounded and never panic or hang.
#[test]
fn deeply_nested_wrapped_text_runs_stay_bounded() {
    let mut inner = p(&t("core"));
    for _ in 0..300 {
        inner = format!(r#"<w:p><w:r><w:t>{inner}</w:t></w:r></w:p>"#);
    }
    if let Ok(d) = read(&package(&inner)) {
        let _ = write(&d).unwrap();
    }
}

/// Finding 1 (#6291): lifting a block out of `<w:p>/<w:r>/<w:t>` preserves namespace declarations
/// scoped on the enclosing text, run, or paragraph so the lifted XML stays namespace-valid.
#[test]
fn wrapped_paragraph_lift_preserves_enclosing_namespace_declarations() {
    let on_t = r#"<w:p><w:r><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><q:r><q:t>X</q:t></q:r></w:p></w:t></w:r></w:p>"#;
    let d1 = read(&package(on_t)).expect("lifted block with xmlns:q on w:t must parse cleanly");
    assert_eq!(d1.plain_text(wordcraft_doc::StoryRef::Body), "X");

    let q_para = r#"<w:p><w:r><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><q:p><q:r><q:t>Y</q:t></q:r></q:p></w:t></w:r></w:p>"#;
    let d2 = read(&package(q_para)).expect("lifted q:p declared on w:t must parse cleanly");
    assert_eq!(d2.plain_text(wordcraft_doc::StoryRef::Body), "Y");

    let on_run_and_p = r#"<w:p xmlns:pns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:r xmlns:rns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:t><w:p><pns:r><rns:t>Z</rns:t></pns:r></w:p></w:t></w:r></w:p>"#;
    let d3 = read(&package(on_run_and_p)).expect("lifted block with xmlns on w:p and w:r must parse cleanly");
    assert_eq!(d3.plain_text(wordcraft_doc::StoryRef::Body), "Z");
}

/// Finding 2 (#6291): legal XML comments, CDATA sections, and processing instructions containing
/// quote-bearing `<w:t ...` fragments must not disable recovery for the rest of the part.
#[test]
fn wrapped_paragraph_recovers_after_comment_pi_or_cdata_with_text_tag_fragment() {
    let wrapped = r#"<w:p><w:r><w:t xml:space="preserve"><w:p><w:r><w:t>Recovered</w:t></w:r></w:p></w:t></w:r></w:p>"#;

    let with_comment = format!(r#"<!-- <w:t a=' -->{wrapped}"#);
    let d_comment = read(&package(&with_comment)).unwrap();
    assert_eq!(d_comment.plain_text(wordcraft_doc::StoryRef::Body), "Recovered");

    let with_pi = format!(r#"<?probe <w:t a=' ?>{wrapped}"#);
    let d_pi = read(&package(&with_pi)).unwrap();
    assert_eq!(d_pi.plain_text(wordcraft_doc::StoryRef::Body), "Recovered");

    let with_cdata = format!(r#"<w:p><w:r><w:t><![CDATA[<w:t a=']]></w:t></w:r></w:p>{wrapped}"#);
    let d_cdata = read(&package(&with_cdata)).unwrap();
    assert!(d_cdata.plain_text(wordcraft_doc::StoryRef::Body).contains("Recovered"), "{}", d_cdata.plain_text(wordcraft_doc::StoryRef::Body));
}

/// Finding 3 (#6291): whitespace-only direct text fragments around a nested block are preserved
/// in order when `xml:space="preserve"` is in effect.
#[test]
fn wrapped_paragraph_preserves_explicit_spaces_around_nested_block() {
    let body = r#"<w:p><w:r><w:t xml:space="preserve"> <w:p><w:r><w:t>X</w:t></w:r></w:p> </w:t></w:r></w:p>"#;
    let d = read(&package(body)).unwrap();
    let paras: Vec<String> = d.body.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(paras, vec![" ", "X", " "]);
}

/// Finding 1 (round 2, #6291): a run-local WordprocessingML namespace alias carrying `<z:rPr>`
/// must be recognized by the lift's `rPr` check so inherited outer run properties do not produce
/// duplicate `rPr` elements and override the inner run's explicit formatting.
#[test]
fn wrapped_paragraph_run_local_namespace_rpr_is_not_overridden_by_outer_rpr() {
    let body = r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:p><q:r xmlns:z="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><z:rPr><z:i/></z:rPr><z:t>X</z:t></q:r></w:p></w:t></w:r></w:p>"#;
    let d = read(&package(body)).expect("run-local alias rPr must parse cleanly");
    let para = d.body[0].as_para().expect("lifted paragraph");
    assert_eq!(para.plain_text(), "X");
    assert_eq!(para.runs.len(), 1);
    assert_eq!(para.runs[0].props.italic, Some(true), "explicit inner italic must be kept");
    assert_ne!(para.runs[0].props.bold, Some(true), "inherited outer bold must not override inner rPr");

    let saved = write(&d).unwrap();
    let back = read(&saved).unwrap();
    let back_p = back.body[0].as_para().expect("round-tripped paragraph");
    assert_eq!(back_p.plain_text(), "X");
    assert_eq!(back_p.runs[0].props.italic, Some(true));
    assert_ne!(back_p.runs[0].props.bold, Some(true));
}

#[test]
fn encrypted_wrapped_package_reads_and_errors_cleanly() {
    let wrapped = package(&sdt(
        r#"<w:id w:val="201"/>"#,
        &format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, p(&t("Encrypted wrapped text."))),
    ));
    let enc = wordcraft_docx::encrypt_standard_for_tests(&wrapped, "secret", 128).unwrap();

    assert!(matches!(wordcraft_docx::read(&enc), Err(wordcraft_docx::DocxError::PasswordRequired)));
    assert!(matches!(wordcraft_docx::read_with_password(&enc, Some("wrong")), Err(wordcraft_docx::DocxError::WrongPassword)));

    let doc = wordcraft_docx::read_with_password(&enc, Some("secret")).unwrap();
    assert_eq!(doc.plain_text(StoryRef::Body), "Encrypted wrapped text.");

    // Post-decrypt error path where normalization runs (invalid root element after normalization) still fails cleanly.
    let bad_doc = format!(r#"<w:notADocument {NS}><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:notADocument>"#, p(&t("X")));
    let mut zw = craft_zip::Writer::new();
    zw.add("_rels/.rels", ROOT_RELS.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    zw.add("word/document.xml", bad_doc.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    let bad_enc = wordcraft_docx::encrypt_standard_for_tests(&zw.finish().unwrap(), "secret", 128).unwrap();
    assert!(matches!(wordcraft_docx::read_with_password(&bad_enc, Some("secret")), Err(wordcraft_docx::DocxError::NotWord(_))));
}

/// Crafted large `w:rPr` multiplied across many inline pieces inside `<w:t>` hits the
/// normalization output budget and falls back cleanly to the unmodified reader path.
#[test]
fn large_rpr_with_many_wrapped_pieces_falls_back_to_base_reader() {
    let big_rpr = format!("<w:rPr>{}</w:rPr>", "<w:b/>".repeat(500));
    let pieces = "a<w:tab/>".repeat(600);
    let body = format!(r#"<w:p><w:r>{big_rpr}<w:t xml:space="preserve">{pieces}<w:p><w:r><w:t>NESTED</w:t></w:r></w:p></w:t></w:r></w:p>"#);
    let d = read(&package(&body)).expect("budget fallback must still read with base behaviour");
    let text = d.plain_text(StoryRef::Body);
    assert_eq!(text, "a".repeat(600), "direct text preserved and nested element dropped by base reader fallback");
    assert!(!text.contains("NESTED"), "partial normalization must not leak nested paragraph");

    // Byte-budget exhaustion (large attribute value in rPr x many pieces) also falls back cleanly.
    let wide_rpr = format!(r#"<w:rPr><w:rStyle w:val="{}"/></w:rPr>"#, "S".repeat(40 * 1024));
    let wide_body = format!(
        r#"<w:p><w:r>{wide_rpr}<w:t xml:space="preserve">{}<w:p><w:r><w:t>NESTED</w:t></w:r></w:p></w:t></w:r></w:p>"#,
        "b<w:tab/>".repeat(500)
    );
    let d2 = read(&package(&wide_body)).expect("byte-budget fallback must still read with base behaviour");
    assert_eq!(d2.plain_text(StoryRef::Body), "b".repeat(500));
}

/// Flat OPC repair selects only WordprocessingML story parts and never rewrites `/customXml/*`
/// passthrough payloads, whether the main story is clean or itself needs repair.
#[test]
fn flat_opc_repair_preserves_custom_xml_payloads() {
    // Include single-quoted attributes, extra tag whitespace, explicit closing empty tags,
    // numeric character references, and comments so any tree re-serialization would alter bytes.
    let custom_payload = format!(
        r#"<root  kind='opaque'  {NS}><!-- keep --><empty></empty><w:r><w:t><w:p><w:r><w:t>App&#39;Payload</w:t></w:r></w:p></w:t></w:r></root>"#
    );
    let build_flat = |doc_body: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>
      <Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
        <Relationship Id="rIdC1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/>
      </Relationships>
    </pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData><w:document {NS}><w:body>{doc_body}</w:body></w:document></pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/customXml/item1.xml" pkg:contentType="application/xml">
    <pkg:xmlData>{custom_payload}</pkg:xmlData>
  </pkg:part>
</pkg:package>"#
        )
    };

    // Clean main story + customXml using w:r/w:t as application data: customXml stays byte-for-byte intact.
    let clean = build_flat(&p(&t("Clean body")));
    let d_clean = wordcraft_docx::read_xml(clean.as_bytes()).unwrap();
    assert_eq!(d_clean.plain_text(StoryRef::Body), "Clean body");
    let kept_clean_bytes = d_clean.passthrough.get("customXml/item1.xml").expect("customXml kept");
    let kept_clean = String::from_utf8(kept_clean_bytes.to_vec()).unwrap();
    assert!(kept_clean.contains("<w:t><w:p><w:r><w:t>App&#39;Payload</w:t></w:r></w:p></w:t>"), "customXml was rewritten: {kept_clean}");

    // Wrapped main story + customXml: main story recovers while customXml matches the unrepaired read byte-for-byte.
    let wrapped = build_flat(&format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, p(&t("Recovered body"))));
    let d_wrapped = wordcraft_docx::read_xml(wrapped.as_bytes()).unwrap();
    assert_eq!(d_wrapped.plain_text(StoryRef::Body), "Recovered body");
    let kept_wrapped_bytes = d_wrapped.passthrough.get("customXml/item1.xml").expect("customXml kept");
    assert_eq!(kept_wrapped_bytes.as_slice(), kept_clean_bytes.as_slice(), "unmodified Flat OPC payload bytes must match read without repair");
}

/// Undefined entities in a wrapped story part still produce an XML error instead of being dropped,
/// while predefined XML entities (`&amp;`) continue to allow recovery.
#[test]
fn wrapped_story_with_undefined_entity_preserves_parse_error() {
    let bad = format!(r#"<w:p><w:r><w:t>{}</w:t></w:r></w:p><w:p><w:r><w:t>before &missing; after</w:t></w:r></w:p>"#, p(&t("Wrapped")));
    assert!(matches!(read(&package(&bad)), Err(wordcraft_docx::DocxError::Xml(_))));

    let ok = format!(r#"<w:p><w:r><w:t>{}</w:t></w:r></w:p><w:p><w:r><w:t>A &amp; B</w:t></w:r></w:p>"#, p(&t("Wrapped")));
    let doc = read(&package(&ok)).unwrap();
    assert_eq!(doc.plain_text(StoryRef::Body), "Wrapped\nA & B");
}

/// OPC relationship-selected story parts (even with non-`.xml` suffixes like `.wml`) are repaired,
/// while unrelated `customXml/` parts remain untouched.
#[test]
fn relationship_selected_non_xml_story_part_is_repaired() {
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.wml"/></Relationships>"#;
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdC1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/></Relationships>"#;
    let body = format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, p(&t("From WML story")));
    let doc_xml = format!(r#"<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let custom_xml = format!(r#"<root {NS}><w:r><w:t><w:p><w:r><w:t>Opaque</w:t></w:r></w:p></w:t></w:r></root>"#);
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("_rels/.rels", rels.as_bytes()),
        ("word/_rels/document.wml.rels", doc_rels.as_bytes()),
        ("word/document.wml", doc_xml.as_bytes()),
        ("customXml/item1.xml", custom_xml.as_bytes()),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    let d = read(&zw.finish().unwrap()).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "From WML story");
    let kept = String::from_utf8(d.passthrough.get("customXml/item1.xml").expect("customXml kept").to_vec()).unwrap();
    assert!(kept.contains("<w:t><w:p><w:r><w:t>Opaque</w:t></w:r></w:p></w:t>"), "{kept}");
}

/// Story target discovery resolves percent-encoded relationship targets the same way as the reader:
/// literal stored part first, then percent-decoded part when the literal name is absent.
#[test]
fn percent_encoded_story_target_resolves_literal_then_decoded() {
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/My%20Story.wml"/></Relationships>"#;
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="My%20Header.wml"/></Relationships>"#;
    let body = format!(
        r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rIdH1"/></w:sectPr>"#,
        p(&t("Decoded story body"))
    );
    let doc_xml = format!(
        r#"<w:document {NS} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}</w:body></w:document>"#
    );
    let hdr_xml = format!(r#"<w:hdr {NS}><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:hdr>"#, p(&t("Decoded header")));

    // ZIP: literal `word/My%20Story.wml` absent -> resolves to stored `word/My Story.wml` and its header.
    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("_rels/.rels", rels.as_bytes()),
        ("word/_rels/My Story.wml.rels", doc_rels.as_bytes()),
        ("word/My Story.wml", doc_xml.as_bytes()),
        ("word/My Header.wml", hdr_xml.as_bytes()),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    let d_decoded = read(&zw.finish().unwrap()).unwrap();
    assert_eq!(d_decoded.plain_text(StoryRef::Body), "Decoded story body");
    let hid = d_decoded.last_section.headers.default.expect("default header");
    assert_eq!(d_decoded.plain_text(StoryRef::Part(hid)), "Decoded header");

    // ZIP: when literal `word/My%20Story.wml` IS present, literal wins over decoded.
    let literal_xml =
        format!(r#"<w:document {NS}><w:body><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:body></w:document>"#, p(&t("Literal story")));
    let mut zw_lit = craft_zip::Writer::new();
    for (name, bytes) in
        [("_rels/.rels", rels.as_bytes()), ("word/My%20Story.wml", literal_xml.as_bytes()), ("word/My Story.wml", doc_xml.as_bytes())]
    {
        zw_lit.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }
    let d_literal = read(&zw_lit.finish().unwrap()).unwrap();
    assert_eq!(d_literal.plain_text(StoryRef::Body), "Literal story");

    // Flat OPC: percent-encoded target resolves to decoded part name as well.
    let flat = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>{rels}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/My Story.wml" pkg:contentType="application/xml">
    <pkg:xmlData>{doc_xml}</pkg:xmlData>
  </pkg:part>
</pkg:package>"#
    );
    let d_flat = wordcraft_docx::read_xml(flat.as_bytes()).unwrap();
    assert_eq!(d_flat.plain_text(StoryRef::Body), "Decoded story body");
}

/// BOM-less UTF-16LE story XML is detected by the pre-scan and repaired.
#[test]
fn bomless_utf16le_wrapped_document_is_repaired() {
    let body = format!(r#"<w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p>"#, p(&t("UTF-16LE wrapped")));
    let doc = format!(r#"<w:document {NS}><w:body>{body}</w:body></w:document>"#);
    let mut utf16le = Vec::with_capacity(doc.len() * 2);
    for unit in doc.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    let mut zw = craft_zip::Writer::new();
    zw.add("_rels/.rels", ROOT_RELS.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    zw.add("word/document.xml", &utf16le, craft_zip::Compression::Deflated).unwrap();
    let d = read(&zw.finish().unwrap()).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "UTF-16LE wrapped");
}

/// Default-namespace `AlternateContent` / `Fallback` inside a table cell preserves block context
/// so wrapped paragraphs stay separate paragraphs instead of collapsing with a line break.
#[test]
fn default_namespace_alternate_content_preserves_block_context() {
    let cell_xml = format!(
        r#"<w:tc><AlternateContent xmlns="http://schemas.openxmlformats.org/markup-compatibility/2006"><Fallback><w:p><w:r><w:t>{}{}</w:t></w:r></w:p></Fallback></AlternateContent></w:tc>"#,
        p(&t("First")),
        p(&t("Second")),
    );
    let tbl = format!(r#"<w:tbl><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr>{cell_xml}</w:tr></w:tbl>"#);
    let d = read(&package(&tbl)).unwrap();
    let table = d.body[0].as_table().expect("table");
    let cell_paras: Vec<String> = table.rows[0].cells[0].blocks.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(cell_paras, vec!["First", "Second"]);
}

/// Synthesized line breaks in inline flattening derive their prefix from the enclosing run's own
/// name so a shadowed root alias never hides the break from the reader.
#[test]
fn inline_flatten_break_ignores_shadowed_root_wml_alias() {
    let doc = format!(
        r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:hyperlink xmlns:q="urn:foreign"><w:r><w:t>{}{}</w:t></w:r></w:hyperlink></w:p></w:body></w:document>"#,
        p(&t("A")),
        p(&t("B")),
    );
    let mut zw = craft_zip::Writer::new();
    zw.add("_rels/.rels", ROOT_RELS.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    zw.add("word/document.xml", doc.as_bytes(), craft_zip::Compression::Deflated).unwrap();
    let d = read(&zw.finish().unwrap()).unwrap();
    assert_eq!(d.plain_text(StoryRef::Body), "A\nB");
}

/// Paragraph-level markers (like `bookmarkStart`) buffered before a wrapped run are classified in
/// their paragraph namespace scope even when `<w:t>` rebinds the marker's prefix.
#[test]
fn buffered_marker_is_classified_in_paragraph_scope() {
    let body = format!(
        r#"<w:p xmlns:q="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><q:bookmarkStart w:id="0" w:name="bm"/><w:r><w:t xmlns:q="urn:foreign">{}</w:t></w:r><q:bookmarkEnd w:id="0"/></w:p>"#,
        p(&t("Marked")),
    );
    let d = read(&package(&body)).unwrap();
    let paras: Vec<String> = d.body.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(paras, vec!["Marked"], "marker-only prefix must not create an empty paragraph");
    assert!(d.bookmarks().iter().any(|(name, _)| name == "bm"), "bookmark must survive");
}

/// Non-breaking spaces (U+00A0) are content, not XML indentation, and are preserved even when
/// `xml:space="preserve"` is absent.
#[test]
fn non_breaking_space_is_not_discarded_as_xml_indentation() {
    let block_body = format!(r#"<w:p><w:r><w:t>{}{}</w:t></w:r></w:p>"#, "\u{00A0}", p(&t("After")));
    let d_block = read(&package(&block_body)).unwrap();
    let paras: Vec<String> = d_block.body.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(paras, vec!["\u{00A0}", "After"]);

    let inline_body = format!(r#"<w:p><w:hyperlink><w:r><w:t><w:p>{}{}</w:p></w:t></w:r></w:hyperlink></w:p>"#, "\u{00A0}", t("Inline"));
    let d_inline = read(&package(&inline_body)).unwrap();
    assert_eq!(d_inline.plain_text(StoryRef::Body), "\u{00A0}Inline");
}

/// Splitting a paragraph with `w:sectPr` keeps exactly one section boundary on the last resulting
/// paragraph while still copying ordinary paragraph formatting.
#[test]
fn split_paragraph_keeps_single_section_boundary_on_last_paragraph() {
    let body = format!(
        r#"<w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:pPr><w:r><w:t xml:space="preserve">Before{}After</w:t></w:r></w:p>{}"#,
        p(&t("Middle")),
        p(&t("Next")),
    );
    let d = read(&package(&body)).unwrap();
    let paras: Vec<_> = d.body.iter().map(|b| b.as_para().expect("para")).collect();
    let texts: Vec<String> = paras.iter().map(|p| p.plain_text()).collect();
    assert_eq!(texts, vec!["Before", "Middle", "After", "Next"]);
    let section_indices: Vec<usize> = paras.iter().enumerate().filter(|(_, p)| p.section.is_some()).map(|(i, _)| i).collect();
    assert_eq!(section_indices, vec![2], "only the last split paragraph may carry w:sectPr");
    for (idx, para) in paras.iter().enumerate().take(3) {
        assert_eq!(para.props.align, Some(wordcraft_doc::props::Align::Center), "para {idx} keeps ordinary pPr formatting");
    }

    // Without trailing text, the lifted paragraph itself is the last resulting paragraph and keeps
    // both its own explicit pPr formatting and the single original section boundary.
    let no_after = format!(
        r#"<w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:pPr><w:r><w:t xml:space="preserve">Before<w:p><w:pPr><w:jc w:val="right"/></w:pPr>{}</w:p></w:t></w:r></w:p>{}"#,
        t("Last"),
        p(&t("Next")),
    );
    let d2 = read(&package(&no_after)).unwrap();
    let paras2: Vec<_> = d2.body.iter().map(|b| b.as_para().expect("para")).collect();
    assert_eq!(paras2.iter().map(|p| p.plain_text()).collect::<Vec<_>>(), vec!["Before", "Last", "Next"]);
    let sec2: Vec<usize> = paras2.iter().enumerate().filter(|(_, p)| p.section.is_some()).map(|(i, _)| i).collect();
    assert_eq!(sec2, vec![1], "lifted last paragraph carries the single section boundary");
    assert_eq!(paras2[0].props.align, Some(wordcraft_doc::props::Align::Center));
    assert_eq!(paras2[1].props.align, Some(wordcraft_doc::props::Align::Right));
}

/// When the last lifted paragraph already has its own `w:sectPr`, both explicit section boundaries
/// survive: the lifted paragraph keeps its own section properties and a trailing paragraph carries
/// the original enclosing paragraph's section boundary.
#[test]
fn split_paragraph_keeps_both_section_boundaries_when_lifted_last_para_has_sect_pr() {
    let body = format!(
        r#"<w:p><w:pPr><w:jc w:val="center"/><w:sectPr><w:pgSz w:w="12240" w:h="15840"/></w:sectPr></w:pPr><w:r><w:t xml:space="preserve">Before<w:p><w:pPr><w:sectPr><w:pgSz w:w="15840" w:h="12240" w:orient="landscape"/></w:sectPr></w:pPr>{}</w:p></w:t></w:r></w:p>{}"#,
        t("Landscape"),
        p(&t("After")),
    );
    let d = read(&package(&body)).unwrap();
    let paras: Vec<_> = d.body.iter().map(|b| b.as_para().expect("para")).collect();
    assert_eq!(paras.iter().map(|p| p.plain_text()).collect::<Vec<_>>(), vec!["Before", "Landscape", "", "After"]);
    let section_indices: Vec<usize> = paras.iter().enumerate().filter(|(_, p)| p.section.is_some()).map(|(i, _)| i).collect();
    assert_eq!(section_indices, vec![1, 2], "both the lifted paragraph's and the original paragraph's section boundaries must survive");
    let inner_sec = paras[1].section.as_ref().expect("lifted section");
    let outer_sec = paras[2].section.as_ref().expect("trailing original section");
    assert!(inner_sec.landscape && inner_sec.page_w > inner_sec.page_h, "lifted paragraph keeps its landscape section");
    assert!(!outer_sec.landscape && outer_sec.page_h > outer_sec.page_w, "trailing paragraph preserves the original portrait section");
}

/// Lifting an element whose combined attributes and inherited namespace declarations would exceed
/// the reader's 1,024-attribute limit aborts normalization so the reader opens the original input
/// instead of failing with `DocxError::Limit`.
#[test]
fn lifted_element_over_attr_limit_falls_back_to_original_input() {
    let mut inner_attrs = String::new();
    for i in 0..512 {
        inner_attrs.push_str(&format!(r#" a{i}="{i}""#));
    }
    let mut ns_512 = String::new();
    for i in 0..512 {
        ns_512.push_str(&format!(r#" xmlns:n{i}="urn:n{i}""#));
    }
    let ns_513 = format!(r#"{ns_512} xmlns:n512="urn:n512""#);

    // 512 ordinary attrs + 513 xmlns decls = 1,025 > 1,024 -> falls back cleanly to original input.
    let over_body = format!(r#"<w:p><w:r><w:t{ns_513}>Direct<w:p{inner_attrs}><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>"#);
    let d_over = read(&package(&over_body)).expect("over-limit lift must fall back to original input, not Limit error");
    assert_eq!(d_over.plain_text(StoryRef::Body), "Direct");

    // 512 ordinary attrs + 512 xmlns decls = 1,024 <= 1,024 -> normalizes and recovers lifted text.
    let exact_body = format!(r#"<w:p><w:r><w:t{ns_512}>Direct<w:p{inner_attrs}><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>"#);
    let d_exact = read(&package(&exact_body)).expect("exact 1,024-attr lift must succeed");
    assert_eq!(d_exact.plain_text(StoryRef::Body), "Direct\nLifted");
}

/// `mc:AlternateContent` directly inside `<w:t>` recovers text from only the selected branch
/// (never concatenating both `mc:Choice` and `mc:Fallback`), across raw text, run-child, inline,
/// and block shapes, for both supported and unsupported `Requires` prefixes.
#[test]
fn alternate_content_inside_text_recovers_only_selected_branch() {
    let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:future="urn:future-word""#;

    // 1. Plain text directly inside Choice/Fallback (fallback text-extraction path): no duplication.
    let plain_choice = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14">Shared sentence</mc:Choice><mc:Fallback>Shared sentence</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&plain_choice)).unwrap().plain_text(StoryRef::Body), "Shared sentence");

    let plain_fallback = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="future">Future text</mc:Choice><mc:Fallback>Fallback text</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&plain_fallback)).unwrap().plain_text(StoryRef::Body), "Fallback text");

    // 2. Run-child `<w:t>` inside Choice/Fallback: preserved inside `<w:r>` so reader selects one branch.
    let run_child_choice = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Choice run child</w:t></mc:Choice><mc:Fallback><w:t>Fallback run child</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&run_child_choice)).unwrap().plain_text(StoryRef::Body), "Choice run child");

    let run_child_fallback = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="future"><w:t>Future run child</w:t></mc:Choice><mc:Fallback><w:t>Fallback run child</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&run_child_fallback)).unwrap().plain_text(StoryRef::Body), "Fallback run child");

    // 3. Inline `<w:r>` inside Choice/Fallback: preserved at paragraph level with inherited outer `<w:rPr>`.
    let inline_choice = format!(
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:r><w:t>Choice run</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>Fallback run</w:t></w:r></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    let d_inline = read(&package(&inline_choice)).unwrap();
    assert_eq!(d_inline.plain_text(StoryRef::Body), "Choice run");
    assert_eq!(d_inline.body[0].as_para().expect("para").runs[0].props.bold, Some(true));

    let inline_fallback = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="future"><w:r><w:t>Future run</w:t></w:r></mc:Choice><mc:Fallback><w:r><w:t>Fallback run</w:t></w:r></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&inline_fallback)).unwrap().plain_text(StoryRef::Body), "Fallback run");

    // 4. Block `<w:p>` inside Choice/Fallback: lifted to block level so reader selects one branch.
    let block_choice = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:p><w:r><w:t>Choice para</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Fallback para</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&block_choice)).unwrap().plain_text(StoryRef::Body), "Choice para");

    let block_fallback = format!(
        r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="future"><w:p><w:r><w:t>Future para</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Fallback para</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    assert_eq!(read(&package(&block_fallback)).unwrap().plain_text(StoryRef::Body), "Fallback para");
}

/// In an inline context (such as a hyperlink), a selected `mc:AlternateContent` block branch sends
/// its paragraphs through paragraph flattening with branch namespace scope (keeping `<w:br/>`
/// breaks and run formatting), while a block container like a table cell keeps block-lifting.
#[test]
fn inline_mc_block_branch_preserves_breaks_and_formatting_while_cell_lifts_blocks() {
    let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml" xmlns:future="urn:future-word""#;
    let w_ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

    // Choice-selected two-paragraph block branch inside a hyperlink (with branch-scoped alias):
    // preserves paragraph break and distinct run formatting (bold A, plain B).
    let link_choice = format!(
        r#"<w:p><w:hyperlink><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14" xmlns:q="{w_ns}"><q:p><q:r><q:rPr><q:b/></q:rPr><q:t>A</q:t></q:r></q:p><q:p><q:r><q:t>B</q:t></q:r></q:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Fallback</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:hyperlink></w:p>"#
    );
    let d_choice = read(&package(&link_choice)).unwrap();
    assert_eq!(d_choice.plain_text(StoryRef::Body), "A\nB");
    let para = d_choice.body[0].as_para().expect("hyperlink paragraph");
    let off_a = para.text.find('A').expect("char A");
    let off_b = para.text.find('B').expect("char B");
    assert_eq!(para.props_of_char(off_a).bold, Some(true), "first paragraph bold formatting must survive");
    assert_ne!(para.props_of_char(off_b).bold, Some(true), "second paragraph must remain plain");

    // Fallback-selected block branch inside a hyperlink also preserves breaks and formatting.
    let link_fallback = format!(
        r#"<w:p><w:hyperlink><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="future"><w:p><w:r><w:t>Future</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:rPr><w:i/></w:rPr><w:t>X</w:t></w:r></w:p><w:p><w:r><w:t>Y</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:hyperlink></w:p>"#
    );
    let d_fallback = read(&package(&link_fallback)).unwrap();
    assert_eq!(d_fallback.plain_text(StoryRef::Body), "X\nY");
    let p_fb = d_fallback.body[0].as_para().expect("fallback hyperlink paragraph");
    let off_x = p_fb.text.find('X').expect("char X");
    let off_y = p_fb.text.find('Y').expect("char Y");
    assert_eq!(p_fb.props_of_char(off_x).italic, Some(true));
    assert_ne!(p_fb.props_of_char(off_y).italic, Some(true));

    // In a table cell (block container), the same AlternateContent lifts to separate paragraphs.
    let cell_body = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:p><w:r><w:rPr><w:b/></w:rPr><w:t>A</w:t></w:r></w:p><w:p><w:r><w:t>B</w:t></w:r></w:p></mc:Choice><mc:Fallback><w:p><w:r><w:t>Fallback</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
    );
    let d_cell = read(&package(&cell_body)).unwrap();
    let table = d_cell.body[0].as_table().expect("table");
    let cell_paras: Vec<_> = table.rows[0].cells[0].blocks.iter().map(|b| b.as_para().expect("cell para")).collect();
    assert_eq!(cell_paras.iter().map(|p| p.plain_text()).collect::<Vec<_>>(), vec!["A", "B"]);
    assert_eq!(cell_paras[0].runs[0].props.bold, Some(true));
    assert_ne!(cell_paras[1].runs[0].props.bold, Some(true));
}

/// A large unselected `mc:Fallback` branch does not exhaust the property-inheritance budget and
/// cancel recovery of a small selected `mc:Choice` branch.
#[test]
fn mc_large_unselected_fallback_does_not_abort_choice_repair() {
    let mc =
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
    let big_ppr = format!(r#"<w:pPr><w:jc w:val="center"/>{}</w:pPr>"#, "<w:keepNext/>".repeat(500));
    let huge_fallback = "<w:p><w:r><w:t>Unused</w:t></w:r></w:p>".repeat(600);
    let body = format!(
        r#"<w:p>{big_ppr}<w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:p><w:r><w:t>Choice ok</w:t></w:r></w:p></mc:Choice><mc:Fallback>{huge_fallback}</mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    let d = read(&package(&body)).expect("selected Choice must recover despite large unselected Fallback");
    let para = d.body[0].as_para().expect("lifted Choice paragraph");
    assert_eq!(para.plain_text(), "Choice ok");
    assert_eq!(para.props.align, Some(wordcraft_doc::props::Align::Center));
}

/// Flat OPC stories stored in `<pkg:binaryData>` (both main document and relationship-selected
/// headers, including when `.rels` itself is base64-encoded) are repaired, while unrelated
/// `<pkg:binaryData>` parts stay byte-for-byte unchanged.
#[test]
fn flat_opc_binary_data_stories_are_repaired_and_unrelated_binary_parts_stay_intact() {
    use base64::Engine as _;

    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/><Relationship Id="rIdC1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/customXml" Target="../customXml/item1.xml"/></Relationships>"#;
    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rIdH1"/></w:sectPr></w:body></w:document>"#,
        p(&t("Binary main story"))
    );
    let hdr_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:hdr {NS}><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:hdr>"#,
        p(&t("Binary header story"))
    );
    let custom_xml = format!(r#"<custom {NS}><w:t>{}</w:t></custom>"#, p(&t("Keep untouched")));

    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    let flat = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
  <pkg:part pkg:name="/word/header1.xml" pkg:contentType="application/xml">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
  <pkg:part pkg:name="/customXml/item1.xml" pkg:contentType="application/xml">
    <pkg:binaryData>{}</pkg:binaryData>
  </pkg:part>
</pkg:package>"#,
        b64(rels.as_bytes()),
        b64(doc_rels.as_bytes()),
        b64(doc_xml.as_bytes()),
        b64(hdr_xml.as_bytes()),
        b64(custom_xml.as_bytes()),
    );

    let d = wordcraft_docx::read_xml(flat.as_bytes()).expect("Flat OPC binaryData document must open");
    assert_eq!(d.plain_text(StoryRef::Body), "Binary main story");
    let hid = d.last_section.headers.default.expect("default header");
    assert_eq!(d.plain_text(StoryRef::Part(hid)), "Binary header story");
    let kept = String::from_utf8(d.passthrough.get("customXml/item1.xml").expect("customXml kept").to_vec()).unwrap();
    assert_eq!(kept, custom_xml, "unrelated binaryData XML part must stay byte-for-byte intact");
}

/// A block-level `mc:AlternateContent` whose unselected `mc:Fallback` contains a budget-exhausting
/// wrapped run must not discard the repair of the selected `mc:Choice` branch.
#[test]
fn block_mc_unselected_fallback_wrap_preserves_choice_repair() {
    let mc =
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
    let big_rpr = format!("<w:rPr>{}</w:rPr>", "<w:b/>".repeat(500));
    let fallback_wrap = format!("<w:p><w:r>{big_rpr}<w:t>{}</w:t></w:r></w:p>", "x<w:tab/>".repeat(600));
    let body = format!(
        r#"<mc:AlternateContent {mc}><mc:Choice Requires="w14"><w:p><w:r><w:t>{}</w:t></w:r></w:p></mc:Choice><mc:Fallback>{fallback_wrap}</mc:Fallback></mc:AlternateContent>"#,
        p(&t("Choice recovered"))
    );
    let d = read(&package(&body)).expect("Choice must recover despite wrapped Fallback bomb");
    assert_eq!(d.plain_text(StoryRef::Body), "Choice recovered");
}

/// Wrapped text inside a selected `mc:AlternateContent` run-child branch (e.g.
/// `<mc:Choice><w:t><w:r><w:t>X</w:t></w:r></w:t></mc:Choice>`) is repaired so the reader does
/// not drop `X`, while preserving outer run formatting.
#[test]
fn mc_run_child_branch_with_wrapped_text_recovers_inner_run() {
    let mc =
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;
    let body = format!(
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Pre<w:r><w:t>X</w:t></w:r>Post</w:t></mc:Choice><mc:Fallback><w:t>FB</w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p>"#
    );
    let d = read(&package(&body)).expect("wrapped run-child MC must read");
    assert_eq!(d.plain_text(StoryRef::Body), "PreXPost");
    let para = d.body[0].as_para().expect("para");
    let off_x = para.text.find('X').expect("X");
    assert_eq!(para.props_of_char(off_x).bold, Some(true), "X must inherit outer bold");
}

/// Inherited run properties descend through `<w:hyperlink>` (respecting hyperlink namespace scope)
/// so unformatted hyperlink runs inherit outer formatting while runs with explicit `<w:rPr>` keep
/// their own formatting.
#[test]
fn inherited_run_props_descend_through_hyperlinks_without_overriding_explicit_rpr() {
    let w_ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let body = format!(
        r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:p><w:r><w:t>A</w:t></w:r><q:hyperlink xmlns:w="urn:shadow" xmlns:q="{w_ns}"><q:r><q:t>B</q:t></q:r><q:r><q:rPr><q:i/></q:rPr><q:t>C</q:t></q:r></q:hyperlink></w:p></w:t></w:r></w:p>"#
    );
    let d = read(&package(&body)).expect("lifted paragraph with hyperlink must read");
    assert_eq!(d.plain_text(StoryRef::Body), "ABC");
    let para = d.body[0].as_para().expect("para");
    let off_a = para.text.find('A').expect("A");
    let off_b = para.text.find('B').expect("B");
    let off_c = para.text.find('C').expect("C");
    assert_eq!(para.props_of_char(off_a).bold, Some(true), "direct run A inherits bold");
    assert_eq!(para.props_of_char(off_b).bold, Some(true), "unformatted hyperlink run B inherits bold even when hyperlink shadows w:");
    assert_eq!(para.props_of_char(off_c).italic, Some(true), "explicitly italic hyperlink run C keeps italic");
    assert_ne!(para.props_of_char(off_c).bold, Some(true), "explicitly formatted hyperlink run C must not be overridden by outer bold");

    // Inline `<w:hyperlink>` directly inside `<w:t>` also propagates outer bold to unformatted runs only.
    let inline_body = r#"<w:p><w:r><w:rPr><w:b/></w:rPr><w:t><w:hyperlink><w:r><w:t>D</w:t></w:r><w:r><w:rPr><w:i/></w:rPr><w:t>E</w:t></w:r></w:hyperlink></w:t></w:r></w:p>"#;
    let d_inline = read(&package(inline_body)).expect("inline hyperlink must read");
    assert_eq!(d_inline.plain_text(StoryRef::Body), "DE");
    let p_inline = d_inline.body[0].as_para().expect("inline para");
    let off_d = p_inline.text.find('D').expect("D");
    let off_e = p_inline.text.find('E').expect("E");
    assert_eq!(p_inline.props_of_char(off_d).bold, Some(true));
    assert_eq!(p_inline.props_of_char(off_e).italic, Some(true));
    assert_ne!(p_inline.props_of_char(off_e).bold, Some(true));
}

/// Custom footnote and endnote marks (`w:customMarkFollows` + following `<w:t>`) stay in the same
/// run as their reference when an adjacent `<w:t>` in the run needs inline or block repair.
#[test]
fn custom_note_mark_stays_paired_with_reference_when_adjacent_text_is_repaired() {
    use wordcraft_doc::InlineObject;
    use wordcraft_doc::para::NoteKind;

    let footnotes = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p><w:r><w:t>Foot body</w:t></w:r></w:p></w:footnote></w:footnotes>"#);
    let endnotes = format!(r#"<w:endnotes {NS}><w:endnote w:id="1"><w:p><w:r><w:t>End body</w:t></w:r></w:p></w:endnote></w:endnotes>"#);
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdF1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rIdE1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/></Relationships>"#;

    // 1. Inline repair: custom footnote reference + `*` before a wrapped `<w:t>`, and a second
    //    custom footnote reference + `**` after a wrapped `<w:t>` in the same run.
    // 2. Block-lift repair: custom endnote reference + `†` before a block-wrapped `<w:t><w:p>...</w:p></w:t>`.
    let body = concat!(
        r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*</w:t><w:t>a<w:tab/>b</w:t><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*</w:t><w:t>*</w:t></w:r></w:p>"#,
        r#"<w:p><w:r><w:endnoteReference w:id="1" w:customMarkFollows="1"/><w:t>†</w:t><w:t><w:p><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>"#,
    );
    let doc_xml = format!(r#"<w:document {NS}><w:body>{body}</w:body></w:document>"#);

    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/footnotes.xml", footnotes.as_bytes()),
        ("word/endnotes.xml", endnotes.as_bytes()),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }

    let d = read(&zw.finish().unwrap()).expect("document with custom note marks must read");
    assert_eq!(d.body.len(), 3, "inline para + custom endnote para + lifted para");

    let p0 = d.body[0].as_para().expect("first para");
    assert_eq!(p0.plain_text(), "a\tb", "custom marks must not leak into paragraph text");
    let p0_notes: Vec<_> = p0
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::NoteRef { kind, custom, .. } => Some((*kind, custom.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(p0_notes, vec![(NoteKind::Footnote, "*"), (NoteKind::Footnote, "**")]);

    let p1 = d.body[1].as_para().expect("endnote para");
    assert_eq!(p1.plain_text(), "", "endnote custom mark must stay on the reference, not in plain text");
    let p1_notes: Vec<_> = p1
        .objects
        .iter()
        .filter_map(|o| match o {
            InlineObject::NoteRef { kind, custom, .. } => Some((*kind, custom.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(p1_notes, vec![(NoteKind::Endnote, "†")]);

    let p2 = d.body[2].as_para().expect("lifted para");
    assert_eq!(p2.plain_text(), "Lifted");
}

/// When a custom footnote/endnote reference (`w:customMarkFollows="1"`) is immediately followed by
/// a `<w:t>` that itself contains nested elements (inline, block-lift, or MC run-child), all of
/// the mark-bearing tag's significant direct text groups (leading, split across elements,
/// trailing-only, or coalesced with CDATA) stay attached to the reference while recovered child
/// content emits normally, XML indentation without `xml:space="preserve"` is dropped, an earlier
/// unwrapped mark guards the next tag, and `w:customMarkFollows="0"` does not consume text.
#[test]
fn custom_note_mark_stays_attached_when_mark_bearing_text_tag_needs_repair() {
    use wordcraft_doc::InlineObject;
    use wordcraft_doc::para::NoteKind;

    let footnotes = format!(r#"<w:footnotes {NS}><w:footnote w:id="1"><w:p><w:r><w:t>Foot body</w:t></w:r></w:p></w:footnote></w:footnotes>"#);
    let endnotes = format!(r#"<w:endnotes {NS}><w:endnote w:id="1"><w:p><w:r><w:t>End body</w:t></w:r></w:p></w:endnote></w:endnotes>"#);
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdF1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/footnotes" Target="footnotes.xml"/><Relationship Id="rIdE1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/endnotes" Target="endnotes.xml"/></Relationships>"#;
    let mc =
        r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml""#;

    let body = format!(
        concat!(
            // Inline matrix: leading (*E), split (*E†), trailing-only (E*), CDATA (*<![CDATA[†]]>E), indentation filtering
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*<w:r><w:t>X</w:t></w:r></w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*<w:r><w:t>X</w:t></w:r>†</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t><w:r><w:t>X</w:t></w:r>*</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*<![CDATA[†]]><w:r><w:t>X</w:t></w:r></w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>  <w:r><w:t>Indent</w:t></w:r>*<w:r><w:t>2</w:t></w:r>  </w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t xml:space="preserve"> <w:r><w:t>Sp</w:t></w:r>*</w:t></w:r></w:p>"#,
            // Block-lift: leading, split, trailing-only
            r#"<w:p><w:r><w:endnoteReference w:id="1" w:customMarkFollows="1"/><w:t>†<w:p><w:r><w:t>Lifted</w:t></w:r></w:p></w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:endnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*<w:p><w:r><w:t>LiftedSplit</w:t></w:r></w:p>†</w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:endnoteReference w:id="1" w:customMarkFollows="1"/><w:t><w:p><w:r><w:t>LiftedTrail</w:t></w:r></w:p>†</w:t></w:r></w:p>"#,
            // Selected MC run-child: leading, split, trailing-only
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>‡<w:r><w:t>MC</w:t></w:r></w:t></mc:Choice></mc:AlternateContent></w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*<w:r><w:t>MCSplit</w:t></w:r>‡</w:t></mc:Choice></mc:AlternateContent></w:t></w:r></w:p>"#,
            r#"<w:p><w:r><w:t {mc}><mc:AlternateContent><mc:Choice Requires="w14"><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t><w:r><w:t>MCTrail</w:t></w:r>‡</w:t></mc:Choice></mc:AlternateContent></w:t></w:r></w:p>"#,
            // Guard: earlier unwrapped mark leaves following repaired w:t as ordinary body text
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="1"/><w:t>*</w:t><w:t>A<w:r><w:t>B</w:t></w:r>C</w:t></w:r></w:p>"#,
            // Disabled customMarkFollows="0" leaves split direct text in body text
            r#"<w:p><w:r><w:footnoteReference w:id="1" w:customMarkFollows="0"/><w:t>*<w:r><w:t>Plain</w:t></w:r>†</w:t></w:r></w:p>"#,
        ),
        mc = mc
    );
    let doc_xml = format!(r#"<w:document {NS}><w:body>{body}</w:body></w:document>"#);

    let mut zw = craft_zip::Writer::new();
    for (name, bytes) in [
        ("_rels/.rels", ROOT_RELS.as_bytes()),
        ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
        ("word/document.xml", doc_xml.as_bytes()),
        ("word/footnotes.xml", footnotes.as_bytes()),
        ("word/endnotes.xml", endnotes.as_bytes()),
    ] {
        zw.add(name, bytes, craft_zip::Compression::Deflated).unwrap();
    }

    let assert_doc = |d: &Document, phase: &str| {
        let notes_of = |p: &wordcraft_doc::para::Paragraph| -> Vec<(NoteKind, String)> {
            p.objects
                .iter()
                .filter_map(|o| match o {
                    InlineObject::NoteRef { kind, custom, .. } => Some((*kind, custom.clone())),
                    _ => None,
                })
                .collect()
        };

        let expected: &[(&str, &[(NoteKind, &str)])] = &[
            ("X", &[(NoteKind::Footnote, "*")]),
            ("X", &[(NoteKind::Footnote, "*†")]),
            ("X", &[(NoteKind::Footnote, "*")]),
            ("X", &[(NoteKind::Footnote, "*†")]),
            ("Indent2", &[(NoteKind::Footnote, "*")]),
            ("Sp", &[(NoteKind::Footnote, " *")]),
            ("", &[(NoteKind::Endnote, "†")]),
            ("Lifted", &[]),
            ("", &[(NoteKind::Endnote, "*†")]),
            ("LiftedSplit", &[]),
            ("", &[(NoteKind::Endnote, "†")]),
            ("LiftedTrail", &[]),
            ("MC", &[(NoteKind::Footnote, "‡")]),
            ("MCSplit", &[(NoteKind::Footnote, "*‡")]),
            ("MCTrail", &[(NoteKind::Footnote, "‡")]),
            ("ABC", &[(NoteKind::Footnote, "*")]),
            ("*Plain†", &[(NoteKind::Footnote, "")]),
        ];
        assert_eq!(d.body.len(), expected.len(), "{phase}: paragraph count");
        for (i, (want_text, want_notes)) in expected.iter().enumerate() {
            let p = d.body[i].as_para().unwrap_or_else(|| panic!("{phase}: p{i}"));
            assert_eq!(p.plain_text(), *want_text, "{phase}: p{i} plain_text");
            let want_owned: Vec<(NoteKind, String)> = want_notes.iter().map(|(k, s)| (*k, (*s).to_string())).collect();
            assert_eq!(notes_of(p), want_owned, "{phase}: p{i} notes");
        }
    };

    let d = read(&zw.finish().unwrap()).expect("document must read");
    assert_doc(&d, "import");

    let saved = write(&d).expect("document must save");
    let reopened = read(&saved).expect("saved document must reopen");
    assert_doc(&reopened, "reopen");
}

/// Flat OPC `<pkg:binaryData>` stories whose base64 text is split by ignored nested elements
/// (such as `<x/>` or `<x>ignored</x>`) still repair the wrapped main story while excluding bytes
/// inside the nested elements.
#[test]
fn flat_opc_binary_story_with_ignored_nested_elements_repairs_wrapped_text() {
    use base64::Engine as _;

    let doc_xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><w:document {NS}><w:body><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:body></w:document>"#,
        p(&t("Split binary story"))
    );
    let b64 = base64::engine::general_purpose::STANDARD.encode(doc_xml.as_bytes());
    let split = (b64.len() / 8) * 4;
    let (head, tail) = b64.split_at(split);
    let injected = format!("{head}<x/><y a=\"1&gt;2\">AAAA<![CDATA[BBBB]]>&ignored;</y>{tail}");

    let flat = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>{ROOT_RELS}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:binaryData>{injected}</pkg:binaryData>
  </pkg:part>
</pkg:package>"#
    );

    let d = wordcraft_docx::read_xml(flat.as_bytes()).expect("Flat OPC binary story with nested element must open");
    assert_eq!(d.plain_text(StoryRef::Body), "Split binary story");
}

/// A Flat OPC `pkg:part` without any payload element does not reserve its part name, so a later
/// `pkg:part` with the same name is still repaired; an explicit empty `<pkg:xmlData/>` still
/// reserves the name because the unpacker stores it as an empty part.
#[test]
fn flat_opc_dataless_part_does_not_shadow_later_story_while_empty_xmldata_still_reserves_name() {
    let doc_rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rIdH1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#;
    let doc_xml = format!(
        r#"<w:document {NS} xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p><w:sectPr><w:headerReference w:type="default" r:id="rIdH1"/></w:sectPr></w:body></w:document>"#,
        p(&t("Second part recovered"))
    );
    let hdr_xml = format!(r#"<w:hdr {NS}><w:p><w:r><w:t xml:space="preserve">{}</w:t></w:r></w:p></w:hdr>"#, p(&t("Shadowed header")));

    let flat = format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>{ROOT_RELS}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/_rels/document.xml.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>{doc_rels}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/xml"/>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml">
    <pkg:xmlData>{doc_xml}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/header1.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml">
    <pkg:xmlData/>
  </pkg:part>
  <pkg:part pkg:name="/word/header1.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml">
    <pkg:xmlData>{hdr_xml}</pkg:xmlData>
  </pkg:part>
</pkg:package>"#
    );

    let d = wordcraft_docx::read_xml(flat.as_bytes()).expect("Flat OPC must open");
    assert_eq!(d.plain_text(StoryRef::Body), "Second part recovered");
    if let Some(hid) = d.last_section.headers.default {
        assert_eq!(d.plain_text(StoryRef::Part(hid)), "", "explicit empty xmlData must reserve header1.xml");
    }
}

/// Flat OPC repair selects `mc:AlternateContent` branches using only the outer `xmlns` declarations
/// that `craft_docx::flat::ns_decls` actually hoists: an unhoisted part-level override containing
/// `"` does not shadow an inherited package feature alias, and a feature alias within the 256-decl
/// cap selects `mc:Choice`.
#[test]
fn flat_opc_mc_branch_selection_matches_hoisted_namespace_scope() {
    let mut padding = String::new();
    for i in 0..252 {
        padding.push_str(&format!(r#" xmlns:p{i}="urn:pad:{i}""#));
    }
    let build_flat = |pkg_extra: &str, part_extra: &str| {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<pkg:package xmlns:pkg="http://schemas.microsoft.com/office/2006/xmlPackage" xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006"{pkg_extra} xmlns:w14="http://schemas.microsoft.com/office/word/2010/wordml">
  <pkg:part pkg:name="/_rels/.rels" pkg:contentType="application/vnd.openxmlformats-package.relationships+xml">
    <pkg:xmlData>{ROOT_RELS}</pkg:xmlData>
  </pkg:part>
  <pkg:part pkg:name="/word/document.xml" pkg:contentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"{part_extra}>
    <pkg:xmlData><w:document><w:body><w:p><w:r><w:t><mc:AlternateContent><mc:Choice Requires="w14"><w:t>Pre<w:r><w:t>Choice</w:t></w:r></w:t></mc:Choice><mc:Fallback><w:t>Pre<w:r><w:t>Fallback</w:t></w:r></w:t></mc:Fallback></mc:AlternateContent></w:t></w:r></w:p></w:body></w:document></pkg:xmlData>
  </pkg:part>
</pkg:package>"#
        )
    };

    // Alias at the 256th eligible declaration slot is hoisted and selects Choice.
    let d_in_cap = wordcraft_docx::read_xml(build_flat(&padding, "").as_bytes()).expect("in-cap Flat OPC must open");
    assert_eq!(d_in_cap.plain_text(StoryRef::Body), "PreChoice", "alias within 256-decl hoist cap must select Choice");

    // Part-level `xmlns:w14='urn:bad"quote'` is dropped by `flat::ns_decls`, so the unpacker still
    // hoists the package's `xmlns:w14` and repair must select Choice rather than Fallback.
    let d_quoted_override =
        wordcraft_docx::read_xml(build_flat("", r#" xmlns:w14='urn:bad"quote'"#).as_bytes()).expect("quoted override Flat OPC must open");
    assert_eq!(d_quoted_override.plain_text(StoryRef::Body), "PreChoice", "unhoisted part-level override must not shadow package alias");
}

/// A wrapped `w:sdt` in a table cell whose `w:sdtContent` holds a paragraph inside the selected
/// `mc:AlternateContent` branch is classified as a block SDT and lifted to cell level, while an
/// SDT whose selected branch holds only runs stays inline inside its paragraph.
#[test]
fn wrapped_sdt_with_mc_alternate_content_classifies_block_vs_inline_from_selected_branch() {
    let mc = r#"xmlns:mc="http://schemas.openxmlformats.org/markup-compatibility/2006" xmlns:future="urn:future-word""#;

    // 1. Block SDT: selected mc:Fallback contains `<w:p>` inside a table cell.
    let block_sdt = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t {mc}><w:sdt><w:sdtPr><w:alias w:val="CellBlock"/></w:sdtPr><w:sdtContent><mc:AlternateContent><mc:Choice Requires="future"><w:r><w:t>Future</w:t></w:r></mc:Choice><mc:Fallback><w:p><w:r><w:t>Cell fallback para</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:sdtContent></w:sdt></w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
    );
    let d_blk = read(&package(&block_sdt)).expect("table cell with MC block SDT must open");
    let tbl_blk = d_blk.body[0].as_table().expect("table");
    let blk_paras: Vec<_> = tbl_blk.rows[0].cells[0].blocks.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(blk_paras, vec!["Cell fallback para"]);

    // 2. Inline SDT: selected mc:Choice (`w14`) contains only `<w:r>`, surrounded by text in the same paragraph.
    let inline_sdt = format!(
        r#"<w:tbl><w:tblGrid><w:gridCol w:w="3000"/></w:tblGrid><w:tr><w:tc><w:p><w:r><w:t {mc}>Before <w:sdt><w:sdtPr><w:alias w:val="CellInline"/></w:sdtPr><w:sdtContent><mc:AlternateContent><mc:Choice Requires="w14"><w:r><w:t>inline</w:t></w:r></mc:Choice><mc:Fallback><w:p><w:r><w:t>Unused block</w:t></w:r></w:p></mc:Fallback></mc:AlternateContent></w:sdtContent></w:sdt> after</w:t></w:r></w:p></w:tc></w:tr></w:tbl>"#
    );
    let d_inl = read(&package(&inline_sdt)).expect("table cell with MC inline SDT must open");
    let tbl_inl = d_inl.body[0].as_table().expect("table");
    let inl_paras: Vec<_> = tbl_inl.rows[0].cells[0].blocks.iter().map(|b| b.as_para().expect("para").plain_text()).collect();
    assert_eq!(inl_paras, vec!["Before inline after"]);
}

/// In an inline context (such as a hyperlink), two sibling wrapped `<w:t>` elements in the same
/// run that each contain a `<w:p>` keep a line break between their paragraphs while preserving
/// each `<w:t>` element's own attributes and namespace scope.
#[test]
fn hyperlink_run_with_multiple_wrapped_text_tags_preserves_paragraph_breaks() {
    let w_ns = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
    let body = format!(
        r#"<w:p><w:hyperlink><w:r><w:t xmlns:q="{w_ns}"><q:p><q:r><q:t>A</q:t></q:r></q:p></w:t><w:t xml:space="preserve"><w:p><w:r><w:t> B</w:t></w:r></w:p></w:t></w:r></w:hyperlink></w:p>"#
    );
    let d = read(&package(&body)).expect("hyperlink with two wrapped w:t elements must open");
    assert_eq!(d.plain_text(StoryRef::Body), "A\n B");
}
