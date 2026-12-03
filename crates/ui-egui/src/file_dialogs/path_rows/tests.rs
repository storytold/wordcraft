//! The `PathRow` route in the windowless trial, driven through real frames: each window draws (`draw_entry`, its dialog
//! run), and a dialog files and reads picks through the `Env` host exactly as `PathRow::show` does with `.pick(..)`
//! (`host.files().pick` on Browse, `take_answer` for its ticket on later passes). The in-app chooser stands in for the
//! system dialog (`fallback_chooser`); which native window parents a panel is the owned route's own tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use craft::dialogs::ui::FileChooser;
use craft::host::{PickId, PickRequest, Picked, ScriptedFiles};
use craft::ui::dialog::{DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::runtime::env::Env;
use serde_json::json;

use super::super::{AfterPick, NativeWindowLookup};
use crate::{Services, WordApp};
use wordcraft_engine::Session;

/// What a path row holds: its ticket, the answers it took, and a Browse press for its next pass.
#[derive(Default)]
struct Row {
    browse: bool,
    ticket: Option<PickId>,
    got: Vec<Picked>,
}

/// A dialog with one path row, doing what `PathRow::show` does through the `Env` host: take its ticket's answer,
/// then file a pick when Browse was pressed.
struct RowDialog {
    row: Arc<Mutex<Row>>,
}

impl StackDialog for RowDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id("pathRowFixture")
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let host = Env::of(ui).view().host().cloned()?;
        let mut row = self.row.lock().unwrap();
        if let Some(ticket) = row.ticket
            && let Some(picked) = host.files().take_answer(ticket)
        {
            row.ticket = None;
            row.got.push(picked);
        }
        if std::mem::take(&mut row.browse) {
            row.ticket = Some(host.files().pick(PickRequest::open("template")));
        }
        None
    }
}

/// Another dialog, opened over the row's.
struct Cover;

impl StackDialog for Cover {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id("pathRowCover")
    }

    fn show(&mut self, _: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        None
    }
}

/// The desktop's native windows: viewport to the incarnation of its live window.
#[derive(Default)]
struct Natives(Mutex<HashMap<egui::ViewportId, std::num::NonZeroU64>>);

impl NativeWindowLookup for Natives {
    fn incarnation(&self, viewport: egui::ViewportId) -> Option<std::num::NonZeroU64> {
        self.0.lock().unwrap().get(&viewport).copied()
    }
}

/// Two windows in the windowless trial, each on its own unsaved document, using the in-app chooser.
fn two_windows() -> (WordApp, Arc<ScriptedFiles>, egui::Context, u64, u64) {
    let files = Arc::new(ScriptedFiles::held());
    let host =
        craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
    let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(Arc::new(host));
    app.enable_windowless_trial(true);
    app.fallback_chooser = true;
    app.run("text.insert", json!({"text": "First"})).unwrap();
    let first = app.windows.shown();
    app.run("file.new", json!({})).unwrap();
    app.run("text.insert", json!({"text": "Peer"})).unwrap();
    let peer = app.windows.shown();
    assert_ne!(first, peer);
    (app, files, crate::test_harness::context(), first, peer)
}

/// Open a row dialog on window `window`'s host.
fn row_dialog(app: &mut WordApp, window: u64) -> (DialogId, Arc<Mutex<Row>>) {
    let row = Arc::new(Mutex::new(Row::default()));
    assert!(app.enter_window(window));
    (app.dialog_host_mut().open(RowDialog { row: row.clone() }), row)
}

/// One frame drawing window `window`.
fn draw(app: &mut WordApp, ctx: &egui::Context, window: u64) {
    app.show_window(window);
    crate::test_harness::pass(ctx, app, egui::RawInput::default());
}

/// Press Browse in window `window`'s row and draw the frame that files it.
fn browse(app: &mut WordApp, ctx: &egui::Context, window: u64, row: &Arc<Mutex<Row>>) -> PickId {
    row.lock().unwrap().browse = true;
    draw(app, ctx, window);
    row.lock().unwrap().ticket.expect("the row filed its pick")
}

fn pump(app: &mut WordApp, ctx: &egui::Context) {
    app.pump_windowless_save_as(ctx, |panels, host| panels.pump_with::<eframe::Frame>(host, None));
}

fn row_target(app: &WordApp) -> super::RowTarget {
    match &app.owned_picks.jobs[..] {
        [job] => match &job.after {
            AfterPick::Row(target) => *target,
            _ => panic!("the pick is the row's"),
        },
        jobs => panic!("one owned pick, not {}", jobs.len()),
    }
}

#[test]
fn a_row_pick_is_bound_to_the_dialog_running_it_not_the_top_one() {
    let (mut app, _, ctx, first, _) = two_windows();
    let (form, row) = row_dialog(&mut app, first);
    app.dialog_host_mut().open(Cover);
    let top = app.dialog_host_mut().open_dialogs().last().unwrap().id;
    assert_ne!(top, form, "the fixture covers the row's dialog");
    browse(&mut app, &ctx, first, &row);
    let serial = app.window_dialog_host(first).unwrap().open_serial(form);
    assert_eq!(row_target(&app).form, Some((form, serial.unwrap())), "bound to the row's own opening when it was filed");
}

#[test]
fn a_row_answer_reaches_only_its_row_in_its_own_window() {
    let (mut app, files, ctx, first, peer) = two_windows();
    let dir = std::env::temp_dir().join(format!("wordcraft-path-rows-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let template = dir.join("letter.dotx");
    std::fs::write(&template, b"template").unwrap();
    let (_, row) = row_dialog(&mut app, first);
    let (_, peer_row) = row_dialog(&mut app, peer);
    browse(&mut app, &ctx, first, &row);
    draw(&mut app, &ctx, peer);
    pump(&mut app, &ctx);
    assert!(!app.window_dialog_host_mut(peer).unwrap().is_open::<FileChooser>(), "nothing opens on the focused peer");
    let host = app.window_dialog_host_mut(first).unwrap();
    let chooser = host.get::<FileChooser>().expect("the chooser opens on the row's window").id();
    host.set_json_field(&ctx, chooser, "folder", json!(dir)).unwrap();
    host.set_json_field(&ctx, chooser, "name", json!("letter.dotx")).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !app.window_dialog_host_mut(first).unwrap().confirm_by_id(&ctx, chooser) {
        assert!(std::time::Instant::now() < deadline, "the chooser lists the folder");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    pump(&mut app, &ctx);
    // The peer draws while the answer settles: it is not the peer's.
    draw(&mut app, &ctx, peer);
    assert!(app.owned_picks.jobs.is_empty(), "settled");
    assert!(row.lock().unwrap().got.is_empty() && peer_row.lock().unwrap().got.is_empty());
    draw(&mut app, &ctx, first);
    let got = row.lock().unwrap().got.iter().map(|picked| picked.first_path().and_then(|p| p.file_name().map(|n| n.to_owned()))).collect::<Vec<_>>();
    assert_eq!(got, vec![template.file_name().map(|n| n.to_owned())], "its own row takes the chosen file, once");
    draw(&mut app, &ctx, first);
    assert_eq!(row.lock().unwrap().got.len(), 1);
    assert!(peer_row.lock().unwrap().got.is_empty());
    assert!(files.requests().is_empty(), "the app's shared file service never saw the pick");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_row_answer_is_not_read_after_its_native_window_is_recreated() {
    let (mut app, _, ctx, first, peer) = two_windows();
    let natives = Arc::new(Natives::default());
    let viewport = egui::ViewportId::from_hash_of("first");
    app.attach_window_for_test(first, viewport);
    natives.0.lock().unwrap().insert(viewport, std::num::NonZeroU64::new(1).unwrap());
    app.set_native_window_lookup(Some(natives.clone() as Arc<dyn NativeWindowLookup + Send + Sync>));
    let (_, row) = row_dialog(&mut app, first);
    browse(&mut app, &ctx, first, &row);
    assert!(row_target(&app).surface.is_some(), "filed on a named native window");
    pump(&mut app, &ctx);
    assert!(app.window_dialog_host_mut(first).unwrap().cancel::<FileChooser>(&ctx));
    pump(&mut app, &ctx);
    draw(&mut app, &ctx, peer);
    assert!(app.owned_picks.jobs.is_empty(), "posted for the row");
    // The OS window is recreated under the same viewport after the answer was posted, before the row reads it.
    natives.0.lock().unwrap().insert(viewport, std::num::NonZeroU64::new(2).unwrap());
    draw(&mut app, &ctx, first);
    draw(&mut app, &ctx, first);
    assert!(row.lock().unwrap().got.is_empty(), "an answer for the earlier native window is never read");
}

#[test]
fn a_reopened_dialog_never_reads_the_earlier_openings_answer() {
    let (mut app, _, ctx, first, peer) = two_windows();
    let (form, row) = row_dialog(&mut app, first);
    let ticket = browse(&mut app, &ctx, first, &row);
    pump(&mut app, &ctx);
    assert!(app.window_dialog_host_mut(first).unwrap().cancel::<FileChooser>(&ctx));
    pump(&mut app, &ctx);
    draw(&mut app, &ctx, peer);
    assert!(app.owned_picks.jobs.is_empty(), "posted for the row");
    // The same dialog closes and opens again before its row draws; the new row even holds the old ticket.
    assert!(app.enter_window(first));
    assert!(app.dialog_host_mut().cancel_by_id(&ctx, form));
    let reopened = Arc::new(Mutex::new(Row { ticket: Some(ticket), ..Row::default() }));
    assert_eq!(app.dialog_host_mut().open(RowDialog { row: reopened.clone() }), form);
    draw(&mut app, &ctx, first);
    draw(&mut app, &ctx, first);
    assert!(reopened.lock().unwrap().got.is_empty(), "another opening of the same dialog gets nothing");
    assert!(row.lock().unwrap().got.is_empty());
}

#[test]
fn picks_outside_a_window_drawing_open_nothing_and_outside_the_trial_the_host_is_the_apps() {
    let (mut app, files, _, _, _) = two_windows();
    let host = app.frame_host();
    let ticket = host.files().pick(PickRequest::open("document"));
    app.admit_row_picks(None);
    assert!(app.owned_picks.jobs.is_empty(), "no window is made the owner of a pick filed outside every drawing");
    assert_eq!(host.files().take_answer(ticket), Some(Picked::Cancelled));
    assert!(files.requests().is_empty(), "nothing went to the shared service either");

    let plain = Arc::new(craft::host::Host::builder(craft::host::AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).build());
    let mut ordinary = WordApp::new(Session::new(wordcraft_doc::Document::new()), Services::default()).with_host(plain.clone());
    assert!(Arc::ptr_eq(&ordinary.frame_host(), &plain), "ordinary windows and the web keep the app's own host");
}
