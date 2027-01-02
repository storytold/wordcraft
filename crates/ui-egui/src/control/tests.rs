//! Control-channel tests that stay with the app: the write authority, the close guard, `ui.clickText`,
//! `ui.closeWindow`, `ui.clipboard`, `ui.resize`, the warm-up gate and keyboard delivery.

use super::*;
use craft::automation::control::{ControlChannel, ControlRequest, Reply};

/// A context with the framework runtime installed, as the app's host installs it.
fn installed() -> egui::Context {
    crate::test_harness::context()
}

/// The app in a headless harness that runs `logic` and `ui` and installs the runtime.
fn harness(app: WordApp) -> egui_kittest::Harness<'static, WordApp> {
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        app,
    );
    frames(&mut h, 6);
    h
}

/// `n` frames, each given the input the app hands the runtime.
fn frames(h: &mut egui_kittest::Harness<'_, WordApp>, n: usize) {
    for _ in 0..n {
        let ctx = h.ctx.clone();
        craft::ui::shell::embed::before_input(&ctx, |out| h.state_mut().frame_input(out));
        h.step();
    }
}

/// One request through `handle`; input replies stand for "queued".
fn send(h: &mut egui_kittest::Harness<'_, WordApp>, method: &str, params: Value) -> Value {
    let ctx = h.ctx.clone();
    let (req, _rx) = ControlRequest::new(method, params);
    match control::handle(h.state_mut(), &ctx, &req) {
        Reply::Done(v) => v,
        Reply::AfterInput => json!({"ok": true, "result": {"queued": true}}),
        _ => json!({"ok": false, "error": "not a reply"}),
    }
}

/// One request against an app with no frames behind it.
fn call(a: &mut WordApp, ctx: &egui::Context, method: &str, params: Value) -> Value {
    let (req, _rx) = ControlRequest::new(method, params);
    match control::handle(a, ctx, &req) {
        Reply::Done(v) => v,
        _ => json!({"ok": false, "error": "not a reply"}),
    }
}

struct Cleanup(std::path::PathBuf);

impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A screenshot path must end in `.png` and is refused otherwise; a PNG is written, a symlinked
/// target is not followed, and a path outside the automation roots is refused.
#[test]
fn automation_files_are_png_only_inside_the_roots_and_never_follow_links() {
    let dir = std::env::temp_dir().join(format!("wc-auto-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    let png_bytes: &[u8] = b"\x89PNG\r\n\x1a\nbody";

    let txt = dir.join("shot.txt");
    assert!(control::write_automation_file(txt.to_str().unwrap(), png_bytes).is_err());
    assert!(!txt.exists());

    let png = dir.join("shot.png");
    control::write_automation_file(png.to_str().unwrap(), png_bytes).unwrap();
    assert!(std::fs::read(&png).unwrap().starts_with(b"\x89PNG"));

    #[cfg(unix)]
    {
        let victim = dir.join("victim.txt");
        std::fs::write(&victim, "keep").unwrap();
        let link = dir.join("link.png");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let _ = control::write_automation_file(link.to_str().unwrap(), png_bytes);
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    }

    let other = dir.join("other");
    std::fs::create_dir_all(&other).unwrap();
    let roots = wordcraft_engine::file_access::AutomationRoots::new(None, Some(&other)).unwrap();
    let outside = dir.join("outside.png");
    let r = wordcraft_engine::file_access::confine(roots.as_ref(), || control::write_automation_file(outside.to_str().unwrap(), png_bytes));
    assert!(r.is_err());
    assert!(!outside.exists());
}

/// The request for one way to close, with `force` as given (absent, or any JSON value).
fn closing(form: &str, force: Option<&Value>, target: u64, background: bool) -> (&'static str, Value) {
    let mut params = serde_json::Map::new();
    if let Some(f) = force {
        params.insert("force".into(), f.clone());
    }
    let doc = |mut v: serde_json::Map<String, Value>| {
        if background {
            v.insert("doc".into(), json!(target));
        }
        Value::Object(v)
    };
    match form {
        "engine.execute" => (
            "engine.execute",
            doc([("command".to_string(), json!("file.close")), ("params".to_string(), Value::Object(params))].into_iter().collect()),
        ),
        "command" => ("command", doc([("id".to_string(), json!("file.close")), ("params".to_string(), Value::Object(params))].into_iter().collect())),
        "engine.execute:closeDocument" => {
            params.insert("id".into(), json!(target));
            (
                "engine.execute",
                doc([("command".to_string(), json!("file.closeDocument")), ("params".to_string(), Value::Object(params))].into_iter().collect()),
            )
        }
        "file.closeDocument" => {
            params.insert("id".into(), json!(target));
            ("file.closeDocument", Value::Object(params))
        }
        "app.quit" => ("app.quit", Value::Object(params)),
        "ui.quit" => ("ui.quit", Value::Object(params)),
        "engine.execute:ui.quit" => ("engine.execute", json!({"command": "ui.quit", "params": Value::Object(params)})),
        _ => ("file.close", Value::Object(params)),
    }
}

/// Every way to close or quit over the control channel keeps unsaved work unless `force` is the
/// boolean true, for the active document and for one in the background (#1268, #3274, #8793).
#[test]
fn programmatic_close_guard_covers_every_form() {
    let ctx = crate::test_harness::context();
    let forces: [(Option<Value>, bool); 4] = [(None, false), (Some(json!("yes")), false), (Some(json!(1)), false), (Some(json!(true)), true)];
    let forms = [
        "engine.execute",
        "command",
        "file.close",
        "engine.execute:closeDocument",
        "file.closeDocument",
        "app.quit",
        "ui.quit",
        "engine.execute:ui.quit",
    ];
    for form in forms {
        for background in [false, true] {
            // A direct `file.close` method has no `doc`.
            if background && form == "file.close" {
                continue;
            }
            for (force, accepted) in &forces {
                let mut a = typed();
                let first = a.session.document_id();
                if background {
                    a.run("file.new", json!({})).unwrap();
                }
                let (method, params) = closing(form, force.as_ref(), first, background);
                let r = call(&mut a, &ctx, method, params.clone());
                let what = format!("{form} background={background} {params}: {r}");
                assert_eq!(r["ok"], json!(*accepted), "{what}");
                if *accepted {
                    if matches!(form, "app.quit" | "ui.quit" | "engine.execute:ui.quit") {
                        assert!(a.quit_requested, "{what}");
                    } else {
                        assert!(!a.session.is_open(first), "{what}");
                    }
                } else {
                    assert!(!a.quit_requested && a.session.is_open(first), "{what}");
                    assert!(prompt(&a).is_none() && a.closing.is_none(), "{what}");
                }
            }
        }
    }
}

/// #1315: a save the browser's picker hasn't finished marks the document saved, yet closing or
/// quitting over the control channel still keeps it.
#[test]
fn programmatic_close_keeps_a_save_the_picker_hasnt_finished() {
    let ctx = crate::test_harness::context();
    for (method, params) in [
        ("engine.execute", json!({"command": "file.close"})),
        ("file.close", json!({})),
        ("app.quit", json!({})),
        ("ui.quit", json!({})),
        ("engine.execute", json!({"command": "ui.quit"})),
    ] {
        let (mut a, saves) = web_picker_app();
        a.run("file.close", json!({})).unwrap();
        let r = a.run("ui.saveChanges", json!({"answer": "save"})).unwrap();
        assert_eq!(r["pending"], "save", "{r}");
        assert_eq!(saves.pending(), 1);
        let id = a.session.document_id();
        let r = call(&mut a, &ctx, method, params.clone());
        assert_eq!(r["ok"], false, "{method} {params}: {r}");
        assert!(a.session.is_open(id) && !a.quit_requested, "{method}: the document stays");
    }
}

/// `ui.resize` refuses sizes that aren't positive numbers, clamps a huge one to what the surface
/// can be, and asks the window for the size it replies with.
#[test]
fn control_resize_rejects_bad_sizes_and_clamps_huge_ones() {
    let ctx = installed();
    let mut a = app();
    for bad in [json!({}), json!({"width": 0, "height": 100}), json!({"width": -5, "height": 100}), json!({"width": "wide", "height": 100})] {
        let r = call(&mut a, &ctx, "ui.resize", bad.clone());
        assert_eq!(r["ok"], false, "{bad}: {r}");
    }
    let r = call(&mut a, &ctx, "ui.resize", json!({"width": 1.0e9, "height": 1.0e9}));
    assert_eq!(r["ok"], true, "{r}");
    let max_side = f64::from(ctx.input(|i| i.max_texture_side) as f32 / ctx.pixels_per_point());
    assert!(r["result"]["width"].as_f64().unwrap() <= max_side, "{r}");
    assert!(r["result"]["height"].as_f64().unwrap() <= max_side, "{r}");

    let out = ctx.run_ui(egui::RawInput::default(), |_| {});
    let asked =
        out.viewport_output.get(&egui::ViewportId::ROOT).is_some_and(|v| v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::InnerSize(_))));
    out.drop_without_applying_deltas();
    assert!(asked, "the window was asked for the size");
}

/// `ui.clickText` clicks the screen point a page point is shown at, and refuses a page that isn't
/// on screen.
#[test]
fn ui_clicktext_clicks_the_page_point_it_names() {
    let mut a = app();
    a.run("document.setText", json!({"text": "Seed"})).unwrap();
    let mut h = harness(a);
    h.state_mut().run("caret.docEnd", json!({})).unwrap();
    frames(&mut h, 2);
    let before = h.state().session.sel.focus.clone();
    let r = send(&mut h, "ui.clickText", json!({"page": 0, "x": 72.5, "y": 80.0}));
    assert_eq!(r["ok"], true, "{r}");
    let screen = r["result"]["screen"].as_array().unwrap();
    let page = h.state().canvas.page_rects().next().unwrap().1;
    assert!(page.contains(egui::pos2(screen[0].as_f64().unwrap() as f32, screen[1].as_f64().unwrap() as f32)), "{r}");
    frames(&mut h, 8);
    assert_ne!(h.state().session.sel.focus, before, "the caret moved to the clicked word");

    let r = send(&mut h, "ui.clickText", json!({"page": 99, "x": 1.0, "y": 1.0}));
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("page not on screen"), "{r}");
}

/// `ui.closeWindow` is the OS close button: unsaved work holds the close behind the Save prompt;
/// with none the close goes ahead.
#[test]
fn ui_closewindow_asks_the_close_guard_like_the_os_button() {
    let mut h = harness(typed());
    let r = send(&mut h, "ui.closeWindow", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    // The window host turns the request into a viewport Close command; a kittest harness has no OS window to
    // answer it, so the answer is delivered as eframe delivers it: the root viewport reports a close request.
    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
    frames(&mut h, 6);
    assert_eq!(prompt(h.state()), Some("saveChanges"), "the guard holds the close");
    assert!(h.state().has_document() && !h.state().quit_requested);

    let mut h = harness(app());
    let r = send(&mut h, "ui.closeWindow", json!({}));
    assert_eq!(r["ok"], true, "{r}");
    frames(&mut h, 6);
    assert_eq!(prompt(h.state()), None);
    assert!(h.state_mut().close_requested(), "nothing to ask: the close is raised");
}

/// `ui.clipboard` writes the flavours it is given; the others stay absent.
#[test]
fn ui_clipboard_sets_each_flavour_it_is_given() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::ClipboardHandle;
    let ctx = crate::test_harness::context_with(|| crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default())));
    let mut a = app();
    let r = call(&mut a, &ctx, "ui.clipboard", json!({"text": "plain", "html": "<b>rich</b>"}));
    assert_eq!(r["ok"], true, "{r}");
    let clip = ClipboardHandle::of(&ctx);
    assert_eq!(clip.read_text().unwrap().as_deref(), Some("plain"));
    assert!(clip.has(&["text/html"]));
    assert!(!clip.has(&["text/rtf"]), "a flavour not given is absent");
    let r = call(&mut a, &ctx, "ui.clipboard", json!({}));
    assert_eq!(r["ok"], false, "{r}");
}

/// `ui.clipboard` refuses a picture over the app's budgets, whatever its file size, and leaves the clipboard as it was (#11238).
#[test]
fn ui_clipboard_refuses_a_picture_too_large_to_decode() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::ClipboardHandle;
    let ctx = crate::test_harness::context_with(|| crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default())));
    let mut a = app();
    let png = |width: u32, height: u32| {
        let img = image::RgbaImage::from_pixel(1, 1, image::Rgba([200, 30, 30, 255]));
        let mut bytes = wordcraft_geom::picture::encode_png(&img.into()).unwrap();
        // The size IHDR declares, and its checksum over the new values.
        bytes[16..20].copy_from_slice(&width.to_be_bytes());
        bytes[20..24].copy_from_slice(&height.to_be_bytes());
        let crc =
            bytes[12..29].iter().fold(u32::MAX, |crc, b| (0..8).fold(crc ^ u32::from(*b), |c, _| (c >> 1) ^ (0xEDB8_8320 & (c & 1).wrapping_neg())));
        bytes[29..33].copy_from_slice(&(!crc).to_be_bytes());
        wordcraft_engine::cmd::insert::base64_encode(&bytes)
    };
    let r = call(&mut a, &ctx, "ui.clipboard", json!({"text": "before", "png": png(1, 1)}));
    assert_eq!(r["result"]["offered"], json!(["text", "png"]), "{r}");
    // The first is over the app's budget and not over the PNG reader's own; the second would take 14 GB.
    let over = "A".repeat(wordcraft_engine::cmd::paste::MAX_PICTURE_BYTES + 1);
    for picture in [png(8_200, 8_200), png(60_000, 60_000), over] {
        let r = call(&mut a, &ctx, "ui.clipboard", json!({"text": "after", "png": picture}));
        assert_eq!(r["ok"], false);
        assert!(r.to_string().contains("too large"), "{r}");
    }
    assert_eq!(ClipboardHandle::of(&ctx).read_text().unwrap().as_deref(), Some("before"), "a refused request writes nothing");
}

/// A queued request stays in the channel until the font warm-up frames have passed, rather than
/// running against a layout with no usable font atlas.
#[test]
fn synthetic_input_waits_for_font_warm_up() {
    let ctx = installed();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut a = app().with_control(ControlChannel::new(rx));
    a.fonts_frames = 0;
    let (req, reply) = ControlRequest::new("ui.inspect", json!({}));
    tx.send(req).unwrap();
    a.control_logic(&ctx);
    assert!(reply.try_recv().is_err(), "the request waits for the warm-up");
    a.fonts_frames = 2;
    a.control_logic(&ctx);
    assert!(reply.try_recv().is_ok(), "answered once the fonts are warm");
}

/// #2420: control text reaches the document once, as one undo step, and foregrounding never replays it.
#[test]
fn control_keyboard_reaches_the_background_document_once() {
    let mut a = app();
    a.run("document.setText", json!({"text": "Seed"})).unwrap();
    let mut h = harness(a);
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    frames(&mut h, 4);
    h.state_mut().run("select.all", json!({})).unwrap();
    send(&mut h, "ui.type", json!({"text": "Written"}));
    frames(&mut h, 8);
    assert_eq!(body_text(h.state()), "Written");
    let rev = h.state().session.rev();
    frames(&mut h, 6);
    assert_eq!(h.state().session.rev(), rev, "no input is replayed");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(body_text(h.state()), "Seed", "one Undo reverses the one text input");
}

/// Control text and keys target the focused widget of a dialog, not the document. The Find dialog is modeless, so the
/// first Escape reverts the field's typing and the second closes the dialog.
#[test]
fn control_keyboard_keeps_the_background_widget_target() {
    let mut a = app();
    a.run("document.setText", json!({"text": "Seed"})).unwrap();
    let mut h = harness(a);
    h.state_mut().run("edit.advancedFind", json!({})).unwrap();
    frames(&mut h, 4);
    let open = |h: &mut egui_kittest::Harness<'_, WordApp>| {
        let r = send(h, "ui.inspect", json!({}));
        r["result"]["dialogs"].as_array().map_or(0, Vec::len)
    };
    assert!(open(&mut h) > 0, "the Find dialog is open");
    send(&mut h, "ui.type", json!({"text": "Needle"}));
    frames(&mut h, 6);
    assert_eq!(body_text(h.state()), "Seed", "the Find field, not the document, owns the input");
    send(&mut h, "ui.key", json!({"key": "Escape"}));
    frames(&mut h, 6);
    assert!(open(&mut h) > 0, "the first Escape reverts the field and leaves the dialog open");
    send(&mut h, "ui.key", json!({"key": "Escape"}));
    frames(&mut h, 6);
    assert_eq!(open(&mut h), 0, "the second Escape closes the dialog");
    assert_eq!(body_text(h.state()), "Seed");
}

/// Control input respects read-only protection like real keys.
#[test]
fn control_keyboard_preserves_native_focus_and_document_protection() {
    let mut a = app();
    a.run("document.setText", json!({"text": "Seed"})).unwrap();
    let mut h = harness(a);
    h.state_mut().run("select.all", json!({})).unwrap();
    h.state_mut().run("review.restrict", json!({"mode": "readOnly"})).unwrap();
    let doc = h.state().session.doc.clone();
    frames(&mut h, 2);
    send(&mut h, "ui.type", json!({"text": "Refused"}));
    frames(&mut h, 8);
    assert_eq!(h.state().session.doc, doc, "control input respects the same protection as real keys");
}

/// A script's `engine.execute` of a command that only asks for its dialog opens it, as production did (`format.fontDialog`
/// opened the Font dialog); a command that changes the document and lacked its input (Insert Icon without an `id`) opens
/// nothing and gives the script its data.
#[test]
fn a_script_opens_the_dialog_a_launcher_command_asks_for() {
    let ctx = installed();
    let fresh = || WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), crate::Services::default());
    let mut a = fresh();
    let r = call(&mut a, &ctx, "engine.execute", json!({"command": "format.fontDialog"}));
    assert_eq!(r["ok"], json!(true), "{r}");
    let keys: Vec<String> = a.dialog_host.open_dialogs().into_iter().filter_map(|d| d.key).collect();
    assert!(keys.iter().any(|k| k == "font"), "the Font dialog is open: {keys:?}");
    let mut b = fresh();
    let r = call(&mut b, &ctx, "engine.execute", json!({"command": "insert.icon"}));
    assert!(r["result"]["icons"].is_array(), "{r}");
    assert!(b.dialog_host.open_dialogs().is_empty(), "a script's Insert Icon without an id opens no picker");
}

/// Every method the Methods table of `docs/control-protocol.md` lists is one the control channel answers: none falls
/// through to the commands as an unknown id. When input methods moved to the framework's names in #7101, the old table
/// kept names that no longer existed; `ui.drag` is now a real one-request `{from, to}` method the channel answers.
#[test]
fn every_method_the_protocol_doc_lists_is_answered() {
    let doc = include_str!("../../../../docs/control-protocol.md");
    // `lines`, so a checkout with CRLF line endings (Windows) reads the table too.
    let methods: Vec<&str> = doc
        .lines()
        .skip_while(|line| *line != "## Methods")
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .filter_map(|row| row.strip_prefix("| `")?.split(" |").next())
        .flat_map(|cell| cell.split(" / "))
        .map(|name| name.trim_matches('`'))
        .collect();
    assert!(methods.contains(&"engine.execute"), "the Methods table: {methods:?}");
    assert!(methods.contains(&"ui.drag"), "the Methods table: {methods:?}");
    let ctx = installed();
    for method in methods {
        let r = call(&mut app(), &ctx, method, json!({}));
        let unknown = wordcraft_engine::CmdError::Unknown(method.to_string()).to_string();
        assert_ne!(r["error"].as_str(), Some(unknown.as_str()), "the doc lists `{method}`, which the control channel doesn't answer");
    }
    let (req, _rx) = ControlRequest::new("ui.drag", json!({"from": {"x": 10.0, "y": 10.0}, "to": {"x": 20.0, "y": 20.0}}));
    assert!(matches!(control::handle(&mut app(), &ctx, &req), Reply::AfterInput));
}

/// #8421: `ui.inspect` lists recent documents as full paths that `file.open` can open, not the
/// `~/...` form the preferences file keeps.
#[test]
fn inspect_lists_recent_documents_as_full_paths() {
    let full = crate::prefs::expand_recent_path("~/Documents/report.docx");
    assert!(!full.starts_with('~'), "the test needs a home folder");
    assert_eq!(crate::prefs::contract_recent_path(&full), "~/Documents/report.docx", "the stored form is contracted");
    let mut a = app();
    a.ui.recent = vec![full.clone()];
    let (req, _rx) = ControlRequest::new("ui.inspect", json!({}));
    let Reply::Done(r) = control::handle(&mut a, &installed(), &req) else { panic!("ui.inspect answers at once") };
    assert_eq!(r["result"]["ui"]["recent"], json!([full]), "{r}");
}

/// Quit with a table title still typed in the focused Alt Text field: the root window's close (the built-in Quit)
/// commits the draft and asks Save Changes; `ui.quit` (the app menu's Quit, ⌘Q, the Dock) must do the same (#8790),
/// and asks only once: Don't Save quits.
#[test]
fn quit_commits_the_focused_fields_draft_before_asking() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;
    fn caption(a: &WordApp) -> Option<String> {
        let focus = &a.session.sel.focus;
        let (path, _, _) = focus.path.cell()?;
        a.session.doc.table(focus.story, &path)?.props.caption.clone()
    }
    fn typed_title() -> egui_kittest::Harness<'static, WordApp> {
        let mut a = app();
        a.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
        a.session.dirty = false;
        a.session.view.alt_text_pane = true;
        let mut h = harness(a);
        h.get_by_role_and_label(Role::TextInput, "Title:").click();
        frames(&mut h, 2);
        h.get_by_role_and_label(Role::TextInput, "Title:").type_text("Prices");
        frames(&mut h, 2);
        assert!(!h.state().session.dirty && caption(h.state()).is_none(), "the title is still a draft in the focused field");
        h
    }
    fn host_close(h: &mut egui_kittest::Harness<'static, WordApp>) {
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        frames(h, 6);
    }

    // The root window's close, as the built-in Quit sent it.
    let mut h = typed_title();
    host_close(&mut h);
    let a = h.state();
    assert_eq!(prompt(a), Some("saveChanges"), "root close asks about the committed title");

    // The app menu's Quit (⌘Q), then the close the host sends once `quit_requested` is set.
    let mut h = typed_title();
    h.state_mut().run("ui.quit", json!({})).unwrap();
    frames(&mut h, 2);
    host_close(&mut h);
    let a = h.state();
    assert!(
        prompt(a) == Some("saveChanges") && !a.quit_requested,
        "ui.quit lost the typed title: caption={:?} dirty={} quit_requested={}",
        caption(a),
        a.session.dirty,
        a.quit_requested
    );
    assert_eq!(caption(a).as_deref(), Some("Prices"), "the prompt is about the committed title");

    // Don't Save answers the quit: it is not asked again, though the last document stays open and modified.
    h.state_mut().run("ui.saveChanges", json!({"answer": "dontSave"})).unwrap();
    assert!(h.state().quit_requested, "Don't Save quits");
    host_close(&mut h);
    assert!(h.state().quit_requested && prompt(h.state()).is_none(), "the answered quit is not asked about again");
}

/// #10737: synthetic control-channel Copy and Cut (`ui.key`, `ui.click`, `engine.execute`) keep
/// WordCraft's own clipboard updated without overwriting the user's system clipboard; real user
/// Copy afterwards still publishes to the system clipboard.
#[test]
fn synthetic_copy_and_cut_keep_system_clipboard_intact() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut a = app();
    a.run("document.setText", json!({"text": "Document secret"})).unwrap();
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        a,
    );
    frames(&mut h, 6);

    let seed_system = "keep-user-clipboard";
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text(seed_system.into())]).unwrap();
    let system_text = |ctx: &egui::Context| ClipboardHandle::of(ctx).read_text().unwrap();

    // 1. Synthetic `ui.key` Cmd+C updates the engine clipboard without touching the system clipboard.
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 2);
    send(&mut h, "ui.key", json!({"key": "C", "command": true}));
    frames(&mut h, 8);
    assert_eq!(h.state().session.clipboard_text, "Document secret");
    assert_eq!(system_text(&h.ctx).as_deref(), Some(seed_system), "synthetic Cmd+C must not replace the system clipboard");
    assert!(!h.state().clipboard_published);

    // 2. Synthetic `ui.click` on the ribbon's Copy button (deferred through `frame_input` / `run_fired`).
    h.state_mut().run("document.setText", json!({"text": "Ribbon secret"})).unwrap();
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 4);
    let copy_center = h.get_by_role_and_label(Role::Button, "Copy").rect().center();
    send(&mut h, "ui.click", json!({"x": copy_center.x, "y": copy_center.y}));
    frames(&mut h, 10);
    assert_eq!(h.state().session.clipboard_text, "Ribbon secret");
    assert_eq!(system_text(&h.ctx).as_deref(), Some(seed_system), "synthetic ribbon Copy must not replace the system clipboard");
    assert!(!h.state().clipboard_published);

    // 3. Synthetic `ui.key` Cmd+X cuts into the engine clipboard without touching the system clipboard.
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 2);
    send(&mut h, "ui.key", json!({"key": "X", "command": true}));
    frames(&mut h, 8);
    assert!(body_text(h.state()).is_empty(), "synthetic Cmd+X cut the selected text");
    assert_eq!(h.state().session.clipboard_text, "Ribbon secret");
    assert_eq!(system_text(&h.ctx).as_deref(), Some(seed_system), "synthetic Cmd+X must not replace the system clipboard");
    assert!(!h.state().clipboard_published);

    // 4. Direct control-channel `engine.execute` edit.copy stays off the system clipboard too.
    h.state_mut().run("document.setText", json!({"text": "Direct secret"})).unwrap();
    h.state_mut().run("select.all", json!({})).unwrap();
    let r = send(&mut h, "engine.execute", json!({"command": "edit.copy"}));
    assert_eq!(r["ok"], json!(true), "{r}");
    assert_eq!(h.state().session.clipboard_text, "Direct secret");
    assert_eq!(system_text(&h.ctx).as_deref(), Some(seed_system), "control-channel edit.copy must not replace the system clipboard");

    // 5. After synthetic input finishes, real user Copy (both Event::Copy and ribbon click) still publishes.
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 2);
    h.event(egui::Event::Copy);
    frames(&mut h, 4);
    assert_eq!(system_text(&h.ctx).as_deref(), Some("Direct secret"), "real user Event::Copy must still publish to the system clipboard");
    assert!(h.state().clipboard_published);

    h.state_mut().run("document.setText", json!({"text": "User ribbon copy"})).unwrap();
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 4);
    h.get_by_role_and_label(Role::Button, "Copy").click();
    frames(&mut h, 4);
    assert_eq!(system_text(&h.ctx).as_deref(), Some("User ribbon copy"), "real user ribbon Copy must still publish to the system clipboard");
    assert!(h.state().clipboard_published);
}

/// #10737: the frame after a synthetic step fences only what that step left behind. A real Cut the
/// user makes in that frame still reaches the system clipboard.
#[test]
fn user_cut_in_the_frame_after_a_synthetic_step_reaches_the_system_clipboard() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    use craft::ui::runtime::windows::WindowHost;

    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut a = app();
    a.run("document.setText", json!({"text": "User cut"})).unwrap();
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        a,
    );
    frames(&mut h, 6);
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text("before".into())]).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 2);

    send(&mut h, "ui.move", json!({"x": 700.0, "y": 450.0}));
    for _ in 0..20 {
        frames(&mut h, 1);
        if h.state().pass_synthetic && WindowHost::of(&ctx).injected_idle() {
            break;
        }
    }
    assert!(h.state().pass_synthetic, "the synthetic move ran in the last frame");

    h.event(egui::Event::Cut);
    frames(&mut h, 1);
    assert!(h.state().deferred_synthetic, "the Cut came in the frame after the synthetic step");
    assert!(body_text(h.state()).is_empty(), "the user's Cut removed the selection");
    let system = ClipboardHandle::of(&h.ctx).read_text().unwrap();
    assert_eq!(system.as_deref(), Some("User cut"), "the user's Cut reaches the system clipboard");
}

/// #10737: a Copy a synthetic ribbon click queued for the next pass stays off the system clipboard even when the user
/// presses a key in that pass.
#[test]
fn synthetic_ribbon_copy_stays_fenced_when_the_user_types_in_the_frame_after() {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    use craft::ui::runtime::windows::WindowHost;
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut a = app();
    a.run("document.setText", json!({"text": "Agent copy"})).unwrap();
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        a,
    );
    frames(&mut h, 6);
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text("before".into())]).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 4);

    let copy_center = h.get_by_role_and_label(Role::Button, "Copy").rect().center();
    send(&mut h, "ui.click", json!({"x": copy_center.x, "y": copy_center.y}));
    for _ in 0..20 {
        frames(&mut h, 1);
        if h.state().pass_synthetic && WindowHost::of(&ctx).injected_idle() {
            break;
        }
    }
    assert!(h.state().pass_synthetic, "the synthetic click ran in the last frame");

    // A key with no command: it changes nothing in the document but is the user's own input.
    h.key_press(egui::Key::F20);
    frames(&mut h, 1);
    assert!(h.state().deferred_synthetic, "the key came in the frame after the synthetic step");
    frames(&mut h, 2);
    assert_eq!(h.state().session.clipboard_text, "Agent copy", "the synthetic Copy reached WordCraft's clipboard");
    let system = ClipboardHandle::of(&h.ctx).read_text().unwrap();
    assert_eq!(system.as_deref(), Some("before"), "the synthetic Copy stays off the system clipboard");
}

/// Builds an app harness on an in-memory system clipboard holding "before", runs `setup`, and takes a synthetic
/// `ui.move`: the next frame is the one after a synthetic step (#10737).
fn after_synthetic_move(setup: impl FnOnce(&mut WordApp)) -> egui_kittest::Harness<'static, WordApp> {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    use craft::ui::runtime::windows::WindowHost;

    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut a = app();
    setup(&mut a);
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        a,
    );
    frames(&mut h, 6);
    let _ = ClipboardHandle::of(&h.ctx).offer(&[ClipItem::Text("before".into())]).unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    h.state_mut().run("select.all", json!({})).unwrap();
    frames(&mut h, 2);
    send(&mut h, "ui.move", json!({"x": 700.0, "y": 450.0}));
    for _ in 0..20 {
        frames(&mut h, 1);
        if h.state().pass_synthetic && WindowHost::of(&ctx).injected_idle() {
            break;
        }
    }
    assert!(h.state().pass_synthetic, "the synthetic move ran in the last frame");
    h
}

fn system_text(h: &egui_kittest::Harness<'_, WordApp>) -> Option<String> {
    craft::ui::runtime::commands::ClipboardHandle::of(&h.ctx).read_text().unwrap()
}

/// #10737: the user's click on Copy in Check for Errors in the frame after a synthetic step reaches the system
/// clipboard: the report's Copy is an action of that frame's own click, not one the step queued.
#[test]
fn user_report_copy_in_the_frame_after_a_synthetic_step_reaches_the_system_clipboard() {
    use egui::accesskit::Role;
    use egui_kittest::kittest::Queryable;

    let mut h = after_synthetic_move(|a| {
        a.run("mailings.recipients", json!({"csv": "First Name,City\nAda,London"})).unwrap();
        a.run("mailings.checkErrors", json!({})).unwrap();
    });
    let buttons = h.get_all_by_role_and_label(Role::Button, "Copy").collect::<Vec<_>>();
    let dialog = h.get_by_role_and_label(Role::Dialog, "Check for Errors").rect();
    let copy = buttons.into_iter().find(|b| dialog.contains_rect(b.rect())).expect("the report's Copy button");
    copy.click();
    frames(&mut h, 1);
    assert!(h.state().deferred_synthetic && !h.state().pass_synthetic, "the click came in the frame after the synthetic step");
    let copied: Vec<&String> = h
        .output()
        .platform_output
        .commands
        .iter()
        .filter_map(|c| match c {
            egui::OutputCommand::CopyText(t) => Some(t),
            _ => None,
        })
        .collect();
    assert!(copied.iter().any(|t| t.contains("Recipients: 1")), "the user's report Copy reaches the system clipboard: {copied:?}");
}

/// #10737: the user's Shift+Delete in the frame after a synthetic step cuts to the system clipboard; a synthetic
/// Shift+Delete in that frame stays off it.
#[test]
fn user_shift_delete_in_the_frame_after_a_synthetic_step_reaches_the_system_clipboard() {
    let mut h = after_synthetic_move(|a| a.run("document.setText", json!({"text": "User cut"})).map(drop).unwrap());
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Delete);
    frames(&mut h, 1);
    assert!(h.state().deferred_synthetic && !h.state().pass_synthetic, "the Shift+Delete came in the frame after the synthetic step");
    assert!(body_text(h.state()).is_empty(), "the user's Shift+Delete cut the selection");
    assert_eq!(system_text(&h).as_deref(), Some("User cut"), "the user's Shift+Delete reaches the system clipboard");

    let mut h = after_synthetic_move(|a| a.run("document.setText", json!({"text": "Agent cut"})).map(drop).unwrap());
    send(&mut h, "ui.key", json!({"key": "Delete", "shift": true}));
    frames(&mut h, 1);
    assert!(h.state().deferred_synthetic && h.state().pass_synthetic, "the synthetic Shift+Delete came in the frame after the synthetic step");
    frames(&mut h, 2);
    assert!(body_text(h.state()).is_empty(), "the synthetic Shift+Delete cut the selection");
    assert_eq!(h.state().session.clipboard_text, "Agent cut", "the synthetic cut reached WordCraft's clipboard");
    assert_eq!(system_text(&h).as_deref(), Some("before"), "the synthetic Shift+Delete stays off the system clipboard");
}
