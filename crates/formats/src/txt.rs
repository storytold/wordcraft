//! Plain text: UTF-8 (with or without BOM), UTF-16 LE/BE (BOM or sniffed), else the legacy
//! encoding the bytes look like (GBK/GB18030, Big5, Shift_JIS, EUC-KR, Windows code pages…;
//! #778), Windows-1252 when nothing fits better.
//! Export writes UTF-8 with CRLF line ends; list paragraphs get their label and a tab, table
//! cells are separated by tabs; footnotes and endnotes follow the text as `[mark] note`.

use std::collections::VecDeque;
use std::sync::Arc;

use wordcraft_doc::numbering::Counters;
use wordcraft_doc::{Document, Paragraph, para_block};

pub use wordcraft_doc::encoding::cp1252;

use crate::model::{FBlock, FlowOpts, Fmt, Inline, from_doc_with, part_flow};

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

fn para_label(doc: &Document, p: &Paragraph, counters: &mut Counters) -> Option<(u8, String)> {
    let n = p.props.numbering.or_else(|| doc.styles.resolve_para(&p.props).numbering).filter(|n| n.num != 0)?;
    let (label, def) = counters.next_label(&doc.numbering, n.num, n.level)?;
    let font = doc.styles.resolve_char(p.props.style.as_deref(), &p.mark.clone().overlaid(&def.chr)).font;
    let label = wordcraft_doc::symbol_fonts::map_text(&font, &label);
    (!label.is_empty()).then_some((n.level.min(8), label))
}

fn visible_note_ids(p: &Paragraph) -> Vec<u32> {
    let mut ids = Vec::new();
    let mut k = 0usize;
    for (range, props) in p.run_ranges() {
        let hidden = props.hidden.unwrap_or(false) || props.del.is_some();
        for c in p.text[range].chars() {
            if c == wordcraft_doc::para::OBJ {
                if !hidden && let Some(wordcraft_doc::InlineObject::NoteRef { id, .. }) = p.objects.get(k) {
                    ids.push(*id);
                }
                k += 1;
            }
        }
    }
    ids
}

struct LabelCollector<'a> {
    doc: &'a Document,
    shared: &'a craft_wordmodel::Document,
    opts: FlowOpts,
    counters: Counters,
    out: VecDeque<Option<(u8, String)>>,
    note_ids: VecDeque<u32>,
}

impl<'a> LabelCollector<'a> {
    fn collect(
        &mut self,
        flow_blocks: &[FBlock],
        doc_blocks: &[Arc<wordcraft_doc::Block>],
        shared_blocks: &[Arc<craft_wordmodel::Block>],
        depth: usize,
    ) -> usize {
        let mut fi = 0;
        for (db, sb) in doc_blocks.iter().zip(shared_blocks) {
            match (&**db, &**sb) {
                (wordcraft_doc::Block::Para(dp), craft_wordmodel::Block::Para(_)) => {
                    let label = para_label(self.doc, dp, &mut self.counters);
                    if dp.section.is_some() {
                        self.counters.section_break(&self.doc.numbering);
                    }
                    if self.opts.notes {
                        self.note_ids.extend(visible_note_ids(dp));
                    }
                    let pieces = part_flow(self.shared, &vec![sb.clone()], self.opts).len().max(1);
                    self.out.push_back(label);
                    for _ in 1..pieces {
                        self.out.push_back(None);
                    }
                    fi += pieces;
                }
                (wordcraft_doc::Block::Table(dt), craft_wordmodel::Block::Table(st)) => {
                    if let Some(FBlock::Table(ft)) = flow_blocks.get(fi) {
                        if depth <= 8 {
                            for ((dr, sr), fr) in dt.rows.iter().zip(&st.rows).zip(&ft.rows) {
                                for ((dc, sc), fc) in dr.cells.iter().zip(&sr.cells).zip(fr.iter().skip(sr.first_grid())) {
                                    if !fc.covered {
                                        self.collect(&fc.blocks, &dc.blocks, &sc.blocks, depth + 1);
                                    }
                                }
                            }
                        }
                        fi += 1;
                    } else {
                        // `craft_flow` flattens tables at `depth >= MAX_DEPTH` into their cells'
                        // blocks in place instead of emitting an `FBlock::Table`.
                        for (dr, sr) in dt.rows.iter().zip(&st.rows) {
                            for (dc, sc) in dr.cells.iter().zip(&sr.cells) {
                                let rest = flow_blocks.get(fi..).unwrap_or(&[]);
                                fi += self.collect(rest, &dc.blocks, &sc.blocks, depth);
                            }
                        }
                    }
                }
                _ => {
                    fi += 1;
                }
            }
        }
        fi
    }
}

/// `starts` (body level only) says which of `blocks` begin a paragraph of the document rather
/// than continue one after a page break inside it.
fn blocks_text(blocks: &[FBlock], starts: &[bool], labels: &mut VecDeque<Option<(u8, String)>>, out: &mut Vec<String>, depth: usize) {
    for (i, b) in blocks.iter().enumerate() {
        match b {
            FBlock::Para(p) => {
                let mut line = String::new();
                if let Some((level, label)) = labels.pop_front().flatten() {
                    line.push_str(&"\t".repeat(level as usize));
                    line.push_str(&label);
                    line.push('\t');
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
                let cols = t.cols();
                for row in &t.rows {
                    let mut cells: Vec<String> = Vec::new();
                    for c in row {
                        if c.covered || depth > 8 {
                            cells.push(String::new());
                        } else {
                            let mut parts = Vec::new();
                            blocks_text(&c.blocks, &[], labels, &mut parts, depth + 1);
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
fn note_text(blocks: &[FBlock], labels: &mut VecDeque<Option<(u8, String)>>) -> String {
    let mut lines = Vec::new();
    blocks_text(blocks, &[], labels, &mut lines, 1);
    let text = lines.join(" ").replace('\u{000E}', " ");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Puts the mark of each note reference in the text as `[mark]` and adds its `[mark] note` line to
/// `notes`. Footnotes and endnotes share one numbering, so no two automatic marks are the same; a
/// custom mark takes a number too, as in the layout.
fn mark_notes(blocks: &mut [FBlock], doc: &Document, shared: &craft_wordmodel::Document, note_ids: &mut VecDeque<u32>, notes: &mut Vec<String>) {
    for b in blocks {
        match b {
            FBlock::Para(p) => {
                for i in &mut p.inlines {
                    if let Inline::Note { custom, blocks, .. } = i {
                        let note_id = note_ids.pop_front();
                        // A reference whose note isn't in the document (a copied fragment has only
                        // the body) has no text to show: it leaves no mark and no note.
                        let mark = if blocks.is_empty() {
                            String::new()
                        } else {
                            let mark = if custom.is_empty() { format!("[{}]", notes.len() + 1) } else { format!("[{custom}]") };
                            let mut labels = VecDeque::new();
                            if let Some(id) = note_id
                                && let (Some(dp), Some(sp)) = (doc.parts.get(&id), shared.parts.get(&id))
                            {
                                let mut collector = LabelCollector {
                                    doc,
                                    shared,
                                    opts: FlowOpts::default(),
                                    counters: Counters::default(),
                                    out: VecDeque::new(),
                                    note_ids: VecDeque::new(),
                                };
                                collector.collect(blocks, &dp.blocks, &sp.blocks, 1);
                                labels = collector.out;
                            }
                            notes.push(format!("{mark} {}", note_text(blocks, &mut labels)));
                            mark
                        };
                        *i = Inline::Text(mark, Fmt::default());
                    }
                }
            }
            FBlock::Table(t) => {
                for c in t.rows.iter_mut().flatten().filter(|c| !c.covered) {
                    mark_notes(&mut c.blocks, doc, shared, note_ids, notes);
                }
            }
        }
    }
}

/// UTF-8 text, CRLF line ends; a page break is a form feed and a column break U+000E. The notes
/// follow the text after an empty line.
pub fn export(doc: &Document) -> Vec<u8> {
    let Ok(shared) = wordcraft_docx::to_shared_model(doc) else {
        return Vec::new();
    };
    let opts = FlowOpts { notes: true, ..Default::default() };
    let mut flow = from_doc_with(&shared, opts);
    // The flow splits a paragraph at each page break inside it, the same as two paragraphs with a
    // break starting the second: which flow paragraphs start one of the document's tells them apart.
    let starts: Vec<bool> = shared
        .body
        .iter()
        .flat_map(|b| {
            let pieces = match &**b {
                craft_wordmodel::Block::Para(_) => part_flow(&shared, &vec![b.clone()], opts).len().max(1),
                craft_wordmodel::Block::Table(_) => 1,
            };
            std::iter::once(true).chain(std::iter::repeat_n(false, pieces - 1))
        })
        .collect();
    let starts = if starts.len() == flow.blocks.len() { starts } else { Vec::new() };
    let mut collector = LabelCollector { doc, shared: &shared, opts, counters: Counters::default(), out: VecDeque::new(), note_ids: VecDeque::new() };
    collector.collect(&flow.blocks, &doc.body, &shared.body, 0);
    let mut notes = Vec::new();
    mark_notes(&mut flow.blocks, doc, &shared, &mut collector.note_ids, &mut notes);
    let mut lines = Vec::new();
    blocks_text(&flow.blocks, &starts, &mut collector.out, &mut lines, 0);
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
        blocks_text(&blocks, &[], &mut VecDeque::new(), &mut out, 0);

        assert_eq!(out.len(), 2);
        // The second field pads the two-column span of the first cell.
        assert_eq!(out[0], "Merged Header Item With Breaks\t\tCol 3");
        // Row 2: Covered cell is empty -> "\tRow 2 Col 2\tRow 2 Col 3"
        assert_eq!(out[1], "\tRow 2 Col 2\tRow 2 Col 3");
    }

    /// #11625: plain-text export uses document numbering so formats, restarts and custom bullets
    /// match what the document displays.
    #[test]
    fn txt_export_preserves_list_format_restarts_and_custom_bullets() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        let roman = Arc::make_mut(&mut doc.numbering).add_list(ListKind::LowerRoman);
        let restarted = Arc::make_mut(&mut doc.numbering).restart(roman).unwrap();
        let star = Arc::make_mut(&mut doc.numbering).add_list(ListKind::BulletChar('★'));

        let item = |text, num, level| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            p.props.numbering = Some(NumRef { num, level });
            para_block(p)
        };
        doc.body = vec![
            item("one", roman, 0),
            item("two", roman, 0),
            item("three", roman, 0),
            item("four", restarted, 0),
            item("five", restarted, 0),
            item("six", star, 0),
        ];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "i.\tone\r\nii.\ttwo\r\niii.\tthree\r\ni.\tfour\r\nii.\tfive\r\n★\tsix");
    }

    #[test]
    fn txt_export_keeps_nested_list_levels_and_continues_past_empty_paragraphs() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);

        let item = |text, level| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            p.props.numbering = Some(NumRef { num, level });
            para_block(p)
        };
        doc.body = vec![item("first", 0), item("sub", 1), para_block(Paragraph::with_text("", CharProps::default())), item("second", 0)];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "1.\tfirst\r\n\ta.\tsub\r\n\r\n2.\tsecond");
    }

    #[test]
    fn txt_export_maps_symbol_bullet_from_paragraph_mark_font() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::BulletChar('\u{F0B7}'));
        Arc::make_mut(&mut doc.numbering).abstracts[0].levels[0].chr.font = None;

        let mut p = Paragraph::with_text("item", CharProps::default());
        p.props.numbering = Some(NumRef { num, level: 0 });
        p.mark.font = Some("Symbol".into());
        doc.body = vec![para_block(p)];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "•\titem");
    }

    #[test]
    fn txt_export_aligns_labels_after_table_row_with_leading_grid_padding() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
        let item = |text| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            p.props.numbering = Some(NumRef { num, level: 0 });
            para_block(p)
        };

        let mut nested = Table::new(1, 1, 80.0);
        nested.rows[0].cells[0].blocks = vec![item("nested")];

        let mut outer = Table::new(1, 1, 200.0);
        outer.rows[0].props.grid_before = 1;
        outer.rows[0].cells[0].blocks = vec![Arc::new(Block::Table(nested))];

        doc.body = vec![Arc::new(Block::Table(outer)), item("after")];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "\t1. nested\r\n2.\tafter");
    }

    #[test]
    fn txt_export_maps_symbol_bullet_from_paragraph_style_font() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        Arc::make_mut(&mut doc.styles).get_mut("Normal").unwrap().chr.font = Some("Symbol".into());
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::BulletChar('\u{F0B7}'));
        Arc::make_mut(&mut doc.numbering).abstracts[0].levels[0].chr.font = None;

        let mut p = Paragraph::with_text("item", CharProps::default());
        p.props.style = Some("Normal".into());
        p.props.numbering = Some(NumRef { num, level: 0 });
        doc.body = vec![para_block(p)];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "•\titem");
    }

    #[test]
    fn txt_export_keeps_list_labels_inside_footnotes() {
        use wordcraft_doc::para::NoteKind;
        use wordcraft_doc::props::NumRef;
        use wordcraft_doc::{InlineObject, ListKind, PartKind, Pos};

        let mut doc = Document::from_text("Main.");
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::LowerRoman);
        let item = |text| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            p.props.numbering = Some(NumRef { num, level: 0 });
            para_block(p)
        };
        let id = doc.add_part(PartKind::Footnote, vec![item("first"), item("second")]);
        doc.insert_object(&Pos::body(0, 5), InlineObject::NoteRef { kind: NoteKind::Footnote, id, custom: String::new() }, &Default::default())
            .unwrap();

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "Main.[1]\r\n\r\n[1] i. first ii. second");
    }

    #[test]
    fn txt_export_aligns_labels_across_nine_nested_tables() {
        use wordcraft_doc::ListKind;
        use wordcraft_doc::props::NumRef;

        let mut doc = Document::new();
        let num = Arc::make_mut(&mut doc.numbering).add_list(ListKind::Numbered);
        let item = |text| {
            let mut p = Paragraph::with_text(text, CharProps::default());
            p.props.numbering = Some(NumRef { num, level: 0 });
            para_block(p)
        };

        let mut inner = item("deep");
        for _ in 0..9 {
            let mut t = Table::new(1, 1, 100.0);
            t.rows[0].cells[0].blocks = vec![inner];
            inner = Arc::new(Block::Table(t));
        }

        doc.body = vec![inner, item("after")];

        assert_eq!(String::from_utf8(export(&doc)).unwrap(), "1. deep\r\n2.\tafter");
    }
}
