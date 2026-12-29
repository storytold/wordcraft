use super::*;
use crate::table_resize::tests::{H, button, cell, screen, steps, table_window, table_window_stepping};
use crate::test_harness::AppFrames as _;

/// The direction of the painted selection arrow the last pass settled on, `None` for any other cursor.
fn arrow_toward(h: &H) -> Option<Vec2> {
    match craft::ui::runtime::cursor::current(&h.ctx) {
        Some(Cursor::Painted(PaintedCursor::Arrow { toward, .. })) => toward,
        _ => None,
    }
}

fn click(h: &mut H, at: Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    button(h, at, true);
    h.app_frame();
    button(h, at, false);
    steps(h, 2);
}

/// Puts the keyboard in a font size box: the ribbon's, or the mini toolbar's while text is selected.
fn focus_font_size(h: &mut H) {
    use egui_kittest::kittest::Queryable as _;
    h.query_all_by_role_and_label(egui::accesskit::Role::ComboBox, "Font Size").next().expect("a font size box").focus();
    h.app_frame();
    assert!(!h.state().canvas.focused(&h.ctx), "the box has the keyboard");
}

/// Above a column the pointer is the drawn selection arrow; a click selects the column's
/// cells (no undo step), and a click in a cell's text still places the caret.
#[test]
fn a_click_above_a_column_selects_it() {
    let mut h = table_window();
    let b = cell(&mut h, 0, 1);
    let depth = h.state().session.undo_depth();
    let at = screen(&mut h, b.x + b.w / 2.0, b.y - 3.0);
    h.event(egui::Event::PointerMoved(at));
    steps(&mut h, 2);
    assert!(arrow_toward(&h).is_some_and(|dir| dir.y > 0.0), "the selection arrow points down at the column");
    click(&mut h, at);
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (1, 1))));
    assert_eq!(h.state().session.undo_depth(), depth);
    assert!(!crate::mini_toolbar::visible(h.state()), "no mini toolbar over the table's selection areas");
    let c = cell(&mut h, 1, 2);
    let text = screen(&mut h, c.x + c.w / 2.0, c.y + c.h / 2.0);
    click(&mut h, text);
    assert!(h.state().session.cell_range().is_none());
    assert_eq!(h.state().session.sel.focus.path.cell().map(|(_, r, c)| (r, c)), Some((1, 2)));
}

/// A drag down the row selection areas selects every row it passes, as it goes.
#[test]
fn dragging_down_the_row_areas_selects_rows() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 1, 0));
    let start = screen(&mut h, a.x - 10.0, a.y + a.h / 2.0);
    let end = screen(&mut h, a.x - 10.0, b.y + b.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 0)));
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 1)), "the selection follows the pointer");
    button(&h, end, false);
    steps(&mut h, 2);
    assert!(!dragging(h.state()));
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 2))));
}

/// The selection bar beside a table (the page margin, well past the row areas) selects the
/// row; a drag down it selects the rows it passes; Shift+click extends by rows.
#[test]
fn the_margin_beside_a_table_selects_rows() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 1, 0));
    let (ya, yb) = (a.y + a.h / 2.0, b.y + b.h / 2.0);
    let far = 20.0;
    assert!(a.x - far > 30.0, "well past the row areas");
    let at_a = screen(&mut h, far, ya);
    h.event(egui::Event::PointerMoved(at_a));
    steps(&mut h, 2);
    assert!(arrow_toward(&h).is_some_and(|dir| dir.x > 0.0 && dir.y < 0.0), "the selection arrow points up and right beside the row");
    click(&mut h, at_a);
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 0), (0, 2))), "one click, the row");
    // Drag from row 0 to row 1.
    let end = screen(&mut h, far, yb);
    h.event(egui::Event::PointerMoved(at_a));
    h.app_frame();
    button(&h, at_a, true);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 1)), "the selection follows the pointer");
    button(&h, end, false);
    steps(&mut h, 2);
    // Click row 0 again, then Shift+click row 1.
    click(&mut h, at_a);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 0)));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    button(&h, end, true);
    h.app_frame();
    button(&h, end, false);
    steps(&mut h, 2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::default()));
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 2))), "extended by rows");
}

/// Shift+click beside an upper row with the last row selected takes the rows between, and
/// the pointer moving a little before the release keeps them: the anchor row is the one at
/// the press, not re-read from the rows the press selected.
#[test]
fn a_shift_click_up_the_margin_keeps_its_anchor_while_held() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 1, 0));
    let far = 20.0;
    let at_b = screen(&mut h, far, b.y + b.h / 2.0);
    click(&mut h, at_b);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((1, 1)));
    let at = screen(&mut h, far, a.y + a.h / 2.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.app_frame();
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    button(&h, at, true);
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 1)), "extended up");
    for k in 1..=3 {
        h.event(egui::Event::PointerMoved(at + vec2(k as f32, 1.0)));
        h.app_frame();
    }
    button(&h, at + vec2(3.0, 1.0), false);
    steps(&mut h, 2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::default()));
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 2))), "the jitter kept the rows");
}

/// Word: a triple-click, or Ctrl/Cmd+click, in the margin beside a table row selects the whole
/// document; a single click (and a drag) keeps selecting rows.
#[test]
fn triple_click_or_ctrl_click_beside_a_row_selects_the_document() {
    let mut h = table_window_stepping(1.0 / 60.0);
    let b = cell(&mut h, 1, 0);
    let at = screen(&mut h, 20.0, b.y + b.h / 2.0);
    let whole = |h: &mut H| {
        let s = &h.state().session;
        // From the first cell's start to the end of the paragraph after the table.
        let (a, e) = s.sel.ordered();
        a.path == wordcraft_doc::Path(vec![0, 0, 0, 0]) && a.off == 0 && e == wordcraft_doc::Pos::body(1, 0)
    };
    // One click: the row.
    click(&mut h, at);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((1, 1)), "a click selects the row");
    // Three quick clicks: everything.
    steps(&mut h, 40);
    for _ in 0..3 {
        h.event(egui::Event::PointerMoved(at));
        h.app_frame();
        button(&h, at, true);
        h.app_frame();
        button(&h, at, false);
        h.app_frame();
    }
    steps(&mut h, 2);
    assert!(whole(&mut h), "triple-click: {:?}", h.state().session.sel);
    // Ctrl+click: everything too.
    steps(&mut h, 40);
    click(&mut h, at);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((1, 1)));
    steps(&mut h, 40);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    h.app_frame();
    click(&mut h, at);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::default()));
    h.app_frame();
    assert!(whole(&mut h), "ctrl+click: {:?}", h.state().session.sel);
}

/// A window with the caret in the paragraph just above an inline table.
fn above_table_window() -> H {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("text.insert", json!({"text": "Above"})).unwrap();
    a.run("insert.table", json!({"rows": 3, "cols": 2})).unwrap();
    a.run("caret.set", json!({"pos": serde_json::to_value(wordcraft_doc::Pos::body(0, 0)).unwrap()})).unwrap();
    a.run("view.commentsPane", json!({"value": false})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 6);
    h
}

/// Shift+click in the bar beside a row, with the selection started above the table, extends
/// that selection (the ordinary Shift+click into a table), instead of selecting only the row.
#[test]
fn shift_click_beside_a_row_extends_a_selection_from_above() {
    let mut h = above_table_window();
    let b = cell(&mut h, 1, 0);
    let at = screen(&mut h, 20.0, b.y + b.h / 2.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.app_frame();
    click(&mut h, at);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::default()));
    h.app_frame();
    let sel = h.state().session.sel.clone();
    assert_eq!(sel.anchor, wordcraft_doc::Pos::body(0, 0), "the selection still starts above the table");
    assert!(!sel.is_collapsed());
    assert!(sel.focus.path.cell().is_some_and(|(_, r, _)| r == 1), "and runs into the clicked row: {:?}", sel.focus);
}

/// An ordinary drag from one cell's text into another's selects the rectangle of whole cells
/// between them as the pointer goes: no undo step, no mini toolbar over the cells.
#[test]
fn dragging_across_cells_selects_their_rectangle() {
    let mut h = table_window();
    let (a, d) = (cell(&mut h, 0, 1), cell(&mut h, 1, 2));
    let depth = h.state().session.undo_depth();
    let start = screen(&mut h, a.x + a.w / 2.0, a.y + a.h / 2.0);
    let end = screen(&mut h, d.x + d.w / 2.0, d.y + d.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    for k in 1..=4 {
        h.event(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 4.0)));
        h.app_frame();
    }
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (1, 2))), "the selection follows the pointer");
    button(&h, end, false);
    steps(&mut h, 2);
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (1, 2))));
    assert_eq!(h.state().session.undo_depth(), depth);
    assert!(!crate::mini_toolbar::visible(h.state()));
}

/// The "+" left of a row border adds a row there and selects it, in one undo step; over it
/// the pointer is the plain arrow.
#[test]
fn the_plus_button_adds_a_row() {
    let mut h = table_window();
    let a = cell(&mut h, 0, 0);
    let depth = h.state().session.undo_depth();
    let at = screen(&mut h, a.x - 10.0, a.bottom());
    h.event(egui::Event::PointerMoved(at));
    steps(&mut h, 2);
    assert_eq!(arrow_toward(&h), None, "over the insert button the pointer is the plain arrow");
    click(&mut h, at);
    let rows = h.state().session.doc.body.iter().find_map(|b| b.as_table()).map(|t| t.rows.len());
    assert_eq!(rows, Some(3));
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 1), (0, 2))), "the new row is selected");
    assert_eq!(h.state().session.undo_depth(), depth + 1);
}

/// A double-click along a cell's left edge selects its row, as in Word.
#[test]
fn a_double_click_by_a_cells_edge_selects_its_row() {
    let mut h = table_window_stepping(1.0 / 60.0);
    let c = cell(&mut h, 1, 1);
    let at = screen(&mut h, c.x + 4.5, c.y + c.h / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    button(&h, at, true);
    h.app_frame();
    button(&h, at, false);
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 1), (1, 1))), "a click selects the cell");
    button(&h, at, true);
    h.app_frame();
    button(&h, at, false);
    steps(&mut h, 2);
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 1), (0, 2))), "a double-click its row");
}

/// A size typed in a font size box, without Enter, goes to the text that was selected then, not to the row that the
/// next click selects.
#[test]
fn a_typed_size_goes_to_the_selected_text_not_to_the_row_clicked_next() {
    let mut h = table_window();
    focus_font_size(&mut h);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.event(egui::Event::Text("14".into()));
    h.app_frame();
    let b = cell(&mut h, 1, 0);
    let beside = screen(&mut h, b.x - 10.0, b.y + b.h / 2.0);
    click(&mut h, beside);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((1, 1)), "the click selects the second row");
    let table = h.state().session.doc.body.iter().find_map(|b| b.as_table()).unwrap();
    let size = |row: usize| table.rows[row].cells[0].blocks[0].as_para().unwrap().props_at(0).size;
    assert_eq!((size(0), size(1)), (Some(14.0), None), "the sizes in the first and the second row");
}

/// #10118: a click on the move handle leaves the keyboard on the page, or moves it there from a font size box, so Copy
/// takes the table that the click selected and not what was copied before.
#[test]
fn copy_takes_the_table_that_the_move_handle_selected() {
    use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
    let mut h = table_window();
    let clipboard = ClipboardHandle::of(&h.ctx);
    let a = cell(&mut h, 0, 0);
    let handle = screen(&mut h, a.x - 6.0, a.y - 6.0);
    let copied = [false, true].map(|from_a_box| {
        clipboard.put(&[ClipItem::Text("copied before".into())]);
        if from_a_box {
            focus_font_size(&mut h);
        }
        click(&mut h, handle);
        h.event(egui::Event::Copy);
        h.app_frame();
        clipboard.read_text().unwrap().unwrap_or_default()
    });
    assert_eq!(copied, ["Product\t\t\n\t\t"; 2], "with the keyboard on the page before the click, and in a font size box");
}

/// Dragging the move handle: the move arrows over it, nothing changes while dragging, then
/// the table floats where it's dropped, in one undo step.
#[test]
fn dragging_the_move_handle_moves_the_table() {
    let mut h = table_window();
    let a = cell(&mut h, 0, 0);
    let depth = h.state().session.undo_depth();
    // The handle's centre, past the top-left corner.
    let (hx, hy) = (a.x - 6.0, a.y - 6.0);
    let start = screen(&mut h, hx, hy);
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    assert_eq!(craft::ui::runtime::cursor::current(&h.ctx), Some(Cursor::System(CursorIcon::Move)), "the move arrows over the handle");
    button(&h, start, true);
    h.app_frame();
    let end = screen(&mut h, hx + 40.0, hy + 30.0);
    for k in 1..=5 {
        h.event(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 5.0)));
        h.app_frame();
    }
    assert!(dragging(h.state()), "a move is in progress");
    assert_eq!(cell(&mut h, 0, 0), a, "the table waits for the release");
    button(&h, end, false);
    steps(&mut h, 3);
    let moved = cell(&mut h, 0, 0);
    assert!((moved.x - (a.x + 40.0)).abs() < 1.0 && (moved.y - (a.y + 30.0)).abs() < 1.0, "{a:?} → {moved:?}");
    assert_eq!(h.state().session.undo_depth(), depth + 1);
}

/// Presses the first table's move handle and keeps the button down; returns where the press is.
fn hold_move_handle(h: &mut H) -> Pos2 {
    let a = cell(h, 0, 0);
    let start = screen(h, a.x - 6.0, a.y - 6.0);
    h.event(egui::Event::PointerMoved(start));
    steps(h, 2);
    button(h, start, true);
    h.app_frame();
    start
}

/// Whether the first table floats, as a drop of its move handle leaves it.
fn floats(h: &H) -> bool {
    h.state().session.doc.body.iter().find_map(|b| b.as_table()).unwrap().props.float.is_some()
}

/// Enter moves the inline table down. Release must not try to move a table from the old point.
#[test]
fn enter_during_a_move_handle_drag_keeps_the_table_inline() {
    let mut h = above_table_window();
    let before = cell(&mut h, 0, 0);
    let depth = h.state().session.undo_depth();
    let end = hold_move_handle(&mut h) + vec2(50.0, 40.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert!(dragging(h.state()));
    h.key_press(egui::Key::Enter);
    steps(&mut h, 2);
    let after = cell(&mut h, 0, 0);
    assert!(after.y > before.y, "Enter moved the table down");
    let caret = h.state().session.sel.clone();
    button(&h, end, false);
    steps(&mut h, 2);
    assert_eq!(h.state().status.as_ref().map(|s| s.text.as_str()), None, "no lookup at the old handle");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "only Enter made an edit");
    assert_eq!(h.state().session.sel, caret);
    assert!(!floats(&h));

    let end = hold_move_handle(&mut h) + vec2(50.0, 40.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    button(&h, end, false);
    steps(&mut h, 2);
    assert!(cell(&mut h, 0, 0).x > after.x, "a fresh drag moves the table");
}

/// Undo is a command of the app, not an input of the page. It can move the table away under the press too, here with the
/// paragraph above it, so it ends the drag: the release changes nothing and reports nothing.
#[test]
fn undo_during_a_move_handle_drag_ends_it() {
    let mut h = above_table_window();
    h.state_mut().run("text.newParagraph", json!({})).unwrap();
    steps(&mut h, 2);
    let before = cell(&mut h, 0, 0);
    let depth = h.state().session.undo_depth();
    let end = hold_move_handle(&mut h) + vec2(50.0, 40.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert!(dragging(h.state()));
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    // The command runs with the next frame.
    steps(&mut h, 2);
    assert!(cell(&mut h, 0, 0).y < before.y, "Undo moved the table up");
    assert!(!dragging(h.state()), "Undo ended the drag");
    button(&h, end, false);
    steps(&mut h, 2);
    assert_eq!(h.state().status.as_ref().map(|s| s.text.as_str()), None, "no lookup at the old handle");
    assert_eq!(h.state().session.undo_depth(), depth - 1, "only Undo changed the document");
    assert!(!floats(&h));
}

fn key(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers }
}

fn primary(pos: Pos2, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }
}

/// The first move and release can arrive together. The control gets DragStart first and Release later, but the drop must
/// still use the table as it was before Enter moved it. Undo takes back Enter first, then the drop.
#[test]
fn a_quick_drop_before_enter_moves_the_table_before_the_paragraph_changes() {
    for border in [false, true] {
        let mut h = above_table_window();
        let a = cell(&mut h, 0, 0);
        let depth = h.state().session.undo_depth();
        let end = if border {
            let at = screen(&mut h, a.right(), a.y + a.h / 2.0);
            h.event(egui::Event::PointerMoved(at));
            steps(&mut h, 2);
            button(&h, at, true);
            h.app_frame();
            at + vec2(50.0, 0.0)
        } else {
            hold_move_handle(&mut h) + vec2(50.0, 40.0)
        };
        h.input_mut().events.extend([egui::Event::PointerMoved(end), primary(end, false), key(egui::Key::Enter, egui::Modifiers::NONE)]);
        steps(&mut h, 3);
        assert_eq!(h.state().status.as_ref().map(|s| s.text.as_str()), None, "border: {border}");
        assert_eq!(h.state().session.undo_depth(), depth + 2, "border: {border}");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        let dropped = cell(&mut h, 0, 0);
        if border {
            assert!(dropped.w > a.w);
        } else {
            assert!(floats(&h) && dropped.x > a.x);
        }
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(cell(&mut h, 0, 0), a);
    }
}

/// A border that the edit has moved out from under a new press cannot be resized at its old position.
#[test]
fn enter_just_before_a_border_press_cannot_resize_the_wrong_rows() {
    let mut h = above_table_window();
    let a = cell(&mut h, 0, 0);
    let at = screen(&mut h, a.right(), a.y + a.h / 2.0);
    let depth = h.state().session.undo_depth();
    h.event(egui::Event::PointerMoved(at));
    steps(&mut h, 2);
    h.input_mut().events.extend([key(egui::Key::Enter, egui::Modifiers::NONE), primary(at, true)]);
    steps(&mut h, 2);
    assert!(cell(&mut h, 0, 0).y > a.y);
    let end = at + vec2(50.0, 0.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    button(&h, end, false);
    steps(&mut h, 2);
    assert_eq!(h.state().status.as_ref().map(|s| s.text.as_str()), None);
    assert_eq!(h.state().session.undo_depth(), depth + 1, "only Enter made an edit");
    assert_eq!(cell(&mut h, 0, 0).w, a.w);
}

/// Bold before the release is not the letter that follows it.
#[test]
fn a_shortcut_before_the_drop_does_not_move_later_typing_ahead_of_it() {
    let mut h = above_table_window();
    let end = hold_move_handle(&mut h) + vec2(50.0, 40.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    h.input_mut().events.extend([
        key(egui::Key::B, egui::Modifiers::COMMAND),
        primary(end, false),
        key(egui::Key::S, egui::Modifiers::NONE),
        egui::Event::Text("s".into()),
    ]);
    steps(&mut h, 4);
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).starts_with("sAbove"));
    assert!(floats(&h));
}

/// A new paragraph or its Undo can shift a table while its handle is going down. The click must not land on a row
/// that came to occupy the old handle's place.
#[test]
fn a_handle_pressed_just_after_a_key_that_shifts_the_table_still_selects_it() {
    for undo in [false, true] {
        let mut h = above_table_window();
        let edit = if undo {
            h.state_mut().run("text.newParagraph", json!({})).unwrap();
            steps(&mut h, 2);
            key(egui::Key::Z, egui::Modifiers::COMMAND)
        } else {
            key(egui::Key::Enter, egui::Modifiers::NONE)
        };
        let a = cell(&mut h, 0, 0);
        let at = screen(&mut h, a.x - 6.0, a.y - 6.0);
        h.event(egui::Event::PointerMoved(at));
        steps(&mut h, 2);
        h.input_mut().events.extend([edit, primary(at, true)]);
        steps(&mut h, 3);
        assert_ne!(cell(&mut h, 0, 0).y, a.y);
        button(&h, at, false);
        steps(&mut h, 3);
        assert_eq!(h.state().status.as_ref().map(|s| s.text.as_str()), None);
        assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 2), (0, 1))), "Undo: {undo}");
    }
}

/// One pass can bring a key and the button's release, and the controls take the release before the page takes the key.
/// The one that came first counts, also when the whole drag comes in that pass: a letter before the drop keeps the table
/// inline, a letter after it goes in and the table moves.
#[test]
fn a_letter_and_the_drop_of_the_move_handle_in_one_pass_count_in_their_order() {
    let modifiers = egui::Modifiers::NONE;
    for (letter_first, whole_drag) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut h = above_table_window();
        let depth = h.state().session.undo_depth();
        let end = hold_move_handle(&mut h) + vec2(50.0, 40.0);
        if !whole_drag {
            h.event(egui::Event::PointerMoved(end));
            h.app_frame();
        }
        // Keypad multiply has no ordinary keymap key. Its text still has a place relative to the release.
        let (letter, text) = if whole_drag { (egui::Key::NumpadMultiply, "*") } else { (egui::Key::S, "s") };
        let mut batch = [[key(letter, modifiers), egui::Event::Text(text.into())], [egui::Event::PointerMoved(end), primary(end, false)]];
        if !letter_first {
            batch.reverse();
        }
        // Not through `event`, which runs a frame for each.
        h.input_mut().events.extend(batch.into_iter().flatten());
        steps(&mut h, 3);
        let edits = h.state().session.undo_depth() - depth;
        let wanted = if letter_first { (false, 1) } else { (true, 2) };
        assert_eq!((floats(&h), edits), wanted, "letter first: {letter_first}, whole drag: {whole_drag}");
    }
}

/// A press that comes with a key in one pass is the younger of the two, also where the key runs a command of the app: the
/// letter goes in or the typing is undone, and the click on the move handle still selects the table.
#[test]
fn a_key_just_before_the_press_leaves_the_click_on_the_move_handle() {
    let undo = key(egui::Key::Z, egui::Modifiers::COMMAND);
    let letter = egui::Event::Text("s".into());
    // The letter also forces another layout pass before the app runs Undo.
    for (keys, typed) in [(vec![letter.clone()], "Products"), (vec![undo.clone()], ""), (vec![letter, undo], "Product")] {
        let mut h = table_window();
        h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
        let a = cell(&mut h, 0, 0);
        let at = screen(&mut h, a.x - 6.0, a.y - 6.0);
        h.event(egui::Event::PointerMoved(at));
        steps(&mut h, 2);
        // Not through `event`, which runs a frame for each.
        h.input_mut().events.extend(keys.into_iter().chain([primary(at, true)]));
        h.app_frame();
        button(&h, at, false);
        steps(&mut h, 2);
        let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
        assert_eq!(text.split('\t').next(), Some(typed));
        assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((0, 1), (0, 2))), "the whole table is selected");
    }
}

/// Even before the first move, typing must not turn into a click that selects the table on release.
#[test]
fn typing_while_holding_the_move_handle_keeps_the_caret() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = table_window();
    let start = hold_move_handle(&mut h);
    h.event(egui::Event::Text("Item".into()));
    h.app_frame();
    button(&h, start, false);
    steps(&mut h, 2);
    assert!(h.state().session.cell_range().is_none(), "release did not select the table");
    assert!(h.query_all_by_role_and_label(egui::accesskit::Role::Canvas, "Document").any(|n| n.is_focused()));
    h.event(egui::Event::Text("s".into()));
    h.app_frame();
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(text.split('\t').next(), Some("Items"));
}

/// A selection area selects on press and goes on as the pointer moves, also after Copy, which changes nothing. Once a key
/// has moved the caret, neither the motion nor the release selects again.
#[test]
fn a_caret_move_ends_a_held_row_selection() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 1, 0));
    let start = screen(&mut h, a.x - 10.0, a.y + a.h / 2.0);
    let end = screen(&mut h, a.x - 10.0, b.y + b.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    h.event(egui::Event::Copy);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 1)), "Copy leaves the drag alone");
    h.key_press(egui::Key::ArrowRight);
    h.app_frame();
    let caret = h.state().session.sel.clone();
    assert!(caret.is_collapsed());
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    assert_eq!(h.state().session.sel, caret, "moving did not select rows again");
    button(&h, start, false);
    steps(&mut h, 2);
    assert_eq!(h.state().session.sel, caret);
}

/// #1738: dropping the move handle leaves the view where it is.
#[test]
fn dropping_the_move_handle_keeps_the_view_where_it_is() {
    let mut h = table_window();
    let a = cell(&mut h, 0, 0);
    let (hx, hy) = (a.x - 6.0, a.y - 6.0);
    let start = screen(&mut h, hx, hy);
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    button(&h, start, true);
    h.app_frame();
    let end = screen(&mut h, hx + 40.0, hy + 30.0);
    h.event(egui::Event::PointerMoved(end));
    steps(&mut h, 2);
    h.state_mut().canvas.scroll_to_caret = false;
    let depth = h.state().session.undo_depth();
    button(&h, end, false);
    h.app_frame();
    assert_eq!(h.state().session.undo_depth(), depth + 1, "the table moved");
    assert!(!h.state().canvas.scroll_to_caret, "the move scrolled to the caret");
}
