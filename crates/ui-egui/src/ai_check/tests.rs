use egui_kittest::kittest::Queryable as _;
use wordcraft_doc::Document;
use wordcraft_engine::Session;

use super::*;
use crate::Services;

/// Answers every request with the same words, or fails.
struct Canned(Result<Option<String>, String>);

impl Model for Canned {
    fn ask(&mut self, _prompt: &str, _halt: &Arc<Halt>) -> Result<Option<String>, String> {
        self.0.clone()
    }
}

const WINDOW: &str = "The clerk went to the window and opened. Rain came in.";

fn app(text: &str) -> WordApp {
    WordApp::new(Session::new(Document::from_text(text)), Services::default())
}

fn canned(quote: &str, fix: &str) -> Box<dyn Model> {
    let answer = json!({"fixes": [{"p": 0, "quote": quote, "fix": fix, "kind": "Missing word", "why": "opened what?"}]});
    Box::new(Canned(Ok(Some(answer.to_string()))))
}

/// Rambles the first time it is asked, then answers.
struct Rambling(Option<String>);

impl Model for Rambling {
    fn ask(&mut self, _prompt: &str, _halt: &Arc<Halt>) -> Result<Option<String>, String> {
        Ok(self.0.take().or_else(|| Some(json!({"fixes": []}).to_string())))
    }
}

/// Runs passes until the check ends.
fn settle(app: &mut WordApp) {
    for _ in 0..500 {
        tick(app);
        if app.ai_check.check.is_none() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("the check didn't end");
}

fn checked(text: &str, quote: &str, fix: &str) -> WordApp {
    let mut app = app(text);
    start(&mut app, Scope::Document, canned(quote, fix)).unwrap();
    settle(&mut app);
    app
}

fn shown(app: &WordApp) -> String {
    text::paragraphs(&app.session.doc).into_iter().map(|p| p.text).collect::<Vec<_>>().join("\n")
}

/// A fix goes in as a tracked change, with the person's words when they changed them, and tracking stays as it was.
#[test]
fn an_edited_suggestion_goes_in_as_a_tracked_change() {
    let mut app = checked(WINDOW, "and opened.", "and opened the window.");
    assert_eq!(shown(&app), WINDOW, "nothing changes before Accept");
    let id = app.ai_check.cards[0].id;
    command(&mut app, &json!({"accept": id, "text": "and opened\nit."})).unwrap();
    assert_eq!(shown(&app), WINDOW.replace("and opened.", "and opened it."));
    assert!(!app.session.doc.revisions.is_empty() && !app.session.doc.settings.track_changes);
    assert!(app.ai_check.cards.is_empty());
}

/// A suggestion whose words are gone, or whose document isn't shown, changes nothing and stays.
#[test]
fn a_suggestion_for_changed_text_does_nothing() {
    let mut app = checked(WINDOW, "and opened.", "and opened it.");
    let id = app.ai_check.cards[0].id;
    app.run("document.setText", json!({"text": "Something else entirely."})).unwrap();
    assert!(command(&mut app, &json!({"accept": id})).is_err());
    assert_eq!((shown(&app).as_str(), app.ai_check.cards.len()), ("Something else entirely.", 1));

    let mut app = checked(WINDOW, "and opened.", "and opened it.");
    let id = app.ai_check.cards[0].id;
    app.run("file.new", json!({})).unwrap();
    app.run("text.insert", json!({"text": WINDOW})).unwrap();
    let before = shown(&app);
    let told = command(&mut app, &json!({}));
    if app.ai_check.document != app.session.document_id() {
        assert_eq!(told.unwrap()["fixes"], json!([]), "another document's words aren't told");
    }
    let _ = command(&mut app, &json!({"accept": id}));
    assert_eq!(shown(&app), before);
}

/// Accept replaces the words whatever the typing options, and one Undo takes it all back.
#[test]
fn an_accepted_fix_replaces_its_words_and_is_one_undo_step() {
    let mut app = checked(WINDOW, "and opened.", "and opened it.");
    app.session.prefs.typing_replaces_selection = false;
    let id = app.ai_check.cards[0].id;
    command(&mut app, &json!({"accept": id})).unwrap();
    assert_eq!(shown(&app), WINDOW.replace("and opened.", "and opened it."));
    assert!(!app.session.prefs.typing_replaces_selection, "the option is as it was");
    // Nor does what is typed next join it.
    app.run("text.insert", json!({"text": "x"})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(shown(&app), WINDOW.replace("and opened.", "and opened it."));
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(shown(&app), WINDOW);
    assert!(app.session.doc.revisions.is_empty() && !app.session.doc.settings.track_changes);
}

/// A suggestion never moves to another paragraph with the same words, and follows its own when others come and go.
#[test]
fn a_suggestion_stays_with_its_own_paragraph() {
    let twice = format!("{WINDOW}\n{WINDOW}");
    let replace = |app: &mut WordApp, from: Pos, to: Pos, text: &str| {
        app.run("select.range", json!({"anchor": from, "focus": to})).unwrap();
        app.run("text.insert", json!({"text": text, "raw": true})).unwrap();
    };
    // Its own paragraph no longer has the words; the other one does.
    let mut app = checked(&twice, "and opened.", "and opened it.");
    let id = app.ai_check.cards[0].id;
    let at = WINDOW.find("and opened.").unwrap();
    replace(&mut app, Pos::body(0, at), Pos::body(0, at + 11), "and left.");
    let before = shown(&app);
    assert!(command(&mut app, &json!({"accept": id})).is_err());
    assert_eq!(shown(&app), before);
    // Its own paragraph is deleted and another copy added: there are two again, neither of them its own.
    let mut app = checked(&twice, "and opened.", "and opened it.");
    let id = app.ai_check.cards[0].id;
    app.run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 0)})).unwrap();
    app.run("text.delete", json!({})).unwrap();
    app.run("select.range", json!({"anchor": Pos::body(0, WINDOW.len()), "focus": Pos::body(0, WINDOW.len())})).unwrap();
    app.run("text.insert", json!({"text": format!("\n{WINDOW}"), "paragraphs": true})).unwrap();
    assert_eq!(shown(&app), twice);
    assert!(command(&mut app, &json!({"accept": id, "text": "and left."})).is_err());
    assert_eq!(shown(&app), twice);
    assert_eq!(app.ai_check.cards[0].fix.fix, "and opened it.", "a failed Accept leaves the suggestion as it was");
    // A paragraph more above both: it is still the first of the two.
    let mut app = checked(&twice, "and opened.", "and opened it.");
    let id = app.ai_check.cards[0].id;
    app.run("select.range", json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 0)})).unwrap();
    app.run("text.insert", json!({"text": "New.\n", "paragraphs": true})).unwrap();
    command(&mut app, &json!({"accept": id})).unwrap();
    assert_eq!(shown(&app), format!("New.\n{}\n{WINDOW}", WINDOW.replace("and opened.", "and opened it.")));
}

/// Both fixes in one paragraph can be accepted, one after the other.
#[test]
fn a_second_fix_in_a_paragraph_still_finds_its_words() {
    let mut app = app(WINDOW);
    let answer = json!({"fixes": [
        {"p": 0, "quote": "The clerk", "fix": "A clerk"},
        {"p": 0, "quote": "and opened.", "fix": "and opened it."},
    ]});
    start(&mut app, Scope::Document, Box::new(Canned(Ok(Some(answer.to_string()))))).unwrap();
    settle(&mut app);
    for id in app.ai_check.cards.iter().map(|c| c.id).collect::<Vec<_>>() {
        command(&mut app, &json!({"accept": id})).unwrap();
    }
    assert_eq!(shown(&app), "A clerk went to the window and opened it. Rain came in.");
}

/// Answers with what it is sent, one for each request.
struct Told(Receiver<String>);

impl Model for Told {
    fn ask(&mut self, _prompt: &str, _halt: &Arc<Halt>) -> Result<Option<String>, String> {
        Ok(self.0.recv().ok())
    }
}

/// A fix that comes after another in its paragraph was accepted is for the paragraph as it is now.
#[test]
fn a_fix_that_comes_after_an_accepted_one_finds_its_words() {
    let text = format!("The clerk went out. {}Rain came in.", "He waited by the window. ".repeat(200));
    let mut app = app(&text);
    let (tell, told) = std::sync::mpsc::channel();
    let answer = |quote: &str, fix: &str| json!({"fixes": [{"p": 0, "quote": quote, "fix": fix}]}).to_string();
    start(&mut app, Scope::Document, Box::new(Told(told))).unwrap();
    app.run("review.trackChanges", json!({"value": true})).unwrap();
    tell.send(answer("The clerk", "A clerk")).unwrap();
    for _ in 0..500 {
        tick(&mut app);
        if !app.ai_check.cards.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let first = app.ai_check.cards[0].id;
    command(&mut app, &json!({"accept": first})).unwrap();
    tell.send(answer("Rain came in.", "Rain blew in.")).unwrap();
    drop(tell);
    settle(&mut app);
    let second = app.ai_check.cards[0].id;
    command(&mut app, &json!({"accept": second})).unwrap();
    assert_eq!(shown(&app), text.replace("The clerk", "A clerk").replace("came in", "blew in"));
    // With Track Changes on too, typing after it is its own step.
    app.run("text.insert", json!({"text": "x"})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    assert_eq!(shown(&app), text.replace("The clerk", "A clerk").replace("came in", "blew in"));
}

/// A failed or unreadable answer is said, never shown as a clean check.
#[test]
fn a_check_that_failed_says_so() {
    for answer in [Err("network error".to_string()), Ok(None), Ok(Some("Sorry, no.".to_string()))] {
        let mut app = app(WINDOW);
        start(&mut app, Scope::Document, Box::new(Canned(answer))).unwrap();
        settle(&mut app);
        assert!(app.ai_check.message.as_ref().is_some_and(|(_, bad)| *bad));
    }
    let mut app = app(WINDOW);
    start(&mut app, Scope::Document, Box::new(Rambling(Some("Let me think".into())))).unwrap();
    settle(&mut app);
    assert!(app.ai_check.message.as_ref().is_some_and(|(_, bad)| !*bad), "an answer that can't be read is asked for once more");
    app.ui.models.address.clear();
    assert!(command(&mut app, &json!({"scope": "chapter"})).is_err(), "no model is set");
}

/// Stopped while the keychain waited to be unlocked, a check sends nothing.
#[test]
fn a_stopped_check_sends_nothing() {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    server.set_nonblocking(true).unwrap();
    let address = format!("http://{}/v1", server.local_addr().unwrap());
    let halt = Arc::new(Halt::default());
    halt.stop();
    for model in ["", "a-model"] {
        let mut remote = Remote { client: craft::ai::OpenAiCompat::new(address.clone(), None, model), ready: true };
        assert_eq!(remote.ask("text", &halt), Ok(None));
    }
    assert!(server.accept().is_err(), "nothing reached the server");
}

#[test]
fn addresses_are_completed_or_refused() {
    assert_eq!(base_url("localhost:11434").unwrap(), "http://localhost:11434/v1");
    assert_eq!(base_url(" https://ai.example/api/v1/ ").unwrap(), "https://ai.example/api/v1");
    for wrong in ["", "http://", "ftp://host", "http://me:secret@host/v1", "a b"] {
        assert!(base_url(wrong).is_err(), "{wrong}");
    }
}

/// Only an https address, or one on this computer, keeps the text from being read on the way.
#[test]
fn an_unencrypted_way_is_known() {
    let clear = |address| in_the_clear(address);
    assert!(clear("http://192.168.1.5:8000/v1") && clear("ai.example"));
    assert!(!clear("https://ai.example/v1") && !clear("localhost:11434") && !clear(""));
}

/// The pane works: a click on the card goes to its words, Edit opens the box, Accept uses what it says.
#[test]
fn the_pane_edits_and_accepts_a_suggestion() {
    let mut app = checked(WINDOW, "and opened.", "and opened the window.");
    app.ai_check.open = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    // A click on the card itself, here on its reason, goes to the words.
    let reason = h.get_by_label("opened what?").rect().center();
    h.drag_at(reason);
    h.drop_at(reason);
    h.run_steps(3);
    let (from, to) = h.state().session.sel.ordered();
    assert_eq!((from, to), (Pos::body(0, 29), Pos::body(0, 40)));
    h.get_by_label("Edit").click();
    h.run_steps(3);
    let field = |h: &egui_kittest::Harness<'_, WordApp>| h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Change to:").rect();
    let at = field(&h).center();
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.run_steps(1);
    h.get_by_role_and_label(egui::accesskit::Role::MultilineTextInput, "Change to:").type_text("and opened it.");
    h.run_steps(2);
    h.get_by_label("Accept").click();
    h.run_steps(4);
    assert!(shown(h.state()).contains("and opened it."), "{}", shown(h.state()));
}

/// A saved server that doesn't answer brings up Find, once: closing it stays closed.
#[test]
fn a_server_that_is_gone_brings_up_find() {
    let address = "http://127.0.0.1:1/v1".to_string();
    let mut app = app(WINDOW);
    app.ai_check.open = true;
    app.ui.models.address = address.clone();
    let listed = connection::Listed { address, models: Vec::new(), has_key: false, problem: Some("gone".into()), find: true };
    app.ai_check.listing = connection::Listing::Known(listed);
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    assert!(h.state().ai_check.setup && !matches!(h.state().ai_check.search, Search::Idle));
    h.get_by_label("Done").click();
    h.run_steps(4);
    assert!(!h.state().ai_check.setup);
}

/// The pane scrolls to its last card at any width, and no farther (the measure is the pane's, not the window's).
#[test]
fn the_pane_scrolls_to_its_last_card() {
    let text: Vec<String> = (0..16).map(|n| format!("{n} {}", "The clerk went to the window and opened. ".repeat(4))).collect();
    let mut app = app(&text.join("\n"));
    let fixes: Vec<Value> = (0..16)
        .map(|n| json!({"p": n, "quote": format!("{n} The clerk went"), "fix": format!("{n} A clerk had gone"), "kind": "Grammar", "why": format!("It reads better this way than {}", "it did ".repeat(n + 1))}))
        .collect();
    app.ai_check.open = true;
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    // The cards come while the pane is open. Their reasons differ in length, so some wrap at any width.
    start(h.state_mut(), Scope::Document, Box::new(Canned(Ok(Some(json!({"fixes": fixes}).to_string()))))).unwrap();
    settle(h.state_mut());
    assert_eq!(h.state().ai_check.cards.len(), 16);
    h.run_steps(6);
    for width in [None, Some(260.0), Some(460.0)] {
        if width.is_some() {
            h.state_mut().ui.pane_places.entry("aiChecker".into()).or_default().width = width;
            h.run_steps(6);
        }
        for _ in 0..60 {
            h.event(egui::Event::PointerMoved(egui::pos2(1300.0, 600.0)));
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -200.0),
                phase: egui::TouchPhase::Move,
                modifiers: egui::Modifiers::default(),
                source: egui::MouseWheelSource::Unknown,
            });
            h.run_steps(1);
        }
        h.run_steps(10);
        let last = h.query_all_by_label("Ignore").map(|button| button.rect().bottom()).fold(0.0, f32::max);
        assert!(last > 700.0 && last < 880.0, "at {width:?} the last card's buttons end at {last} of 900");
    }
}
