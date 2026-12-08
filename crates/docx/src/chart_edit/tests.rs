use std::sync::Arc;

use craft_xml::Local;
use wordcraft_doc::Document;
use wordcraft_doc::chart::LegendPos;
use wordcraft_doc::graphic::{Embedded, EmbeddedRef};
use wordcraft_doc::props::Rgb;

use super::{
    ChartData, MANIFEST, PartEdit, SeriesData, column, draw_part, edit_kept, edit_part, edit_workbook, read_kept, read_part, sheet_name, sheet_ref,
};

const C: &str = r#"xmlns:c="http://schemas.openxmlformats.org/drawingml/2006/chart" xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships""#;

/// A series as Word writes one: name, categories and values by reference to Sheet1, with
/// cached values.
fn ser(idx: usize, name: &str, values: &[f64], colour: &str) -> String {
    let col = column(idx + 1);
    let pts: String = values.iter().enumerate().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
    let cats: String = ["North", "South", "East"].iter().enumerate().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
    format!(
        concat!(
            r#"<c:ser><c:idx val="{idx}"/><c:order val="{idx}"/>"#,
            r#"<c:tx><c:strRef><c:f>Sheet1!${col}$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>{name}</c:v></c:pt></c:strCache></c:strRef></c:tx>"#,
            r#"<c:spPr><a:solidFill><a:srgbClr val="{colour}"/></a:solidFill></c:spPr><c:invertIfNegative val="0"/>"#,
            r#"<c:cat><c:strRef><c:f>Sheet1!$A$2:$A$4</c:f><c:strCache><c:ptCount val="3"/>{cats}</c:strCache></c:strRef></c:cat>"#,
            r#"<c:val><c:numRef><c:f>Sheet1!${col}$2:${col}$4</c:f><c:numCache><c:formatCode>#,##0.0</c:formatCode><c:ptCount val="3"/>{pts}</c:numCache></c:numRef></c:val>"#,
            r#"<c:extLst><c:ext uri="{{C3380CC4-5D6E-409C-BE32-E72D297353CC}}"><c16:uniqueId xmlns:c16="http://schemas.microsoft.com/office/drawing/2014/chart" val="{{0000000{idx}-0000-0000-0000-000000000000}}"/></c:ext></c:extLst>"#,
            r#"</c:ser>"#
        ),
        idx = idx,
        col = col,
        name = name,
        colour = colour,
        cats = cats,
        pts = pts
    )
}

/// A clustered column chart as Word makes one: a styled title, two series, a legend at the
/// bottom, an embedded workbook.
fn word_chart() -> Vec<u8> {
    format!(
        concat!(
            r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
            r#"<c:chartSpace {ns}><c:date1904 val="0"/><c:roundedCorners val="0"/><c:chart>"#,
            r#"<c:title><c:tx><c:rich><a:bodyPr rot="0"/><a:lstStyle/><a:p><a:pPr><a:defRPr sz="1400" b="1"/></a:pPr><a:r><a:rPr lang="en-US" sz="1400" b="1"><a:solidFill><a:srgbClr val="7030A0"/></a:solidFill></a:rPr><a:t>Sales</a:t></a:r></a:p></c:rich></c:tx><c:overlay val="0"/></c:title>"#,
            r#"<c:autoTitleDeleted val="0"/><c:plotArea><c:layout/>"#,
            r#"<c:barChart><c:barDir val="col"/><c:grouping val="clustered"/><c:varyColors val="0"/>{s0}{s1}<c:gapWidth val="219"/><c:overlap val="-27"/><c:axId val="11"/><c:axId val="12"/></c:barChart>"#,
            r#"<c:catAx><c:axId val="11"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="b"/><c:crossAx val="12"/></c:catAx>"#,
            r##"<c:valAx><c:axId val="12"/><c:scaling><c:orientation val="minMax"/></c:scaling><c:delete val="0"/><c:axPos val="l"/><c:majorGridlines/><c:numFmt formatCode="#,##0.0" sourceLinked="1"/><c:crossAx val="11"/></c:valAx>"##,
            r#"</c:plotArea><c:legend><c:legendPos val="b"/><c:overlay val="0"/></c:legend><c:plotVisOnly val="1"/><c:dispBlanksAs val="gap"/></c:chart>"#,
            r#"<c:txPr><a:bodyPr/><a:lstStyle/><a:p><a:pPr><a:defRPr/></a:pPr><a:endParaRPr lang="en-US"/></a:p></c:txPr>"#,
            r#"<c:externalData r:id="rId3"><c:autoUpdate val="0"/></c:externalData></c:chartSpace>"#
        ),
        ns = C,
        s0 = ser(0, "2025", &[1.5, 2.0, 3.25], "4472C4"),
        s1 = ser(1, "2026", &[4.0, 5.0, 6.0], "ED7D31"),
    )
    .into_bytes()
}

fn zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = craft_zip::Writer::new();
    for (n, b) in entries {
        w.add(n, b, craft_zip::Compression::Deflated).unwrap();
    }
    w.finish().unwrap()
}

fn unzip(bytes: &[u8], name: &str) -> String {
    let mut a = craft_zip::Archive::open(bytes, craft_zip::Limits { max_entries: 100, max_total_bytes: 1 << 24 }).unwrap();
    String::from_utf8(a.read(name, 1 << 24).unwrap().unwrap()).unwrap()
}

/// The sheet of `workbook`: Word's cells for `word_chart`, a note in D3 beside the data and a value
/// in E9 away from it.
const SHEET: &str = concat!(
    r#"<?xml version="1.0"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><dimension ref="A1:C4"/><sheetData>"#,
    r#"<row r="1"><c r="B1" t="s"><v>0</v></c><c r="C1" t="s"><v>1</v></c></row>"#,
    r#"<row r="2"><c r="A2" t="s"><v>2</v></c><c r="B2" s="1"><v>1.5</v></c><c r="C2" s="1"><v>4</v></c></row>"#,
    r#"<row r="3"><c r="A3" t="s"><v>3</v></c><c r="B3" s="1"><v>2</v></c><c r="C3" s="1"><v>5</v></c><c r="D3"><v>7</v></c></row>"#,
    r#"<row r="4"><c r="A4" t="s"><v>4</v></c><c r="B4" s="1"><v>3.25</v></c><c r="C4" s="1"><v>6</v></c></row>"#,
    r#"<row r="9"><c r="E9"><v>42</v></c></row>"#,
    r#"</sheetData><tableParts count="1"><tablePart r:id="rId1"/></tableParts></worksheet>"#
);

/// The workbook Word embeds for `word_chart`: shared strings, a styled sheet and a table over
/// A1:C4.
fn workbook() -> Vec<u8> {
    workbook_with(SHEET)
}

/// [`workbook`] with `sheet` as its sheet.
fn workbook_with(sheet: &str) -> Vec<u8> {
    let rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/></Relationships>"#;
    let wb = r#"<?xml version="1.0"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>"#;
    let wb_rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/></Relationships>"#;
    let ss = r#"<?xml version="1.0"?><sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="5" uniqueCount="5"><si><t>2025</t></si><si><t>2026</t></si><si><t>North</t></si><si><t>South</t></si><si><t>East</t></si></sst>"#;
    let sheet_rels = r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/table" Target="../tables/table1.xml"/></Relationships>"#;
    let table = r#"<?xml version="1.0"?><table xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" id="1" name="Table1" displayName="Table1" ref="A1:C4"><autoFilter ref="A1:C4"/><tableColumns count="3"><tableColumn id="1" name=" "/><tableColumn id="2" name="2025"/><tableColumn id="3" name="2026"/></tableColumns></table>"#;
    zip(&[
        ("_rels/.rels", rels.as_bytes()),
        ("xl/workbook.xml", wb.as_bytes()),
        ("xl/_rels/workbook.xml.rels", wb_rels.as_bytes()),
        ("xl/sharedStrings.xml", ss.as_bytes()),
        ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
        ("xl/worksheets/_rels/sheet1.xml.rels", sheet_rels.as_bytes()),
        ("xl/tables/table1.xml", table.as_bytes()),
    ])
}

fn data(cats: &[&str], series: &[(&str, &[f64])]) -> ChartData {
    ChartData {
        categories: cats.iter().map(|c| c.to_string()).collect(),
        series: series.iter().map(|(n, v)| SeriesData { name: n.to_string(), values: v.iter().map(|x| Some(*x)).collect() }).collect(),
    }
}

fn new_data(d: &ChartData) -> PartEdit {
    PartEdit::Data { categories: Some(d.categories.clone()), series: Some(d.series.clone()) }
}

#[test]
fn a_word_chart_reads_as_its_data_title_and_legend() {
    let c = read_part(&word_chart()).unwrap();
    assert_eq!(c.data, data(&["North", "South", "East"], &[("2025", &[1.5, 2.0, 3.25]), ("2026", &[4.0, 5.0, 6.0])]));
    assert_eq!(c.title.as_deref(), Some("Sales"));
    assert_eq!(c.legend, Some(LegendPos::Bottom));
    assert_eq!(c.sheet.as_deref(), Some("Sheet1"));
    assert_eq!(c.workbook.as_deref(), Some("rId3"));
    assert!(!c.data_labels);
}

#[test]
fn new_data_replaces_the_caches_and_keeps_the_look() {
    let want = data(&["Q1", "Q2", "Q3", "Q4"], &[("Plan", &[1.0, 2.0, 3.0, 4.0]), ("Actual", &[2.0, 3.0, 4.0, 5.5])]);
    let out = edit_part(&word_chart(), &new_data(&want)).unwrap();
    assert_eq!(read_part(&out).unwrap().data, want);
    let xml = String::from_utf8(out).unwrap();
    for kept in ["4472C4", "ED7D31", "7030A0", "#,##0.0", r#"<c:gapWidth val="219"/>"#, "rId3", "C3380CC4"] {
        assert!(xml.contains(kept), "{kept} is kept");
    }
    assert!(xml.contains("Sheet1!$A$2:$A$5") && xml.contains("Sheet1!$C$2:$C$5"), "references cover the new rows");
}

#[test]
fn added_series_take_the_next_accent_and_removed_ones_go() {
    let three = data(&["A", "B"], &[("x", &[1.0, 2.0]), ("y", &[3.0, 4.0]), ("z", &[5.0, 6.0])]);
    let out = edit_part(&word_chart(), &new_data(&three)).unwrap();
    let root = craft_xml::parse(&out).unwrap();
    let sers: Vec<_> = root.find_all(Local("ser")).collect();
    assert_eq!(sers.len(), 3);
    let idx: Vec<_> = sers.iter().map(|s| s.child(Local("idx")).unwrap().attr("val").unwrap().to_string()).collect();
    assert!(idx.iter().all(|i| idx.iter().filter(|j| *j == i).count() == 1), "unique c:idx: {idx:?}");
    assert!(sers[2].child(Local("spPr")).is_none() && sers[2].child(Local("extLst")).is_none(), "the copy has no colour or id of its own");
    assert_eq!(read_part(&out).unwrap().data, three);

    let one = data(&["A"], &[("only", &[9.0])]);
    let out = edit_part(&word_chart(), &new_data(&one)).unwrap();
    assert_eq!(read_part(&out).unwrap().data, one);
    assert!(String::from_utf8(out).unwrap().contains("4472C4"), "the first series keeps its colour");

    assert!(edit_part(&word_chart(), &new_data(&data(&["A"], &[]))).is_err(), "a chart keeps one series");
}

#[test]
fn removing_a_combo_charts_only_line_series_drops_its_group_and_axes() {
    let xml = String::from_utf8(word_chart()).unwrap().replace(
        r#"<c:catAx>"#,
        &format!(
            r#"<c:lineChart><c:grouping val="standard"/>{}<c:axId val="21"/><c:axId val="22"/></c:lineChart><c:catAx>"#,
            ser(2, "Trend", &[1.0, 1.0, 1.0], "000000").replace("<c:invertIfNegative val=\"0\"/>", "")
        ),
    );
    let xml = xml.replace("</c:valAx>", r#"</c:valAx><c:valAx><c:axId val="22"/><c:crossAx val="21"/></c:valAx><c:catAx><c:axId val="21"/><c:delete val="1"/><c:crossAx val="22"/></c:catAx>"#);
    assert_eq!(read_part(xml.as_bytes()).unwrap().data.series.len(), 3);
    let out = String::from_utf8(edit_part(xml.as_bytes(), &new_data(&data(&["a"], &[("x", &[1.0]), ("y", &[2.0])]))).unwrap()).unwrap();
    assert!(!out.contains("lineChart"), "the empty group is gone");
    assert!(!out.contains(r#"<c:axId val="22"/>"#) && !out.contains(r#"<c:axId val="21"/>"#), "with its axes");
    assert!(out.contains(r#"<c:axId val="12"/>"#), "the bar chart's axes stay");
}

#[test]
fn title_legend_and_labels_change_in_place() {
    let out = edit_part(&word_chart(), &PartEdit::Title(Some("Revenue".into()))).unwrap();
    let c = read_part(&out).unwrap();
    assert_eq!(c.title.as_deref(), Some("Revenue"));
    assert!(String::from_utf8_lossy(&out).contains("7030A0"), "the title keeps its colour");

    let out = edit_part(&word_chart(), &PartEdit::Title(None)).unwrap();
    assert_eq!(read_part(&out).unwrap().title, None);
    let back = edit_part(&out, &PartEdit::Title(Some("Back".into()))).unwrap();
    assert_eq!(read_part(&back).unwrap().title.as_deref(), Some("Back"));

    let out = edit_part(&word_chart(), &PartEdit::Legend(Some(LegendPos::Right))).unwrap();
    assert_eq!(read_part(&out).unwrap().legend, Some(LegendPos::Right));
    let out = edit_part(&out, &PartEdit::Legend(None)).unwrap();
    assert_eq!(read_part(&out).unwrap().legend, None);
    let out = edit_part(&out, &PartEdit::Legend(Some(LegendPos::Top))).unwrap();
    assert_eq!(read_part(&out).unwrap().legend, Some(LegendPos::Top));

    let out = edit_part(&word_chart(), &PartEdit::DataLabels(true)).unwrap();
    assert!(read_part(&out).unwrap().data_labels);
    let out = edit_part(&out, &PartEdit::DataLabels(false)).unwrap();
    assert!(!read_part(&out).unwrap().data_labels);
}

#[test]
fn edits_change_the_drawing() {
    let theme = [Rgb(0, 0, 0), Rgb(255, 255, 255)];
    let before = draw_part(&word_chart(), &theme, 300.0, 200.0);
    assert!(!before.is_empty(), "a Word chart draws");
    let out = edit_part(&word_chart(), &new_data(&data(&["A", "B"], &[("x", &[10.0, 1.0])]))).unwrap();
    let after = draw_part(&out, &theme, 300.0, 200.0);
    assert!(!after.is_empty());
    assert_ne!(before, after);
}

#[test]
fn the_workbook_gets_the_new_cells_and_keeps_the_rest() {
    let want = data(&["Q1", "Q2"], &[("Plan", &[7.0, 8.0])]);
    let out = edit_workbook(&workbook(), Some("Sheet1"), &want, false, 4, 3).unwrap().bytes;
    let sheet = unzip(&out, "xl/worksheets/sheet1.xml");
    let ws = craft_xml::parse(sheet.as_bytes()).unwrap();
    let cell = |r: &str| ws.find_all(Local("c")).find(|c| c.attr("r") == Some(r)).cloned();
    assert_eq!(cell("A2").unwrap().find(Local("t")).unwrap().text(), "Q1");
    assert_eq!(cell("B1").unwrap().find(Local("t")).unwrap().text(), "Plan");
    assert_eq!(cell("B3").unwrap().child(Local("v")).unwrap().text(), "8");
    assert_eq!(cell("B3").unwrap().attr("s"), Some("1"), "a cell keeps its style");
    assert!(cell("A4").is_none() && cell("C2").is_none_or(|c| c.child(Local("v")).is_none()), "old cells outside the data are cleared");
    assert_eq!(cell("E9").unwrap().child(Local("v")).unwrap().text(), "42", "cells away from the data stay");
    let table = unzip(&out, "xl/tables/table1.xml");
    assert!(table.contains(r#"ref="A1:B3""#) && table.contains(r#"count="2""#), "{table}");
    assert!(table.contains(r#"name="Plan""#));
    assert_eq!(unzip(&out, "xl/sharedStrings.xml"), unzip(&workbook(), "xl/sharedStrings.xml"), "other parts are copied");
}

#[test]
fn table_columns_take_unique_names() {
    let want = data(&["a"], &[("Same", &[1.0]), ("Same", &[2.0]), ("", &[3.0])]);
    let table = unzip(&edit_workbook(&workbook(), Some("Sheet1"), &want, false, 4, 3).unwrap().bytes, "xl/tables/table1.xml");
    for name in [r#"name="Same""#, r#"name="Same2""#, r#"name="Column4""#] {
        assert!(table.contains(name), "{name} in {table}");
    }
}

/// A cell of `sheet` in the workbook `xlsx`.
fn sheet_cell(xlsx: &[u8], r: &str) -> Option<craft_xml::El> {
    let ws = craft_xml::parse(unzip(xlsx, "xl/worksheets/sheet1.xml").as_bytes()).unwrap();
    ws.find_all(Local("c")).find(|c| c.attr("r") == Some(r)).cloned()
}

/// Cells next to the data that were never the chart's keep their values, however the data's shape
/// changes (here: from 3 × 2 to 1 × 4).
#[test]
fn cells_outside_the_old_data_are_left_alone() {
    let want = data(&["Q1"], &[("a", &[1.0]), ("b", &[2.0]), ("c", &[3.0]), ("d", &[4.0])]);
    let out = edit_workbook(&workbook(), Some("Sheet1"), &want, false, 4, 3).unwrap().bytes;
    assert_eq!(sheet_cell(&out, "D3").and_then(|c| c.child(Local("v")).map(|v| v.text().into_owned())).as_deref(), Some("7"));
    assert!(sheet_cell(&out, "B3").is_none_or(|c| c.child(Local("v")).is_none()), "the old data's cells are cleared");
}

/// A header in A1 kept as a shared string stays, and names the table's first column.
#[test]
fn a_shared_string_a1_header_is_kept() {
    let sheet = SHEET.replace(r#"<row r="1">"#, r#"<row r="1"><c r="A1" t="s"><v>2</v></c>"#);
    let want = data(&["North", "South", "East"], &[("2025", &[9.0, 9.0, 9.0]), ("2026", &[8.0, 8.0, 8.0])]);
    let out = edit_workbook(&workbook_with(&sheet), Some("Sheet1"), &want, false, 4, 3).unwrap().bytes;
    let a1 = sheet_cell(&out, "A1").unwrap();
    assert_eq!((a1.attr("t"), a1.child(Local("v")).map(|v| v.text().into_owned())), (Some("s"), Some("2".to_string())));
    assert!(unzip(&out, "xl/tables/table1.xml").contains(r#"name="North""#), "the table names its first column after A1");
}

/// Text categories stay text in the sheet, leading zeros and all; number categories stay numbers.
#[test]
fn categories_keep_their_kind_in_the_sheet() {
    let want = data(&["001", "2"], &[("a", &[1.0, 2.0])]);
    let text = edit_workbook(&workbook(), Some("Sheet1"), &want, false, 4, 3).unwrap().bytes;
    let a2 = sheet_cell(&text, "A2").unwrap();
    assert_eq!((a2.attr("t"), a2.find(Local("t")).map(|t| t.text().into_owned())), (Some("inlineStr"), Some("001".to_string())));
    let numbers = edit_workbook(&workbook(), Some("Sheet1"), &want, true, 4, 3).unwrap().bytes;
    let a2 = sheet_cell(&numbers, "A2").unwrap();
    assert_eq!((a2.attr("t"), a2.child(Local("v")).map(|v| v.text().into_owned())), (None, Some("1".to_string())));
    assert!(!read_part(&word_chart()).unwrap().numeric_categories, "Word's region names are text");
}

/// A chart whose series sit in the part in another order than their `c:order` drops the right
/// ones and keeps the others' data apart.
#[test]
fn series_stored_out_of_order_are_cut_by_their_order() {
    let xml = String::from_utf8(word_chart()).unwrap();
    let both = format!("{}{}", ser(0, "2025", &[1.5, 2.0, 3.25], "4472C4"), ser(1, "2026", &[4.0, 5.0, 6.0], "ED7D31"));
    let reversed = format!(
        "{}{}{}",
        ser(2, "2027", &[7.0, 8.0, 9.0], "A5A5A5"),
        ser(1, "2026", &[4.0, 5.0, 6.0], "ED7D31"),
        ser(0, "2025", &[1.5, 2.0, 3.25], "4472C4")
    );
    let xml = xml.replace(&both, &reversed);
    assert_eq!(read_part(xml.as_bytes()).unwrap().data.series.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["2025", "2026", "2027"]);
    let want = data(&["a"], &[("first", &[1.0]), ("second", &[2.0])]);
    let out = edit_part(xml.as_bytes(), &new_data(&want)).unwrap();
    assert_eq!(read_part(&out).unwrap().data, want);
    let out = String::from_utf8(out).unwrap();
    assert!(out.contains("4472C4") && out.contains("ED7D31") && !out.contains("A5A5A5"), "the last in order goes");
}

/// A scatter group of one series, x values 1, 2, 3 in A2:A4 and y values in D2:D4, for a combo
/// with [`word_chart`]'s bar group.
const SCATTER: &str = concat!(
    r#"<c:scatterChart><c:scatterStyle val="lineMarker"/><c:ser><c:idx val="2"/><c:order val="2"/>"#,
    r#"<c:tx><c:strRef><c:f>Sheet1!$D$1</c:f><c:strCache><c:ptCount val="1"/><c:pt idx="0"><c:v>Points</c:v></c:pt></c:strCache></c:strRef></c:tx>"#,
    r#"<c:xVal><c:numRef><c:f>Sheet1!$A$2:$A$4</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="3"/><c:pt idx="0"><c:v>1</c:v></c:pt><c:pt idx="1"><c:v>2</c:v></c:pt><c:pt idx="2"><c:v>3</c:v></c:pt></c:numCache></c:numRef></c:xVal>"#,
    r#"<c:yVal><c:numRef><c:f>Sheet1!$D$2:$D$4</c:f><c:numCache><c:formatCode>General</c:formatCode><c:ptCount val="3"/><c:pt idx="0"><c:v>7</c:v></c:pt><c:pt idx="1"><c:v>8</c:v></c:pt><c:pt idx="2"><c:v>9</c:v></c:pt></c:numCache></c:numRef></c:yVal>"#,
    r#"<c:smooth val="0"/></c:ser><c:axId val="11"/><c:axId val="12"/></c:scatterChart>"#
);

/// [`SCATTER`] with its x values held in the chart (a literal) rather than in the sheet.
fn scatter_own_x() -> String {
    SCATTER
        .replace(r#"<c:numRef><c:f>Sheet1!$A$2:$A$4</c:f><c:numCache>"#, "<c:numLit>")
        .replace("</c:numCache></c:numRef></c:xVal>", "</c:numLit></c:xVal>")
}

/// [`word_chart`] with `scatter` as a second chart type group.
fn combo(scatter: &str) -> String {
    String::from_utf8(word_chart()).unwrap().replace("<c:catAx>", &format!("{scatter}<c:catAx>"))
}

/// In a combo chart whose scatter group follows a bar group, the scatter series is read and written
/// through its own x and y values.
#[test]
fn a_scatter_group_after_a_bar_group_keeps_its_x_and_y_values() {
    let xml = combo(SCATTER);
    let read = read_part(xml.as_bytes()).unwrap();
    assert_eq!(read.data.series[2].values, [Some(7.0), Some(8.0), Some(9.0)]);
    assert_eq!(read.data.categories, ["North", "South", "East"], "the categories are the bar group's");

    let want = data(&["a", "b"], &[("x", &[1.0, 2.0]), ("y", &[3.0, 4.0]), ("Points", &[5.0, 6.0])]);
    let out = edit_part(xml.as_bytes(), &new_data(&want)).unwrap();
    assert_eq!(read_part(&out).unwrap().data.series[2].values, [Some(5.0), Some(6.0)]);
    let root = craft_xml::parse(&out).unwrap();
    let point_ser = root.find(Local("scatterChart")).unwrap().child(Local("ser")).unwrap();
    assert!(point_ser.child(Local("yVal")).is_some() && point_ser.child(Local("xVal")).is_some());
    assert!(point_ser.child(Local("val")).is_none() && point_ser.child(Local("cat")).is_none(), "no bar fields in a scatter series");

    // New values alone leave the scatter series' own x values as they were, also when the
    // categories are sent back unchanged (as Edit Data does).
    let own_x = combo(&scatter_own_x());
    let current = read_part(own_x.as_bytes()).unwrap().data.categories;
    for categories in [None, Some(current)] {
        let values_only = PartEdit::Data { categories, series: Some(want.series.clone()) };
        let out = edit_part(own_x.as_bytes(), &values_only).unwrap();
        let root = craft_xml::parse(&out).unwrap();
        let x_val = root.find(Local("scatterChart")).unwrap().find(Local("xVal")).unwrap();
        let xs: Vec<String> = x_val.find_all(Local("v")).map(|v| v.text().into_owned()).collect();
        assert_eq!(xs, ["1", "2", "3"], "the x values are kept");
        assert!(x_val.find(Local("numLit")).is_some(), "as numbers");
    }
}

/// A scatter chart's series each keep their own x values when Edit Data sends the chart's
/// categories (the first series' x values) back with new y values.
#[test]
fn sending_back_the_categories_keeps_each_scatter_series_x_values() {
    let lit = |vals: &[u32]| {
        let pts: String = vals.iter().enumerate().map(|(i, v)| format!(r#"<c:pt idx="{i}"><c:v>{v}</c:v></c:pt>"#)).collect();
        format!(r#"<c:numLit><c:formatCode>General</c:formatCode><c:ptCount val="{}"/>{pts}</c:numLit>"#, vals.len())
    };
    let ser = |i: usize, x: &[u32], y: &[u32]| {
        format!(
            r#"<c:ser><c:idx val="{i}"/><c:order val="{i}"/><c:tx><c:v>s{i}</c:v></c:tx><c:xVal>{}</c:xVal><c:yVal>{}</c:yVal></c:ser>"#,
            lit(x),
            lit(y)
        )
    };
    let xml = format!(
        r#"<c:chartSpace {C}><c:chart><c:plotArea><c:scatterChart><c:scatterStyle val="lineMarker"/>{}{}<c:axId val="1"/><c:axId val="2"/></c:scatterChart><c:valAx><c:axId val="1"/><c:crossAx val="2"/></c:valAx><c:valAx><c:axId val="2"/><c:crossAx val="1"/></c:valAx></c:plotArea></c:chart></c:chartSpace>"#,
        ser(0, &[1, 2, 3], &[7, 8, 9]),
        ser(1, &[10, 20, 30], &[4, 5, 6])
    );
    let read = read_part(xml.as_bytes()).unwrap();
    let edit = PartEdit::Data {
        categories: Some(read.data.categories.clone()),
        series: Some(data(&[], &[("s0", &[1.0, 1.0, 1.0]), ("s1", &[2.0, 2.0, 2.0])]).series),
    };
    let out = edit_part(xml.as_bytes(), &edit).unwrap();
    let root = craft_xml::parse(&out).unwrap();
    let xs: Vec<Vec<String>> = root.find_all(Local("xVal")).map(|x| x.find_all(Local("v")).map(|v| v.text().into_owned()).collect()).collect();
    assert_eq!(xs, [["1", "2", "3"], ["10", "20", "30"]], "each series keeps its own x values");
    assert_eq!(read_part(&out).unwrap().data.series[1].values, [Some(2.0), Some(2.0), Some(2.0)], "the new values are in");
}

/// A combo chart whose bar group holds its categories itself while its scatter series reads its
/// x values from column A can't take new values alone: the sheet would get the bar's categories in
/// column A, over the x values. The edit is refused and the document left as it was; new
/// categories for every series still go in.
#[test]
fn new_values_that_would_write_other_categories_over_x_values_are_refused() {
    let bars_own = String::from_utf8(word_chart())
        .unwrap()
        .replace(r#"<c:strRef><c:f>Sheet1!$A$2:$A$4</c:f><c:strCache>"#, "<c:strLit>")
        .replace("</c:strCache></c:strRef></c:cat>", "</c:strLit></c:cat>")
        .replace("<c:catAx>", &format!("{SCATTER}<c:catAx>"));
    let (mut doc, src) = kept_doc();
    doc.passthrough.insert("word/charts/chart1.xml".into(), Arc::new(bars_own.into_bytes()));
    let before = doc.passthrough.clone();
    let current = read_kept(&doc, &src).unwrap().data;
    let values = data(&[], &[("2025", &[1.0, 1.0, 1.0]), ("2026", &[2.0, 2.0, 2.0]), ("Points", &[3.0, 3.0, 3.0])]).series;
    for categories in [None, Some(current.categories.clone())] {
        assert!(edit_kept(&mut doc, &src, &PartEdit::Data { categories, series: Some(values.clone()) }).is_err());
        assert_eq!(doc.passthrough, before);
    }
    // The same cells holding the bar's categories and the scatter's x values: refused too.
    assert!(edit_part(combo(SCATTER).as_bytes(), &PartEdit::Data { categories: None, series: Some(values.clone()) }).is_err());

    let done = edit_kept(&mut doc, &src, &PartEdit::Data { categories: Some(vec!["a".into(), "b".into(), "c".into()]), series: Some(values) });
    assert_eq!(done.unwrap().workbook, "updated");
}

/// A chart one of whose series reads its cells from another sheet refuses new data: the edit would
/// write that series into the first series' sheet.
#[test]
fn a_chart_with_a_series_on_another_sheet_refuses_new_data() {
    let two_sheets = String::from_utf8(word_chart()).unwrap().replace("Sheet1!$C$2:$C$4", "Sheet2!$C$2:$C$4");
    let (mut doc, src) = kept_doc();
    doc.passthrough.insert("word/charts/chart1.xml".into(), Arc::new(two_sheets.into_bytes()));
    let before = doc.passthrough.clone();
    assert!(edit_kept(&mut doc, &src, &new_data(&data(&["a"], &[("x", &[1.0]), ("y", &[2.0])]))).is_err());
    assert_eq!(doc.passthrough, before);
}

/// A chart whose cells aren't in Word's layout (here: values in C5:C7 and categories in B5:B7, as
/// Excel can make one) refuses new data rather than writing it over A1 and losing track of its own
/// cells; the document is left as it was.
#[test]
fn a_chart_laid_out_elsewhere_in_its_sheet_refuses_new_data() {
    let elsewhere =
        String::from_utf8(word_chart()).unwrap().replace("Sheet1!$B$2:$B$4", "Sheet1!$C$5:$C$7").replace("Sheet1!$A$2:$A$4", "Sheet1!$B$5:$B$7");
    let want = new_data(&data(&["a"], &[("x", &[1.0])]));
    assert!(edit_part(elsewhere.as_bytes(), &want).is_err());
    assert!(edit_part(elsewhere.as_bytes(), &PartEdit::Title(Some("Still a title".into()))).is_ok(), "other edits don't move cells");

    let (mut doc, src) = kept_doc();
    doc.passthrough.insert("word/charts/chart1.xml".into(), Arc::new(elsewhere.into_bytes()));
    let before = doc.passthrough.clone();
    assert!(edit_kept(&mut doc, &src, &want).is_err());
    assert_eq!(doc.passthrough, before);
}

/// The names the sheet's table needs (unique, non-empty) are the chart's names too, so Word
/// refreshing the chart from its sheet doesn't rename a series.
#[test]
fn a_kept_charts_names_follow_its_tables_column_names() {
    let (mut doc, src) = kept_doc();
    let done = edit_kept(&mut doc, &src, &new_data(&data(&["a"], &[("Same", &[1.0]), ("Same", &[2.0])]))).unwrap();
    let names: Vec<String> = read_kept(&doc, &done.source).unwrap().data.series.into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["Same", "Same2"]);
    let manifest = String::from_utf8(doc.passthrough[MANIFEST].to_vec()).unwrap();
    let new_chart = &done.source.refs[0].target;
    let wb = manifest.lines().find(|l| l.starts_with(&format!("R\t{new_chart}\trId3"))).unwrap().split('\t').nth(4).unwrap().to_string();
    let c1 = sheet_cell(&doc.passthrough[&wb], "C1").unwrap();
    assert_eq!(c1.find(Local("t")).map(|t| t.text().into_owned()).as_deref(), Some("Same2"));
}

/// A document holding `word_chart` as a kept object, its workbook beside it.
fn kept_doc() -> (Document, Embedded) {
    let mut doc = Document::default();
    doc.passthrough.insert("word/charts/chart1.xml".into(), Arc::new(word_chart()));
    doc.passthrough.insert("word/embeddings/Microsoft_Excel_Worksheet.xlsx".into(), Arc::new(workbook()));
    let manifest = concat!(
        "P\tword/charts/chart1.xml\tapplication/vnd.openxmlformats-officedocument.drawingml.chart+xml\n",
        "P\tword/embeddings/Microsoft_Excel_Worksheet.xlsx\tapplication/vnd.openxmlformats-officedocument.spreadsheetml.sheet\n",
        "R\tword/charts/chart1.xml\trId3\thttp://schemas.openxmlformats.org/officeDocument/2006/relationships/package\tword/embeddings/Microsoft_Excel_Worksheet.xlsx\tI\n",
    );
    doc.passthrough.insert(MANIFEST.into(), Arc::new(manifest.as_bytes().to_vec()));
    let src = Embedded {
        xml: "<a:graphic/>".into(),
        refs: vec![EmbeddedRef {
            id: "rId9".into(),
            kind: "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chart".into(),
            target: "word/charts/chart1.xml".into(),
            external: false,
        }],
    };
    (doc, src)
}

#[test]
fn a_kept_chart_is_edited_into_new_parts() {
    let (mut doc, src) = kept_doc();
    let before = doc.passthrough.clone();
    let want = data(&["Q1"], &[("Plan", &[7.0])]);
    let done = edit_kept(&mut doc, &src, &new_data(&want)).unwrap();
    assert_eq!(done.workbook, "updated");
    let new_chart = &done.source.refs[0].target;
    assert_ne!(new_chart, "word/charts/chart1.xml");
    assert_eq!(read_kept(&doc, &done.source).unwrap().data, want);
    for (k, v) in &before {
        if k != MANIFEST {
            assert_eq!(doc.passthrough.get(k), Some(v), "{k} is kept for the chart's other copies and undo");
        }
    }
    let manifest = String::from_utf8(doc.passthrough[MANIFEST].to_vec()).unwrap();
    let wb_line = manifest.lines().find(|l| l.starts_with(&format!("R\t{new_chart}\trId3"))).unwrap();
    let wb = wb_line.split('\t').nth(4).unwrap();
    assert_ne!(wb, "word/embeddings/Microsoft_Excel_Worksheet.xlsx", "the workbook is copied too");
    assert!(unzip(&doc.passthrough[wb], "xl/worksheets/sheet1.xml").contains("Plan"));

    // A second edit replaces the suffix rather than growing it.
    let again = edit_kept(&mut doc, &done.source, &PartEdit::Title(Some("T".into()))).unwrap();
    assert!(again.source.refs[0].target.matches("-e").count() == 1, "{}", again.source.refs[0].target);
    assert_eq!(again.workbook, "none");
}

#[test]
fn a_linked_workbook_is_left_alone() {
    let (mut doc, src) = kept_doc();
    let manifest = "P\tword/charts/chart1.xml\tapplication/vnd.openxmlformats-officedocument.drawingml.chart+xml\nR\tword/charts/chart1.xml\trId3\thttp://schemas.openxmlformats.org/officeDocument/2006/relationships/oleObject\tfile:///C:/data.xlsx\tE\n";
    doc.passthrough.insert(MANIFEST.into(), Arc::new(manifest.as_bytes().to_vec()));
    let done = edit_kept(&mut doc, &src, &new_data(&data(&["a"], &[("b", &[1.0])]))).unwrap();
    assert_eq!(done.workbook, "linked");
}

#[test]
fn an_excel_97_workbook_refuses_the_edit_and_changes_nothing() {
    let (mut doc, src) = kept_doc();
    doc.passthrough.insert("word/embeddings/Microsoft_Excel_Worksheet.xlsx".into(), Arc::new(b"\xD0\xCF\x11\xE0 not a zip".to_vec()));
    let manifest = doc.passthrough[MANIFEST].clone();
    let manifest = String::from_utf8_lossy(&manifest).replace("spreadsheetml.sheet", "ms-excel");
    doc.passthrough.insert(MANIFEST.into(), Arc::new(manifest.into_bytes()));
    let before = doc.passthrough.clone();
    assert!(edit_kept(&mut doc, &src, &new_data(&data(&["a"], &[("b", &[1.0])]))).is_err());
    assert_eq!(doc.passthrough, before);
}

#[test]
fn hostile_parts_are_refused_without_panicking() {
    for bytes in [
        &b""[..],
        b"<x/>",
        b"<c:chartSpace xmlns:c='u'/>",
        b"\xFF\xFE garbage",
        b"<c:chartSpace xmlns:c='u'><c:chart><c:plotArea><c:barChart/></c:plotArea></c:chart></c:chartSpace>",
    ] {
        assert!(read_part(bytes).is_none());
        for e in [new_data(&data(&["a"], &[("b", &[1.0])])), PartEdit::Title(Some("t".into())), PartEdit::Legend(None), PartEdit::DataLabels(true)] {
            let _ = edit_part(bytes, &e);
        }
        assert!(draw_part(bytes, &[], 100.0, 100.0).is_empty() || !bytes.is_empty());
    }
    assert!(edit_workbook(b"not a zip", None, &data(&["a"], &[("b", &[1.0])]), false, 1, 1).is_err());
    let huge = data(&["a"; 10], &[("b", &[f64::NAN, f64::INFINITY, 1e308])]);
    let out = edit_part(&word_chart(), &new_data(&huge)).unwrap();
    assert_eq!(read_part(&out).unwrap().data.series[0].values[..3], [None, None, Some(1e308)]);
}

#[test]
fn sheet_names_and_columns() {
    assert_eq!(column(0), "A");
    assert_eq!(column(25), "Z");
    assert_eq!(column(26), "AA");
    assert_eq!(column(701), "ZZ");
    assert_eq!(sheet_ref("Sheet1"), "Sheet1");
    assert_eq!(sheet_name(&sheet_ref("Bob's data")), "Bob's data");
}
