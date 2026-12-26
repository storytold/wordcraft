//! MCP tools: names, schemas and implementations on top of a [`Backend`].

use serde_json::{Value, json};

use crate::backend::Backend;

/// An image tool result from a reply carrying base64 PNG in `png` (the engine's renders) or
/// `base64` (the window's `ui.screenshot`, the framework's capture reply).
fn png_result(v: &Value, info: &Value) -> ToolResult {
    match v.get("png").or_else(|| v.get("base64")).and_then(Value::as_str) {
        Some(png) if !png.is_empty() => ToolResult::image(png.to_string(), info),
        _ => ToolResult::error("the reply carried no picture"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolResult {
    pub content: Vec<Value>,
    pub is_error: bool,
}

impl ToolResult {
    pub fn text(t: impl Into<String>) -> Self {
        Self { content: vec![json!({"type": "text", "text": t.into()})], is_error: false }
    }
    pub fn json(v: &Value) -> Self {
        Self::text(serde_json::to_string_pretty(v).unwrap_or_default())
    }
    pub fn error(t: impl Into<String>) -> Self {
        Self { content: vec![json!({"type": "text", "text": t.into()})], is_error: true }
    }
    pub fn image(png_base64: String, info: &Value) -> Self {
        Self {
            content: vec![json!({"type": "image", "data": png_base64, "mimeType": "image/png"}), json!({"type": "text", "text": info.to_string()})],
            is_error: false,
        }
    }
    pub fn to_value(&self) -> Value {
        json!({"content": self.content, "isError": self.is_error})
    }
}

fn s(desc: &str) -> Value {
    json!({"type": "string", "description": desc})
}
fn n(desc: &str) -> Value {
    json!({"type": "number", "description": desc})
}
fn obj(props: Value, req: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": req})
}
/// Adds the optional `doc` property to a tool's schema.
fn with_doc(mut schema: Value) -> Value {
    if let Some(p) = schema.get_mut("properties").and_then(Value::as_object_mut) {
        p.insert("doc".into(), json!({"type": "integer", "minimum": 0, "description": DOC_DESC}));
    }
    schema
}

const DOC_DESC: &str = "Id of the open document to work on (list_documents); the active document when left out. The active document stays active.";

fn tool(name: &str, title: &str, desc: &str, schema: Value, ro: bool) -> Value {
    json!({"name": name, "title": title, "description": desc, "inputSchema": schema, "annotations": {"title": title, "readOnlyHint": ro, "openWorldHint": false}})
}

/// Every MCP tool with its title, description, input schema and annotations (`tools/list`).
pub fn tool_definitions() -> Value {
    #[cfg(target_arch = "wasm32")]
    return listed_tools();
    // Where agents put and find files: the suite's tool, the same in every Craft app.
    #[cfg(not(target_arch = "wasm32"))]
    {
        use craft::control::agents::{FOLDERS_TOOL, FOLDERS_TOOL_DESCRIPTION};
        let mut tools = listed_tools();
        if let Some(list) = tools.as_array_mut() {
            list.push(tool(FOLDERS_TOOL, "Agent folders", FOLDERS_TOOL_DESCRIPTION, obj(json!({}), &[]), true));
        }
        tools
    }
}

fn listed_tools() -> Value {
    json!([
        tool(
            "list_commands",
            "List commands",
            "Every WordCraft command: id, label, ribbon location, shortcut and params. Filter with `query`.",
            obj(json!({"query": s("Case-insensitive filter on id/label/location")}), &[]),
            true
        ),
        tool(
            "execute",
            "Run a command",
            "Run one command by id with params, e.g. {command:\"format.bold\"} or {command:\"insert.table\", params:{rows:3, cols:4}}. To insert a table that is already filled, use `insert_table`. Commands work on the active document, or on the open document `doc` names. file.new and file.open open another document beside the open ones and make it active; view.switchWindows {id} makes another one active and file.closeDocument {id, force?} closes one.",
            with_doc(obj(json!({"command": s("Command id"), "params": {"type": "object", "description": "Command parameters"}}), &["command"])),
            false
        ),
        tool(
            "insert_table",
            "Insert filled table",
            "Insert a table at the caret, filled from `values` in one call (an array of rows, each an array of cells; all rows the same length, up to 1000 rows and 63 columns). Set `header` to make the first row a repeating header row.",
            with_doc(obj(
                json!({
                    "values": {"type": "array", "description": "Rows of cells (text, numbers or booleans)", "items": {"type": "array", "items": {"type": ["string", "number", "boolean", "null"]}}},
                    "header": {"type": "boolean", "description": "First row is a header row that repeats on each page"},
                    "style": s("Table style name (GridTable1Light if present, otherwise the standard insert-table style)")
                }),
                &["values"]
            )),
            false
        ),
        tool(
            "batch",
            "Run several commands",
            "Run commands in order; stops at the first error unless keepGoing, and always once the results pass 64 MiB (the last entry then has omitted: true and says which command's result was left out). `doc` sends every command to that open document.",
            with_doc(obj(
                json!({"commands": {"type": "array", "items": {"type": "object", "properties": {"command": {"type": "string"}, "params": {"type": "object"}}, "required": ["command"]}}, "keepGoing": {"type": "boolean"}}),
                &["commands"]
            )),
            false
        ),
        tool(
            "new_document",
            "New document",
            "Start a document: blank, sample, letter, resume or report. It opens beside the documents already open and becomes the active one; the reply's `id` addresses it (`doc`).",
            obj(json!({"template": s("blank|sample|letter|resume|report")}), &[]),
            false
        ),
        tool(
            "open_document",
            "Open",
            "Open a .docx, .doc, .odt, .rtf, .md, .tex, .html, .txt or .json file, or any other text file (.m3u, .log, .ini…) as plain text. Give `password` for a protected file; without it the call fails asking for one. The file opens beside the documents already open (it replaces a blank one nobody has used) and becomes the active one; a file that is already open becomes active again (`alreadyOpen`). The reply's `id` addresses it (`doc`).",
            obj(json!({"path": s("File path"), "password": s("Password, if the file is protected")}), &["path"]),
            false
        ),
        tool(
            "save_document",
            "Save",
            "Save (format from the extension: docx, pdf, odt, rtf, html, md, tex, txt, png).",
            with_doc(obj(json!({"path": s("File path; omit to save in place")}), &[])),
            false
        ),
        tool(
            "type_text",
            "Type text",
            &format!(
                "Type at the caret (replacing the selection). Use \\n... for line breaks inside text; use execute text.newParagraph for new paragraphs, or `paragraphs: true` to split lines into paragraphs (one undo step, at most {} lines).",
                wordcraft_engine::cmd::text::MAX_TYPED_PARAGRAPHS
            ),
            with_doc(obj(json!({"text": s("Text"), "paragraphs": {"type": "boolean"}}), &["text"])),
            false
        ),
        tool(
            "select_text",
            "Select text",
            "Select the n-th occurrence of some text.",
            with_doc(obj(json!({"text": s("Text to find"), "occurrence": n("1-based")}), &["text"])),
            false
        ),
        tool("get_text", "Document text", "Body text with tracked deletions omitted.", with_doc(obj(json!({}), &[])), true),
        tool(
            "inspect_document",
            "Inspect document",
            "Structure: blocks with text, styles, formatting runs, lists, tables (positions and len count UTF-8 bytes, and count each object in a paragraph, such as a bookmark end or a field, as one 3-byte placeholder; a paragraph's text has no placeholders, only the text an object shows, such as a field's result: each entry in objects has off, its position, and textAt and textLen, the place and length in text of what it shows, so text after it starts at position off + 3), sections, parts (headers, footers, notes: their text and fields; a field with perPage true, such as PAGE, NUMPAGES or STYLEREF, shows its own value on each page, so its stored result is not what every page shows: render_page shows it; fieldsTruncated means a part has more than the 200 fields listed; a range field's result, such as a TOC's, is cut at 2000 characters, with resultTruncated), selection, pages.",
            with_doc(obj(json!({}), &[])),
            true
        ),
        tool(
            "render_page",
            "Render page",
            "Render a page to PNG to look at the result.",
            with_doc(obj(json!({"page": n("1-based page"), "scale": n("Pixels per point (default 1)")}), &[])),
            true
        ),
        tool(
            "list_documents",
            "Open documents",
            "The open documents in the order they were opened: id, title, path, dirty (unsaved changes) and active (the one commands work on by default). new_document and open_document open another document beside these. Give a document's id as `doc` to execute, batch, type_text, select_text, get_text, inspect_document, render_page or save_document to work on it while it stays in the background; execute view.switchWindows {id} makes it the active one, file.closeDocument {id, force?} closes it.",
            obj(json!({}), &[]),
            true
        ),
        tool("parity", "Feature parity", "WordCraft's command coverage of the word-processor feature catalog.", obj(json!({}), &[]), true),
        tool("screenshot", "Screenshot app", "Screenshot of the whole WordCraft window (desktop app only).", obj(json!({}), &[]), true),
        tool(
            "click",
            "Click",
            "Click at window coordinates (desktop app only).",
            obj(
                json!({"x": n("x"), "y": n("y"), "count": n("1-3 clicks"), "button": s("left (default) or right"), "shift": {"type": "boolean"}, "alt": {"type": "boolean"}, "cmd": {"type": "boolean"}, "ctrl": {"type": "boolean"}, "command": {"type": "boolean"}}),
                &["x", "y"]
            ),
            false
        ),
        tool(
            "key",
            "Press key",
            "Press a key with modifiers (desktop app only), e.g. {key:\"B\", cmd:true}.",
            obj(
                json!({"key": s("Key name"), "shift": {"type": "boolean"}, "alt": {"type": "boolean"}, "cmd": {"type": "boolean"}, "ctrl": {"type": "boolean"}, "command": {"type": "boolean"}}),
                &["key"]
            ),
            false
        ),
        tool(
            "ui_inspect",
            "Inspect UI",
            "UI state: tab, panes, dialog, page rectangles on screen, caret (desktop app only).",
            obj(json!({}), &[]),
            true
        ),
    ])
}

fn exec(b: &mut dyn Backend, id: &str, params: Value, doc: Option<&Value>) -> Result<Value, String> {
    b.call("engine.execute", addressed(json!({"command": id, "params": params}), doc))
}

/// `params` with the tool's `doc`, when it gave one. The backend checks it: a session says
/// whether it names an open document.
fn addressed(mut params: Value, doc: Option<&Value>) -> Value {
    if let (Some(d), Some(o)) = (doc, params.as_object_mut()) {
        o.insert("doc".into(), d.clone());
    }
    params
}

/// The active document's id, added to a reply that opened or made one.
fn with_active_id(b: &mut dyn Backend, r: Result<Value, String>) -> Result<Value, String> {
    let mut v = r?;
    if v.get("id").is_none()
        && let Ok(list) = exec(b, "view.switchWindows", json!({}), None)
        && let Some(id) =
            list.get("documents").and_then(Value::as_array).and_then(|d| d.iter().find(|d| d["active"] == true)).and_then(|d| d.get("id"))
        && let Some(o) = v.as_object_mut()
    {
        o.insert("id".into(), id.clone());
    }
    Ok(v)
}

/// Most bytes of results one `batch` keeps for its reply.
const MAX_BATCH_OUTPUT: usize = 64 << 20;

/// Most double-escaped JSON bytes kept from a failed command's error in an `omitted` entry.
const MAX_OMITTED_ERROR: usize = 200;

/// Length of `s` written as a JSON string, counted without keeping the escaped text.
fn json_string_len(s: &str) -> usize {
    s.bytes().fold(2usize, |len, b| {
        let add = match b {
            b'"' | b'\\' | 0x08..=0x0a | 0x0c | 0x0d => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
        len.saturating_add(add)
    })
}

/// Short form of `e` whose double-escaped JSON string fits in `MAX_OMITTED_ERROR` bytes
/// (including any trailing `"…"`).
fn short_error(e: &str) -> String {
    let char_cost = |ch: char| match ch {
        '"' | '\\' => 4,
        '\u{08}' | '\t' | '\n' | '\u{0c}' | '\r' => 3,
        c if (c as u32) < 0x20 => 7,
        c => c.len_utf8(),
    };
    let (mut used, mut cut) = (0usize, 0usize);
    for (i, ch) in e.char_indices() {
        let c = char_cost(ch);
        if used + c > MAX_OMITTED_ERROR {
            return format!("{}…", &e[..cut]);
        }
        used += c;
        if used + 3 <= MAX_OMITTED_ERROR {
            cut = i + ch.len_utf8();
        }
    }
    e.to_string()
}

fn wrap(r: Result<Value, String>) -> ToolResult {
    match r {
        Ok(v) => ToolResult::json(&v),
        Err(e) => ToolResult::error(e),
    }
}

/// Run tool `name` with arguments `a` through backend `b` (`tools/call`); unknown tools and
/// failed calls are error results, never panics.
pub fn call_tool(b: &mut dyn Backend, name: &str, a: &Value) -> ToolResult {
    let st = |k: &str| a.get(k).and_then(Value::as_str);
    let doc = a.get("doc").filter(|d| !d.is_null());
    match name {
        "list_commands" => {
            let q = st("query").unwrap_or("").to_lowercase();
            match b.call("engine.commands", json!({})) {
                Ok(Value::Array(v)) => {
                    let f: Vec<Value> = v
                        .into_iter()
                        .filter(|c| {
                            q.is_empty()
                                || ["id", "label", "location"]
                                    .iter()
                                    .any(|k| c.get(*k).and_then(Value::as_str).is_some_and(|x| x.to_lowercase().contains(&q)))
                        })
                        .collect();
                    ToolResult::json(&Value::Array(f))
                }
                Ok(v) => ToolResult::json(&v),
                Err(e) => ToolResult::error(e),
            }
        }
        "execute" => match st("command") {
            Some(c) => wrap(exec(b, c, a.get("params").cloned().unwrap_or(json!({})), doc)),
            None => ToolResult::error("missing `command`"),
        },
        "insert_table" => match a.get("values") {
            Some(values) => {
                let mut params = json!({"values": values});
                for k in ["header", "style"] {
                    if let Some(x) = a.get(k) {
                        params[k] = x.clone();
                    }
                }
                wrap(exec(b, "insert.spreadsheet", params, doc))
            }
            None => ToolResult::error("missing `values`: an array of rows, each an array of cells"),
        },
        "batch" => {
            let keep = a.get("keepGoing").and_then(Value::as_bool).unwrap_or(false);
            let commands = a.get("commands").and_then(Value::as_array).cloned().unwrap_or_default();
            let mut out = Vec::new();
            // Counted as the reply stores it: the array is text content, so its quotes and
            // backslashes are escaped again.
            let cost = |entry: &Value| json_string_len(&entry.to_string()) - 1;
            let omitted_error = |detail: Option<&str>| match detail {
                Some(e) => {
                    format!("the batch's results passed {MAX_BATCH_OUTPUT} bytes; this command failed ({e}) and the commands after it did not run")
                }
                None => format!(
                    "the batch's results passed {MAX_BATCH_OUTPUT} bytes; this command's result is left out and the commands after it did not run"
                ),
            };
            // Reserve room for the largest `omitted` entry any command in this batch could produce
            // (the longest double-escaped id, `ok: false`, and a short error at `MAX_OMITTED_ERROR`
            // double-escaped bytes), so switching to `omitted` never passes `MAX_BATCH_OUTPUT`.
            let worst_id = commands
                .iter()
                .filter_map(|c| c.get("command").and_then(Value::as_str))
                .max_by_key(|id| json_string_len(&json!(id).to_string()))
                .unwrap_or("");
            let worst_short = "a".repeat(MAX_OMITTED_ERROR);
            let reserve = cost(&json!({"command": worst_id, "ok": false, "omitted": true, "error": omitted_error(Some(&worst_short))}));
            // What the results hold so far: past MAX_BATCH_OUTPUT the batch stops, rather than
            // keeping copies of a document command after command until the reply is written.
            // The array's own brackets and quotes come first, and each entry brings a comma.
            let mut size = json_string_len("[]");
            let total = commands.len();
            for (i, c) in commands.into_iter().enumerate() {
                let id = c.get("command").and_then(Value::as_str).unwrap_or("");
                let r = exec(b, id, c.get("params").cloned().unwrap_or(json!({})), doc);
                let failed = r.is_err();
                let (entry, detail) = match r {
                    Ok(v) => (json!({"command": id, "ok": true, "result": v}), None),
                    Err(e) => (json!({"command": id, "ok": false, "error": e}), Some(e)),
                };
                let next = size.saturating_add(cost(&entry));
                let need_reserve = if i + 1 < total { reserve } else { 0 };
                let fits_with_reserve = next.saturating_add(need_reserve) <= MAX_BATCH_OUTPUT;
                let stop_for_budget = if failed { next > MAX_BATCH_OUTPUT || !fits_with_reserve } else { !fits_with_reserve };
                if fits_with_reserve || (failed && next <= MAX_BATCH_OUTPUT) {
                    size = next;
                    out.push(entry);
                } else {
                    // `ok` stays the command's own outcome: a command that ran keeps its effect.
                    let short = detail.as_deref().map(short_error);
                    out.push(json!({"command": id, "ok": !failed, "omitted": true, "error": omitted_error(short.as_deref())}));
                }
                if (failed && !keep) || stop_for_budget {
                    return ToolResult { content: vec![json!({"type": "text", "text": Value::Array(out).to_string()})], is_error: true };
                }
            }
            // Compact, as the budget above counts it (pretty-printing would add indentation the
            // budget never saw).
            ToolResult::text(Value::Array(out).to_string())
        }
        "new_document" => {
            let r = exec(b, "file.new", json!({"template": st("template").unwrap_or("blank")}), None);
            wrap(with_active_id(b, r))
        }
        "open_document" => wrap(exec(b, "file.open", json!({"path": st("path").unwrap_or(""), "password": st("password")}), None)),
        "list_documents" => wrap(exec(b, "view.switchWindows", json!({}), None)),
        "save_document" => {
            let p = st("path");
            let ext = p.and_then(|x| x.rsplit('.').next()).unwrap_or("").to_ascii_lowercase();
            if ext == "png" {
                wrap(exec(b, "file.exportPng", json!({"path": p}), doc))
            } else {
                wrap(exec(
                    b,
                    "file.save",
                    match p {
                        Some(p) => json!({"path": p}),
                        None => json!({}),
                    },
                    doc,
                ))
            }
        }
        "type_text" => {
            let t = st("text").unwrap_or("");
            if a.get("paragraphs").and_then(Value::as_bool).unwrap_or(false) {
                // One `text.insert` with `paragraphs`: each break is Enter's own (its AutoFormat,
                // and its refusal in a one-line control), but the lines go in as one edit and one
                // undo step, all or nothing, instead of a command (and a whole-document undo
                // snapshot) per line. The engine splits the lines and holds them to its cap
                // (`MAX_TYPED_PARAGRAPHS`), for this tool and every other caller alike.
                wrap(exec(b, "text.insert", json!({"text": t, "raw": true, "paragraphs": true}), doc))
            } else {
                wrap(exec(b, "text.insert", json!({"text": t, "raw": true}), doc))
            }
        }
        "select_text" => wrap(exec(
            b,
            "select.text",
            json!({"text": st("text").unwrap_or(""), "occurrence": a.get("occurrence").cloned().unwrap_or(json!(1))}),
            doc,
        )),
        "get_text" => wrap(exec(b, "document.text", json!({}), doc)),
        "inspect_document" => wrap(b.call("document.inspect", addressed(json!({}), doc))),
        "parity" => wrap(b.call("ui.parity", json!({}))),
        // Pictures travel inside the reply (`png`), headless or through the app: no file with a
        // predictable name in the shared temporary folder.
        "render_page" => {
            let params =
                addressed(json!({"page": a.get("page").cloned().unwrap_or(json!(1)), "scale": a.get("scale").cloned().unwrap_or(json!(1.0))}), doc);
            match b.call("ui.render", params) {
                Ok(v) => png_result(&v, &json!({"width": v["width"], "height": v["height"], "pages": v["pages"]})),
                Err(e) => ToolResult::error(e),
            }
        }
        "screenshot" => match b.call("ui.screenshot", json!({})) {
            Ok(v) => png_result(&v, &json!({"width": v["width"], "height": v["height"]})),
            Err(e) => ToolResult::error(e),
        },
        "click" => wrap(b.call("ui.click", a.clone())),
        "key" => wrap(b.call("ui.key", a.clone())),
        "ui_inspect" => wrap(b.call("ui.inspect", json!({}))),
        "agent_folders" => wrap(b.agent_folders()),
        other => ToolResult::error(format!("unknown tool `{other}`")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A backend that keeps what it was asked for, so a test can read the forwarded params.
    struct Recording {
        seen: Option<(String, Value)>,
    }

    impl Backend for Recording {
        fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
            self.seen = Some((method.to_string(), params));
            Ok(json!({"encrypted": true}))
        }
        fn has_ui(&self) -> bool {
            false
        }
        fn describe(&self) -> String {
            "recording".into()
        }
    }

    /// What the backend was asked for: `file.open` runs through `engine.execute`, so the
    /// command and its parameters are nested one level down.
    fn forwarded(args: Value) -> Value {
        let mut b = Recording { seen: None };
        let r = call_tool(&mut b, "open_document", &args);
        assert!(!r.is_error, "open_document failed: {:?}", r);
        let (method, mut call) = b.seen.expect("the backend was called");
        assert_eq!(method, "engine.execute");
        assert_eq!(call["command"], json!("file.open"));
        call["params"].take()
    }

    #[test]
    fn open_document_forwards_the_password_to_file_open() {
        let p = forwarded(json!({"path": "/tmp/a.docx", "password": "s3cret"}));
        assert_eq!(p["path"], json!("/tmp/a.docx"));
        assert_eq!(p["password"], json!("s3cret"));
    }

    /// Without a password the parameter stays null rather than an empty string: `file.open` reads
    /// an empty one as "no password given", so a protected file would come back unprotected.
    #[test]
    fn open_document_without_a_password_passes_null() {
        assert_eq!(forwarded(json!({"path": "/tmp/a.docx"}))["password"], Value::Null);
    }

    /// `doc` travels beside the command, not inside its params, so the app's control channel can
    /// run the command on that document; without one nothing is added.
    #[test]
    fn doc_is_forwarded_beside_the_command() {
        let mut b = Recording { seen: None };
        call_tool(&mut b, "execute", &json!({"command": "text.insert", "params": {"text": "x"}, "doc": 7}));
        let (_, call) = b.seen.take().expect("the backend was called");
        assert_eq!(call["doc"], json!(7));
        assert!(call["params"].get("doc").is_none(), "{call}");
        call_tool(&mut b, "inspect_document", &json!({"doc": 7}));
        assert_eq!(b.seen.take().expect("called").1["doc"], json!(7));
        call_tool(&mut b, "execute", &json!({"command": "text.insert", "params": {"text": "x"}}));
        assert!(b.seen.take().expect("called").1.get("doc").is_none());
    }

    /// A backend whose every result is `payload` (1 MiB of text or quotes, say).
    struct FixedReply {
        payload: String,
        calls: usize,
    }

    impl Backend for FixedReply {
        fn call(&mut self, _: &str, _: Value) -> Result<Value, String> {
            self.calls += 1;
            Ok(Value::String(self.payload.clone()))
        }
        fn has_ui(&self) -> bool {
            false
        }
        fn describe(&self) -> String {
            "fixed".into()
        }
    }

    #[test]
    fn json_string_len_matches_serde_json() {
        let mut sample: String = (0u8..=0x7f).map(char::from).collect();
        sample.push_str("héllo — 日本語");
        assert_eq!(json_string_len(&sample), serde_json::to_string(&sample).unwrap().len());
        assert_eq!(json_string_len(""), serde_json::to_string("").unwrap().len());
    }

    /// Many small results are counted at their real length: what fits is not cut.
    #[test]
    fn a_batch_that_fits_exactly_is_sent_whole() {
        let commands: Vec<Value> = (0..1000).map(|_| json!({"command": "edit.copy"})).collect();
        let mut b = FixedReply { payload: "x".repeat(67_052), calls: 0 };
        let r = call_tool(&mut b, "batch", &json!({"commands": commands}));
        let sent = json_string_len(r.content[0]["text"].as_str().unwrap_or_default());
        assert!(!r.is_error && b.calls == 1000, "{} commands ran, {sent} bytes", b.calls);
        assert!(MAX_BATCH_OUTPUT - sent < 1_000, "{sent}");
    }

    #[test]
    fn a_batch_budgets_the_escaped_text_it_returns() {
        // Each result is 2 MiB as JSON and 4 MiB once the array is stored as text.
        let commands: Vec<Value> = (0..40).map(|_| json!({"command": "edit.copy"})).collect();
        let mut b = FixedReply { payload: "\"".repeat(1 << 20), calls: 0 };
        let r = call_tool(&mut b, "batch", &json!({"commands": commands, "keepGoing": true}));
        assert!(r.is_error);
        assert!(b.calls <= (MAX_BATCH_OUTPUT >> 22) + 1, "{} commands ran", b.calls);
        // The whole reply is within the budget, what says which result is missing included, and close to it.
        let sent = json_string_len(r.content[0]["text"].as_str().unwrap_or_default());
        assert!(sent <= MAX_BATCH_OUTPUT && sent > MAX_BATCH_OUTPUT - (5 << 20), "{sent}");
    }

    #[test]
    fn a_batch_stops_once_its_results_pass_the_output_budget() {
        // 200 commands of 1 MiB results each kept 200 MiB until the reply; it stops at 64 MiB.
        let commands: Vec<Value> = (0..200).map(|_| json!({"command": "edit.copy"})).collect();
        let mut b = FixedReply { payload: "x".repeat(1 << 20), calls: 0 };
        assert!(!b.has_ui());
        assert_eq!(b.describe(), "fixed");
        let r = call_tool(&mut b, "batch", &json!({"commands": commands, "keepGoing": true}));
        assert!(r.is_error);
        assert!(b.calls <= (MAX_BATCH_OUTPUT >> 20) + 1, "{} commands ran", b.calls);
        let text = r.content[0]["text"].as_str().unwrap_or_default();
        assert!(json_string_len(text) <= MAX_BATCH_OUTPUT, "{}", json_string_len(text));
        assert!(text.contains("left out"));
        // The command whose result was dropped still ran, so it is not reported as failed.
        let last = serde_json::from_str::<Value>(text).unwrap().as_array().unwrap().last().cloned().unwrap();
        assert_eq!((last["ok"].clone(), last["omitted"].clone()), (json!(true), json!(true)));
        // A small batch is untouched.
        let r = call_tool(&mut b, "batch", &json!({"commands": [{"command": "edit.copy"}]}));
        assert!(!r.is_error);
        // Its reply is the compact text the budget counts, with no pretty-printing on top.
        let text = r.content[0]["text"].as_str().unwrap_or_default();
        let parsed: Value = serde_json::from_str(text).unwrap();
        assert_eq!(text, parsed.to_string());
    }

    #[test]
    fn a_batch_reserves_room_for_a_later_longer_command_id() {
        let long_id = "\"".repeat(200_000);
        let mut commands: Vec<Value> = (0..63).map(|_| json!({"command": "a"})).collect();
        commands.push(json!({"command": long_id}));
        commands.push(json!({"command": "tail"}));
        let mut b = FixedReply { payload: "x".repeat(1 << 20), calls: 0 };
        let r = call_tool(&mut b, "batch", &json!({"commands": commands, "keepGoing": true}));
        assert!(r.is_error);
        let text = r.content[0]["text"].as_str().unwrap_or_default();
        assert!(json_string_len(text) <= MAX_BATCH_OUTPUT, "{}", json_string_len(text));
        let arr = serde_json::from_str::<Value>(text).unwrap();
        let last = arr.as_array().unwrap().last().unwrap();
        assert_eq!(last["omitted"], json!(true));
    }

    #[test]
    fn a_failed_command_at_the_budget_keeps_its_error() {
        struct Scripted {
            replies: Vec<Result<Value, String>>,
            calls: usize,
        }
        impl Backend for Scripted {
            fn call(&mut self, _: &str, _: Value) -> Result<Value, String> {
                let r = self.replies[self.calls].clone();
                self.calls += 1;
                r
            }
            fn has_ui(&self) -> bool {
                false
            }
            fn describe(&self) -> String {
                "scripted".into()
            }
        }

        // Fill up to ~63.99 MiB, leaving ~300 bytes under the cap (inside the omitted reserve).
        let filler_len = MAX_BATCH_OUTPUT - 350;
        let small_err = "missing bookmark `intro`";
        let mut b = Scripted {
            replies: vec![Ok(Value::String("x".repeat(filler_len - 100))), Err(small_err.to_string()), Ok(Value::String("never".into()))],
            calls: 0,
        };
        let commands = json!([{"command": "a"}, {"command": "b"}, {"command": "c"}]);
        let r = call_tool(&mut b, "batch", &json!({"commands": commands, "keepGoing": true}));
        assert!(r.is_error);
        assert_eq!(b.calls, 2);
        let text = r.content[0]["text"].as_str().unwrap_or_default();
        assert!(json_string_len(text) <= MAX_BATCH_OUTPUT, "{}", json_string_len(text));
        let arr = serde_json::from_str::<Value>(text).unwrap();
        let last = arr.as_array().unwrap().last().unwrap();
        assert_eq!(last["ok"], json!(false));
        assert!(last.get("omitted").is_none());
        assert_eq!(last["error"], json!(small_err));

        // When the error itself does not fit under the cap, `omitted` carries a short form of it.
        let huge_err = format!("bad param: {}\x01\"\\", "z".repeat(4096));
        let mut b =
            Scripted { replies: vec![Ok(Value::String("x".repeat(filler_len - 500))), Err(huge_err), Ok(Value::String("never".into()))], calls: 0 };
        let r = call_tool(&mut b, "batch", &json!({"commands": commands, "keepGoing": true}));
        assert!(r.is_error);
        assert_eq!(b.calls, 2);
        let text = r.content[0]["text"].as_str().unwrap_or_default();
        assert!(json_string_len(text) <= MAX_BATCH_OUTPUT, "{}", json_string_len(text));
        let arr = serde_json::from_str::<Value>(text).unwrap();
        let last = arr.as_array().unwrap().last().unwrap();
        assert_eq!((last["ok"].clone(), last["omitted"].clone()), (json!(false), json!(true)));
        assert!(last["error"].as_str().unwrap().contains("bad param:"));
    }

    /// The window's screenshot reply carries the picture as `base64`; the tool returns it as an image.
    #[test]
    fn a_window_screenshot_reply_is_an_image() {
        struct Window;
        impl Backend for Window {
            fn call(&mut self, _: &str, _: Value) -> Result<Value, String> {
                Ok(json!({"base64": "iVBORw0KGgo=", "mime": "image/png", "width": 2, "height": 1}))
            }
            fn has_ui(&self) -> bool {
                true
            }
            fn describe(&self) -> String {
                "window".into()
            }
        }
        let r = call_tool(&mut Window, "screenshot", &json!({}));
        assert!(!r.is_error, "{r:?}");
        assert_eq!(r.content[0]["type"], "image");
        assert_eq!(r.content[0]["data"], "iVBORw0KGgo=");
    }

    /// The password has to be in the schema, or a client has no way to know it can be sent.
    #[test]
    fn the_schema_advertises_the_password_as_optional() {
        let tools = tool_definitions();
        let open = tools.as_array().expect("the tools are a list").iter().find(|t| t["name"] == "open_document").expect("open_document is offered");
        let schema = &open["inputSchema"];
        assert!(schema["properties"]["password"].is_object(), "the schema offers no password");
        assert_eq!(schema["required"], json!(["path"]), "the password stays optional");
    }
}
