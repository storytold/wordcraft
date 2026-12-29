//! The page's own actions (#10431): Delete Page, Insert Blank Page Above and Below, each on the
//! page it names, whatever page the caret is on, and each one undo step.

use serde_json::json;
use wordcraft_doc::{Block, Document, StoryRef, Table, para_block};
use wordcraft_layout::Placed;

use crate::{CmdError, Selection, Session};

/// The main text laid out on page `k`, without page breaks or white space.
fn page_text(s: &mut Session, k: usize) -> String {
    let l = s.layout();
    let mut out = String::new();
    for it in l.pages.get(k).map(|p| p.items.as_slice()).unwrap_or_default() {
        if let Placed::Lines { story: StoryRef::Body, path, para, l0, l1, .. } = it
            && let Some(p) = s.doc.para(StoryRef::Body, path)
        {
            for ln in para.lines.get(*l0..*l1).unwrap_or_default() {
                out.push_str(p.text.get(ln.start..ln.stop).unwrap_or_default());
            }
        }
    }
    out.chars().filter(|c| !c.is_whitespace() && *c != '\u{c}').collect()
}

fn pages(s: &mut Session) -> usize {
    s.layout().pages.len()
}

fn texts(s: &mut Session) -> Vec<String> {
    (0..pages(s)).map(|k| page_text(s, k)).collect()
}

/// Paragraphs of text, each ending its page with a page break but the last.
fn broken_pages(texts: &[&str]) -> Session {
    let n = texts.len();
    let text: Vec<String> = texts.iter().enumerate().map(|(i, t)| if i + 1 < n { format!("{t}\u{c}") } else { (*t).to_string() }).collect();
    Session::new(Document::from_text(&text.join("\n")))
}

fn undo(s: &mut Session) {
    s.run("edit.undo", &json!({})).unwrap();
}

#[test]
fn insert_blank_page_above_the_handbooks_second_page() {
    // The issue's example: The Open Studio Handbook, page 2 right-clicked, the caret on page 1.
    let mut s = Session::new(crate::sample::sample_document());
    let before = texts(&mut s);
    assert!(before.len() >= 2, "the sample runs onto a second page: {before:?}");
    let body = s.doc.plain_text(StoryRef::Body);
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("page.insertBlankAbove", &json!({"page": 1})).unwrap();
    let after = texts(&mut s);
    assert_eq!(after.len(), before.len() + 1, "one page more: {after:?}");
    assert_eq!(after[0], before[0], "page 1 keeps all its text");
    assert!(after[1].is_empty(), "page 2 is blank: {:?}", after[1]);
    assert_eq!(after[2], before[1], "the old page 2 is page 3");
    // The caret is on the new blank page, ready to type there.
    let caret_page = s.layout().caret_on(&s.sel.focus, 1).map(|c| c.page);
    assert_eq!(caret_page, Some(1));
    undo(&mut s);
    assert_eq!(texts(&mut s), before, "one undo step puts it back");
    assert_eq!(s.doc.plain_text(StoryRef::Body), body);
}

#[test]
fn insert_blank_page_above_and_below_the_first_and_last_pages() {
    let mut s = broken_pages(&["Alpha", "Bravo"]);
    s.run("page.insertBlankAbove", &json!({"page": 0})).unwrap();
    assert_eq!(texts(&mut s), ["", "Alpha", "Bravo"]);
    undo(&mut s);
    s.run("page.insertBlankBelow", &json!({"page": 0})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha", "", "Bravo"]);
    undo(&mut s);
    s.run("page.insertBlankBelow", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha", "Bravo", ""]);
    let caret_page = s.layout().caret_on(&s.sel.focus, 2).map(|c| c.page);
    assert_eq!(caret_page, Some(2), "the caret goes to the new last page");
    undo(&mut s);
    assert_eq!(texts(&mut s), ["Alpha", "Bravo"]);
}

#[test]
fn insert_blank_page_above_a_page_that_starts_partway_through_a_paragraph() {
    let long = "Words that run on and on across the page. ".repeat(200);
    let mut s = Session::new(Document::from_text(&long));
    let before = texts(&mut s);
    assert!(before.len() >= 2, "one paragraph over two pages");
    s.run("page.insertBlankAbove", &json!({"page": 1})).unwrap();
    let after = texts(&mut s);
    assert_eq!(after.len(), before.len() + 1);
    assert_eq!(after[0], before[0], "page 1 keeps its lines");
    assert!(after[1].is_empty(), "page 2 is blank: {:?}", after[1]);
    assert_eq!(after[2], before[1], "the old page 2 follows the blank page");
    assert_eq!(s.doc.body.len(), 1, "the paragraph is not split");
}

#[test]
fn delete_page_deletes_the_right_clicked_page_and_its_page_break() {
    let mut s = broken_pages(&["Alpha", "Bravo", "Charlie"]);
    // The caret on page 1; page 2 is the one deleted.
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha", "Charlie"]);
    undo(&mut s);
    assert_eq!(texts(&mut s), ["Alpha", "Bravo", "Charlie"]);
    s.run("page.delete", &json!({"page": 0})).unwrap();
    assert_eq!(texts(&mut s), ["Bravo", "Charlie"]);
}

#[test]
fn delete_page_on_the_last_page_removes_the_page_too() {
    // #6432: the page break ending page 1 made the last page; deleting the page takes it.
    let mut s = broken_pages(&["Alpha", "Bravo"]);
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha"]);
    // A blank page at the end goes the same way.
    s.run("page.insertBlankBelow", &json!({"page": 0})).unwrap();
    assert_eq!(pages(&mut s), 2);
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha"]);
    assert_ne!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).and_then(|p| p.props.page_break_before), Some(true));
}

#[test]
fn delete_page_keeps_the_next_pages_paragraph_formatting() {
    let mut s = broken_pages(&["Alpha", "Bravo", "Charlie"]);
    let last = wordcraft_doc::Path::top(2);
    s.doc.para_mut(StoryRef::Body, &last).unwrap().props.style = Some("Heading1".into());
    s.run("page.delete", &json!({"page": 1})).unwrap();
    let styles: Vec<Option<String>> =
        s.doc.para_paths(StoryRef::Body).iter().map(|p| s.doc.para(StoryRef::Body, p).and_then(|p| p.props.style.clone())).collect();
    assert_eq!(styles.last().cloned().flatten().as_deref(), Some("Heading1"), "{styles:?}");
}

#[test]
fn page_actions_refuse_a_page_that_starts_inside_a_split_table() {
    let mut d = Document::from_text("Before the table");
    let mut t = Table::new(80, 2, 468.0);
    for (r, row) in t.rows.iter_mut().enumerate() {
        for cell in &mut row.cells {
            cell.blocks = vec![para_block(wordcraft_doc::Paragraph::with_text(&format!("Row {r}"), Default::default()))];
        }
    }
    d.body.push(std::sync::Arc::new(Block::Table(t)));
    d.body.push(para_block(wordcraft_doc::Paragraph::new()));
    let mut s = Session::new(d);
    assert!(pages(&mut s) >= 2, "the table runs onto a second page");
    let body = s.doc.plain_text(StoryRef::Body);
    for id in ["page.delete", "page.insertBlankAbove"] {
        assert!(matches!(s.run(id, &json!({"page": 1})), Err(CmdError::Failed(_))), "{id} is refused, not done half way");
        assert_eq!(s.doc.plain_text(StoryRef::Body), body);
    }
    // Page 1 starts outside the table: a blank page goes in before it whole.
    s.run("page.insertBlankAbove", &json!({"page": 0})).unwrap();
    assert!(page_text(&mut s, 0).is_empty());
}

#[test]
fn page_actions_name_a_page_that_isnt_there() {
    let mut s = broken_pages(&["Alpha", "Bravo"]);
    for id in ["page.delete", "page.insertBlankAbove", "page.insertBlankBelow"] {
        assert!(matches!(s.run(id, &json!({"page": 2})), Err(CmdError::Params(_))), "{id}");
        assert!(matches!(s.run(id, &json!({})), Err(CmdError::Params(_))), "{id}");
    }
    assert_eq!(texts(&mut s), ["Alpha", "Bravo"]);
}

#[test]
fn insert_blank_page_above_refuses_inside_a_control_that_cant_be_edited() {
    // A rich text control over both paragraphs, its second starting page 2: a paragraph put in
    // before it would be the locked control's content.
    let mut s = broken_pages(&["Alpha", "Bravo"]);
    s.sel = Selection { anchor: s.doc.start_of(StoryRef::Body), focus: s.doc.end_of(StoryRef::Body) };
    s.run("developer.richText", &json!({"tag": "locked"})).unwrap();
    s.run("developer.properties", &json!({"control": "locked", "lockEdit": true})).unwrap();
    let body = s.doc.plain_text(StoryRef::Body);
    assert!(s.run("page.insertBlankAbove", &json!({"page": 1})).is_err(), "refused, not put inside the control");
    assert_eq!(s.doc.plain_text(StoryRef::Body), body);
    assert_eq!(pages(&mut s), 2);
    // Outside the control a blank page still goes in.
    s.run("page.insertBlankBelow", &json!({"page": 1})).unwrap();
    assert_eq!(pages(&mut s), 3);
}

#[test]
fn delete_page_on_a_last_page_that_starts_with_a_table_removes_the_page() {
    let mut d = Document::from_text("Alpha\u{c}");
    d.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 468.0))));
    d.body.push(para_block(wordcraft_doc::Paragraph::new()));
    let mut s = Session::new(d);
    assert_eq!(pages(&mut s), 2, "the page break puts the table on page 2");
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha"], "the break that made the page goes with it");
    assert!(!s.doc.body.iter().any(|b| matches!(&**b, Block::Table(_))));
}

#[test]
fn page_actions_are_off_while_a_header_is_edited() {
    let mut s = broken_pages(&["Alpha", "Bravo"]);
    s.run("insert.editHeader", &json!({})).unwrap();
    assert!(s.in_header_footer());
    let body = s.doc.plain_text(StoryRef::Body);
    for id in ["page.delete", "page.insertBlankAbove", "page.insertBlankBelow"] {
        assert!(matches!(s.run(id, &json!({"page": 0})), Err(CmdError::Disabled(_))), "{id} is refused");
        assert_eq!(s.doc.plain_text(StoryRef::Body), body, "{id} leaves the main text alone");
        assert!(s.in_header_footer(), "{id} leaves the caret in the header");
    }
    s.run("insert.closeHeader", &json!({})).unwrap();
    s.run("page.delete", &json!({"page": 0})).unwrap();
    assert_ne!(s.doc.plain_text(StoryRef::Body), body, "back in the main text, the page goes");
}

#[test]
fn insert_blank_page_above_is_not_hidden_by_formatting_waiting_at_the_caret() {
    // Hidden picked with a collapsed caret on page 1: the page breaks that make the blank page on
    // page 2 don't take it, or the page wouldn't be there.
    let long = "Words that run on and on across the page. ".repeat(200);
    let mut s = Session::new(Document::from_text(&long));
    let before = pages(&mut s);
    s.sel = Selection::caret(s.doc.start_of(StoryRef::Body));
    s.pending = Some(wordcraft_doc::props::CharProps { hidden: Some(true), ..Default::default() });
    s.run("page.insertBlankAbove", &json!({"page": 1})).unwrap();
    assert_eq!(pages(&mut s), before + 1, "one page more");
    assert!(page_text(&mut s, 1).is_empty(), "page 2 is blank");
}

#[test]
fn delete_page_on_a_last_page_after_a_table_removes_the_page() {
    // A short table, then the last paragraph starting a page of its own (Page Break Before): no
    // paragraph comes before it to take the break, so the paragraph loses it.
    let mut d = Document::from_text("Alpha");
    d.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 468.0))));
    let mut last = wordcraft_doc::Paragraph::with_text("Bravo", Default::default());
    last.props.page_break_before = Some(true);
    d.body.push(para_block(last));
    let mut s = Session::new(d);
    assert_eq!(pages(&mut s), 2, "Page Break Before puts Bravo on page 2");
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha"], "the page goes with its text");
}

/// A copy of the Normal style named `id`, changed by `f`.
fn add_style(d: &mut Document, id: &str, f: impl Fn(&mut wordcraft_doc::styles::Style)) {
    let styles = std::sync::Arc::make_mut(&mut d.styles);
    let mut st = styles.get("Normal").cloned().expect("Normal");
    st.id = id.into();
    st.name = id.into();
    f(&mut st);
    styles.upsert(st);
}

#[test]
fn insert_blank_page_above_is_not_hidden_by_a_hidden_style() {
    // The style hides its text, the text itself is shown: the page breaks that make the blank
    // page are shown too, or the page wouldn't be there.
    let long = "Words that run on and on across the page. ".repeat(200);
    let mut d = Document::from_text("");
    add_style(&mut d, "Quiet", |st| st.chr.hidden = Some(true));
    let mut p = wordcraft_doc::Paragraph::with_text(&long, wordcraft_doc::props::CharProps { hidden: Some(false), ..Default::default() });
    p.props.style = Some("Quiet".into());
    d.body = vec![para_block(p)];
    let mut s = Session::new(d);
    let before = pages(&mut s);
    assert!(before > 1, "the text runs onto a second page");
    s.run("page.insertBlankAbove", &json!({"page": 1})).unwrap();
    assert_eq!(pages(&mut s), before + 1, "one page more");
    assert!(page_text(&mut s, 1).is_empty(), "page 2 is blank");
}

#[test]
fn delete_page_on_an_empty_last_page_after_a_table_removes_the_page() {
    let mut d = Document::from_text("Alpha");
    d.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 468.0))));
    let mut last = wordcraft_doc::Paragraph::new();
    last.props.page_break_before = Some(true);
    d.body.push(para_block(last));
    let mut s = Session::new(d);
    assert_eq!(pages(&mut s), 2, "Page Break Before makes an empty page 2");
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(pages(&mut s), 1, "the empty page goes");
}

#[test]
fn delete_page_on_a_last_page_after_a_table_removes_a_break_its_style_gives() {
    let mut d = Document::from_text("Alpha");
    add_style(&mut d, "Starts", |st| st.para.page_break_before = Some(true));
    d.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 468.0))));
    let mut last = wordcraft_doc::Paragraph::with_text("Bravo", Default::default());
    last.props.style = Some("Starts".into());
    d.body.push(para_block(last));
    let mut s = Session::new(d);
    assert_eq!(pages(&mut s), 2, "the style puts Bravo on page 2");
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha"], "the page goes with its text");
}

#[test]
fn delete_page_refuses_an_empty_last_page_that_no_break_made() {
    // The table fills the first page, so the empty paragraph after it is pushed to the next one:
    // it has no Page Break Before to take away, and the page would still be there.
    let mut d = Document::new();
    let mut table = Table::new(1, 1, 468.0);
    table.rows[0].props.height = Some(640.0);
    table.rows[0].props.height_rule = wordcraft_doc::props::HeightRule::Exact;
    d.body = vec![std::sync::Arc::new(Block::Table(table)), para_block(wordcraft_doc::Paragraph::new())];
    let mut s = Session::new(d);
    assert_eq!(pages(&mut s), 2, "the paragraph has no room under the table");
    let refused = s.run("page.delete", &json!({"page": 1}));
    assert!(matches!(refused, Err(CmdError::Failed(_))), "{refused:?}");
    assert_eq!(pages(&mut s), 2);
}

#[test]
fn a_blank_page_is_not_hidden_when_normal_is() {
    let mut d = Document::new();
    std::sync::Arc::make_mut(&mut d.styles).get_mut("Normal").expect("Normal").chr.hidden = Some(true);
    d.body =
        vec![para_block(wordcraft_doc::Paragraph::with_text("Alpha", wordcraft_doc::props::CharProps { hidden: Some(false), ..Default::default() }))];
    let mut s = Session::new(d);
    assert_eq!(texts(&mut s), ["Alpha"]);
    s.run("page.insertBlankAbove", &json!({"page": 0})).unwrap();
    assert_eq!(texts(&mut s), ["", "Alpha"]);
}

#[test]
fn delete_page_takes_a_table_whose_first_cell_starts_with_a_table() {
    let mut outer = Table::new(1, 1, 400.0);
    outer.rows[0].cells[0].blocks.insert(0, std::sync::Arc::new(Block::Table(Table::new(1, 1, 200.0))));
    let mut d = Document::from_text("Alpha\u{c}\nBravo\u{c}\nCharlie");
    d.body.insert(1, std::sync::Arc::new(Block::Table(outer)));
    let mut s = Session::new(d);
    assert_eq!(texts(&mut s), ["Alpha", "Bravo", "Charlie"]);
    assert!(matches!(&*s.doc.body[1], Block::Table(_)), "page 2 starts with the table");
    s.run("page.delete", &json!({"page": 1})).unwrap();
    assert_eq!(texts(&mut s), ["Alpha", "Charlie"]);
    assert!(!s.doc.body.iter().any(|b| matches!(&**b, Block::Table(_))), "the table goes whole");
    undo(&mut s);
    assert_eq!(texts(&mut s), ["Alpha", "Bravo", "Charlie"]);
}

#[test]
fn delete_page_refuses_a_last_page_that_would_stay_empty() {
    // The table leaves no room on its page, so an empty page would stay whether the paragraph after
    // it had text or not, and whether Page Break Before put it there or not.
    for (text, page_break_before) in [("", Some(true)), ("Bravo", Some(true)), ("Bravo", None)] {
        let mut d = Document::new();
        let mut table = Table::new(1, 1, 468.0);
        table.rows[0].props.height = Some(640.0);
        table.rows[0].props.height_rule = wordcraft_doc::props::HeightRule::Exact;
        let mut last = wordcraft_doc::Paragraph::with_text(text, Default::default());
        last.props.page_break_before = page_break_before;
        d.body = vec![std::sync::Arc::new(Block::Table(table)), para_block(last)];
        let mut s = Session::new(d);
        assert_eq!(pages(&mut s), 2);
        let before = s.doc.clone();
        let refused = s.run("page.delete", &json!({"page": 1}));
        assert!(matches!(refused, Err(CmdError::Failed(_))), "{text:?} {page_break_before:?}: {refused:?}");
        assert_eq!(s.doc, before, "{text:?} {page_break_before:?}: nothing is deleted");
    }
}

#[test]
fn page_actions_leave_page_break_before_alone_while_formatting_is_limited() {
    let mut d = Document::from_text("Alpha\u{c}\nBravo");
    d.body.push(std::sync::Arc::new(Block::Table(Table::new(2, 2, 468.0))));
    let mut last = wordcraft_doc::Paragraph::with_text("Charlie", Default::default());
    last.props.page_break_before = Some(true);
    d.body.push(para_block(last));
    let mut s = Session::new(d);
    assert_eq!(texts(&mut s), ["Alpha", "Bravo", "Charlie"]);
    s.run("review.restrict", &json!({"mode": "none", "formatting": true})).unwrap();
    let before = s.doc.clone();
    for (id, page) in [("page.insertBlankAbove", 0), ("page.insertBlankBelow", 2), ("page.delete", 2)] {
        let refused = s.run(id, &json!({"page": page}));
        assert!(matches!(refused, Err(CmdError::Disabled(_))), "{id}: {refused:?}");
        assert_eq!(s.doc, before, "{id}");
    }
    // Deleting a page that needs no change of formatting is editing, which stays allowed.
    s.run("page.delete", &json!({"page": 0})).unwrap();
    assert_eq!(texts(&mut s), ["Bravo", "Charlie"]);
}
