//! Summaries of the two input documents before combining their contents.

use serde::Serialize;
use serde_json::{Value, json};
use wordcraft_doc::{Block, Blocks, InlineObject, PartKind, StoryRef};

use crate::{CmdError, CmdResult, Session};

/// Both ids refer to open documents, including edits that have not been saved.
/// Lay out one document at a time so two large layouts need not coexist.
pub(super) fn run(s: &mut Session, v: &Value) -> CmdResult {
    let id = v.get("id").and_then(Value::as_u64).ok_or_else(|| CmdError::Params("`id` must be the second document's id".into()))?;
    if id == s.document_id() || !s.is_open(id) {
        return Err(CmdError::Params("choose a different open document for the merge summary".into()));
    }
    let first = Summary::of(s);
    let second = s.with_document(id, |other| Summary::of(other))?;
    Ok(json!({"first": first, "second": second}))
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary {
    id: u64,
    pages: usize,
    sections: usize,
    tables: usize,
    images: usize,
    equations: usize,
    graphics: usize,
    headers: usize,
    footers: usize,
    footnotes: usize,
    endnotes: usize,
    text_boxes: usize,
}

impl Summary {
    fn of(s: &Session) -> Self {
        let mut summary = Self { id: s.document_id(), pages: s.print_layout(false).pages.len(), sections: s.doc.sections().len(), ..Self::default() };
        // Count a referenced part once, even when it prints on many pages. Leave
        // detached parts, comment text and unused media out of the input totals.
        for story in s.doc.shown_stories() {
            match story {
                StoryRef::Body => summary.count(&s.doc.body),
                StoryRef::Part(id) => {
                    let Some(part) = s.doc.parts.get(&id) else { continue };
                    match part.kind {
                        PartKind::Header => summary.headers += 1,
                        PartKind::Footer => summary.footers += 1,
                        PartKind::Footnote => summary.footnotes += 1,
                        PartKind::Endnote => summary.endnotes += 1,
                        PartKind::TextBox => summary.text_boxes += 1,
                        PartKind::Comment => continue,
                    }
                    summary.count(&part.blocks);
                }
            }
        }
        summary
    }

    fn count(&mut self, blocks: &Blocks) {
        let mut pending = vec![blocks];
        while let Some(blocks) = pending.pop() {
            for block in blocks {
                match block.as_ref() {
                    Block::Table(table) => {
                        self.tables += 1;
                        pending.extend(table.rows.iter().flat_map(|row| row.cells.iter().map(|cell| &cell.blocks)));
                    }
                    Block::Para(para) => {
                        let mut objects = para.live_objects();
                        while let Some(object) = objects.pop() {
                            match object {
                                InlineObject::Image { .. } => self.images += 1,
                                InlineObject::Equation { .. } => self.equations += 1,
                                InlineObject::Graphic { .. } => self.graphics += 1,
                                InlineObject::Group { children, .. } => objects.extend(children.iter().map(|child| &child.obj)),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::{Document, PartKind};

    use crate::{Session, cmd::insert::base64_encode, tests::tiny_png};

    #[test]
    fn merge_summary_counts_unsaved_objects_in_cells_and_keeps_both_histories() {
        let mut doc = Document::from_text("First");
        let header = doc.add_part(PartKind::Header, Document::from_text("Repeated title").body);
        doc.last_section.headers.default = Some(header);
        doc.add_part(PartKind::Header, Document::from_text("Unused").body);
        let mut s = Session::new(doc);
        let first = s.document_id();
        s.run("insert.pageBreak", &json!({})).unwrap();
        s.run("text.insert", &json!({"text":"Second page"})).unwrap();
        let first_pages = s.print_layout(false).pages.len();
        let first_state = (s.sel.clone(), s.rev(), s.undo_depth());
        let second = s.add_document(Document::from_text("Other"));
        s.run("insert.table", &json!({"rows":1,"cols":1})).unwrap();
        s.run("insert.equation", &json!({"linear":"a+b","edit":false})).unwrap();
        let picture = base64_encode(&tiny_png());
        for _ in 0..2 {
            s.run("insert.picture", &json!({"data":picture})).unwrap();
        }
        let second_state = (s.sel.clone(), s.rev(), s.undo_depth());
        s.activate(first).unwrap();
        let documents = s.documents();
        let result = s.run("document.mergeSummary", &json!({"id":second})).unwrap();
        assert_eq!(result["first"]["id"], first);
        assert_eq!(result["second"]["id"], second);
        assert_eq!(result["first"]["pages"], first_pages);
        assert!(first_pages > result["second"]["pages"].as_u64().unwrap() as usize);
        assert_eq!(result["first"]["headers"], 1);
        assert_eq!(result["first"]["tables"], 0);
        assert_eq!(result["second"]["tables"], 1);
        assert_eq!(result["second"]["equations"], 1);
        assert_eq!(result["second"]["images"], 2);
        assert_eq!(s.documents(), documents);
        assert_eq!((s.sel.clone(), s.rev(), s.undo_depth()), first_state);
        s.activate(second).unwrap();
        assert_eq!((s.sel.clone(), s.rev(), s.undo_depth()), second_state);
    }

    #[test]
    fn merge_summary_refuses_the_same_missing_or_closed_document() {
        let mut s = Session::new(Document::new());
        let first = s.document_id();
        let second = s.add_document(Document::new());
        s.close_document(second).unwrap();
        for params in [json!({}), json!({"id":"second"}), json!({"id":first}), json!({"id":second})] {
            assert!(s.run("document.mergeSummary", &params).is_err());
            assert_eq!(s.document_id(), first);
        }
    }
}
