//! An MCP client doing realistic tasks through the protocol only, checking results via MCP.

use serde_json::{Value, json};

use crate::server::MAX_REQUEST_LINE;
use crate::{Headless, Server};

mod differential;
mod oracle;

fn call(s: &mut Server, id: u64, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string();
    let r = s.handle_line(&line).expect("reply");
    serde_json::from_str(&r).expect("json")
}

fn tool(s: &mut Server, name: &str, args: Value) -> Value {
    let r = call(s, 9, "tools/call", json!({"name": name, "arguments": args}));
    let res = &r["result"];
    assert_eq!(res["isError"], false, "{name}: {res}");
    let text = res["content"][0]["text"].as_str().unwrap_or("null");
    serde_json::from_str(text).unwrap_or(Value::String(text.to_string()))
}

#[test]
fn lifecycle_and_tools() {
    let mut s = Server::new(Box::new(Headless::default()));
    let init = call(&mut s, 1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(init["result"]["serverInfo"]["name"], "wordcraft");
    assert!(s.handle_line(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).is_none());
    let tools = call(&mut s, 2, "tools/list", json!({}));
    assert!(tools["result"]["tools"].as_array().unwrap().len() >= 12);
    let bad = call(&mut s, 3, "nope", json!({}));
    assert!(bad["error"].is_object());
    assert!(s.handle_line("{not json").unwrap().contains("parse error"));
}

#[test]
fn agent_writes_a_formatted_document() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "Quarterly Report"}));
    tool(&mut s, "execute", json!({"command": "para.style", "params": {"style": "Heading 1"}}));
    tool(&mut s, "execute", json!({"command": "text.newParagraph"}));
    tool(&mut s, "type_text", json!({"text": "Sales grew strongly this quarter.\nCosts fell.", "paragraphs": true}));
    tool(&mut s, "select_text", json!({"text": "strongly"}));
    tool(&mut s, "execute", json!({"command": "format.bold"}));
    tool(&mut s, "batch", json!({"commands": [{"command": "caret.docEnd"}, {"command": "insert.table", "params": {"rows": 2, "cols": 2}}]}));
    let doc = tool(&mut s, "inspect_document", json!({}));
    let blocks = doc["blocks"].as_array().unwrap();
    assert_eq!(blocks[0]["style"], "Heading1");
    assert_eq!(blocks[0]["text"], "Quarterly Report");
    let runs = blocks[1]["runs"].as_array().unwrap();
    assert!(runs.iter().any(|r| r["props"]["bold"] == true));
    assert!(blocks.iter().any(|b| b["type"] == "table"));
    let text = tool(&mut s, "get_text", json!({}));
    assert!(text["text"].as_str().unwrap().contains("Costs fell."));
    let r = call(&mut s, 10, "tools/call", json!({"name": "render_page", "arguments": {"page": 1, "scale": 0.5}}));
    assert_eq!(r["result"]["content"][0]["type"], "image");
    let r = call(&mut s, 11, "tools/call", json!({"name": "screenshot", "arguments": {}}));
    assert_eq!(r["result"]["isError"], true);
    let p = tool(&mut s, "parity", json!({}));
    assert!(p["percent"].as_f64().unwrap() > 50.0);
}

/// A top-level argument the tool's schema does not declare is ignored, as it was before the
/// server moved to the shared core (#6972): the advertised schemas leave the object open, so a
/// client that follows them may send one, and the call it made before must still run.
/// Arguments the schema does declare are still checked: one of the wrong type is refused before
/// the tool runs.
#[test]
fn unknown_top_level_arguments_are_ignored() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "Hello", "bogus": 1}));
    let text = tool(&mut s, "get_text", json!({"extra": true}));
    assert_eq!(text["text"], json!("Hello"));
    // A declared argument of the wrong type is still an error before the tool runs.
    let r = call(&mut s, 9, "tools/call", json!({"name": "get_text", "arguments": {"doc": "1"}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("must be of type"), "{r}");
    // The shared core trims the line before parsing (a no-break space is whitespace to Rust's
    // `trim`), so a call it would accept is filtered rather than answered with a parse error.
    let line = json!({"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "get_text", "arguments": {"extra": true}}});
    let r: Value = serde_json::from_str(&s.handle_line(&format!("\u{a0}{line}")).expect("reply")).expect("json");
    assert_eq!(r["result"]["isError"], false, "{r}");
}

/// The limit applies to the received line, not to a message re-serialised from it: `serde_json`
/// writes a parsed `1e2` back as `100.0`, two bytes longer, so a line at the limit would grow past
/// it. The call still runs, whether or not filtering drops an argument (#6972 review).
#[test]
fn a_line_within_the_limit_runs_even_when_filtering_makes_it_longer() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    let run = |s: &mut Server, id: u64, unknown: &str| {
        let head = format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"execute","arguments":{{{unknown}"command":"caret.docEnd","params":{{"pad":[""#
        );
        let tail = r#"",1e2,1e2,1e2,1e2,1e2,1e2]}}}}"#;
        let filler = "a".repeat(MAX_REQUEST_LINE - head.len() - tail.len());
        let line = format!("{head}{filler}{tail}");
        assert_eq!(line.len(), MAX_REQUEST_LINE);
        let r: Value = serde_json::from_str(&s.handle_line(&line).expect("reply")).expect("json");
        assert!(r["result"].is_object(), "{r}");
    };
    // Nothing dropped, and the message re-serialises twelve bytes longer than the line.
    run(&mut s, 1, "");
    // An argument dropped (ten bytes), and the message still re-serialises longer.
    run(&mut s, 2, r#""bogus":1,"#);
}

/// The document's paragraphs as (text, in a list) from `inspect_document`.
fn paragraphs(s: &mut Server) -> Vec<(String, bool)> {
    let doc = tool(s, "inspect_document", json!({}));
    doc["blocks"].as_array().unwrap().iter().map(|b| (b["text"].as_str().unwrap_or("").to_string(), !b["list"].is_null())).collect()
}

/// `type_text` with `paragraphs` is one command: it used to be a `text.newParagraph` and a
/// `text.insert` per line, each snapshotting the whole document for Undo (quadratic: 10,000 lines
/// took 2.8 s; one command takes 7 ms) and each its own Undo step (#3973). The document it makes
/// is the one the per-line way made, a CRLF is one break, and one Undo takes all of it back.
#[test]
fn type_text_paragraphs_is_one_step_and_makes_the_same_paragraphs() {
    let per_line = |s: &mut Server, text: &str| {
        for (i, line) in text.split('\n').enumerate() {
            if i > 0 {
                tool(s, "execute", json!({"command": "text.newParagraph"}));
            }
            if !line.is_empty() {
                tool(s, "type_text", json!({"text": line}));
            }
        }
    };
    let setup = |s: &mut Server, listed: bool| {
        tool(s, "new_document", json!({}));
        tool(s, "type_text", json!({"text": "Start"}));
        if listed {
            tool(s, "execute", json!({"command": "para.bullets"}));
        }
    };
    for listed in [false, true] {
        // Text AutoCorrect has nothing to change, so only the paragraphs are compared.
        for text in ["One\nTwo\nThree", "One\n\n\nTwo", "\nLead", "Trail\n", "A b  c\n  Indented\n\tTabbed", "X"] {
            let mut old = Server::new(Box::new(Headless::default()));
            setup(&mut old, listed);
            per_line(&mut old, text);
            let mut new = Server::new(Box::new(Headless::default()));
            setup(&mut new, listed);
            tool(&mut new, "type_text", json!({"text": text, "paragraphs": true}));
            assert_eq!(paragraphs(&mut new), paragraphs(&mut old), "{text:?} (in a list: {listed})");
        }
    }

    // Each break is the Enter it stands for: Enter's AutoCorrect (a capital for a sentence's
    // first word, a fixed typo) runs on the word the break ends, so "one" is capitalised and
    // "teh" is fixed; the last line, which no Enter follows, is left as typed (#3692).
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "one\ntwo teh\nthree", "paragraphs": true}));
    let texts: Vec<String> = paragraphs(&mut s).into_iter().map(|p| p.0).collect();
    assert_eq!(texts, ["One", "two the", "three"]);

    // CRLF is one break per line end.
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "a\r\nb\r\nc", "paragraphs": true}));
    let texts: Vec<String> = paragraphs(&mut s).into_iter().map(|p| p.0).collect();
    // A CRLF is one break, and each break capitalises the word it ends (Enter's AutoCorrect).
    assert_eq!(texts, ["A", "B", "c"]);

    // One Undo step takes all the lines back.
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "keep"}));
    // Moving the caret ends the typing that "keep" was part of, so it isn't undone with the rest.
    tool(&mut s, "execute", json!({"command": "caret.docEnd"}));
    tool(&mut s, "type_text", json!({"text": "\none\ntwo\nthree\nfour", "paragraphs": true}));
    assert_eq!(paragraphs(&mut s).len(), 5);
    tool(&mut s, "execute", json!({"command": "edit.undo"}));
    let texts: Vec<String> = paragraphs(&mut s).into_iter().map(|p| p.0).collect();
    assert_eq!(texts, ["keep"], "one Undo removes every line");
}

#[test]
fn resources() {
    let mut s = Server::new(Box::new(Headless::default()));
    let l = call(&mut s, 1, "resources/list", json!({}));
    assert_eq!(l["result"]["resources"].as_array().unwrap().len(), 2);
    let r = call(&mut s, 2, "resources/read", json!({"uri": "wordcraft://document"}));
    assert!(r["result"]["contents"][0]["text"].as_str().unwrap().contains("blocks"));
}

/// A backend standing in for a running app: it answers `ui.render` and `ui.screenshot` with a
/// PNG in the reply and records what it was asked.
struct FakeApp {
    calls: std::sync::Arc<std::sync::Mutex<Vec<(String, Value)>>>,
}

impl crate::backend::Backend for FakeApp {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push((method.to_string(), params.clone()));
        match method {
            "ui.render" | "ui.screenshot" => Ok(json!({"png": wordcraft_engine::cmd::insert::base64_encode(b"\x89PNG"), "width": 1, "height": 1})),
            other => Err(format!("unexpected {other}")),
        }
    }
    fn has_ui(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        "fake app".into()
    }
}

/// With an app attached, pictures travel inside the reply: the bridge never writes a file with a
/// predictable name into the shared temporary folder (another user could plant a link there).
#[test]
fn render_and_screenshot_through_the_app_use_no_temp_file() {
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut s = Server::new(Box::new(FakeApp { calls: calls.clone() }));
    for (tool, method) in [("render_page", "ui.render"), ("screenshot", "ui.screenshot")] {
        // `screenshot` takes no arguments (the shared check refuses ones its schema does not list).
        let args = if tool == "render_page" { json!({"page": 1}) } else { json!({}) };
        let r = call(&mut s, 10, "tools/call", json!({"name": tool, "arguments": args}));
        let content = &r["result"]["content"];
        assert_eq!(r["result"]["isError"], false, "{tool}: {r}");
        assert_eq!(content[0]["type"], "image", "{tool}");
        assert_eq!(content[0]["data"], wordcraft_engine::cmd::insert::base64_encode(b"\x89PNG"), "{tool}");
        let (m, params) = calls.lock().unwrap().pop().expect("one call");
        assert_eq!(m, method);
        assert!(params.get("path").is_none(), "{tool} asked for a file: {params}");
    }
}

/// #40: a headless session never reads or writes the person's custom dictionary file: an agent's
/// Add to Dictionary stays in memory (only the desktop app saves the dictionary).
#[test]
fn headless_sessions_keep_the_dictionary_in_memory() {
    let mut h = Headless::default();
    assert!(h.session.user_dict_path.is_none());
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "execute", json!({"command": "review.addToDictionary", "params": {"word": "zxqmcpword"}}));
    h.session.run("review.addToDictionary", &json!({"word": "zxqmcpword2"})).expect("added");
    assert!(h.session.user_dict_path.is_none());
}

/// A backend that keeps every command it is sent and refuses typed paragraphs.
struct RefusesParagraph {
    calls: std::sync::Arc<std::sync::Mutex<Vec<Value>>>,
}

impl crate::backend::Backend for RefusesParagraph {
    fn call(&mut self, _method: &str, params: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push(params.clone());
        match params["params"]["paragraphs"].as_bool() {
            Some(true) => Err("paragraph break refused".into()),
            _ => Ok(json!({"ok": true})),
        }
    }
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "refuses paragraphs".into()
    }
}

/// #1356: a refused paragraph break is reported, and nothing of the text goes in without it: the
/// lines are one command, all or nothing.
#[test]
fn type_text_paragraphs_reports_a_refusal_and_types_nothing_after_it() {
    let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let mut s = Server::new(Box::new(RefusesParagraph { calls: calls.clone() }));
    let r = call(&mut s, 11, "tools/call", json!({"name": "type_text", "arguments": {"text": "one\ntwo", "paragraphs": true}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("paragraph break refused"), "{r}");
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["command"], "text.insert");
    assert_eq!(calls[0]["params"]["text"], "one\ntwo");
    assert_eq!(calls[0]["params"]["paragraphs"], true);
}

/// #3692: typed paragraphs are one edit and one undo step, not a command (and a whole-document
/// undo snapshot) per line; too many lines are refused by the engine before anything is typed.
#[test]
fn type_text_paragraphs_are_one_undo_step_with_a_line_cap() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    let lines: Vec<String> = (0..2000).map(|i| format!("Line {i}")).collect();
    tool(&mut s, "type_text", json!({"text": lines.join("\r\n"), "paragraphs": true}));
    let text = tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().to_string();
    assert!(text.contains("Line 0") && text.contains("Line 1999"), "{}", text.len());
    let paras = |s: &mut Server| tool(s, "inspect_document", json!({}))["blocks"].as_array().unwrap().len();
    assert_eq!(paras(&mut s), 2000);
    tool(&mut s, "execute", json!({"command": "edit.undo"}));
    assert_eq!(paras(&mut s), 1, "one Undo takes all the lines back out");
    assert!(!tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().contains("Line"));

    // One line over the engine's cap ("x\n" repeated gives a last, empty line): refused, nothing typed.
    let many = "x\n".repeat(wordcraft_engine::cmd::text::MAX_TYPED_PARAGRAPHS);
    let r = call(&mut s, 12, "tools/call", json!({"name": "type_text", "arguments": {"text": many, "paragraphs": true}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("at most 10000 paragraphs"), "{r}");
    assert_eq!(paras(&mut s), 1, "nothing typed");
    assert!(!tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().contains('x'));
}

/// Ultrareview of #3692: each typed paragraph break is Enter's own (text.newParagraph's
/// implementation), so a one-line content control refuses it, and all of the text with it.
#[test]
fn type_text_paragraphs_are_refused_in_a_one_line_control() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "Name: "}));
    tool(&mut s, "execute", json!({"command": "developer.plainText", "params": {"tag": "name"}}));
    tool(&mut s, "execute", json!({"command": "caret.right"}));
    let before = tool(&mut s, "get_text", json!({}))["text"].clone();
    let r = call(&mut s, 13, "tools/call", json!({"name": "type_text", "arguments": {"text": "Ada\nLovelace", "paragraphs": true}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"], before, "nothing typed");
    assert_eq!(tool(&mut s, "inspect_document", json!({}))["blocks"].as_array().unwrap().len(), 1);
}

/// Ultrareview of #3692: Enter's AutoFormat runs on each typed paragraph break ("---" becomes a
/// border, "+---+---+" a table), and the lines are still one undo step however many of them
/// AutoFormat changes.
#[test]
fn type_text_paragraphs_autoformat_like_enter_in_one_undo_step() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "Above\n---\nBelow\n+---+---+\nCell", "paragraphs": true}));
    let blocks = tool(&mut s, "inspect_document", json!({}))["blocks"].clone();
    let blocks = blocks.as_array().unwrap();
    assert_eq!(blocks[0]["text"], "Above", "{blocks:?}");
    assert!(blocks[0]["props"]["borders"]["bottom"].is_object(), "--- is a border: {blocks:?}");
    assert_eq!(blocks[1]["text"], "Below", "{blocks:?}");
    assert_eq!(blocks[2]["type"], "table", "+---+---+ is a table: {blocks:?}");
    assert!(blocks[2].to_string().contains("Cell"), "typing goes on in its first cell: {blocks:?}");
    tool(&mut s, "execute", json!({"command": "edit.undo"}));
    assert_eq!(tool(&mut s, "inspect_document", json!({}))["blocks"].as_array().unwrap().len(), 1, "one Undo");
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().trim(), "");

    // Many AutoFormatted lines: still one undo step (no snapshot per line).
    let lines: Vec<&str> = (0..500).flat_map(|_| ["Text", "==="]).collect();
    tool(&mut s, "type_text", json!({"text": lines.join("\n"), "paragraphs": true}));
    assert_eq!(tool(&mut s, "inspect_document", json!({}))["blocks"].as_array().unwrap().len(), 501);
    tool(&mut s, "execute", json!({"command": "edit.undo"}));
    assert_eq!(tool(&mut s, "inspect_document", json!({}))["blocks"].as_array().unwrap().len(), 1, "one Undo");
}

/// #3685: an over-long request line gets an error reply and the server keeps serving.
#[test]
fn over_long_request_line_is_rejected_and_serving_continues() {
    let mut s = Server::new(Box::new(Headless::default()));
    let mut input = vec![b'a'; (1 << 20) + 10];
    input.push(b'\n');
    input.extend_from_slice(br#"{"jsonrpc":"2.0","id":5,"method":"ping"}"#);
    input.push(b'\n');
    let mut out = Vec::new();
    s.serve(std::io::Cursor::new(input), &mut out).unwrap();
    let text = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    // The shared core words it "request too large" (was "request line too long"); same -32600.
    assert!(lines[0].contains("too large") && lines[0].contains("-32600"), "{}", lines[0]);
    assert!(lines[1].contains(r#""id":5"#), "{}", lines[1]);
}

/// W1: with several documents open, `doc` sends a tool to one of them; the active document stays
/// active and unchanged, and an id that names no open document is an error.
#[test]
fn tools_address_an_open_document_by_id() {
    let mut s = Server::new(Box::new(Headless::default()));
    let first = tool(&mut s, "new_document", json!({}))["id"].as_u64().expect("new_document gives the id");
    tool(&mut s, "type_text", json!({"text": "First"}));
    let second = tool(&mut s, "new_document", json!({}))["id"].as_u64().expect("new_document gives the id");
    assert_ne!(first, second);
    tool(&mut s, "type_text", json!({"text": "Second"}));

    tool(&mut s, "execute", json!({"command": "text.insert", "params": {"text": " more"}, "doc": first}));
    tool(&mut s, "batch", json!({"commands": [{"command": "text.insert", "params": {"text": " again"}}], "doc": first}));
    assert_eq!(tool(&mut s, "get_text", json!({"doc": first}))["text"].as_str().unwrap().trim(), "First more again");
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().trim(), "Second");
    let inspected = tool(&mut s, "inspect_document", json!({"doc": first}));
    assert_eq!(inspected["blocks"][0]["text"], "First more again");
    let r = call(&mut s, 12, "tools/call", json!({"name": "render_page", "arguments": {"doc": first, "scale": 0.2}}));
    assert_eq!(r["result"]["content"][0]["type"], "image", "{r}");

    let list = tool(&mut s, "list_documents", json!({}));
    let docs = list["documents"].as_array().unwrap();
    let ids: Vec<u64> = docs.iter().filter_map(|d| d["id"].as_u64()).collect();
    assert!(ids.contains(&first) && ids.contains(&second), "{list}");
    let active: Vec<u64> = docs.iter().filter(|d| d["active"] == true).filter_map(|d| d["id"].as_u64()).collect();
    assert_eq!(active, vec![second]);

    for bad in [json!(u64::MAX), json!(-1), json!("1"), json!(first.to_string()), json!(1.5), json!(1e300), json!({}), json!([first])] {
        for (name, args) in [
            ("execute", json!({"command": "text.insert", "params": {"text": "x"}, "doc": bad})),
            ("get_text", json!({"doc": bad})),
            ("inspect_document", json!({"doc": bad})),
            ("render_page", json!({"doc": bad})),
        ] {
            let r = call(&mut s, 13, "tools/call", json!({"name": name, "arguments": args}));
            assert_eq!(r["result"]["isError"], true, "{name} with doc {bad}: {r}");
        }
    }
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap().trim(), "Second");
    assert_eq!(tool(&mut s, "get_text", json!({"doc": first}))["text"].as_str().unwrap().trim(), "First more again");
}

/// #2242: `insert_table` fills a table in one call; the header row and style survive a DOCX round trip.
#[test]
fn insert_table_fills_a_table_and_survives_docx() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "insert_table", json!({"values": [["Month", "Cases"], ["January", 12], ["February", 7]], "header": true, "style": "TableGrid"}));
    let path = std::env::temp_dir().join(format!("wordcraft-mcp-table-{}.docx", std::process::id()));
    let path_str = path.to_str().expect("utf-8 path").to_string();
    tool(&mut s, "save_document", json!({"path": path_str}));
    let mut s2 = Server::new(Box::new(Headless::default()));
    tool(&mut s2, "open_document", json!({"path": path_str}));
    let doc = tool(&mut s2, "inspect_document", json!({}));
    let table = doc["blocks"].as_array().unwrap().iter().find(|b| b["type"] == "table").expect("a table");
    let text = table.to_string();
    for cell in ["Month", "Cases", "January", "12", "February", "7"] {
        assert!(text.contains(cell), "{cell} missing in {text}");
    }
    assert!(text.contains("TableGrid"), "{text}");
    // The header flag is not in `inspect_document`; read it from the reopened document.
    let mut h = Headless::default();
    h.session.run("file.open", &json!({"path": path_str})).expect("reopened");
    let _ = std::fs::remove_file(&path);
    let table = h.session.doc.body.iter().find_map(|b| match &**b {
        wordcraft_doc::Block::Table(t) => Some(t.clone()),
        _ => None,
    });
    let table = table.expect("a table");
    assert!(table.rows[0].props.header && !table.rows[1].props.header);
}

#[test]
fn insert_table_without_a_style_works_in_an_imported_document() {
    let mut doc = wordcraft_doc::Document::from_text("Existing paragraph");
    std::sync::Arc::make_mut(&mut doc.styles).styles.retain(|style| style.id != "GridTable1Light");
    let path = std::env::temp_dir().join(format!("wordcraft-mcp-style-free-table-{}.docx", std::process::id()));
    wordcraft_engine::io::save_path(&path, &doc).unwrap();
    let mut server = Server::new(Box::new(Headless::default()));
    tool(&mut server, "open_document", json!({"path": path}));
    let _ = std::fs::remove_file(&path);
    tool(&mut server, "execute", json!({"command": "caret.docEnd"}));

    let missing = call(
        &mut server,
        1,
        "tools/call",
        json!({"name": "insert_table", "arguments": {"values": [["North", "South"]], "style": "GridTable1Light"}}),
    );
    assert_eq!(missing["result"]["isError"], true, "an explicitly requested missing style is still an error");
    tool(&mut server, "insert_table", json!({"values": [["North", "South"], [12, 7]], "header": true}));
    let inspected = tool(&mut server, "inspect_document", json!({}));
    let table = inspected["blocks"].as_array().unwrap().iter().find(|block| block["type"] == "table").expect("filled table");
    let table = table.to_string();
    for cell in ["North", "South", "12", "7"] {
        assert!(table.contains(cell), "{cell} missing in {table}");
    }
}

/// #2242: malformed `insert_table` arguments are tool errors, not panics.
#[test]
fn insert_table_rejects_hostile_values() {
    let mut s = Server::new(Box::new(Headless::default()));
    let wide: Vec<Value> = (0..64).map(|i| json!(i)).collect();
    for args in [
        json!({}),
        json!({"values": "x"}),
        json!({"values": [["a", "b"], ["c"]]}),
        json!({"values": [wide]}),
        json!({"values": [[{"a": 1}]]}),
        json!({"values": []}),
    ] {
        let r = call(&mut s, 12, "tools/call", json!({"name": "insert_table", "arguments": args}));
        assert_eq!(r["result"]["isError"], true, "{args}: {r}");
    }
}

/// An explicit `values: null` is a tool error and changes nothing: no table, and the undo history
/// still ends with the earlier edit (one Undo takes that back, not a phantom table insertion).
#[test]
fn insert_table_rejects_null_values_without_changing_the_document() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "keep"}));
    let r = call(&mut s, 13, "tools/call", json!({"name": "insert_table", "arguments": {"values": null}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    assert_eq!(paragraphs(&mut s).len(), 1, "no table or paragraph added");
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap(), "keep");
    assert!(!tool(&mut s, "inspect_document", json!({}))["blocks"].to_string().contains("table"));
    tool(&mut s, "execute", json!({"command": "edit.undo"}));
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"].as_str().unwrap(), "", "the undo step is the typing, not an insert");
}

/// #3676: a page number that cannot fit an index is rejected, not silently rendered as
/// page 1 (the old cast truncated 2^32 to 0 on 32-bit and wasm).
#[test]
fn render_page_rejects_a_page_number_that_does_not_fit() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    let r = call(&mut s, 30, "tools/call", json!({"name": "render_page", "arguments": {"page": 1u64 << 32, "scale": 0.5}}));
    assert_eq!(r["result"]["isError"], true, "page 2^32: {r}");
    let r = call(&mut s, 31, "tools/call", json!({"name": "render_page", "arguments": {"page": 1, "scale": 0.5}}));
    assert_eq!(r["result"]["isError"], false, "page 1 still renders: {r}");
}

/// #6266: `render_page` draws tracked changes in the Track Changes Options colours, as the page
/// on screen does, not always in the default by-author colours.
#[test]
fn render_page_uses_the_track_changes_colours() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    tool(&mut s, "type_text", json!({"text": "Plain "}));
    tool(&mut s, "execute", json!({"command": "review.trackChanges", "params": {"value": true}}));
    tool(&mut s, "type_text", json!({"text": "Inserted while tracking"}));
    let render = |s: &mut Server, colour: &str| {
        tool(s, "execute", json!({"command": "review.trackingOptions", "params": {"insertColor": colour}}));
        let r = call(s, 40, "tools/call", json!({"name": "render_page", "arguments": {"page": 1, "scale": 1.0}}));
        assert_eq!(r["result"]["isError"], false, "{r}");
        r["result"]["content"][0]["data"].as_str().unwrap().to_string()
    };
    let green = render(&mut s, "00A000");
    let red = render(&mut s, "C00000");
    assert!(green != red, "the insertion colour reaches the rendered page");
    assert!(render(&mut s, "00A000") == green, "the same colour renders the same page");
}

#[test]
fn invalid_utf8_does_not_change_arguments_or_stop_later_requests() {
    let mut s = Server::new(Box::new(Headless::default()));
    tool(&mut s, "new_document", json!({}));
    let mut input = br#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"type_text","arguments":{"text":"bad"}}}"#.to_vec();
    let pos = input.windows(3).position(|w| w == b"bad").unwrap();
    input[pos] = 0xff;
    input.push(b'\n');
    input.extend_from_slice(
        b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"type_text\",\"arguments\":{\"text\":\"good\"}}}\n",
    );
    let mut out = Vec::new();
    s.serve(std::io::Cursor::new(input), &mut out).unwrap();
    let replies: Vec<Value> = String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["error"]["code"], -32700);
    assert_eq!(replies[1]["id"], 2);
    assert_eq!(replies[1]["result"]["isError"], false);
    assert_eq!(tool(&mut s, "get_text", json!({}))["text"], "good", "malformed text must never reach the backend");
}
