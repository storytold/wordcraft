//! Add-in dialogs and files (protocol 1.2) in the interface: a command run from the interface
//! shows the list its add-in answered with, a click and OK run the next command, whose answer is
//! the next dialog (dialogs chain), and the last one opens a file through File › Open. A form's
//! OK sends its fields; a failing step keeps the dialog open with the error. Run by a script, the
//! same command returns the dialog instead. The add-in is this test binary started again with
//! `--serve-plugin` (no libtest harness, so standard output is the protocol's alone).

use std::io::{BufRead, Write};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use wordcraft_engine::Session;
use wordcraft_ui_egui::office_dialog::OfficeDialog as Dialog;
use wordcraft_ui_egui::{Services, WordApp, test_support};

const ID: &str = "org.wordcraft.ui-dialogs";

fn main() {
    if std::env::args().any(|a| a == "--serve-plugin") {
        serve();
        return;
    }
    let tests: [(&str, fn()); 3] = [
        ("dialogs_chain_and_end_by_opening_a_file", dialogs_chain_and_end_by_opening_a_file),
        ("forms_send_their_fields_and_failures_keep_the_dialog", forms_send_their_fields_and_failures_keep_the_dialog),
        ("a_multiline_code_field_keeps_its_lines", a_multiline_code_field_keeps_its_lines),
    ];
    // A filter matches a substring of the test's name, as `cargo test` does; `--exact` keeps
    // equality, which is how nextest names one whole test (#8297).
    let mut want: Option<String> = None;
    let mut option: Option<String> = None;
    let mut skips: Vec<String> = Vec::new();
    let mut exact = false;
    for a in std::env::args().skip(1) {
        if let Some(opt) = option.take() {
            if opt == "--skip" {
                skips.push(a);
            }
        } else if a == "--exact" {
            exact = true;
        } else if a.starts_with('-') {
            if matches!(a.as_str(), "--test-threads" | "--skip" | "--format" | "--color" | "--logfile") {
                option = Some(a);
            }
        } else {
            want = Some(a);
        }
    }
    if std::env::args().any(|a| a == "--list") {
        if !std::env::args().any(|a| a == "--ignored") {
            for (name, _) in tests {
                let selected = want.as_deref().is_none_or(|w| if exact { w == name } else { name.contains(w) });
                if selected && !skips.iter().any(|s| s == name) {
                    println!("{name}: test");
                }
            }
        }
        return;
    }
    if std::env::args().any(|a| a == "--ignored") {
        return;
    }
    for (name, t) in tests {
        let selected = want.as_deref().is_none_or(|w| if exact { w == name } else { name.contains(w) });
        if !selected || skips.iter().any(|s| s == name) {
            continue;
        }
        t();
        println!("test {name} ... ok");
    }
    wordcraft_plugin::unload(ID);
}

fn doc_path() -> std::path::PathBuf {
    // The same in the add-in process (another process id).
    std::env::temp_dir().join("wordcraft-ui-dialogs-test").join("Budget.docx")
}

/// `browse {id?}`: the root lists a folder and a file; the folder lists the file. `pick {id}`
/// opens the file. `signIn` answers with a form; `hello {fields}` types its name, or fails
/// without one.
fn serve() {
    let mut out = std::io::stdout();
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = msg.get("id").cloned() else { break };
        let p = &msg["params"];
        let args = &p["params"];
        let file = json!({"id": doc_path(), "label": "Budget.docx", "detail": "12 KB", "icon": "workbook"});
        let answer = match (msg["method"].as_str(), p["command"].as_str()) {
            (Some("commands/run"), Some("browse")) if args["id"] == "/Reports" => {
                json!({"result": {"dialog": {"title": "Reports", "kind": "list", "items": [file], "command": "pick", "okLabel": "Open",
                    "buttons": [{"label": "Up", "command": "browse"}]}}})
            }
            (Some("commands/run"), Some("browse")) => {
                json!({"result": {"dialog": {"title": "Open from the cloud", "kind": "list", "prompt": "Documents",
                "items": [{"id": "/Reports", "label": "Reports", "detail": "Folder", "icon": "folder"}, file],
                "command": "browse", "okLabel": "Go", "buttons": [{"label": "Up", "command": "browse"}]}, "message": "Connected"}})
            }
            (Some("commands/run"), Some("pick")) => {
                json!({"result": {"open": {"path": args["id"], "label": "Cloud · Budget.docx"}, "message": "Opened from the cloud"}})
            }
            (Some("commands/run"), Some("signIn")) => json!({"result": {"dialog": {"title": "Sign in", "kind": "form", "command": "hello",
                "fields": [{"id": "name", "label": "Name"}, {"id": "pw", "label": "Password", "kind": "secret"}, {"id": "n", "label": "Copies", "kind": "number", "value": 2}]}}}),
            // Protocol 2.2: a form with a multi-line code field; `run` types the code's lines
            // joined by " | ", literally.
            (Some("commands/run"), Some("code")) => json!({"result": {"dialog": {"title": "Run R", "kind": "form", "command": "run",
                "fields": [{"id": "code", "label": "R code", "value": "x <- 1", "multiline": true, "code": true, "rows": 6}]}}}),
            (Some("commands/run"), Some("run")) => {
                let code = args["fields"]["code"].as_str().unwrap_or("").replace('\n', " | ");
                json!({"result": {"commands": [{"command": "text.insert", "params": {"text": code, "literal": true}}]}})
            }
            (Some("commands/run"), Some("hello")) => match args["fields"]["name"].as_str().filter(|n| !n.is_empty()) {
                Some(name) => {
                    json!({"result": {"commands": [{"command": "text.insert", "params": {"text": format!("Hi {name} ({})", args["fields"]["n"]), "raw": true}}]}})
                }
                None => json!({"error": {"code": 1, "message": "Type a name."}}),
            },
            _ => json!({"result": {}}),
        };
        let mut reply = json!({"jsonrpc": "2.0", "id": id});
        if let (Some(r), Value::Object(a)) = (reply.as_object_mut(), answer) {
            r.extend(a);
        }
        if writeln!(out, "{reply}").and_then(|_| out.flush()).is_err() {
            break;
        }
    }
}

fn load() {
    let dir = std::env::temp_dir().join(format!("wordcraft-ui-dialogs-plugin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = json!({
        "id": ID, "name": "Cloud", "apps": ["wordcraft"],
        "run": {"command": std::env::current_exe().unwrap(), "args": ["--serve-plugin"]},
        "commands": [{"id": "browse", "label": "Browse"}, {"id": "pick", "label": "Pick"}, {"id": "signIn", "label": "Sign In"}, {"id": "hello", "label": "Hello"},
                     {"id": "code", "label": "Code"}, {"id": "run", "label": "Run"}],
    });
    std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
    wordcraft_plugin::load(&dir).unwrap();
}

fn harness(app: WordApp) -> Harness<'static, WordApp> {
    // The craft runtime installs before the first frame, and every pass gets the app's input, as the desktop driver
    // runs it: a bare context has no command registry, so a scoped command resolves to app scope and the canvas's
    // publish of its view commands asserts.
    Harness::builder().with_context_setup(test_support::install).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    )
}

/// The frames of a test: the runtime gets the app's input (`WordApp::frame_input`) before each pass, so a clicked
/// control's command runs.
trait AppSteps {
    fn app_steps(&mut self, n: usize);
}

impl AppSteps for Harness<'_, WordApp> {
    fn app_steps(&mut self, n: usize) {
        for _ in 0..n {
            let ctx = self.ctx.clone();
            test_support::input(&ctx, self.state_mut());
            self.step();
        }
    }
}

fn shown(h: &Harness<'_, WordApp>) -> Option<String> {
    match &h.state().dialog {
        Some(Dialog::Plugin(d)) => Some(d.dialog.title.clone()),
        _ => None,
    }
}

fn dialogs_chain_and_end_by_opening_a_file() {
    load();
    std::fs::create_dir_all(doc_path().parent().unwrap()).unwrap();
    Session::new(wordcraft_doc::Document::new()).run("file.saveAs", &json!({"path": doc_path()})).unwrap();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    // Nothing unsaved, so the open doesn't ask about it first.
    a.session.dirty = false;
    // Run by a script, the dialog comes back in the result and nothing shows.
    let r = a.execute("plugins.run", json!({"plugin": ID, "command": "browse"})).unwrap();
    assert_eq!(r["dialog"]["title"], "Open from the cloud");
    assert!(a.dialog.is_none());
    // Run from the interface (a ribbon button, a menu item), the app draws it.
    a.run("plugins.run", json!({"plugin": ID, "command": "browse"})).unwrap();
    let mut h = harness(a);
    h.app_steps(4);
    assert_eq!(shown(&h).as_deref(), Some("Open from the cloud"));
    // A script reading the UI's state sees which dialog this is, and the add-in's dialog in it.
    let state = serde_json::to_value(&h.state().dialog).unwrap();
    assert_eq!(state["dialog"], "plugin", "{state}");
    assert_eq!(state["spec"]["title"], "Open from the cloud", "{state}");
    assert!(h.query_by_label("Documents").is_some(), "the prompt");
    assert!(h.query_by_label("Up").is_some(), "the add-in's button");
    // A click picks the folder, OK runs `browse` with its id, and the answer is the next dialog.
    h.get_by_label("Reports, Folder").click();
    h.app_steps(3);
    h.get_by_label("Go").click();
    h.app_steps(4);
    assert_eq!(shown(&h).as_deref(), Some("Reports"), "dialogs chain");
    // Picking the file opens it as File › Open does, with where it came from.
    h.get_by_label("Budget.docx, 12 KB").click();
    h.app_steps(3);
    h.get_by_label("Open").click();
    h.app_steps(4);
    assert!(h.state().dialog.is_none(), "the last dialog closed: {:?} {:?}", h.state().dialog.as_ref().map(|d| d.name()), h.state().status_text());
    assert_eq!(h.state().session.path.as_deref(), Some(doc_path().as_path()));
    assert_eq!(h.state().session.location_label.as_deref(), Some("Cloud · Budget.docx"));
    // Cancel just closes.
    h.state_mut().run("plugins.run", json!({"plugin": ID, "command": "browse"})).unwrap();
    h.app_steps(3);
    h.get_by_label("Cancel").click();
    h.app_steps(3);
    assert!(h.state().dialog.is_none());
}

fn forms_send_their_fields_and_failures_keep_the_dialog() {
    load();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("plugins.run", json!({"plugin": ID, "command": "signIn"})).unwrap();
    let mut h = harness(a);
    h.app_steps(4);
    assert_eq!(shown(&h).as_deref(), Some("Sign in"));
    assert!(h.query_by_label("Password").is_some());
    // Without a name the add-in refuses: the dialog stays, saying why.
    assert!(wordcraft_ui_egui::plugin_dialog::press_ok(h.state_mut()));
    h.app_steps(3);
    assert_eq!(shown(&h).as_deref(), Some("Sign in"));
    assert!(h.query_all_by_label("Type a name.").next().is_some(), "the add-in's error, as given");
    // A number that isn't one doesn't go to the add-in.
    if let Some(Dialog::Plugin(d)) = &mut h.state_mut().dialog {
        assert!(d.set_field("n", "many"));
    }
    assert!(!wordcraft_ui_egui::plugin_dialog::press_ok(h.state_mut()));
    h.app_steps(3);
    assert!(h.query_by_label("Copies must be a number.").is_some());
    if let Some(Dialog::Plugin(d)) = &mut h.state_mut().dialog {
        assert!(d.set_field("n", "3") && d.set_field("name", "Ada"));
    }
    h.app_steps(2);
    h.get_by_label("OK").click();
    h.app_steps(4);
    assert!(h.state().dialog.is_none());
    assert_eq!(h.state().session.doc.plain_text(wordcraft_engine::doc::StoryRef::Body), "Hi Ada (3)");
}

/// Protocol 2.2: a multi-line code field is a multi-line editor. Enter adds a line instead of
/// pressing OK, and OK sends the lines as typed.
fn a_multiline_code_field_keeps_its_lines() {
    load();
    let mut a = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default());
    a.run("plugins.run", json!({"plugin": ID, "command": "code"})).unwrap();
    let mut h = harness(a);
    h.app_steps(4);
    assert_eq!(shown(&h).as_deref(), Some("Run R"));
    h.get_by_label("R code").click();
    h.app_steps(2);
    h.get_by_label("R code").type_text("\ny <- 2");
    h.app_steps(2);
    h.key_press(egui::Key::Enter);
    h.app_steps(2);
    assert_eq!(shown(&h).as_deref(), Some("Run R"), "Enter in the code is a new line, not OK");
    h.get_by_label("R code").type_text("x + y");
    h.app_steps(3);
    h.get_by_label("OK").click();
    h.app_steps(4);
    assert!(h.state().dialog.is_none(), "{:?}", h.state().status_text());
    assert_eq!(h.state().session.doc.plain_text(wordcraft_engine::doc::StoryRef::Body), "x <- 1 | y <- 2 | x + y");
}
