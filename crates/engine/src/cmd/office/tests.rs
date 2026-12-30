//! `office.sync`: what an Office add-in's task pane does to the document through the Word
//! JavaScript API's objects.

use serde_json::{Value, json};
use wordcraft_doc::{Document, StoryRef};

use crate::Session;

struct Scratch(std::path::PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn manifest(id: &str, permission: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<OfficeApp xmlns="http://schemas.microsoft.com/office/appforoffice/1.1" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:type="TaskPaneApp">
  <Id>{id}</Id><Version>1.0.0.0</Version><ProviderName>Tests</ProviderName><DefaultLocale>en-US</DefaultLocale>
  <DisplayName DefaultValue="Test pane"/><Description DefaultValue="Tests"/>
  <Hosts><Host Name="Document"/></Hosts>
  <DefaultSettings><SourceLocation DefaultValue="https://tests.example/pane.html"/></DefaultSettings>
  <Permissions>{permission}</Permissions>
</OfficeApp>"#
    )
}

/// One Office add-in loaded per test (ids differ: tests run in parallel), unloaded on drop.
struct Addin(String);

impl Addin {
    fn new(id: &str, permission: &str) -> Addin {
        let m = wordcraft_plugin::office::parse_manifest(&manifest(id, permission), wordcraft_plugin::HOST_ID).unwrap();
        let plugin = m.id.clone();
        wordcraft_plugin::add(m, std::env::temp_dir());
        Addin(plugin)
    }
}

impl Drop for Addin {
    fn drop(&mut self) {
        wordcraft_plugin::unload(&self.0);
    }
}

fn sync(s: &mut Session, a: &Addin, actions: Value) -> Result<Vec<Value>, Value> {
    s.set_office_caller(Some(&a.0));
    let r = s.run("office.sync", &json!({"addin": a.0, "actions": actions}));
    s.set_office_caller(None);
    match r {
        Ok(r) => Ok(r["results"].as_array().cloned().unwrap()),
        Err(e) => {
            let text = e.to_string();
            Err(serde_json::from_str(text.trim_start_matches(|c| c != '{')).unwrap_or(json!({"message": text})))
        }
    }
}

fn ok(s: &mut Session, a: &Addin, actions: Value) -> Vec<Value> {
    sync(s, a, actions).unwrap_or_else(|e| panic!("{e}"))
}

fn session(text: &str) -> Session {
    Session::new(Document::from_text(text))
}

fn body() -> Value {
    json!([{"p": "document"}, {"p": "body"}])
}

fn paragraphs() -> Value {
    json!([{"p": "document"}, {"p": "paragraphs"}])
}

fn by_id(id: &Value) -> Value {
    json!([{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [id]}])
}

fn then(base: &Value, extra: Value) -> Value {
    let mut p = base.as_array().cloned().unwrap();
    p.extend(extra.as_array().cloned().unwrap());
    Value::Array(p)
}
#[test]
fn result_ids_name_the_objects_after_later_inserts_in_the_same_batch() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-00000000000f", "ReadWriteDocument");
    let mut s = session("Original");
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["X", "Start"]},
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["Y", "Start"]},
        ]),
    );
    let (x, y) = (r[0]["id"].clone(), r[1]["id"].clone());
    assert_ne!(x, y, "the two inserted paragraphs have distinct ids");
    let check = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": by_id(&x), "props": ["text"]},
            {"op": "load", "path": by_id(&y), "props": ["text"]},
        ]),
    );
    assert_eq!(check[0]["text"], "X", "the first reply id still names X after Y was inserted at the start");
    assert_eq!(check[1]["text"], "Y");
}

#[test]
fn settings_payload_ids_are_not_reconciled_with_later_edits() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000010", "ReadWriteDocument");
    let mut s = session("Original");
    ok(&mut s, &a, json!([{"op": "call", "path": [{"p": "settings"}], "method": "save", "args": [{"id": "p:0"}]}]));
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": [{"p": "settings"}], "props": []},
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["X", "Start"]},
        ]),
    );
    assert_eq!(r[0]["id"], "p:0", "the saved payload is returned unchanged, not as a shifted paragraph id");
    assert!(r[1]["id"].as_str().unwrap().starts_with("p:"));
}

#[test]
fn collection_and_search_item_ids_are_reconciled_after_later_inserts() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000015", "ReadWriteDocument");
    let mut s = session("Alpha\nBeta");
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": paragraphs(), "props": ["items", "text"]},
            {"op": "call", "path": body(), "method": "search", "args": ["Beta"]},
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["X", "Start"]},
        ]),
    );
    let items = r[0]["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().map(|it| it["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["p:1", "p:2"], "collection item ids follow the inserted paragraph");
    let found = r[1]["items"].as_array().unwrap();
    let range = found[0]["id"].clone();
    assert_eq!(range, "r:2:0-2:4", "search item ids follow the inserted paragraph");
    let check = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": by_id(&json!(ids[0])), "props": ["text"]},
            {"op": "load", "path": by_id(&json!(ids[1])), "props": ["text"]},
            {"op": "load", "path": [{"p": "document"}, {"m": "getRangeById", "a": [range]}], "props": ["text"]},
        ]),
    );
    assert_eq!(check[0]["text"], "Alpha");
    assert_eq!(check[1]["text"], "Beta");
    assert_eq!(check[2]["text"], "Beta");
}

#[test]
fn deleted_object_ids_are_rejected_in_the_reply_and_by_later_actions() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000016", "ReadWriteDocument");
    let mut s = session("Alpha\nBeta");
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": then(&paragraphs(), json!([{"m": "getFirst"}])), "props": ["id", "text"]},
            {"op": "call", "path": by_id(&json!({"result": 0})), "method": "delete"},
        ]),
    );
    assert_eq!(r[0]["text"], "Alpha");
    assert!(r[0]["id"].as_str().unwrap().starts_with("deleted:"), "the deleted paragraph's reply id names nothing, not Beta");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Beta");
    // A later action in the same batch that refers to a result deleted before it fails rather
    // than naming the paragraph that moved up into the deleted one's place.
    let mut s = session("Alpha\nBeta");
    let e = sync(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": then(&paragraphs(), json!([{"m": "getFirst"}])), "props": ["id", "text"]},
            {"op": "call", "path": by_id(&json!({"result": 0})), "method": "delete"},
            {"op": "load", "path": by_id(&json!({"result": 0})), "props": ["text"]},
        ]),
    )
    .unwrap_err();
    assert_eq!(e["code"], "ItemNotFound");
    assert_eq!(e["action"], 2);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Alpha\nBeta", "the failed batch changed nothing");
}

#[test]
fn paragraphs_are_added_formatted_read_and_deleted() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000001", "ReadWriteDocument");
    let mut s = session("First\nSecond");
    let undo = s.undo_depth();
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["Third", "End"]},
            {"op": "set", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 0}]}, {"p": "font"}], "prop": "bold", "value": true},
            {"op": "set", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 0}]}], "prop": "alignment", "value": "Centered"},
            {"op": "load", "path": paragraphs(), "props": ["items", "text", "alignment"]},
            {"op": "load", "path": then(&paragraphs(), json!([{"m": "getLast"}, {"p": "font"}])), "props": ["bold", "size"]},
            {"op": "load", "path": then(&body(), json!([{"p": "font"}])), "props": ["bold"]},
            {"op": "load", "path": body(), "props": ["text"]},
        ]),
    );
    let third = r[0]["id"].clone();
    let items = r[3]["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["text"].as_str().unwrap()).collect::<Vec<_>>(), ["First", "Second", "Third"]);
    assert_eq!(items[2]["alignment"], "Centered");
    assert_eq!(items[2]["id"], third);
    assert_eq!(r[4]["bold"], true);
    assert_eq!(r[5]["bold"], Value::Null, "mixed reads are null, as in Word");
    assert_eq!(r[6]["text"], "First\nSecond\nThird");
    assert_eq!(s.undo_depth(), undo + 1, "one sync, one undo step");
    // Reads alone make no undo step.
    ok(&mut s, &a, json!([{"op": "load", "path": body(), "props": ["text"]}]));
    assert_eq!(s.undo_depth(), undo + 1);
    // Text before, a paragraph before, then the first's style; ids stay right within the sync.
    let first = ok(&mut s, &a, json!([{"op": "load", "path": then(&paragraphs(), json!([{"m": "getFirst"}])), "props": ["id"]}]))[0]["id"].clone();
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": by_id(&first), "method": "insertParagraph", "args": ["Title", "Before"]},
            {"op": "call", "path": by_id(&json!({"result": 0})), "method": "insertText", "args": ["My ", "Start"]},
            {"op": "set", "path": by_id(&json!({"result": 0})), "prop": "styleBuiltIn", "value": "Heading1"},
            {"op": "load", "path": paragraphs(), "props": ["items", "text", "styleBuiltIn"]},
        ]),
    );
    let items = r[3]["items"].as_array().unwrap();
    assert_eq!(items[0]["text"], "My Title");
    assert_eq!(items[0]["styleBuiltIn"], "Heading1");
    assert_eq!(items[1]["text"], "First");
    // Deleting a paragraph; undo puts it back.
    ok(&mut s, &a, json!([{"op": "call", "path": then(&paragraphs(), json!([{"m": "getLast"}])), "method": "delete"}]));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "My Title\nFirst\nSecond");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.doc.plain_text(StoryRef::Body), "My Title\nFirst\nSecond\nThird");
}

#[test]
fn the_selection_ranges_and_search() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000002", "ReadWriteDocument");
    let mut s = session("The quick fox\nA quick reply");
    s.run("select.text", &json!({"text": "quick"})).unwrap();
    let sel = json!([{"p": "document"}, {"m": "getSelection"}]);
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": sel, "props": ["text", "isEmpty"]},
            {"op": "call", "path": [{"p": "document"}], "method": "getSelectedData", "args": ["text"]},
            {"op": "call", "path": sel, "method": "insertText", "args": ["slow", "Replace"]},
            {"op": "call", "path": [{"p": "document"}, {"m": "getRangeById", "a": [{"result": 2}]}], "method": "select", "args": ["End"]},
            {"op": "call", "path": body(), "method": "search", "args": ["QUICK", {"matchCase": false}]},
        ]),
    );
    assert_eq!(r[0], json!({"text": "quick", "isEmpty": false}));
    assert_eq!(r[1], json!("quick"));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "The slow fox\nA quick reply");
    assert_eq!(s.sel.focus.off, "The slow".len(), "select(End) is the selection afterwards: {r:?}");
    let found = r[4]["items"].as_array().unwrap();
    assert_eq!(found.len(), 1);
    let hit = found[0]["id"].clone();
    ok(
        &mut s,
        &a,
        json!([{"op": "set", "path": [{"p": "document"}, {"m": "getRangeById", "a": [hit]}, {"p": "font"}], "prop": "highlightColor", "value": "Yellow"}]),
    );
    // A paragraph break is not one insert: insertParagraph makes each paragraph, and the batch
    // refuses the line-break text before changing anything (#8297).
    let before = s.doc.plain_text(StoryRef::Body);
    let e = sync(
        &mut s,
        &a,
        json!([{"op": "call", "path": [{"p": "document"}, {"m": "getSelection"}], "method": "insertText", "args": ["\n", "Replace"]}]),
    )
    .unwrap_err();
    assert_eq!(e["code"], "InvalidArgument");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before);
    // The document's properties.
    ok(&mut s, &a, json!([{"op": "set", "path": [{"p": "document"}, {"p": "properties"}], "prop": "title", "value": "Foxes"}]));
    let r = ok(&mut s, &a, json!([{"op": "load", "path": [{"p": "document"}, {"p": "properties"}], "props": ["title", "author"]}]));
    assert_eq!(r[0]["title"], "Foxes");
}

#[test]
fn a_failing_action_changes_nothing_and_permissions_hold() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000003", "ReadWriteDocument");
    let mut s = session("Only");
    let undo = s.undo_depth();
    let e = sync(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "insertParagraph", "args": ["More", "End"]},
            {"op": "load", "path": by_id(&json!("p:99")), "props": ["text"]},
        ]),
    )
    .unwrap_err();
    assert_eq!(e["code"], "ItemNotFound", "{e}");
    assert_eq!(e["action"], 1);
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Only", "the inserted paragraph was taken back");
    assert_eq!(s.undo_depth(), undo);
    for bad in [
        json!({"op": "load", "path": [{"p": "nowhere"}], "props": ["text"]}),
        json!({"op": "load", "path": body(), "props": ["nope"]}),
        json!({"op": "set", "path": then(&body(), json!([{"p": "font"}])), "prop": "size", "value": -3}),
        json!({"op": "call", "path": body(), "method": "insertParagraph", "args": ["a\nb", "End"]}),
        json!({"op": "call", "path": body(), "method": "insertParagraph", "args": ["a\u{2029}b", "End"]}),
        json!({"op": "load", "path": [{"p": "document"}, {"m": "getRangeById", "a": ["r:0:99-0:100"]}], "props": ["text"]}),
    ] {
        assert!(sync(&mut s, &a, json!([bad])).is_err(), "{bad}");
    }
    let read_only = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000004", "ReadDocument");
    assert!(sync(&mut s, &read_only, json!([{"op": "load", "path": body(), "props": ["text"]}])).is_ok());
    let e = sync(&mut s, &read_only, json!([{"op": "call", "path": body(), "method": "insertText", "args": ["x", "End"]}])).unwrap_err();
    assert_eq!(e["code"], "AccessDenied");
    // Settings need no permission and load whole.
    let none = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000005", "Restricted");
    ok(&mut s, &none, json!([{"op": "call", "path": [{"p": "settings"}], "method": "save", "args": [{"k": 1}]}]));
    assert_eq!(ok(&mut s, &none, json!([{"op": "load", "path": [{"p": "settings"}], "props": []}]))[0], json!({"k": 1}));
}

/// The permissions in detail: `ReadDocument` may move the selection but every edit is refused
/// before it touches the document; `WriteDocument` writes and may not read; `Restricted` has
/// settings and the selected text and nothing else.
#[test]
fn permissions_bound_each_surface_before_the_document_changes() {
    let mut s = session("Original");
    let read = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000011", "ReadDocument");

    // A caret move is not a document change: `paragraph.select()` works with ReadDocument.
    ok(&mut s, &read, json!([{"op": "call", "path": then(&paragraphs(), json!([{"m": "getFirst"}])), "method": "select"}]));
    assert_eq!(s.selected_text(), "Original");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Original");

    // Every write is refused before it touches the document, and the document stays as it was.
    for write in [
        json!({"op": "call", "path": body(), "method": "insertText", "args": ["x", "End"]}),
        json!({"op": "call", "path": body(), "method": "insertParagraph", "args": ["x", "End"]}),
        json!({"op": "set", "path": then(&body(), json!([{"p": "font"}])), "prop": "bold", "value": true}),
        json!({"op": "call", "path": then(&paragraphs(), json!([{"m": "getFirst"}])), "method": "delete"}),
    ] {
        let e = sync(&mut s, &read, json!([write])).unwrap_err();
        assert_eq!(e["code"], "AccessDenied", "{e}");
        assert_eq!(s.doc.plain_text(StoryRef::Body), "Original");
    }
    // Reads work.
    ok(&mut s, &read, json!([{"op": "load", "path": body(), "props": ["text"]}]));

    // WriteDocument writes without reading the document.
    let write = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000012", "WriteDocument");
    ok(&mut s, &write, json!([{"op": "call", "path": body(), "method": "insertText", "args": ["!", "End"]}]));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Original!");
    let e = sync(&mut s, &write, json!([{"op": "load", "path": body(), "props": ["text"]}])).unwrap_err();
    assert_eq!(e["code"], "AccessDenied");

    // Restricted: the selected text and settings, no document object model.
    let none = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000013", "Restricted");
    s.run("select.text", &json!({"text": "Original"})).unwrap();
    let r = ok(&mut s, &none, json!([{"op": "call", "path": [{"p": "document"}], "method": "getSelectedData", "args": ["text"]}]));
    assert_eq!(r[0], "Original");
    ok(&mut s, &none, json!([{"op": "call", "path": [{"p": "settings"}], "method": "save", "args": [{"k": "v"}]}]));
    for denied in [
        json!({"op": "load", "path": body(), "props": ["text"]}),
        json!({"op": "call", "path": body(), "method": "insertText", "args": ["x", "End"]}),
        json!({"op": "call", "path": [{"p": "document"}], "method": "save"}),
    ] {
        let e = sync(&mut s, &none, json!([denied])).unwrap_err();
        assert_eq!(e["code"], "AccessDenied", "{e}");
    }
}

#[test]
fn colours_take_css_names_and_fonts_their_word_api_properties() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000006", "ReadWriteDocument");
    let mut s = session("Blue words\nMore");
    let first = then(&paragraphs(), json!([{"m": "getFirst"}, {"p": "font"}]));
    // What the add-in templates do: `paragraph.font.color = "blue"`, beside other actions of the
    // same sync (all or nothing, so one bad colour used to fail them all).
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "set", "path": first, "prop": "color", "value": "blue"},
            {"op": "set", "path": first, "prop": "strikeThrough", "value": true},
            {"op": "set", "path": first, "prop": "superscript", "value": true},
            {"op": "load", "path": first, "props": ["color", "strikeThrough", "doubleStrikeThrough", "subscript", "superscript"]},
        ]),
    );
    assert_eq!(r[3], json!({"color": "#0000FF", "strikeThrough": true, "doubleStrikeThrough": false, "subscript": false, "superscript": true}));
    for (name, hex) in [
        ("DarkSlateGray", "#2F4F4F"),
        ("REBECCAPURPLE", "#663399"),
        ("grey", "#808080"),
        ("#a0b1c2", "#A0B1C2"),
        (" Tomato ", "#FF6347"),
        ("#f80", "#FF8800"),
        ("00ff7f", "#00FF7F"),
        ("#11223380", "#112233"),
    ] {
        let r =
            ok(&mut s, &a, json!([{"op": "set", "path": first, "prop": "color", "value": name}, {"op": "load", "path": first, "props": ["color"]}]));
        assert_eq!(r[1]["color"], hex, "{name}");
    }
    for bad in ["bleu", "#12345", "transparent", "", "fed", "#GGGGGG", "rgb(1,2,3)"] {
        let e = sync(&mut s, &a, json!([{"op": "set", "path": first, "prop": "color", "value": bad}])).unwrap_err();
        assert_eq!(e["code"], "InvalidArgument", "{bad}");
    }
    // Highlights: Word's names (its Pink is #FF00FF), a CSS name of one of its colours, hex.
    for (name, hex) in [("Pink", "#FF00FF"), ("yellow", "#FFFF00"), ("lime", "#00FF00"), ("#0000ff", "#0000FF")] {
        let r = ok(
            &mut s,
            &a,
            json!([{"op": "set", "path": first, "prop": "highlightColor", "value": name}, {"op": "load", "path": first, "props": ["highlightColor"]}]),
        );
        assert_eq!(r[1]["highlightColor"], hex, "{name}");
    }
    assert!(sync(&mut s, &a, json!([{"op": "set", "path": first, "prop": "highlightColor", "value": "salmon"}])).is_err(), "not a highlight colour");
}

#[test]
fn breaks_go_before_or_after() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000007", "ReadWriteDocument");
    let mut s = session("One\nTwo");
    let first = then(&paragraphs(), json!([{"m": "getFirst"}]));
    ok(&mut s, &a, json!([{"op": "call", "path": first, "method": "insertBreak", "args": ["Page", "After"]}]));
    assert!(s.doc.para(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().text.contains(wordcraft_doc::para::PAGE_BREAK));
    ok(&mut s, &a, json!([{"op": "call", "path": [{"p": "document"}, {"m": "getSelection"}], "method": "insertBreak", "args": ["Line", "Before"]}]));
    let e = sync(&mut s, &a, json!([{"op": "call", "path": body(), "method": "insertBreak", "args": ["Column", "End"]}])).unwrap_err();
    assert_eq!(e["code"], "InvalidArgument");
    let e = sync(&mut s, &a, json!([{"op": "call", "path": body(), "method": "insertBreak", "args": ["Page", "Before"]}])).unwrap_err();
    assert_eq!(e["code"], "InvalidArgument");
}

#[test]
fn document_save_writes_the_document_to_its_file() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-000000000014", "ReadWriteDocument");
    let mut s = session("Saved by an add-in");
    // Its own folder under the system temp directory, removed when the test ends however it
    // ends: a predictable shared path would outlive a failed assertion (#8297).
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let dir = std::env::temp_dir().join(format!("wordcraft-office-save-{}-{nanos}", std::process::id()));
    let _scratch = Scratch(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("saved.docx");
    s.path = Some(path.clone());
    let undo = s.undo_depth();
    assert_eq!(ok(&mut s, &a, json!([{"op": "call", "path": [{"p": "document"}], "method": "save"}]))[0], Value::Null);
    let bytes = std::fs::read(&path).expect("document.save wrote the document's file");
    assert!(!bytes.is_empty());
    assert!(!s.document_dirty(s.document_id()), "a save leaves the document clean");
    assert_eq!(s.undo_depth(), undo, "saving is not an undo step");
}

#[test]
fn an_overlong_object_path_is_refused_before_navigation() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000aa", "ReadWriteDocument");
    let mut s = session("One\nTwo");
    let mut path = vec![json!({"p": "document"}), json!({"p": "paragraphs"}), json!({"m": "getFirst"})];
    for _ in 0..400 {
        path.push(json!({"m": "getNext"}));
    }
    let e = sync(&mut s, &a, json!([{"op": "load", "path": path, "props": ["text"]}])).unwrap_err();
    assert_eq!(e["code"], "InvalidArgument", "{e}");
}

#[test]
fn deleting_a_selected_paragraph_moves_the_selection_to_the_deletion_point() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000ab", "ReadWriteDocument");
    let mut s = session("Original\nxx");
    s.run("select.text", &json!({"text": "xx"})).unwrap();
    let last = then(&paragraphs(), json!([{"m": "getLast"}]));
    ok(&mut s, &a, json!([{"op": "call", "path": last, "method": "delete"}]));
    ok(&mut s, &a, json!([{"op": "call", "path": [{"p": "document"}], "method": "setSelectedData", "args": ["X"]}]));
    assert_eq!(s.doc.plain_text(StoryRef::Body), "OriginalX");
}

/// The deferred save's rollback discards the rejected sync edits but keeps a chat message sent
/// after the sync (the chat is not rolled back), and keeps the document marked unsaved (#8297).
fn sync_save_then_chat(s: &mut Session, _: &Value) -> crate::CmdResult {
    s.run(
        "office.sync",
        &json!({
            "addin": "office.0d5c7a1e-0000-4bcd-9eaf-0000000000c1",
            "actions": [
                {"op": "call", "path": body(), "method": "insertParagraph", "args": ["Rejected", "End"]},
                {"op": "call", "path": [{"p": "document"}], "method": "save"},
            ],
        }),
    )?;
    s.run("chat.send", &json!({"text": "Kept message"}))?;
    Ok(json!({}))
}

#[test]
fn a_failed_deferred_save_keeps_the_chat_sent_after_the_sync() {
    const ID: &str = "0d5c7a1e-0000-4bcd-9eaf-0000000000c1";
    let a = Addin::new(ID, "ReadWriteDocument");
    let mut s = session("Original");
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let bogus = std::env::temp_dir().join(format!("wordcraft-office-deferred-chat-{}-{nanos}", std::process::id())).join("missing").join("out.docx");
    s.path = Some(bogus);
    s.dirty = false;
    let mut specs = s.registry.all().to_vec();
    specs.push(crate::CommandSpec::new("test.syncSaveThenChat", "Sync Save Then Chat", "", sync_save_then_chat));
    s.registry = std::sync::Arc::new(crate::Registry::new(specs));
    s.set_office_caller(Some(&a.0));
    let r = s.run("test.syncSaveThenChat", &json!({}));
    s.set_office_caller(None);
    let err = r.expect_err("the deferred file save fails");
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Original", "the rejected sync edit is rolled back ({err})");
    assert_eq!(s.doc.chat.messages.len(), 1, "the chat message sent after the sync is kept ({err})");
    assert_eq!(s.doc.chat.messages[0].text.as_deref(), Some("Kept message"));
    assert!(s.dirty, "the kept chat message is an unsaved change");
    drop(a);
}

fn range(id: &Value) -> Value {
    json!([{"p": "document"}, {"m": "getRangeById", "a": [id]}])
}

#[test]
fn a_consumed_range_stays_empty_instead_of_naming_later_inserted_text() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c8", "ReadWriteDocument");
    let mut s = session("ABCDE");
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "load", "path": range(&json!("r:0:1-0:3")), "props": ["id", "text"]},
            {"op": "call", "path": range(&json!("r:0:1-0:3")), "method": "insertText", "args": ["", "Replace"]},
            {"op": "call", "path": range(&json!("r:0:1-0:1")), "method": "insertText", "args": ["X", "Replace"]},
            {"op": "load", "path": range(&json!({"result": 0})), "props": ["text"]},
        ]),
    );
    assert_eq!(s.doc.plain_text(StoryRef::Body), "AXDE");
    assert_eq!(r[0]["id"], "r:0:2-0:2", "the consumed range stays an empty range at the edit point");
    assert_eq!(r[3]["text"], "", "the reply id never names the newly inserted X");
}

#[test]
fn deleting_a_controls_content_records_the_restored_placeholder() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c2", "ReadWriteDocument");
    let mut s = session("abc");
    s.run("select.text", &json!({"text": "abc"})).unwrap();
    s.run("developer.plainText", &json!({"tag": "field", "title": "Field"})).unwrap();
    s.run("developer.properties", &json!({"control": "field", "placeholder": "Pick a name"})).unwrap();
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let n = p.len();
    p.insert_text(n, "XYZ", &wordcraft_doc::props::CharProps::default()).unwrap();
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "search", "args": ["XYZ"]},
            {"op": "call", "path": range(&json!("r:0:3-0:6")), "method": "insertText", "args": ["", "Replace"]},
        ]),
    );
    let placeholder = "Pick a name";
    let expected_from = 3 + placeholder.len() + 3;
    assert_eq!(
        r[0]["items"][0]["id"],
        format!("r:0:{expected_from}-0:{}", expected_from + 3),
        "the earlier range after the control shifts by the placeholder's bytes, not just -3"
    );
    assert_eq!(r[0]["items"][0]["text"], "XYZ");
    assert!(s.doc.plain_text(StoryRef::Body).contains(placeholder), "the placeholder came back");
}

#[test]
fn replacing_a_controls_content_collapses_consumed_ranges_instead_of_naming_the_placeholder() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c7", "ReadWriteDocument");
    let mut s = session("abc");
    s.run("select.text", &json!({"text": "abc"})).unwrap();
    s.run("developer.plainText", &json!({"tag": "field", "title": "Field"})).unwrap();
    s.run("developer.properties", &json!({"control": "field", "placeholder": "Pick a name"})).unwrap();
    let p = s.doc.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap();
    let n = p.len();
    p.insert_text(n, "XYZ", &wordcraft_doc::props::CharProps::default()).unwrap();
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "search", "args": ["b"]},
            {"op": "call", "path": range(&json!("r:0:3-0:6")), "method": "insertText", "args": ["", "Replace"]},
        ]),
    );
    let id = r[0]["items"][0]["id"].as_str().unwrap();
    let (from, to) = id.strip_prefix("r:0:").and_then(|r| r.split_once('-')).unwrap();
    assert_eq!(
        from.trim_start_matches("0:"),
        to.trim_start_matches("0:"),
        "the deleted match collapses to an empty range, not placeholder text: {id}"
    );
    assert!(s.doc.plain_text(StoryRef::Body).contains("Pick a name"), "the placeholder came back");
}

#[test]
fn office_structural_insertion_is_refused_while_markdown_source_is_open() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c3", "ReadWriteDocument");
    let mut s = Session::new(crate::io::open_bytes("a.md", b"# Title\n\nBody\n").unwrap());
    s.path = Some(std::path::PathBuf::from("/tmp/wordcraft-office-md-source.md"));
    s.run("view.markdownSource", &json!({})).unwrap();
    assert!(s.md_source.is_some());
    let before = s.doc.plain_text(StoryRef::Body);
    let e = sync(&mut s, &a, json!([{"op": "call", "path": body(), "method": "insertParagraph", "args": ["", "End"]}])).unwrap_err();
    assert_eq!(e["code"], "AccessDenied", "{e}");
    assert!(e["message"].as_str().unwrap().contains("leave Markdown Source first"), "{e}");
    assert_eq!(s.doc.plain_text(StoryRef::Body), before, "the refused insertion changed nothing");
    ok(&mut s, &a, json!([{"op": "load", "path": body(), "props": ["text"]}]));
}

#[test]
fn a_break_before_a_field_end_records_only_the_inserted_bytes() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c4", "ReadWriteDocument");
    let mut d = Document::from_text("ABCD");
    let c = wordcraft_doc::props::CharProps::default();
    d.para_mut(StoryRef::Body, &wordcraft_doc::Path::top(0)).unwrap().insert_object(2, wordcraft_doc::InlineObject::FieldEnd, &c).unwrap();
    let mut s = Session::new(d);
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "search", "args": ["CD"]},
            {"op": "call", "path": range(&json!("r:0:2-0:2")), "method": "insertBreak", "args": ["Line", "Before"]},
        ]),
    );
    assert_eq!(r[0]["items"][0]["id"], "r:0:6-0:8", "only the break's own byte shifts the id after the field end");
    assert_eq!(r[0]["items"][0]["text"], "CD");
}

#[test]
fn search_folds_unicode_offsets_and_overlapping_matches() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c5", "ReadWriteDocument");
    let mut s = session("İx aaa");
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": body(), "method": "search", "args": ["i\u{307}", {"matchCase": false}]},
            {"op": "call", "path": body(), "method": "search", "args": ["aa", {"matchCase": true}]},
        ]),
    );
    assert_eq!(r[0]["items"][0]["id"], "r:0:0-0:2", "the folded two-character match covers the original character");
    assert_eq!(r[0]["items"][0]["text"], "İ");
    let hits: Vec<&str> = r[1]["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect();
    assert_eq!(hits, ["r:0:4-0:6", "r:0:5-0:7"], "overlapping matches keep their original offsets");
    // A long near miss stays linear and finds nothing.
    let long = "a".repeat(8192);
    let mut s = session(&long);
    let needle = format!("{}b", "a".repeat(254));
    let r = ok(&mut s, &a, json!([{"op": "call", "path": body(), "method": "search", "args": [needle]}]));
    assert!(r[0]["items"].as_array().unwrap().is_empty());
}

#[test]
fn an_empty_selected_text_write_clears_only_a_nonempty_selection() {
    let a = Addin::new("0d5c7a1e-0000-4bcd-9eaf-0000000000c6", "ReadWriteDocument");
    let mut s = session("Hello");
    s.run("select.text", &json!({"text": "ell"})).unwrap();
    let r = ok(
        &mut s,
        &a,
        json!([
            {"op": "call", "path": [{"p": "document"}], "method": "setSelectedData", "args": [""]},
            {"op": "call", "path": [{"p": "document"}], "method": "getSelectedData", "args": ["text"]},
            {"op": "call", "path": [{"p": "document"}], "method": "setSelectedData", "args": [""]},
        ]),
    );
    assert_eq!(s.doc.plain_text(StoryRef::Body), "Ho");
    assert_eq!(r[1], "", "the selection is collapsed at the deletion point and left alone by the second write");
}
