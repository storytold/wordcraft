//! Synthetic OOXML only: bookmark containers and source attributes survive repeated saves.
use std::io::{Cursor, Read, Write};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";

/// Build a synthetic package with main and header stories.
fn package(body: &str, header: &str) -> Vec<u8> {
    package_with_chunk(body, header, None)
}

/// Build a synthetic package with an optional related alternative-format chunk.
fn package_with_chunk(body: &str, header: &str, chunk: Option<&[u8]>) -> Vec<u8> {
    let document = format!(
        r#"<w:document xmlns:w="{W}" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><w:body>{body}<w:sectPr><w:headerReference w:type="default" r:id="header"/></w:sectPr></w:body></w:document>"#
    );
    let header = format!(r#"<w:hdr xmlns:w="{W}">{header}</w:hdr>"#);
    let rels = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="header" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/header" Target="header1.xml"/></Relationships>"#;
    let root = r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="document" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/></Relationships>"#;
    let rels = if chunk.is_some() {
        rels.replace("</Relationships>", r#"<Relationship Id="chunk" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/aFChunk" Target="chunk.docx"/></Relationships>"#)
    } else {
        rels.to_string()
    };
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, text) in
        [("_rels/.rels", root), ("word/document.xml", &document), ("word/_rels/document.xml.rels", rels.as_str()), ("word/header1.xml", &header)]
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    if let Some(chunk) = chunk {
        zip.start_file("word/chunk.docx", zip::write::SimpleFileOptions::default()).unwrap();
        zip.write_all(chunk).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// Read an XML part from an in-memory output package.
fn xml(bytes: &[u8], part: &str) -> String {
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut out = String::new();
    zip.by_name(part).unwrap().read_to_string(&mut out).unwrap();
    out
}

/// Make a bookmark start with optional synthetic column bounds.
fn start(id: u32, name: &str, columns: bool) -> String {
    let columns = if columns { r#" w:colFirst="1" w:colLast="2""# } else { "" };
    format!(r#"<w:bookmarkStart w:id="{id}" w:name="{name}"{columns}/>"#)
}
/// Make a matching bookmark end for the synthetic XML fixture.
fn end(id: u32) -> String {
    format!(r#"<w:bookmarkEnd w:id="{id}"/>"#)
}
/// Wrap synthetic text in a paragraph element.
fn para(text: &str) -> String {
    format!("<w:p><w:r><w:t>{text}</w:t></w:r></w:p>")
}
/// Wrap a synthetic paragraph in one table cell.
fn cell(text: &str) -> String {
    format!("<w:tc>{}</w:tc>", para(text))
}
/// Wrap structural fixture content in a three-column table.
fn table(content: &str) -> String {
    format!(r#"<w:tbl><w:tblPr/><w:tblGrid><w:gridCol w:w="1000"/><w:gridCol w:w="1000"/><w:gridCol w:w="1000"/></w:tblGrid>{content}</w:tbl>"#)
}
/// Wrap structural fixture content in one table row.
fn row(content: &str) -> String {
    format!("<w:tr>{content}</w:tr>")
}

/// (parent, number of preceding structural children, tag, sorted attributes), in XML order.
fn markers(xml: &str) -> Vec<(String, usize, String, Vec<(String, String)>)> {
    use quick_xml::events::Event;
    let mut r = quick_xml::Reader::from_str(xml);
    let mut stack: Vec<(String, usize)> = Vec::new();
    let mut result = Vec::new();
    loop {
        match r.read_event().unwrap() {
            Event::Start(e) | Event::Empty(e) if matches!(e.name().as_ref(), b"w:bookmarkStart" | b"w:bookmarkEnd") => {
                let (parent, at) = stack.last().cloned().unwrap();
                let mut attrs: Vec<_> = e
                    .attributes()
                    .map(|a| {
                        let a = a.unwrap();
                        (
                            String::from_utf8(a.key.as_ref().to_vec()).unwrap(),
                            a.normalized_value(quick_xml::XmlVersion::Implicit1_0).unwrap().into_owned(),
                        )
                    })
                    .collect();
                attrs.sort();
                result.push((parent, at, String::from_utf8(e.name().as_ref().to_vec()).unwrap(), attrs));
            }
            Event::Start(e) => {
                if matches!(e.name().as_ref(), b"w:tr" | b"w:tc" | b"w:tbl" | b"w:p")
                    && let Some((_, at)) = stack.last_mut()
                {
                    *at += 1;
                }
                stack.push((String::from_utf8(e.name().as_ref().to_vec()).unwrap(), 0));
            }
            Event::Empty(e) => {
                if matches!(e.name().as_ref(), b"w:tr" | b"w:tc" | b"w:tbl" | b"w:p")
                    && let Some((_, at)) = stack.last_mut()
                {
                    *at += 1;
                }
            }
            Event::End(_) => {
                stack.pop();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    result
}

/// Check source positions, IDs and column bounds through repeated saves.
#[test]
fn row_cell_and_paragraph_bookmarks_keep_ids_names_and_column_bounds() {
    let cells = format!(
        "{}<w:tc>{}{}{}</w:tc><w:tc><w:p>{}<w:r><w:t>paragraph</w:t></w:r>{}</w:p></w:tc>",
        cell("one"),
        start(42, "Cell", false),
        para("two"),
        end(42),
        start(73, "Paragraph", false),
        end(73)
    );
    let first = row(&format!("{}{}{}", start(19, "CellRange", true), cells, end(19)));
    let second = row(&format!("{}{}{}", cell("four"), start(81, "MiddleCell", true), cell("five")));
    let third = row(&format!("{}{}{}", cell("six"), end(81), cell("seven")));
    let body = table(&format!("{}{}{}{}{}", start(93, "Table", true), first, second, third, end(93)));
    let input = package(&format!("{body}{}", para("after")), &para("header"));
    let mut d = wordcraft_docx::read(&input).unwrap();
    let wanted = markers(&xml(&input, "word/document.xml"));
    for _ in 0..2 {
        let output = wordcraft_docx::write(&d).unwrap();
        let actual = markers(&xml(&output, "word/document.xml"));
        assert_eq!(actual, wanted);
        let names: std::collections::BTreeSet<_> = d.bookmarks().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["Table", "CellRange", "Cell", "Paragraph", "MiddleCell"].map(str::to_string).into_iter().collect());
        d = wordcraft_docx::read(&output).unwrap();
    }
}

/// Keep body-level bookmark boundaries outside adjacent tables.
#[test]
fn body_bookmarks_between_two_tables_stay_in_the_body() {
    let t = table(&row(&cell("table")));
    let body = format!("{t}{}{}{t}{}", start(108, "BetweenTables", true), end(108), para("after"));
    let input = package(&body, &para("header"));
    let wanted = markers(&xml(&input, "word/document.xml"));
    let mut d = wordcraft_docx::read(&input).unwrap();
    for _ in 0..2 {
        let output = wordcraft_docx::write(&d).unwrap();
        assert_eq!(markers(&xml(&output, "word/document.xml")), wanted);
        d = wordcraft_docx::read(&output).unwrap();
    }
}

/// Keep structural bookmark positions in a header story through repeated saves.
#[test]
fn header_row_table_and_paragraph_bookmarks_round_trip() {
    let row = row(&format!("{}{}{}", start(204, "HeaderRow", true), cell("header cell"), end(204)));
    let header = format!(
        "{}{}{}{}<w:p>{}<w:r><w:t>header paragraph</w:t></w:r>{}</w:p>",
        table(&format!("{}{}{}", start(205, "HeaderTable", true), row, end(205))),
        start(207, "HeaderBetweenTables", false),
        end(207),
        table(&row_without_bookmarks()),
        start(206, "HeaderParagraph", false),
        end(206)
    );
    let input = package(&para("body"), &header);
    let wanted = markers(&xml(&input, "word/header1.xml"));
    let mut d = wordcraft_docx::read(&input).unwrap();
    for _ in 0..2 {
        let output = wordcraft_docx::write(&d).unwrap();
        assert_eq!(markers(&xml(&output, "word/header1.xml")), wanted);
        d = wordcraft_docx::read(&output).unwrap();
    }
}

/// Build a plain row to distinguish it from the bookmarked header table.
fn row_without_bookmarks() -> String {
    row(&cell("second table"))
}

/// Keep newly allocated bookmark IDs distinct from imported and earlier allocated IDs.
#[test]
fn newly_created_bookmarks_do_not_reuse_imported_or_allocated_ids() {
    use wordcraft_doc::{CharProps, InlineObject, Pos};
    let input = package(
        &format!("<w:p>{}<w:r><w:t>text</w:t></w:r>{}{}{}</w:p>", start(0, "OriginalZero", false), end(0), start(2, "OriginalTwo", false), end(2)),
        &para("header"),
    );
    let mut d = wordcraft_docx::read(&input).unwrap();
    for name in ["NewOne", "NewTwo"] {
        d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkEnd { name: name.into() }, &CharProps::default()).unwrap();
        d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: name.into() }, &CharProps::default()).unwrap();
    }
    let output = wordcraft_docx::write(&d).unwrap();
    let actual = markers(&xml(&output, "word/document.xml"));
    let mut ids = std::collections::BTreeSet::new();
    for (_, _, tag, attrs) in &actual {
        if tag != "w:bookmarkStart" {
            continue;
        }
        let value = |key| attrs.iter().find(|a| a.0 == key).unwrap().1.clone();
        let id = value("w:id");
        assert!(ids.insert(id.clone()));
        match value("w:name").as_str() {
            "OriginalZero" => assert_eq!(id, "0"),
            "OriginalTwo" => assert_eq!(id, "2"),
            _ => {}
        }
    }
    assert_eq!(ids.len(), 4);
    assert_eq!(actual.iter().filter(|m| m.2 == "w:bookmarkEnd").count(), 4);
}

/// Reserve numeric identity while retaining the lexical spelling of unique imported IDs.
#[test]
fn newly_created_bookmarks_reserve_numeric_values_but_keep_imported_id_spelling() {
    use wordcraft_doc::{CharProps, InlineObject, Pos};
    for zero in ["00", "+000", "-0", "0000000000000000000000000000000000000000000000000"] {
        let body =
            format!("<w:p>{}<w:r><w:t>text</w:t></w:r>{}{}{}</w:p>", start(0, "OriginalZero", false), end(0), start(2, "OriginalTwo", false), end(2))
                .replace(r#"w:id="0""#, &format!(r#"w:id="{zero}""#))
                .replace(r#"w:id="2""#, r#"w:id="+0002""#);
        let mut d = wordcraft_docx::read(&package(&body, &para("header"))).unwrap();
        for name in ["NewOne", "NewTwo"] {
            d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkEnd { name: name.into() }, &CharProps::default()).unwrap();
            d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: name.into() }, &CharProps::default()).unwrap();
        }
        let output = wordcraft_docx::write(&d).unwrap();
        let actual = markers(&xml(&output, "word/document.xml"));
        let mut ids = std::collections::BTreeSet::new();
        let mut ends = std::collections::BTreeSet::new();
        for (_, _, tag, attrs) in &actual {
            let value = |key| attrs.iter().find(|a| a.0 == key).unwrap().1.as_str();
            let id = value("w:id");
            if tag == "w:bookmarkEnd" {
                assert!(ends.insert(id));
                continue;
            }
            assert!(ids.insert(id.parse::<i128>().unwrap()), "duplicate numeric ID {id}, imported zero {zero}");
            match value("w:name") {
                "OriginalZero" => assert_eq!(id, zero),
                "OriginalTwo" => assert_eq!(id, "+0002"),
                _ => {}
            }
        }
        assert_eq!(ids.len(), 4);
        assert_eq!(ends.len(), 4);
        assert_eq!(ends.into_iter().map(|id| id.parse::<i128>().unwrap()).collect::<std::collections::BTreeSet<_>>(), ids);
    }
}

/// Keep moved markers inline and omit removed markers from their old source boundaries.
#[test]
fn moved_or_removed_bookmarks_are_not_recreated_at_stale_source_boundaries() {
    use wordcraft_doc::{CharProps, Path, StoryRef};
    let input = package(&format!("{}{}{}", start(309, "Editable", false), para("text"), end(309)), &para("header"));
    let mut d = wordcraft_docx::read(&input).unwrap();
    assert_eq!(d.bookmarks().len(), 1);
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    p.insert_text(0, "prefix ", &CharProps::default()).unwrap();
    let output = wordcraft_docx::write(&d).unwrap();
    let actual = markers(&xml(&output, "word/document.xml"));
    assert_eq!(actual.len(), 2);
    assert_eq!(actual[0].0, "w:p");
    assert_eq!(actual[1].0, "w:body");
    let p = d.para_mut(StoryRef::Body, &Path::top(0)).unwrap();
    for off in p.object_offsets().into_iter().rev() {
        p.delete(off, off + wordcraft_doc::para::OBJ.len_utf8()).unwrap();
    }
    assert!(d.bookmarks().is_empty());
    let output = wordcraft_docx::write(&d).unwrap();
    assert!(markers(&xml(&output, "word/document.xml")).is_empty());
}

/// Check ordered structural marker preservation over one thousand synthetic row bookmarks.
#[test]
fn many_row_bookmarks_keep_their_order_and_native_objects() {
    let mut begins = String::new();
    let mut ends = String::new();
    for i in 0..1000 {
        begins.push_str(&start(1000 + i, &format!("RowRange{i}"), true));
        ends.push_str(&end(1000 + i));
    }
    let input = package(&table(&row(&format!("{begins}{}{ends}", cell("text")))), &para("header"));
    let d = wordcraft_docx::read(&input).unwrap();
    assert_eq!(d.bookmarks().len(), 1000);
    let output = wordcraft_docx::write(&d).unwrap();
    assert_eq!(markers(&xml(&output, "word/document.xml")), markers(&xml(&input, "word/document.xml")));
}

/// Keep table and row bookmarks outside nested content-control boundaries.
#[test]
fn direct_table_and_row_bookmarks_stay_outside_child_content_controls() {
    let control = |id, content| format!(r#"<w:sdt><w:sdtPr><w:id w:val="{id}"/></w:sdtPr><w:sdtContent>{content}</w:sdtContent></w:sdt>"#);
    let cells = format!("{}{}{}", cell("one"), cell("two"), cell("three"));
    let controlled_row = row(&format!("{}{}{}", start(401, "RowOutsideCellControl", true), control(41, cells), end(401)));
    let body = table(&format!("{}{}{}", start(402, "TableOutsideRowControl", true), control(42, controlled_row), end(402)));
    let input = package(&body, &para("header"));
    let wanted = markers(&xml(&input, "word/document.xml"));
    let mut d = wordcraft_docx::read(&input).unwrap();
    for _ in 0..2 {
        let output = wordcraft_docx::write(&d).unwrap();
        assert_eq!(markers(&xml(&output, "word/document.xml")), wanted);
        d = wordcraft_docx::read(&output).unwrap();
    }
}

/// Apply the physical cell cap independently of merged columns and bookmark markers.
#[test]
fn physical_cell_limit_is_kept_with_horizontal_merges_and_row_bookmarks() {
    let limit = wordcraft_doc::table::MAX_COLS;
    for merged in [false, true] {
        let mut cells = String::new();
        for i in 0..limit + 2 {
            // The final two cells would become visible if a merged cell did not count toward the cap.
            let merge = match (merged, i) {
                (true, 0) => r#"<w:hMerge w:val="restart"/>"#,
                (true, n) if n < limit => r#"<w:hMerge w:val="continue"/>"#,
                _ => "",
            };
            cells.push_str(&format!(
                r#"<w:tc><w:tcPr>{merge}<w:tcPrChange w:id="{i}" w:author="Revision{i}"><w:tcPr/></w:tcPrChange></w:tcPr><w:p/></w:tc>"#
            ));
        }
        let body = table(&row(&format!("{}{}{}", start(501, "LimitedRow", false), cells, end(501))));
        let d = wordcraft_docx::read(&package(&body, &para("header"))).unwrap();
        let wordcraft_doc::Block::Table(table) = &*d.body[0] else { panic!("expected table") };
        let cells = &table.rows[0].cells;
        let retained = if merged { 1 } else { limit };
        assert_eq!(cells.len(), retained);
        assert_eq!(cells.iter().map(|c| c.props.span as usize).sum::<usize>(), limit);
        // A collapsed continuation has no cell properties to carry a formatting revision.
        assert_eq!(d.revisions.len(), retained);
        assert_eq!(d.bookmarks().len(), 1);
    }
}

/// Count empty physical rows when applying the table row limit.
#[test]
fn physical_row_limit_counts_empty_rows_too() {
    let rows = format!("{}{}", "<w:tr/>".repeat(wordcraft_doc::table::MAX_ROWS), row(&cell("beyond the row limit")));
    let d = wordcraft_docx::read(&package(&table(&rows), &para("header"))).unwrap();
    assert!(d.body.iter().all(|b| b.as_table().is_none()));
}

/// Keep markers at their original container when a supported chunk begins with a table.
#[test]
fn bookmarks_before_imported_chunks_keep_their_source_container() {
    let empty_first = table(&row(&format!("<w:tc/>{}", cell("Synthetic chunk text"))));
    let nested_empty_first = table(&row(&format!("<w:tc>{empty_first}</w:tc>")));
    for content in [para("Synthetic chunk text"), table(&row(&cell("Synthetic chunk text"))), empty_first, nested_empty_first] {
        let chunk = package(&content, "");
        let around_chunk = format!(r#"{}<w:altChunk r:id="chunk"/>{}{}"#, start(19, "ChunkBoundary", true), end(19), para("after"));
        let cases = [
            (around_chunk.clone(), "w:body", 0),
            (format!("{}{}", table(&row(&cell("before"))), around_chunk), "w:body", 1),
            (table(&row(&format!("<w:tc>{around_chunk}</w:tc>"))), "w:tc", 0),
        ];
        for (body, parent, preceding) in cases {
            let mut doc = wordcraft_docx::read(&package_with_chunk(&body, "", Some(&chunk))).unwrap();
            assert!(doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Synthetic chunk text"));
            for _ in 0..2 {
                let bytes = wordcraft_docx::write(&doc).unwrap();
                let found = markers(&xml(&bytes, "word/document.xml"));
                let begin =
                    found.iter().find(|m| m.2 == "w:bookmarkStart" && m.3.iter().any(|(k, v)| k == "w:name" && v == "ChunkBoundary")).unwrap();
                assert_eq!(begin.0, parent, "the bookmark remains outside the imported content");
                assert_eq!(begin.1, preceding, "the bookmark precedes the imported block");
                for (key, value) in [("w:id", "19"), ("w:colFirst", "1"), ("w:colLast", "2")] {
                    assert!(begin.3.iter().any(|(k, v)| k == key && v == value));
                }
                let end = found.iter().find(|m| m.2 == "w:bookmarkEnd" && m.3.iter().any(|(k, v)| k == "w:id" && v == "19")).unwrap();
                assert_eq!(end.0, parent);
                doc = wordcraft_docx::read(&bytes).unwrap();
            }
        }
    }
}

/// Treat an omitted cell paragraph like the equivalent explicit empty paragraph.
#[test]
fn omitted_cell_paragraph_matches_an_explicit_empty_paragraph() {
    let mut docs = Vec::new();
    for empty in ["<w:tc/>", "<w:tc><w:p/></w:tc>"] {
        let input = package(&table(&row(&format!("{empty}{}", cell("Synthetic payload")))), "");
        let doc = wordcraft_docx::read(&input).unwrap();
        let p = doc.para(wordcraft_doc::StoryRef::Body, &wordcraft_doc::Path(vec![0, 0, 0, 0])).unwrap();
        assert!(p.text.is_empty());
        docs.push(xml(&wordcraft_docx::write(&doc).unwrap(), "word/document.xml"));
    }
    assert_eq!(docs[0], docs[1], "omitted and explicit empty cell paragraphs save identically");
}

/// Retain pending marker boundaries in cells that omit their paragraph element.
#[test]
fn pending_bookmarks_keep_their_boundary_when_a_cell_paragraph_is_omitted() {
    let around =
        format!("{}{}{}{}", start(19, "EmptyBoundary", false), table(&row(&format!("<w:tc/>{}", cell("Synthetic payload")))), end(19), para("after"));
    let inside = table(&row(&format!("<w:tc>{}{}</w:tc>{}", start(19, "EmptyBoundary", false), end(19), cell("Synthetic payload"))));
    for (body, parent, end_at) in [(around, "w:body", 1), (inside, "w:tc", 0)] {
        let mut doc = wordcraft_docx::read(&package(&body, "")).unwrap();
        for _ in 0..2 {
            let bytes = wordcraft_docx::write(&doc).unwrap();
            let found = markers(&xml(&bytes, "word/document.xml"));
            let begin = found.iter().find(|m| m.2 == "w:bookmarkStart" && m.3.iter().any(|(k, v)| k == "w:name" && v == "EmptyBoundary")).unwrap();
            let end = found.iter().find(|m| m.2 == "w:bookmarkEnd" && m.3.iter().any(|(k, v)| k == "w:id" && v == "19")).unwrap();
            assert_eq!((begin.0.as_str(), begin.1), (parent, 0));
            assert_eq!((end.0.as_str(), end.1), (parent, end_at));
            doc = wordcraft_docx::read(&bytes).unwrap();
        }
    }
}

/// Remove structural column bounds when editing moves a marker into paragraph text.
#[test]
fn moving_a_column_marker_inline_drops_its_structural_column_bounds() {
    use wordcraft_doc::{CharProps, StoryRef};
    let body = table(&format!("{}{}{}", start(401, "MovedColumns", true), row(&cell("text")), end(401)));
    let mut d = wordcraft_docx::read(&package(&body, "")).unwrap();
    let path = d.para_paths(StoryRef::Body).into_iter().find(|p| p.cell().is_some()).unwrap();
    d.para_mut(StoryRef::Body, &path).unwrap().insert_text(0, "prefix ", &CharProps::default()).unwrap();
    let output = wordcraft_docx::write(&d).unwrap();
    let actual = markers(&xml(&output, "word/document.xml"));
    let marker = actual.iter().find(|m| m.2 == "w:bookmarkStart").unwrap();
    assert_eq!(marker.0, "w:p");
    assert!(marker.3.iter().all(|(k, _)| k != "w:colFirst" && k != "w:colLast"));
}

/// Repair duplicate numeric source IDs and retain stable, noncolliding repeated saves.
#[test]
fn duplicate_source_ids_are_reallocated_without_colliding_with_fresh_bookmarks() {
    use wordcraft_doc::bookmark::BookmarkAttrs;
    use wordcraft_doc::{CharProps, Document, InlineObject, Pos};
    let mut d = Document::new();
    for (name, id) in [("First", "0"), ("Second", "00"), ("Fresh", "")] {
        d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkEnd { name: name.into() }, &CharProps::default()).unwrap();
        d.insert_object(&Pos::body(0, 0), InlineObject::BookmarkStart { name: name.into() }, &CharProps::default()).unwrap();
        if !id.is_empty() {
            std::sync::Arc::make_mut(&mut d.bookmark_attrs).insert(name.into(), BookmarkAttrs { id: id.into(), ..Default::default() });
        }
    }
    for _ in 0..2 {
        let output = wordcraft_docx::write(&d).unwrap();
        let marks = markers(&xml(&output, "word/document.xml"));
        let ids: Vec<_> = marks
            .iter()
            .filter(|m| m.2 == "w:bookmarkStart")
            .map(|m| m.3.iter().find(|(k, _)| k == "w:id").unwrap().1.parse::<i128>().unwrap())
            .collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), 3);
        d = wordcraft_docx::read(&output).unwrap();
        assert_eq!(d.bookmarks().len(), 3);
    }
}

/// Preserve an empty bookmark range when its unsupported chunk produces no body block.
#[test]
fn unsupported_chunk_without_an_output_paragraph_keeps_its_bookmarks() {
    for preceding_text in [false, true] {
        let before = if preceding_text { para("before") } else { String::new() };
        let body = format!("{before}{}<w:altChunk r:id=\"chunk\"/>{}", start(501, "UnsupportedChunk", false), end(501));
        let bytes = package_with_chunk(&body, "", Some(b"synthetic unsupported chunk"));
        let mut doc = wordcraft_docx::read(&bytes).unwrap();
        for _ in 0..3 {
            let names: Vec<_> = doc.bookmarks().into_iter().map(|(name, _)| name).collect();
            assert_eq!(names, ["UnsupportedChunk"]);
            assert_eq!(doc.body.len(), 1, "reuse an existing paragraph or create just one empty carrier");
            let output = wordcraft_docx::write(&doc).unwrap();
            let written = markers(&xml(&output, "word/document.xml"));
            assert_eq!(written.len(), 2);
            doc = wordcraft_docx::read(&output).unwrap();
        }
    }
}
