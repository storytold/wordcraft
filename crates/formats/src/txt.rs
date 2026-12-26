//! Plain text: UTF-8 (with or without BOM), UTF-16 LE/BE (BOM or sniffed), else the legacy
//! encoding the bytes look like (GBK/GB18030, Big5, Shift_JIS, EUC-KR, Windows code pages…;
//! #778), Windows-1252 when nothing fits better.
//! Export writes UTF-8 with CRLF line ends; list paragraphs get their label and a tab, table
//! cells are separated by tabs. Visible body text boxes follow the body, then footnotes
//! and endnotes (those cited in a box too) as `[mark] note`.

use wordcraft_doc::{Document, Paragraph, para_block};

pub use wordcraft_doc::encoding::cp1252;

use crate::model::{FBlock, FlowOpts, Fmt, Inline, ListCounter, from_doc_with, part_flow};

#[cfg(test)]
mod legacy_oracle_tests;

const UTF32_LE_BOM: &[u8] = &[0xFF, 0xFE, 0x00, 0x00];
const UTF32_BE_BOM: &[u8] = &[0x00, 0x00, 0xFE, 0xFF];

fn utf32(b: &[u8], le: bool) -> String {
    let (units, tail) = b.as_chunks::<4>();
    units
        .iter()
        .map(|c| {
            let u = if le { u32::from_le_bytes(*c) } else { u32::from_be_bytes(*c) };
            char::from_u32(u).unwrap_or('\u{FFFD}')
        })
        .chain((!tail.is_empty()).then_some(char::REPLACEMENT_CHARACTER))
        .collect()
}

fn decode_utf32_bom(b: &[u8]) -> Option<String> {
    if let Some(rest) = b.strip_prefix(UTF32_LE_BOM) {
        return Some(utf32(rest, true));
    }
    b.strip_prefix(UTF32_BE_BOM).map(|rest| utf32(rest, false))
}

// Detection is shared with the other Craft apps. WordCraft's `cp1252` and encoding_rs agree on
// every byte (pinned by `legacy_oracle_tests`), so a Windows-1252 guess needs no local mapping.
pub use craft_mime::detect::legacy;

/// Does `b` look like plain text ([`craft_mime::detect::is_text`])? A UTF-32 BOM counts as text.
pub fn is_text(b: &[u8]) -> bool {
    b.starts_with(UTF32_LE_BOM) || b.starts_with(UTF32_BE_BOM) || craft_mime::detect::is_text(b)
}

/// Decode text bytes: a UTF-32 BOM first, then [`craft_mime::detect::decode`] (other BOMs, UTF-16
/// without BOM, UTF-8, the legacy encoding the bytes look like).
pub fn decode(b: &[u8]) -> String {
    decode_utf32_bom(b).unwrap_or_else(|| craft_mime::detect::decode(b))
}

/// Decode bytes in a named encoding (a WHATWG label such as `gbk`, `gb18030`, `big5`,
/// `shift_jis`, `euc-kr`, `utf-16le`, `windows-1251`); `None` when the label isn't known.
/// The generic `utf-32` label honors either BOM and defaults to little-endian without one.
pub fn decode_as(b: &[u8], label: &str) -> Option<String> {
    let clean = label.trim().to_ascii_lowercase();
    match clean.as_str() {
        "utf-32" => return Some(decode_utf32_bom(b).unwrap_or_else(|| utf32(b, true))),
        "utf-32le" => return Some(utf32(b.strip_prefix(UTF32_LE_BOM).unwrap_or(b), true)),
        "utf-32be" => return Some(utf32(b.strip_prefix(UTF32_BE_BOM).unwrap_or(b), false)),
        _ => {}
    }
    let enc = encoding_rs::Encoding::for_label(clean.as_bytes())?;
    Some(enc.decode(b).0.into_owned())
}

/// A document with one paragraph per line, with vertical tabs as manual line breaks.
pub fn import(bytes: &[u8]) -> Document {
    let text = decode(bytes);
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let clean: String = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\u{000B}' | '\u{000C}' | '\u{000E}')).collect();
    let mut doc = Document::new();
    doc.body = clean
        .split('\n')
        .map(|line| {
            let paragraph = if line.contains('\u{000B}') {
                Paragraph::with_text(&line.replace('\u{000B}', "\n"), Default::default())
            } else {
                Paragraph::with_text(line, Default::default())
            };
            para_block(paragraph)
        })
        .collect();
    doc
}

/// [`import`] onto `page`: plain text gives no page size (#1381).
pub fn import_on(bytes: &[u8], page: &wordcraft_doc::SectionProps) -> Document {
    let mut doc = import(bytes);
    doc.last_section = page.clone();
    doc
}

/// `starts` (body level only) says which of `blocks` begin a paragraph of the document rather
/// than continue one after a page break inside it.
fn blocks_text(blocks: &[FBlock], starts: &[bool], out: &mut Vec<String>, lists: &mut ListCounter, depth: usize) {
    for (i, b) in blocks.iter().enumerate() {
        match b {
            FBlock::Para(p) => {
                let mut line = String::new();
                match p.list {
                    Some(li) => {
                        line.push_str(&"\t".repeat(li.level as usize));
                        line.push_str(&lists.label(li));
                        line.push('\t');
                    }
                    None => lists.reset(),
                }
                let text = p.shown_text();
                if depth == 0 {
                    // A column break stays the U+000E `import` reads as one (#9695).
                    line.push_str(&text.replace('\n', "\r\n").replace('\u{000C}', ""));
                    // A page break is the form feed `import` reads as one. One inside a paragraph
                    // stays inside its line, so the paragraph it split comes back whole; one
                    // between paragraphs starts the next line, keeping them apart.
                    if p.page_break {
                        line.insert(0, '\u{000C}');
                        if !starts.get(i).copied().unwrap_or(true)
                            && let Some(prev) = out.last_mut()
                        {
                            prev.push_str(&line);
                            continue;
                        }
                    }
                } else {
                    line.push_str(&text.replace('\u{000C}', ""));
                }
                out.push(line);
            }
            FBlock::Table(t) => {
                lists.reset();
                let cols = t.cols();
                for row in &t.rows {
                    let mut cells: Vec<String> = Vec::new();
                    for c in row {
                        if c.covered || depth > 8 {
                            cells.push(String::new());
                        } else {
                            let mut parts = Vec::new();
                            blocks_text(&c.blocks, &[], &mut parts, &mut ListCounter::default(), depth + 1);
                            parts.retain(|part| !part.is_empty());
                            // Flatten structural separators while preserving spaces typed in the cell.
                            cells.push(
                                parts
                                    .join(" ")
                                    .replace("\r\n", " ")
                                    .replace(['\t', '\r', '\n', '\u{000B}', '\u{000E}', '\u{0085}', '\u{2028}', '\u{2029}'], " "),
                            );
                        }
                        for _ in 1..c.colspan.clamp(1, 63) {
                            cells.push(String::new());
                        }
                    }
                    cells.resize(cols, String::new());
                    out.push(cells.join("\t"));
                }
            }
        }
    }
}

/// A note's text on one line: its paragraphs and cells apart by a space.
fn note_text(blocks: &[FBlock]) -> String {
    let mut lines = Vec::new();
    blocks_text(blocks, &[], &mut lines, &mut ListCounter::default(), 1);
    let text = lines.join(" ").replace('\u{000E}', " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Puts the mark of each note reference in the text as `[mark]` and adds its `[mark] note` line to
/// `notes`. Footnotes and endnotes share one numbering, so no two automatic marks are the same; a
/// custom mark takes a number too, as in the layout.
fn mark_notes(blocks: &mut [FBlock], notes: &mut Vec<String>) {
    for b in blocks {
        match b {
            FBlock::Para(p) => {
                for i in &mut p.inlines {
                    if let Inline::Note { custom, blocks, .. } = i {
                        // A reference whose note isn't in the document (a copied fragment has only
                        // the body) has no text to show: it leaves no mark and no note.
                        let mark = if blocks.is_empty() {
                            String::new()
                        } else {
                            let mark = if custom.is_empty() { format!("[{}]", notes.len() + 1) } else { format!("[{custom}]") };
                            notes.push(format!("{mark} {}", note_text(blocks)));
                            mark
                        };
                        *i = Inline::Text(mark, Fmt::default());
                    }
                }
            }
            FBlock::Table(t) => {
                for c in t.rows.iter_mut().flatten().filter(|c| !c.covered) {
                    mark_notes(&mut c.blocks, notes);
                }
            }
        }
    }
}

/// Marks each run of `blocks` (cells included) whose character style hides it as hidden itself, as
/// a run hidden directly is, which the flow leaves out of plain text. A run that states it is
/// visible stays visible.
fn hide_styled_runs(styles: &craft_wordmodel::styles::StyleSheet, blocks: &mut craft_wordmodel::Blocks) {
    for b in blocks {
        match std::sync::Arc::make_mut(b) {
            craft_wordmodel::Block::Para(p) => {
                for run in &mut p.runs {
                    if run.props.hidden != Some(true) && crate::model::is_hidden(styles, &run.props) {
                        run.props.hidden = Some(true);
                    }
                }
            }
            craft_wordmodel::Block::Table(t) => {
                for cell in t.rows.iter_mut().flat_map(|row| row.cells.iter_mut()) {
                    hide_styled_runs(styles, &mut cell.blocks);
                }
            }
        }
    }
}

/// Which of the flow blocks of `blocks` start one of the story's own paragraphs. The flow splits a
/// paragraph at each page break inside it, the same as two paragraphs with a break starting the
/// second, and this tells them apart. Empty when the counts disagree with `flow_len`.
fn paragraph_starts(shared: &craft_wordmodel::Document, blocks: &craft_wordmodel::Blocks, flow_len: usize, opts: FlowOpts) -> Vec<bool> {
    let starts: Vec<bool> = blocks
        .iter()
        .flat_map(|b| {
            let pieces = match &**b {
                craft_wordmodel::Block::Para(_) => part_flow(shared, &vec![b.clone()], opts).len().max(1),
                craft_wordmodel::Block::Table(_) => 1,
            };
            std::iter::once(true).chain(std::iter::repeat_n(false, pieces - 1))
        })
        .collect();
    if starts.len() == flow_len { starts } else { Vec::new() }
}

/// UTF-8 text, CRLF line ends; a page break is a form feed and a column break U+000E. The notes
/// follow the text after an empty line.
pub fn export(doc: &Document) -> Vec<u8> {
    let Ok(mut shared) = wordcraft_docx::to_shared_model(doc) else {
        return Vec::new();
    };
    // The flow drops only text a run hides itself, so text its character style hides is marked.
    let styles = shared.styles.clone();
    hide_styled_runs(&styles, &mut shared.body);
    shared.parts.values_mut().for_each(|part| hide_styled_runs(&styles, &mut part.blocks));
    let opts = FlowOpts { notes: true, ..Default::default() };
    let mut flow = from_doc_with(&shared, opts);
    let starts = paragraph_starts(&shared, &shared.body, flow.blocks.len(), opts);
    let mut notes = Vec::new();
    mark_notes(&mut flow.blocks, &mut notes);
    let mut lines = Vec::new();
    blocks_text(&flow.blocks, &starts, &mut lines, &mut ListCounter::default(), 0);
    // A floating box can sit in the middle of a word. Keep the body intact and put
    // each visible story on its own lines, without continuing the body's lists.
    for story in doc.body_text_boxes() {
        let wordcraft_doc::StoryRef::Part(id) = story else { continue };
        let Some(part) = shared.parts.get(&id) else { continue };
        let mut blocks = part_flow(&shared, &part.blocks, opts);
        let starts = paragraph_starts(&shared, &part.blocks, blocks.len(), opts);
        let mut text = Vec::new();
        // Notes cited in a box share the body's numbering and follow with the others. A
        // reference with a note leaves its mark, so a box that adds a note is not empty.
        mark_notes(&mut blocks, &mut notes);
        blocks_text(&blocks, &starts, &mut text, &mut ListCounter::default(), 0);
        if text.iter().any(|line| !line.is_empty()) {
            lines.extend(text);
        }
    }
    if !notes.is_empty() {
        lines.push(String::new());
        lines.extend(notes);
    }
    lines.join("\r\n").into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cell, Para};
    use wordcraft_doc::para::{COLUMN_BREAK, LINE_BREAK, PAGE_BREAK};
    use wordcraft_doc::{Block, CharProps, Paragraph, SectionProps, Table, para_block};

    #[test]
    fn utf32_marks_one_incomplete_trailing_unit() {
        for (bom, label, scalar) in [(UTF32_LE_BOM, "utf-32le", 0x1f30d_u32.to_le_bytes()), (UTF32_BE_BOM, "utf-32be", 0x1f30d_u32.to_be_bytes())] {
            let bytes = [bom, &scalar].concat();
            assert_eq!(decode(&bytes), "🌍");
            for len in 1..=3 {
                let truncated = [bytes.as_slice(), &scalar[..len]].concat();
                assert_eq!(decode(&truncated), "🌍�");
                assert_eq!(decode_as(&truncated[4..], label).as_deref(), Some("🌍�"));
            }
        }
    }

    #[test]
    fn test_utf32_bom_decode_and_sniffing() {
        let mut u32le = vec![0xFF, 0xFE, 0x00, 0x00];
        for c in "Hello 🦀".chars() {
            u32le.extend((c as u32).to_le_bytes());
        }
        assert!(is_text(&u32le));
        assert_eq!(decode(&u32le), "Hello 🦀");
        assert_eq!(decode_as(&u32le, "utf-32"), Some("Hello 🦀".into()));
        assert_eq!(decode_as(&u32le, "utf-32le"), Some("Hello 🦀".into()));
        assert_eq!(decode_as(&u32le[4..], "utf-32"), Some("Hello 🦀".into()));

        let mut u32be = vec![0x00, 0x00, 0xFE, 0xFF];
        for c in "World 🌍".chars() {
            u32be.extend((c as u32).to_be_bytes());
        }
        assert!(is_text(&u32be));
        assert_eq!(decode(&u32be), "World 🌍");
        assert_eq!(decode_as(&u32be, "utf-32"), Some("World 🌍".into()));
        assert_eq!(decode_as(&u32be, "utf-32be"), Some("World 🌍".into()));
    }

    #[test]
    fn test_import_preserves_soft_breaks() {
        let page = SectionProps { page_w: 432.0, ..Default::default() };
        let doc = import_on(b"A\x0BB\nC\x0CD\x0EE\r\nF", &page);
        let first = format!("A{LINE_BREAK}B");
        let second = format!("C{PAGE_BREAK}D{COLUMN_BREAK}E");
        assert_eq!(doc.body.len(), 3);
        assert_eq!(doc.body[0].as_para().map(|p| p.text.as_str()), Some(first.as_str()));
        assert_eq!(doc.body[1].as_para().map(|p| p.text.as_str()), Some(second.as_str()));
        assert_eq!(doc.body[2].as_para().map(|p| p.text.as_str()), Some("F"));
        assert_eq!(doc.last_section, page);
    }

    #[test]
    fn imported_vertical_tab_round_trips_as_docx_line_break() -> Result<(), wordcraft_docx::DocxError> {
        let doc = import(b"A\x0BB\nC");
        let reopened = wordcraft_docx::read(&wordcraft_docx::write(&doc)?)?;
        let first = format!("A{LINE_BREAK}B");
        assert_eq!(reopened.body.len(), 2);
        assert_eq!(reopened.body[0].as_para().map(|p| p.text.as_str()), Some(first.as_str()));
        assert_eq!(reopened.body[1].as_para().map(|p| p.text.as_str()), Some("C"));
        Ok(())
    }

    /// #9695: a page break was saved as a paragraph end and a column break was dropped, so a
    /// .txt opened and saved lost both breaks.
    #[test]
    fn page_and_column_breaks_survive_a_plain_text_save_and_reopen() {
        let doc = import(b"A\x0CB\nC\x0ED\nE");
        let reopened = import(&export(&doc));
        let texts = |d: &Document| d.body.iter().filter_map(|b| b.as_para().map(|p| p.text.clone())).collect::<Vec<_>>();
        assert_eq!(texts(&reopened), texts(&doc));
    }

    /// A form feed starting a line is a page break between two paragraphs: saved, it stays on
    /// its own line rather than joining the paragraph before it.
    #[test]
    fn a_page_break_between_paragraphs_keeps_them_apart_on_save() {
        let doc = import(b"A\n\x0CB");
        let reopened = import(&export(&doc));
        let texts = |d: &Document| d.body.iter().filter_map(|b| b.as_para().map(|p| p.text.clone())).collect::<Vec<_>>();
        assert_eq!(texts(&reopened), texts(&doc));
    }

    #[test]
    fn test_txt_export_preserves_spaces_inside_table_cells() {
        let paragraph = |text| para_block(Paragraph::with_text(text, CharProps::default()));
        let mut table = Table::new(2, 2, 200.0);
        table.rows[0].cells[0].blocks = vec![paragraph("  A\u{00A0}B  C\tD\nE\u{000E}F"), paragraph("G\u{2009}H  ")];
        table.rows[0].cells[1].blocks = vec![paragraph("Right")];
        table.rows[1].cells[1].blocks = vec![paragraph("Last")];
        let mut doc = Document::new();
        doc.body = vec![std::sync::Arc::new(Block::Table(table))];

        assert_eq!(export(&doc), "  A\u{00A0}B  C D E F G\u{2009}H  \tRight\r\n\tLast".as_bytes());
    }

    #[test]
    fn txt_table_export_flattens_record_separators_without_adding_spaces_for_empty_paragraphs() {
        let paragraph = |text| para_block(Paragraph::with_text(text, CharProps::default()));
        let mut nested = Table::new(1, 2, 40.0);
        nested.rows[0].cells[0].blocks = vec![paragraph("p")];
        nested.rows[0].cells[1].blocks = vec![paragraph("q")];
        let mut table = Table::new(2, 3, 200.0);
        table.rows[0].cells[0].blocks = vec![paragraph("A"), paragraph(""), paragraph("B"), paragraph("")];
        table.rows[0].cells[1].blocks = vec![paragraph("X"), std::sync::Arc::new(Block::Table(nested)), paragraph("")];
        table.rows[0].cells[2].blocks = vec![paragraph("  C\u{00A0}D  E\u{0085}F\u{2028}G\u{2029}H\tI\nJ\u{000E}K  ")];
        table.rows[1].cells[1].blocks = vec![paragraph("L"), paragraph("  "), paragraph("R")];
        table.rows[1].cells[2].blocks = vec![paragraph("End")];
        let mut doc = Document::new();
        doc.body = vec![std::sync::Arc::new(Block::Table(table))];

        assert_eq!(export(&doc), "A B\tX p q\t  C\u{00A0}D  E F G H I J K  \r\n\tL    R\tEnd".as_bytes());
    }

    #[test]
    fn test_table_export_colspan_covered_and_newline_cleaning() {
        let mut t = crate::model::FTable::default();
        let mut c1 = Cell { colspan: 2, ..Default::default() };
        let mut p1 = Para::default();
        p1.push_text("Merged\r\nHeader\tItem\rWith\u{000B}Breaks", &Fmt::default());
        c1.blocks.push(FBlock::Para(p1));

        let mut c2 = Cell::default();
        let mut p2 = Para::default();
        p2.push_text("Col 3", &Fmt::default());
        c2.blocks.push(FBlock::Para(p2));

        let c3 = Cell { covered: true, ..Default::default() };

        let mut c4 = Cell::default();
        let mut p4 = Para::default();
        p4.push_text("Row 2 Col 2", &Fmt::default());
        c4.blocks.push(FBlock::Para(p4));

        let mut c5 = Cell::default();
        let mut p5 = Para::default();
        p5.push_text("Row 2 Col 3", &Fmt::default());
        c5.blocks.push(FBlock::Para(p5));

        t.rows.push(vec![c1, c2]);
        t.rows.push(vec![c3, c4, c5]);

        let mut out = Vec::new();
        let blocks = vec![FBlock::Table(t)];
        blocks_text(&blocks, &[], &mut out, &mut ListCounter::default(), 0);

        assert_eq!(out.len(), 2);
        // The second field pads the two-column span of the first cell.
        assert_eq!(out[0], "Merged Header Item With Breaks\t\tCol 3");
        // Row 2: Covered cell is empty -> "\tRow 2 Col 2\tRow 2 Col 3"
        assert_eq!(out[1], "\tRow 2 Col 2\tRow 2 Col 3");
    }

    fn text_box_shape(story: u32) -> wordcraft_doc::InlineObject {
        wordcraft_doc::InlineObject::Shape {
            kind: wordcraft_doc::para::ShapeKind::TextBox,
            w: 50.0,
            h: 20.0,
            fill: None,
            stroke: None,
            stroke_width: 0.0,
            float: Default::default(),
            story: Some(story),
            freeform: None,
            effects: Default::default(),
            extra: Default::default(),
        }
    }

    /// A body text box keeps its notes (numbered after the body's, listed after the text) and a
    /// page break inside one of its paragraphs, as the body does.
    #[test]
    fn body_text_box_keeps_its_notes_and_page_breaks_like_the_body() {
        use wordcraft_doc::{InlineObject, PartKind, Pos, StoryRef, para::NoteKind};
        let mut doc = Document::from_text("Body");
        let note_of = |doc: &mut Document, text| doc.add_part(PartKind::Footnote, vec![para_block(Paragraph::with_text(text, CharProps::default()))]);
        let (body_note, box_note) = (note_of(&mut doc, "Body note"), note_of(&mut doc, "Box note"));
        let story = doc.add_part(PartKind::TextBox, vec![para_block(Paragraph::with_text(&format!("A{PAGE_BREAK}B"), CharProps::default()))]);
        let cite = |id| InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() };
        let at = |off| Pos::new(StoryRef::Body, wordcraft_doc::Path::top(0), off);
        doc.insert_object(&at(4), cite(body_note), &CharProps::default()).unwrap();
        let off = doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().len();
        doc.insert_object(&at(off), text_box_shape(story), &CharProps::default()).unwrap();
        let end = doc.end_of(StoryRef::Part(story));
        doc.insert_object(&end, cite(box_note), &CharProps::default()).unwrap();

        let text = String::from_utf8(export(&doc)).unwrap();
        assert_eq!(text, format!("Body[1]\r\nA{}B[2]\r\n\r\n[1] Body note\r\n[2] Box note", '\u{000C}'));
    }

    /// Text a character style hides stays out of the body and of a text box, as text hidden
    /// directly does; a run that says it is visible stays.
    #[test]
    fn text_hidden_by_a_character_style_stays_out_of_the_export() {
        use wordcraft_doc::styles::{Style, StyleKind};
        use wordcraft_doc::{PartKind, Pos, StoryRef};
        let mut doc = Document::new();
        std::sync::Arc::make_mut(&mut doc.styles).upsert(Style {
            id: "Secret".into(),
            name: "Secret".into(),
            kind: StyleKind::Character,
            chr: CharProps { hidden: Some(true), ..Default::default() },
            ..Default::default()
        });
        let styled = |text, hidden| Paragraph::with_text(text, CharProps { style: Some("Secret".into()), hidden, ..Default::default() });
        let story = doc.add_part(PartKind::TextBox, vec![para_block(styled("box secret", None)), para_block(styled("box shown", Some(false)))]);
        doc.body = vec![para_block(styled("body secret", None)), para_block(styled("body shown", Some(false)))];
        let off = doc.para(StoryRef::Body, &wordcraft_doc::Path::top(1)).unwrap().len();
        let at = Pos::new(StoryRef::Body, wordcraft_doc::Path::top(1), off);
        doc.insert_object(&at, text_box_shape(story), &CharProps::default()).unwrap();

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "\r\nbody shown\r\n\r\nbox shown");
    }
}
