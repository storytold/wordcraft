use egui_kittest::kittest::Queryable as _;
use wordcraft_doc::Document;
use wordcraft_engine::Session;

use super::*;
use crate::Services;

/// Answers every request with the same words, or fails.
struct Canned(Result<Option<String>, String>);

impl Model for Canned {
    fn ask(&mut self, _prompt: &str) -> Result<Option<String>, String> {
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
    let _ = command(&mut app, &json!({"accept": id}));
    assert_eq!(shown(&app), before);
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
    assert!(command(&mut app(WINDOW), &json!({"scope": "chapter"})).is_err(), "no model is set");
}

#[test]
fn addresses_are_completed_or_refused() {
    assert_eq!(base_url("localhost:11434").unwrap(), "http://localhost:11434/v1");
    assert_eq!(base_url(" https://ai.example/api/v1/ ").unwrap(), "https://ai.example/api/v1");
    for wrong in ["", "http://", "ftp://host", "http://me:secret@host/v1", "a b"] {
        assert!(base_url(wrong).is_err(), "{wrong}");
    }
}

/// The pane's buttons work: Edit opens the box, Accept uses its words.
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
