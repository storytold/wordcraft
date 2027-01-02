use std::net::TcpListener;

use serde_json::{Value, json};
use wordcraft_doc::para::OBJ;
use wordcraft_doc::{Document, InlineObject, Path, Pos, StoryRef};
use wordcraft_engine::{Selection, Session};

use crate::client::{self, Options};
use crate::fields;
use crate::wire::{self, Call, Frame};
use crate::{Bridge, Command, Headless, ZoteroError};

mod limits;

const CITE: &str = r#"ITEM CSL_CITATION {"citationID":"k1","properties":{"formattedCitation":"(Doe, 2020)"},"citationItems":[{"id":7}]}"#;
const BIBL: &str = r#"BIBL {"uncited":[],"omitted":[],"custom":[]} CSL_BIBLIOGRAPHY"#;
const PREFS: &str = r#"<data data-version="3" zotero-version="7.0"><session id="s1"/><style id="http://www.zotero.org/styles/apa" hasBibliography="1" bibliographyStyleHasBeenSet="1"/><prefs><pref name="fieldType" value="ReferenceMark"/></prefs></data>"#;

struct Z {
    b: Bridge,
    s: Session,
    h: Headless,
}

impl Z {
    /// A session over `text`, caret at byte `caret` of the first paragraph.
    fn new(text: &str, caret: usize) -> Z {
        let mut s = Session::new(Document::from_text(text));
        s.sel = Selection::caret(Pos::body(0, caret));
        Z { b: Bridge::new(), s, h: Headless::default() }
    }
    fn call(&mut self, method: &str, args: Value) -> Result<Value, String> {
        let args = match args {
            Value::Array(a) => a,
            v => vec![v],
        };
        self.b.handle(&mut self.s, &mut self.h, &Call::new(method, args))
    }
    fn ok(&mut self, method: &str, args: Value) -> Value {
        self.call(method, args).unwrap_or_else(|e| panic!("{method}: {e}"))
    }
    fn begin(&mut self) {
        let r = self.ok("Application_getActiveDocument", json!([3]));
        assert_eq!(r[0], 3);
    }
    fn text(&self) -> String {
        self.s.doc.plain_text(StoryRef::Body)
    }
    /// Insert a citation the way Zotero does after the user picks an item.
    fn cite(&mut self, note: i64, rich: &str) -> u64 {
        let r = self.ok("Document_insertField", json!([1, "ReferenceMark", note]));
        assert_eq!(r[1], "");
        let id = r[0].as_u64().unwrap();
        self.ok("Field_setCode", json!([1, id, CITE]));
        self.ok("Field_setText", json!([1, id, rich, true]));
        id
    }
}

fn italic_at(d: &Document, story: StoryRef, path: &Path, needle: &str) -> bool {
    let p = d.para(story, path).unwrap();
    let off = p.text.find(needle).unwrap();
    p.props_of_char(off).italic == Some(true)
}

#[test]
fn add_citation_like_zotero_does() {
    let mut z = Z::new("Hello world", 5);
    z.begin();
    assert_eq!(z.ok("Document_getDocumentData", json!([1])), "");
    z.ok("Document_setDocumentData", json!([1, PREFS]));
    assert_eq!(z.ok("Document_canInsertField", json!([1, "ReferenceMark"])), true);
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
    let id = z.cite(0, r"{\rtf  (Doe, {\i{}2020})}");
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[id], [CITE], [0]]));
    assert_eq!(z.ok("Field_getText", json!([1, id])), " (Doe, 2020)");
    z.ok("Document_complete", json!([1]));
    assert!(z.b.completed);

    assert_eq!(z.text(), "Hello (Doe, 2020) world");
    assert!(italic_at(&z.s.doc, StoryRef::Body, &Path::top(0), "2020"));
    let r = z.s.doc.field_ranges(StoryRef::Body);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].instr, format!("ADDIN ZOTERO_{CITE}"));
    // The caret ends after the citation.
    assert_eq!(z.s.sel.focus, Pos { off: r[0].end.off + OBJ.len_utf8(), ..r[0].end.clone() });
    // Preferences are stored the Word way, and read back the way Zotero wrote them.
    assert!(z.s.doc.custom_prop("ZOTERO_PREF_1").unwrap().starts_with("<data"));
    let stored: String = (1..=3).filter_map(|i| z.s.doc.custom_prop(&format!("ZOTERO_PREF_{i}"))).collect();
    assert!(stored.contains(r#"name="fieldType" value="Field""#));
    assert!(z.s.doc.custom_props.iter().all(|p| p.value.chars().count() <= fields::PREF_CHUNK));
    assert_eq!(z.ok("Document_getDocumentData", json!([1])), PREFS);

    // The whole transaction is one undo step.
    assert_eq!(z.s.undo_label(), Some("Zotero"));
    assert!(z.s.undo());
    assert_eq!(z.text(), "Hello world");
    assert!(z.s.doc.custom_props.is_empty());
    assert!(!z.s.can_undo());
}

#[test]
fn citations_survive_docx_and_zotero_finds_them_again() {
    let mut z = Z::new("Hello world", 5);
    z.begin();
    let id = z.cite(0, r"{\rtf (Doe, {\i 2020})}");
    z.ok("Document_complete", json!([1]));
    let bytes = wordcraft_docx::write(&z.s.doc).unwrap();
    let mut z2 = Z { b: Bridge::new(), s: Session::new(wordcraft_docx::read(&bytes).unwrap()), h: Headless::default() };
    z2.begin();
    let f = z2.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[1], json!([CITE]));
    assert_ne!(f[0][0], Value::Null);
    let _ = id;
    // Caret inside the citation: Zotero edits that one.
    let fr = z2.s.doc.field_ranges(StoryRef::Body);
    z2.s.sel = Selection::caret(Pos { off: fr[0].start.off + OBJ.len_utf8() + 2, ..fr[0].start.clone() });
    let hit = z2.ok("Document_cursorInField", json!([1, "ReferenceMark"]));
    assert_eq!(hit, json!([f[0][0], CITE, 0]));
    z2.s.sel = Selection::caret(Pos::body(0, 0));
    assert_eq!(z2.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
}

#[test]
fn zotero_finds_a_one_character_result_selected_with_its_field_markers() {
    let mut z = Z::new("x", 0);
    z.begin();
    z.cite(0, r"{\rtf 7}");
    z.ok("Document_complete", json!([1]));
    let bytes = wordcraft_docx::write(&z.s.doc).unwrap();
    let mut z = Z { b: Bridge::new(), s: Session::new(wordcraft_docx::read(&bytes).unwrap()), h: Headless::default() };
    z.begin();
    let id = z.ok("Document_getFields", json!([1, "ReferenceMark"]))[0][0].as_u64().unwrap();
    let field = z.s.doc.field_ranges(StoryRef::Body)[0].clone();
    let content_start = Pos { off: field.start.off + OBJ.len_utf8(), ..field.start.clone() };
    let after = Pos { off: field.end.off + OBJ.len_utf8(), ..field.end.clone() };

    // Layout may make the zero-width FieldStart the earlier caret stop at the digit's left edge.
    z.s.sel = Selection { anchor: field.start.clone(), focus: field.end.clone() };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), json!([id, CITE, 0]));
    z.s.sel = Selection { anchor: field.end.clone(), focus: field.start.clone() };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), json!([id, CITE, 0]));

    // Canonical visible-result selection remains supported, while marker-only and partial ranges do not.
    z.s.sel = Selection { anchor: content_start.clone(), focus: field.end.clone() };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), json!([id, CITE, 0]));
    z.s.sel = Selection { anchor: field.start.clone(), focus: content_start.clone() };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
    z.s.sel = Selection { anchor: field.start.clone(), focus: Pos { off: after.off + 1, ..after.clone() } };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
    z.s.sel = Selection::caret(after);
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
}

#[test]
fn zotero_finds_a_nested_field_selected_with_its_field_markers() {
    let mut z = Z::new("x", 0);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 0]));
    let outer_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, outer_id, BIBL]));
    z.ok("Field_setText", json!([1, outer_id, r"{\rtf abcd}", true]));
    let outer = z.s.doc.field_ranges(StoryRef::Body)[0].clone();
    // A one-character citation in the middle of the bibliography's result.
    z.s.sel = Selection::caret(Pos { off: outer.start.off + OBJ.len_utf8() + 2, ..outer.start.clone() });
    let inner_id = z.cite(0, r"{\rtf 7}");
    z.ok("Document_complete", json!([1]));

    let ranges = z.s.doc.field_ranges(StoryRef::Body);
    let inner = ranges.iter().find(|r| r.instr.ends_with(CITE)).unwrap().clone();
    let outer = ranges.iter().find(|r| r.instr.ends_with(BIBL)).unwrap().clone();
    assert!(outer.start < inner.start && inner.end < outer.end);
    let after = |p: &Pos| Pos { off: p.off + OBJ.len_utf8(), ..p.clone() };

    for (field, want) in [(&inner, json!([inner_id, CITE, 0])), (&outer, json!([outer_id, BIBL, 0]))] {
        for to in [field.end.clone(), after(&field.end)] {
            z.s.sel = Selection { anchor: field.start.clone(), focus: to.clone() };
            assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), want);
            z.s.sel = Selection { anchor: to, focus: field.start.clone() };
            assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), want);
        }
    }
    // A selection that only starts at the inner marker belongs to the enclosing field.
    let past = after(&inner.end);
    z.s.sel = Selection { anchor: inner.start.clone(), focus: Pos { off: past.off + 1, ..past } };
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), json!([outer_id, BIBL, 0]));
}

#[test]
fn bibliography_spans_paragraphs_with_its_style() {
    let mut z = Z::new("Text.", 5);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 0]));
    let id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, id, BIBL]));
    z.ok("Document_setBibliographyStyle", json!([1, -720, 720, 480, 240, [], 0]));
    z.ok("Field_setText", json!([1, id, r"{\rtf Doe, J. (2020). {\i A Title}.\par Roe, R. (2019). Other.\par }", true]));
    z.ok("Document_complete", json!([1]));

    assert_eq!(z.text(), "Text.Doe, J. (2020). A Title.\nRoe, R. (2019). Other.");
    let r = z.s.doc.field_ranges(StoryRef::Body);
    assert_eq!(r.len(), 1);
    assert_eq!((r[0].start.path.clone(), r[0].end.path.clone()), (Path::top(0), Path::top(1)));
    assert!(italic_at(&z.s.doc, StoryRef::Body, &Path::top(0), "A Title"));
    for i in 0..2 {
        assert_eq!(z.s.doc.para(StoryRef::Body, &Path::top(i)).unwrap().props.style.as_deref(), Some("Bibliography"));
    }
    let st = z.s.doc.styles.get("Bibliography").unwrap();
    assert_eq!((st.para.indent_left, st.para.indent_first, st.para.space_after), (Some(36.0), Some(-36.0), Some(12.0)));
    // Refresh: Zotero rewrites the text; the field keeps its range.
    z.begin();
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    let id = f[0][0].as_u64().unwrap();
    z.ok("Field_setText", json!([1, id, r"{\rtf Only one.}", true]));
    z.ok("Document_complete", json!([1]));
    assert_eq!(z.text(), "Text.Only one.");
}

#[test]
fn note_styles_put_citations_in_footnotes() {
    let mut z = Z::new("One. Two.", 4);
    z.begin();
    let a = z.cite(1, r"{\rtf Doe, {\i Title}, 2020.}");
    z.s.sel = Selection::caret(Pos::body(0, z.s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len()));
    let b = z.cite(1, r"{\rtf Ibid.}");
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[0], json!([a, b]));
    assert_eq!(f[2], json!([1, 2]));
    let notes: Vec<u32> = z.s.doc.parts.keys().copied().collect();
    assert_eq!(notes.len(), 2);
    let note_text = z.s.doc.plain_text(StoryRef::Part(notes[0]));
    assert!(note_text.ends_with("Doe, Title, 2020."), "{note_text:?}");
    // Deleting a note citation deletes its note.
    z.ok("Field_delete", json!([1, a]));
    assert_eq!(z.s.doc.parts.len(), 1);
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[b], [CITE], [1]]));
    z.ok("Document_complete", json!([1]));
}

#[test]
fn remove_codes_keeps_text_and_select_delete_work() {
    let mut z = Z::new("A B", 1);
    z.begin();
    let a = z.cite(0, "(Doe 2020)");
    z.s.sel = Selection::caret(Pos::body(0, z.s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len()));
    let b = z.cite(0, "(Roe 2019)");
    z.ok("Field_select", json!([1, b]));
    assert_eq!(z.s.selected_text(), "(Roe 2019)");
    // A selection Zotero made to show a citation is undone when it finishes.
    z.ok("Document_complete", json!([1]));
    assert!(z.s.sel.is_collapsed());
    z.begin();
    z.ok("Field_removeCode", json!([1, a]));
    assert_eq!(z.text(), "A(Doe 2020) B(Roe 2019)");
    assert_eq!(fields::list(&z.s.doc).len(), 1);
    // The surviving id still names the surviving field.
    assert_eq!(z.ok("Field_getText", json!([1, b])), "(Roe 2019)");
    z.ok("Field_delete", json!([1, b]));
    assert_eq!(z.text(), "A(Doe 2020) B");
    assert!(z.call("Field_getText", json!([1, b])).is_err());
}

#[test]
fn placeholders_become_fields() {
    let mut z = Z::new("Note: ", 6);
    z.begin();
    z.ok(
        "Document_insertText",
        json!([1, r#"<p>As shown <a href="https://www.zotero.org/?p1">(Doe)</a> and <a href="https://www.zotero.org/?p2">(Roe)</a>.</p>"#]),
    );
    assert_eq!(z.text(), "Note: As shown (Doe) and (Roe).");
    let r = z.ok("Document_convertPlaceholdersToFields", json!([1, ["p1", "p2"], 0, "ReferenceMark", 2]));
    let ids = r[0].as_array().unwrap().clone();
    assert_eq!(ids.len(), 2);
    for (k, id) in ids.iter().enumerate() {
        z.ok("Field_setCode", json!([1, id, CITE]));
        assert_eq!(z.ok("Field_getText", json!([1, id])), ["(Doe)", "(Roe)"][k]);
    }
    assert_eq!(z.text(), "Note: As shown (Doe) and (Roe).");
    let p = z.s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
    assert!(p.runs.iter().all(|r| r.props.link.is_none()));
    assert!(z.call("Document_convertPlaceholdersToFields", json!([1, ["nope"], 0, "ReferenceMark", 1])).is_err());
}

#[test]
fn alerts_activate_and_unknown_calls() {
    let mut z = Z::new("x", 0);
    z.begin();
    assert_eq!(z.ok("Document_displayAlert", json!([1, "Continue?", 2, 3])), 2);
    assert_eq!(z.ok("Document_displayAlert", json!([1, "OK?", 1, 1])), 1);
    assert_eq!(z.h.alerts, ["Continue?", "OK?"]);
    assert_eq!(z.ok("Document_activate", json!([1])), Value::Null);
    assert_eq!(z.ok("Document_convert", json!([1, [], [], [], 0])), Value::Null);
    assert!(z.call("Document_exportDocument", json!([1, "ReferenceMark", ""])).is_err());
    assert!(z.call("Nope_nope", json!([])).is_err());
    // Nothing changed, so no undo step.
    assert!(!z.s.can_undo());
}

#[test]
fn citations_only_in_text_and_notes() {
    let mut z = Z::new("x", 0);
    let hid = z.s.doc.add_part(wordcraft_doc::PartKind::Header, vec![wordcraft_doc::para_block(wordcraft_doc::Paragraph::new())]);
    z.s.sel = Selection::caret(z.s.doc.start_of(StoryRef::Part(hid)));
    z.begin();
    assert_eq!(z.ok("Document_canInsertField", json!([1, "ReferenceMark"])), false);
    assert!(z.call("Document_insertField", json!([1, "ReferenceMark", 0])).is_err());
}

#[test]
fn hostile_calls_never_panic() {
    let junk =
        [json!(null), json!(-1), json!(1e300), json!("x"), json!([]), json!({}), json!(u64::MAX), json!(i64::MIN), json!([[1, 2], "a"]), json!(true)];
    let methods = [
        "Application_getActiveDocument",
        "Document_displayAlert",
        "Document_activate",
        "Document_canInsertField",
        "Document_setDocumentData",
        "Document_getDocumentData",
        "Document_cursorInField",
        "Document_insertField",
        "Document_insertText",
        "Document_getFields",
        "Document_convert",
        "Document_convertPlaceholdersToFields",
        "Document_setBibliographyStyle",
        "Document_complete",
        "Field_delete",
        "Field_select",
        "Field_removeCode",
        "Field_setText",
        "Field_getText",
        "Field_setCode",
        "Field_convert",
    ];
    let mut z = Z::new("Hello world\nsecond", 3);
    z.begin();
    let id = z.cite(0, "(x)");
    for m in methods {
        for j in &junk {
            for n in 0..8 {
                let mut args: Vec<Value> = (0..n).map(|_| j.clone()).collect();
                let _ = z.call(m, Value::Array(args.clone()));
                // And with a real field id in the id slot.
                if n >= 2 {
                    if let Some(a) = args.get_mut(1) {
                        *a = json!(id);
                    }
                    let _ = z.call(m, Value::Array(args));
                }
            }
        }
    }
    // The document is still sound.
    z.s.clamp_selection();
    let _ = wordcraft_docx::write(&z.s.doc).unwrap();
}

// ---- wire ----

#[test]
fn frames_round_trip_and_bad_frames_are_errors() {
    let mut buf = Vec::new();
    wire::write_frame(&mut buf, 7, b"[1]").unwrap();
    assert_eq!(&buf[..8], &[0, 0, 0, 7, 0, 0, 0, 3]);
    let f = wire::read_frame(&mut buf.as_slice()).unwrap();
    assert_eq!(f, Some(Frame { txid: 7, payload: b"[1]".to_vec() }));
    assert_eq!(wire::read_frame(&mut [].as_slice()).unwrap(), None);
    assert!(wire::read_frame(&mut [0u8, 0, 0].as_slice()).is_err());
    // Length over the cap, and a truncated payload.
    assert!(matches!(wire::read_frame(&mut [0u8, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF].as_slice()), Err(ZoteroError::Protocol(_))));
    let over_cap = (wire::MAX_FRAME as u32 + 1).to_be_bytes();
    let over_cap_hdr = [0, 0, 0, 1, over_cap[0], over_cap[1], over_cap[2], over_cap[3]];
    assert!(matches!(wire::read_frame(&mut over_cap_hdr.as_slice()), Err(ZoteroError::Protocol(_))));
    assert!(wire::read_frame(&mut [0u8, 0, 0, 1, 0, 0, 0, 9, b'x'].as_slice()).is_err());
    // Zero-length payload frame.
    let empty = wire::read_frame(&mut [0u8, 0, 0, 5, 0, 0, 0, 0].as_slice()).unwrap();
    assert_eq!(empty, Some(Frame { txid: 5, payload: Vec::new() }));
}

#[test]
fn frame_bounds_and_interrupted_reads() {
    struct InterruptedOnce<'a>(&'a [u8], bool);
    impl std::io::Read for InterruptedOnce<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if !self.1 {
                self.1 = true;
                return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "retry"));
            }
            let n = buf.len().min(self.0.len()).min(3);
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    let mut raw = Vec::new();
    wire::write_frame(&mut raw, 9, b"ok").unwrap();
    let mut reader = InterruptedOnce(&raw, false);
    assert_eq!(wire::read_frame(&mut reader).unwrap(), Some(Frame { txid: 9, payload: b"ok".to_vec() }));

    let oversized = vec![0u8; wire::MAX_FRAME + 1];
    let mut sink = Vec::new();
    assert!(matches!(wire::write_frame(&mut sink, 1, &oversized), Err(ZoteroError::Protocol(_))));
    assert!(sink.is_empty());
}

#[test]
fn calls_parse_both_shapes() {
    assert_eq!(Call::parse(br#"["Application_getActiveDocument", 3]"#).unwrap(), Call::new("Application_getActiveDocument", vec![json!(3)]));
    assert_eq!(Call::parse(br#"["Field_setText", [1, 2, "x", true]]"#).unwrap().args.len(), 4);
    assert_eq!(Call::parse(br#"["Document_complete"]"#).unwrap().args.len(), 0);
    for bad in [&b"{}"[..], b"[]", b"[1]", b"nope", b"\xFF"] {
        assert!(Call::parse(bad).is_err());
    }
    assert_eq!(wire::encode_reply(&Err("boom".into())), b"ERR:boom");
    assert_eq!(wire::encode_reply(&Ok(json!([3, 1]))), b"[3,1]");
}

/// A fake Zotero: accepts one connection, checks the command, makes `calls`, and returns the
/// replies it got.
fn fake_zotero(expect_command: &'static str, calls: Vec<Value>) -> (std::net::SocketAddr, std::thread::JoinHandle<Vec<String>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let h = std::thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        let f = wire::read_frame(&mut s).unwrap().unwrap();
        assert_eq!(f.txid, 0);
        let cmd: Value = serde_json::from_slice(&f.payload).unwrap();
        assert_eq!(cmd, json!({"command": expect_command, "templateVersion": 1}));
        let mut replies = Vec::new();
        for (i, c) in calls.into_iter().enumerate() {
            let tx = 100 + i as u32;
            wire::write_frame(&mut s, tx, &serde_json::to_vec(&c).unwrap()).unwrap();
            let r = wire::read_frame(&mut s).unwrap().unwrap();
            assert_eq!(r.txid, tx);
            replies.push(String::from_utf8(r.payload).unwrap());
        }
        replies
    });
    (addr, h)
}

#[test]
fn whole_session_over_a_socket() {
    let calls = vec![
        json!(["Application_getActiveDocument", [3]]),
        json!(["Document_getDocumentData", [1]]),
        json!(["Document_setDocumentData", [1, PREFS]]),
        json!(["Document_cursorInField", [1, "ReferenceMark"]]),
        json!(["Document_insertField", [1, "ReferenceMark", 0]]),
        json!(["Field_setCode", [1, 1, CITE]]),
        json!(["Field_setText", [1, 1, r"{\rtf (Doe, {\i 2020})}", true]]),
        json!(["Not_a_method", []]),
        json!(["Document_complete", [1]]),
    ];
    let (addr, server) = fake_zotero("addEditCitation", calls);
    let mut session = Session::new(Document::from_text("Cite here."));
    session.sel = Selection::caret(Pos::body(0, 9));
    let opts = Options { addr, ..Options::default() };
    let out = client::run_on_session(&opts, Command::AddEditCitation, &mut Bridge::new(), &mut session, &mut Headless::default()).unwrap();
    let replies = server.join().unwrap();
    assert!(out.completed);
    assert_eq!(out.calls, 9);
    assert_eq!(out.errors.len(), 1);
    assert_eq!(replies[0], "[3,1]");
    assert_eq!(replies[1], r#""""#);
    assert_eq!(replies[3], "null");
    assert_eq!(replies[4], r#"[1,"",0]"#);
    assert!(replies[7].starts_with("ERR:"));
    assert_eq!(replies[8], "null");
    assert_eq!(session.doc.plain_text(StoryRef::Body), "Cite here(Doe, 2020).");
}

#[test]
fn cancelled_session_and_no_zotero() {
    // Zotero closes the connection without completing (the user cancelled its dialog).
    let (addr, server) = fake_zotero("refresh", vec![json!(["Application_getActiveDocument", [3]])]);
    let mut session = Session::new(Document::from_text("x"));
    let opts = Options { addr, ..Options::default() };
    let out = client::run_on_session(&opts, Command::Refresh, &mut Bridge::new(), &mut session, &mut Headless::default()).unwrap();
    server.join().unwrap();
    assert!(!out.completed);
    assert_eq!(out.calls, 1);

    // Nothing listening.
    let free = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let opts = Options { addr: free, ..Options::default() };
    let r = client::run_command(&opts, Command::Refresh, &mut |_| Ok(Value::Null));
    assert!(matches!(r, Err(ZoteroError::NotRunning(_))));
}

#[test]
fn command_names() {
    for c in Command::ALL {
        assert_eq!(Command::from_name(c.wire_name()), Some(c));
    }
    assert_eq!(Command::from_name("ADDEDITCITATION"), Some(Command::AddEditCitation));
    assert_eq!(Command::from_name("exportDocument"), None);
}

#[test]
fn prefs_chunking_and_codes() {
    let mut d = Document::new();
    d.set_custom_prop("Other", "keep");
    let long: String = "é".repeat(600);
    fields::set_prefs(&mut d, &long);
    assert_eq!(d.custom_prop("ZOTERO_PREF_3").map(|v| v.chars().count()), Some(90));
    assert_eq!(fields::get_prefs(&d), long);
    fields::set_prefs(&mut d, "short");
    assert_eq!(d.custom_prop("ZOTERO_PREF_2"), None);
    assert_eq!(d.custom_prop("Other"), Some("keep"));
    assert_eq!(fields::zotero_code("  addin zotero_ITEM x "), Some("ITEM x"));
    assert_eq!(fields::zotero_code("ADDIN EN.CITE"), None);
    assert_eq!(fields::zotero_code("ADD"), None);
    let _ = InlineObject::FieldEnd;
}

mod props {
    use proptest::prelude::*;

    use crate::wire::{Call, read_frame};

    proptest! {
        #[test]
        fn random_frames_and_payloads_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = read_frame(&mut bytes.as_slice());
            let _ = Call::parse(&bytes);
        }
    }
}

fn note_count(d: &Document, kind: wordcraft_doc::PartKind) -> usize {
    d.parts.values().filter(|p| p.kind == kind).count()
}

#[test]
fn switching_to_a_note_style_moves_citations_into_footnotes_and_back() {
    use wordcraft_doc::PartKind;
    let mut z = Z::new("One. Two.", 4);
    z.begin();
    let a = z.cite(0, r"{\rtf (Doe, {\i 2020})}");
    let end = z.s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
    z.s.sel = Selection::caret(Pos::body(0, end));
    let b = z.cite(0, "(Roe 2019)");
    z.ok("Document_complete", json!([1]));
    let before = z.text();
    assert_eq!(before, "One.(Doe, 2020) Two.(Roe 2019)");

    // To footnotes (as Zotero does when the style becomes a note style).
    z.begin();
    z.ok("Document_convert", json!([1, [a, b], ["ReferenceMark", "ReferenceMark"], [1, 1], 2]));
    assert_eq!(z.text().replace(OBJ, ""), "One. Two.");
    assert_eq!(note_count(&z.s.doc, PartKind::Footnote), 2);
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[0], json!([a, b]), "ids survive the move");
    assert_eq!(f[2], json!([1, 2]));
    let r = fields::list(&z.s.doc);
    let StoryRef::Part(pid) = r[0].start.story else { panic!("not in a note") };
    assert!(italic_at(&z.s.doc, StoryRef::Part(pid), &Path::top(0), "2020"));
    assert_eq!(z.ok("Field_getText", json!([1, a])), "(Doe, 2020)");
    z.ok("Document_complete", json!([1]));

    // One to an endnote.
    z.begin();
    z.ok("Field_convert", json!([1, b, "ReferenceMark", 2]));
    assert_eq!((note_count(&z.s.doc, PartKind::Footnote), note_count(&z.s.doc, PartKind::Endnote)), (1, 1));
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[0], json!([a, b]));
    assert_eq!(f[2], json!([1, 1]));
    z.ok("Document_complete", json!([1]));

    // Back to the text: the notes go, the citations sit where their marks were.
    z.begin();
    z.ok("Document_convert", json!([1, [a, b], ["ReferenceMark", "ReferenceMark"], 0, 2]));
    assert_eq!(z.text(), before);
    assert!(z.s.doc.parts.is_empty());
    assert!(italic_at(&z.s.doc, StoryRef::Body, &Path::top(0), "2020"));
    assert_eq!(z.ok("Document_getFields", json!([1, "ReferenceMark"]))[2], json!([0, 0]));
    // Converting to where it already is changes nothing.
    let rev = z.s.rev();
    z.ok("Field_convert", json!([1, a, "ReferenceMark", 0]));
    assert_eq!(z.s.rev(), rev);
    z.ok("Document_complete", json!([1]));

    // Each transaction was one undo step.
    z.s.undo();
    assert_eq!(note_count(&z.s.doc, PartKind::Endnote), 1);
    z.s.undo();
    assert_eq!(note_count(&z.s.doc, PartKind::Footnote), 2);
}

#[test]
fn a_note_with_other_text_stays_when_its_citation_leaves() {
    let mut z = Z::new("Text.", 5);
    z.begin();
    let a = z.cite(1, "Doe, Title.");
    // The author adds a comment to the note.
    let pid = *z.s.doc.parts.keys().next().unwrap();
    let p = z.s.doc.para_mut(StoryRef::Part(pid), &Path::top(0)).unwrap();
    let n = p.len();
    p.insert_text(n, " See also chapter 2.", &Default::default()).unwrap();
    z.ok("Field_convert", json!([1, a, "ReferenceMark", 0]));
    assert_eq!(z.s.doc.parts.len(), 1);
    assert!(z.s.doc.plain_text(StoryRef::Part(pid)).ends_with("See also chapter 2."));
    assert_eq!(z.ok("Document_getFields", json!([1, "ReferenceMark"]))[2], json!([0]));
    assert!(z.text().ends_with("Doe, Title."));
    assert!(z.call("Document_convert", json!([1, "x", [], [], 0])).is_err());
    assert!(z.call("Document_convert", json!([1, [999], [], [1], 1])).is_err());
}

#[test]
fn a_note_with_a_picture_stays_when_its_citation_leaves() {
    let mut z = Z::new("Text.", 5);
    z.begin();
    let a = z.cite(1, "Doe, Title.");
    let pid = *z.s.doc.parts.keys().next().unwrap();
    let p = z.s.doc.para_mut(StoryRef::Part(pid), &Path::top(0)).unwrap();
    let n = p.len();
    let image = InlineObject::Image {
        media: "m".into(),
        w: 1.0,
        h: 1.0,
        alt: String::new(),
        float: Default::default(),
        crop: [0.0; 4],
        fx: Default::default(),
        ole: None,
    };
    p.insert_object(n, image, &Default::default()).unwrap();
    z.ok("Field_convert", json!([1, a, "ReferenceMark", 0]));
    assert_eq!(z.s.doc.parts.len(), 1);
    assert!(z.s.doc.para(StoryRef::Part(pid), &Path::top(0)).unwrap().objects.iter().any(|o| matches!(o, InlineObject::Image { .. })));
    assert!(z.text().ends_with("Doe, Title."));
}

/// Zotero reads a new bibliography field back before filling it, and unlinks it when it is
/// empty (it takes that for a bibliography the user deleted). Seen with Zotero 10: Add/Edit
/// Bibliography did nothing.
#[test]
fn a_new_field_is_never_empty_so_zotero_keeps_a_new_bibliography() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 0]));
    let id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, id, "TEMP"]));
    z.ok("Field_setCode", json!([1, id, "BIBL {} CSL_BIBLIOGRAPHY"]));
    let text = z.ok("Field_getText", json!([1, id]));
    assert!(!text.as_str().unwrap().is_empty(), "Zotero would unlink this bibliography");
    // Zotero's result replaces the placeholder.
    z.ok("Field_setText", json!([1, id, r"{\rtf Doe, J. (2020).\par}", true]));
    z.ok("Document_complete", json!([1]));
    assert_eq!(z.text(), "Text. Doe, J. (2020).");
}

/// #8453: a bibliography field inserted while the caret sits in a footnote citation (the
/// state `Document_complete` leaves) belongs in the text body, not in that footnote.
#[test]
fn bibliography_inserted_from_a_footnote_caret_lands_in_the_body() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let cite_id = z.cite(1, "(Doe 2020)");
    z.ok("Document_complete", json!([1]));
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 0]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    let text = z.ok("Field_getText", json!([1, bib_id]));
    assert!(!text.as_str().unwrap().is_empty(), "Zotero would unlink this bibliography");
    z.ok("Field_setText", json!([1, bib_id, r"{\rtf Doe, J. (2020).\par}", true]));
    z.ok("Document_complete", json!([1]));
    assert!(z.text().contains("Doe, J. (2020)."), "bibliography text in body: {}", z.text());
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[cite_id, bib_id], [CITE, BIBL], [1, 0]]));
    // A refresh setting the same BIBL code again leaves the body field where it is.
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    assert_eq!(z.ok("Document_getFields", json!([1, "ReferenceMark"])), f);
}

#[test]
fn bibliography_inserted_with_note_type_1_lands_in_the_body() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let cite_id = z.cite(1, "(Doe 2020)");
    z.ok("Document_complete", json!([1]));
    assert_eq!(note_count(&z.s.doc, wordcraft_doc::PartKind::Footnote), 1);
    // Caret at the end of the last body paragraph: insertField(1) creates a transient footnote.
    let last_path = z.s.doc.para_paths(StoryRef::Body).pop().unwrap();
    let last_len = z.s.doc.para(StoryRef::Body, &last_path).unwrap().len();
    z.s.sel = Selection::caret(Pos::new(StoryRef::Body, last_path, last_len));
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    assert_eq!(note_count(&z.s.doc, wordcraft_doc::PartKind::Footnote), 2);
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    assert_eq!(note_count(&z.s.doc, wordcraft_doc::PartKind::Footnote), 1);
    let text = z.ok("Field_getText", json!([1, bib_id]));
    assert!(!text.as_str().unwrap().is_empty(), "Zotero would unlink this bibliography");
    z.ok("Field_setText", json!([1, bib_id, r"{\rtf Doe, J. (2020).\par}", true]));
    z.ok("Document_complete", json!([1]));
    assert!(z.text().contains("Doe, J. (2020)."), "bibliography text in body: {}", z.text());
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[cite_id, bib_id], [CITE, BIBL], [1, 0]]));
}

#[test]
fn bibliography_moved_out_of_a_shared_note_keeps_field_ids() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    // The bibliography placeholder goes into a new footnote first; a citation follows it there.
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, "TEMP"]));
    let roe_id = z.cite(1, "(Roe 2021)");
    let zane_id = z.cite(1, "(Zane 2022)");
    // Now the code becomes BIBL: the field relocates to the body, behind both citations in
    // list order (a rotation, not an adjacent swap), and every id must still map correctly.
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    z.ok("Field_setText", json!([1, bib_id, r"{\rtf Doe, J. (2020).\par}", true]));
    z.ok("Document_complete", json!([1]));
    assert!(z.text().contains("Doe, J. (2020)."), "bibliography text in body: {}", z.text());
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[roe_id, zane_id, bib_id], [CITE, CITE, BIBL], [1, 1, 0]]));
}

#[test]
fn bibliography_moved_with_a_nested_field_keeps_every_field_id() {
    use wordcraft_doc::{CharProps, PartKind};
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, "TEMP"]));
    z.cite(1, "(Zane 2022)");
    // A field nested inside the bibliography's result, as a crafted file can hold.
    let note = *z.s.doc.parts.iter().find(|(_, p)| p.kind == PartKind::Footnote).unwrap().0;
    let outer = fields::list(&z.s.doc).into_iter().find(|f| f.start.story == StoryRef::Part(note)).unwrap();
    let c = CharProps::default();
    let mut at =
        z.s.doc
            .insert_object(&outer.content_start(), InlineObject::FieldStart { instr: fields::stored_code(CITE), locked: false, dirty: false }, &c)
            .unwrap();
    at = z.s.doc.insert_text(&at, "(Roe 2021)", &c).unwrap();
    z.s.doc.insert_object(&at, InlineObject::FieldEnd, &c).unwrap();
    let before = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(before[1], json!(["TEMP", CITE, CITE]));
    let ids: Vec<u64> = serde_json::from_value(before[0].clone()).unwrap();
    // The edit came from outside the bridge, so the ids are numbered afresh.
    let (bib_id, roe_id, zane_id) = (ids[0], ids[1], ids[2]);
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    // The body field comes after the note's citation, and its nested citation goes with it.
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[zane_id, bib_id, roe_id], [CITE, BIBL, CITE], [1, 0, 0]]));
    let text = z.ok("Field_getText", json!([1, roe_id]));
    assert!(text.as_str().unwrap().contains("Roe"), "{text}");
}

#[test]
fn undo_of_a_bibliography_move_does_not_leave_ids_on_the_wrong_fields() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, "TEMP"]));
    z.cite(1, "(Roe 2021)");
    z.cite(1, "(Zane 2022)");
    z.ok("Document_complete", json!([1]));
    // A second command moves the bibliography out of the shared note: ids rotate with it.
    z.begin();
    let before = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(before[1], json!(["TEMP", CITE, CITE]));
    let ids: Vec<u64> = serde_json::from_value(before[0].clone()).unwrap();
    z.ok("Field_setCode", json!([1, ids[0], BIBL]));
    let moved = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(moved, json!([[ids[1], ids[2], ids[0]], [CITE, CITE, BIBL], [1, 1, 0]]));
    // Undo puts the fields back in their old order with the same count: the old ids must not
    // now resolve to other fields.
    assert!(z.s.undo());
    for id in &ids {
        assert!(z.call("Field_getText", json!([1, id])).is_err(), "id {id} is refused, not moved onto another field");
    }
    let after = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(after[1], json!(["TEMP", CITE, CITE]));
    let fresh: Vec<u64> = serde_json::from_value(after[0].clone()).unwrap();
    assert!(fresh.iter().all(|id| !ids.contains(id)), "numbered afresh: {fresh:?} vs {ids:?}");
    // The fresh ids work, and the bridge keeps them while nothing changes behind its back.
    z.ok("Field_setCode", json!([1, fresh[0], BIBL]));
    assert_eq!(z.ok("Document_getFields", json!([1, "ReferenceMark"]))[0], json!([fresh[1], fresh[2], fresh[0]]));
}

#[test]
fn a_bibliography_leaving_a_note_keeps_an_empty_citation_and_its_id() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, "TEMP"]));
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let cite_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, cite_id, CITE]));
    z.ok("Field_setText", json!([1, cite_id, "", true]));
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    assert_eq!(note_count(&z.s.doc, wordcraft_doc::PartKind::Footnote), 1, "the note with the empty citation stays");
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[1], json!([CITE, BIBL]));
    assert_eq!(f[0].as_array().unwrap().len(), 2);
    let ids: Vec<u64> = serde_json::from_value(f[0].clone()).unwrap();
    assert!(ids.contains(&bib_id) && ids.contains(&cite_id), "ids kept: {ids:?}");
    z.ok("Field_setText", json!([1, bib_id, r"{\rtf Doe, J. (2020).\par}", true]));
}

#[test]
fn a_note_with_a_table_stays_when_the_bibliography_leaves_it() {
    use wordcraft_doc::{Block, PartKind, Table};
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    let note = *z.s.doc.parts.iter().find(|(_, p)| p.kind == PartKind::Footnote).unwrap().0;
    let n = z.s.doc.story(StoryRef::Part(note)).unwrap().len();
    z.s.doc.insert_block(StoryRef::Part(note), &Path::top(n), Block::Table(Table::new(1, 1, 100.0))).unwrap();
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    assert_eq!(note_count(&z.s.doc, PartKind::Footnote), 1, "the note's table is not lost");
    assert!(z.s.doc.story(StoryRef::Part(note)).unwrap().iter().any(|b| b.as_table().is_some()));
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[bib_id], [BIBL], [0]]));
}

#[test]
fn the_caret_leaves_a_note_the_bibliography_move_removed() {
    let mut z = Z::new("Text. ", 6);
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 1]));
    let bib_id = r[0].as_u64().unwrap();
    assert!(matches!(z.s.sel.focus.story, StoryRef::Part(_)), "the caret starts in the transient note");
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    let bib = fields::list(&z.s.doc).remove(0);
    assert_eq!(z.s.sel, Selection::caret(bib.after()));
}

/// #898: a click just after a citation puts the caret before its hidden field end. Zotero must
/// see that caret outside the citation (as in Word), and a citation added there goes after the
/// first one, not inside its result.
#[test]
fn a_citation_added_just_after_another_is_not_nested_in_it() {
    let mut z = Z::new("Cats purr ", 10);
    z.begin();
    z.cite(0, "(Doe 2020)");
    let first = z.s.doc.field_ranges(StoryRef::Body)[0].end.clone();
    z.s.sel = Selection::caret(first);
    assert_eq!(z.ok("Document_cursorInField", json!([1, "ReferenceMark"])), Value::Null);
    z.cite(0, "(Roe 2019)");
    z.ok("Document_complete", json!([1]));
    assert_eq!(z.text(), "Cats purr (Doe 2020)(Roe 2019)");
    let r = z.s.doc.field_ranges(StoryRef::Body);
    assert_eq!(r.iter().map(|f| f.depth).collect::<Vec<_>>(), [0, 0]);
}

#[test]
fn citation_at_document_end_stays_closed() {
    // #898: citing at the very end, typing after it, saving and reloading must all keep
    // the field's end marker in place.
    let mut z = Z::new("Hello", 5);
    z.begin();
    let id = z.cite(0, r"{\rtf  (Doe, {\i{}2020})}");
    z.ok("Document_complete", json!([1]));
    // Type right after the citation, at the very end of the document.
    z.s.run("text.insert", &json!({"text": "!"})).unwrap();
    assert_eq!(z.text(), "Hello (Doe, 2020)!");
    let ranges = z.s.doc.field_ranges(StoryRef::Body);
    assert_eq!(ranges.len(), 1);
    assert!(z.s.sel.focus.off > ranges[0].end.off, "typed text lands outside the field");
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f, json!([[id], [CITE], [0]]));
    // Save and reload: the end marker must survive the round trip.
    let bytes = wordcraft_engine::io::save_bytes("probe.docx", &z.s.doc).unwrap();
    let back = wordcraft_engine::io::open_bytes("probe.docx", &bytes).unwrap();
    assert_eq!(back.field_ranges(StoryRef::Body).len(), 1);
}

#[test]
fn note_style_bibliography_populates_after_switching_citations_to_footnotes() {
    let mut z = Z::new("Claim one.\n\nBibliography:\n", 9);
    z.begin();
    let cite = z.cite(0, "(Doe 2020)");
    z.ok("Document_complete", json!([1]));

    // Switch to a notes-and-bibliography style (e.g. Chicago 18th): citation moves to a footnote.
    z.begin();
    z.ok("Document_convert", json!([1, [cite], ["ReferenceMark"], [1], 1]));
    z.ok("Document_complete", json!([1]));
    assert_eq!(note_count(&z.s.doc, wordcraft_doc::PartKind::Footnote), 1);

    // Place the caret at the end of the body and insert the bibliography.
    let last_path = z.s.doc.para_paths(StoryRef::Body).pop().unwrap();
    z.s.sel = Selection::caret(Pos::new(StoryRef::Body, last_path, 0));
    z.begin();
    let r = z.ok("Document_insertField", json!([1, "ReferenceMark", 0]));
    let bib_id = r[0].as_u64().unwrap();
    z.ok("Field_setCode", json!([1, bib_id, "TEMP"]));
    assert!(!z.ok("Field_getText", json!([1, bib_id])).as_str().unwrap().is_empty());
    z.ok("Field_setCode", json!([1, bib_id, BIBL]));
    z.ok("Document_setBibliographyStyle", json!([1, -720, 720, 240, 240, [], 0]));
    z.ok("Field_setText", json!([1, bib_id, r"{\rtf Doe, John. {\i Title}. 2020.\par}", true]));
    z.ok("Document_complete", json!([1]));

    assert!(z.text().contains("Doe, John. Title. 2020."), "body was {:?}", z.text());
    let f = z.ok("Document_getFields", json!([1, "ReferenceMark"]));
    assert_eq!(f[0], json!([cite, bib_id]));
    assert_eq!(f[2], json!([1, 0]));
}
