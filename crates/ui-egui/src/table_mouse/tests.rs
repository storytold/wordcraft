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

/// Shift+click in the bar beside a row, with the selection started above the table, extends
/// that selection (the ordinary Shift+click into a table), instead of selecting only the row.
#[test]
fn shift_click_beside_a_row_extends_a_selection_from_above() {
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

fn eframe_with_clipboard(build: impl FnOnce() -> WordApp + 'static) -> H {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    let spec = || crate::test_harness::install_spec().clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).with_step_dt(1.0 / 60.0).build_eframe(|_| build());
    for _ in 0..6 {
        h.step();
    }
    h
}

fn copied_text(h: &H) -> Option<String> {
    craft::ui::runtime::commands::ClipboardHandle::of(&h.ctx).read_text().ok().flatten().filter(|s| !s.is_empty())
}

fn focus_page_in(h: &mut H) {
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    for _ in 0..4 {
        h.step();
        if h.state().canvas.focused(&ctx) {
            break;
        }
    }
    assert!(h.state().canvas.focused(&ctx), "page takes focus");
}

fn cell_of(h: &mut H, tp: &wordcraft_doc::Path, row: usize, cell: usize) -> wordcraft_geom::Rect {
    h.state_mut().session.layout().pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            wordcraft_layout::Placed::Cell { rect, table, row: r, cell: c, .. } if table == tp && *r == row && *c == cell => Some(*rect),
            _ => None,
        })
        .unwrap()
}

fn table_count_in(h: &H) -> usize {
    h.state().session.doc.body.iter().filter(|b| b.as_table().is_some()).count()
}

/// Clicking or dragging `TableMouse` spots and `TableBorders` keeps keyboard focus on `PageView`
/// (and restores it when unfocused) so `Ctrl+X` (`Event::Cut`) and `Shift+Delete` cut tables and
/// rows immediately; `Insert › Table` grid picks also leave focus on the page (#10118).
#[test]
fn table_mouse_and_borders_keep_focus_so_ctrl_x_cuts_tables() {
    use egui_kittest::kittest::Queryable as _;
    let mut h = eframe_with_clipboard(|| {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
        a.run("text.insert", json!({"text": "Product"})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a
    });
    let ctx = h.ctx.clone();
    focus_page_in(&mut h);

    // 1. Focused page: click move handle -> focus stays -> Event::Cut removes table.
    let a = cell(&mut h, 0, 0);
    let handle_pt = screen(&mut h, a.x - 6.0, a.y - 6.0);
    h.event(egui::Event::PointerMoved(handle_pt));
    h.step();
    button(&h, handle_pt, true);
    h.step();
    button(&h, handle_pt, false);
    h.run_steps(3);
    assert!(h.state().session.cell_range().is_some(), "move handle click selected the table");
    assert!(h.state().canvas.focused(&ctx), "move handle click keeps page focus");
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "Ctrl+X after move handle cuts the table");
    assert!(copied_text(&h).is_some_and(|t| t.contains("Product")));

    // 2. Undo, click row margin -> focus stays -> Event::Cut clears row and copies text.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    let row0 = screen(&mut h, 20.0, a.y + a.h / 2.0);
    h.event(egui::Event::PointerMoved(row0));
    h.step();
    button(&h, row0, true);
    h.step();
    button(&h, row0, false);
    h.run_steps(2);
    assert_eq!(h.state().session.cell_range().map(|r| r.rows), Some((0, 0)));
    assert!(h.state().canvas.focused(&ctx), "row margin click keeps page focus");
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).trim().is_empty(), "Ctrl+X cuts row text");

    // 3. Undo, surrender focus so page is unfocused, click move handle -> restores focus -> Event::Cut cuts table.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    if let Some(focused) = ctx.memory(|m| m.focused()) {
        ctx.memory_mut(|m| m.surrender_focus(focused));
    }
    h.step();
    assert!(!h.state().canvas.focused(&ctx), "page starts unfocused");
    h.event(egui::Event::PointerMoved(handle_pt));
    h.step();
    button(&h, handle_pt, true);
    h.step();
    button(&h, handle_pt, false);
    h.run_steps(2);
    assert!(h.state().canvas.focused(&ctx), "TableMouse press restores page focus");
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "Ctrl+X cuts table after restoring focus");

    // 4. Undo, drag a column border (TableBorders) -> page focus stays true.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    let a = cell(&mut h, 0, 0);
    let border = screen(&mut h, a.right(), a.y + a.h / 2.0);
    let moved_border = screen(&mut h, a.right() + 20.0, a.y + a.h / 2.0);
    h.event(egui::Event::PointerMoved(border));
    h.step();
    button(&h, border, true);
    h.step();
    h.event(egui::Event::PointerMoved(moved_border));
    h.step();
    assert!(h.state().canvas.focused(&ctx), "border resize keeps page focus while dragging");
    button(&h, moved_border, false);
    h.run_steps(2);
    assert!(h.state().canvas.focused(&ctx), "border resize keeps page focus after release");

    // 5. Empty 1x1 table selected via move handle + Shift+Delete cuts the empty table.
    let mut empty_h = eframe_with_clipboard(|| {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("insert.table", json!({"rows": 1, "cols": 1})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a
    });
    focus_page_in(&mut empty_h);
    let c0 = cell(&mut empty_h, 0, 0);
    let h0 = screen(&mut empty_h, c0.x - 6.0, c0.y - 6.0);
    empty_h.event(egui::Event::PointerMoved(h0));
    empty_h.step();
    button(&empty_h, h0, true);
    empty_h.step();
    button(&empty_h, h0, false);
    empty_h.run_steps(2);
    assert!(empty_h.state().session.cell_range().is_some());
    let shift = egui::Modifiers { shift: true, ..Default::default() };
    empty_h.event(egui::Event::ModifiersChanged(shift));
    empty_h.event(egui::Event::Key { key: egui::Key::Delete, physical_key: Some(egui::Key::Delete), pressed: true, repeat: false, modifiers: shift });
    empty_h.event(egui::Event::Key {
        key: egui::Key::Delete,
        physical_key: Some(egui::Key::Delete),
        pressed: false,
        repeat: false,
        modifiers: shift,
    });
    empty_h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    empty_h.run_steps(2);
    assert_eq!(table_count_in(&empty_h), 0, "Shift+Delete cuts an empty whole-table CellRange");

    // 6. Insert › Table grid picker closes and leaves keyboard focus on the page.
    let mut pick_h = eframe_with_clipboard(|| {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("ui.tab", json!({"tab": "Insert"})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a
    });
    pick_h.get_by_role_and_label(egui::accesskit::Role::Button, "Table").click();
    pick_h.run_steps(3);
    let sq = pick_h
        .query_all(egui_kittest::kittest::By::new().label_contains("2x2 Table"))
        .min_by(|a, b| (a.rect().width() * a.rect().height()).total_cmp(&(b.rect().width() * b.rect().height())))
        .expect("2x2 grid square")
        .rect()
        .center();
    pick_h.event(egui::Event::PointerMoved(sq));
    pick_h.run_steps(2);
    pick_h.event(egui::Event::PointerButton { pos: sq, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    pick_h.step();
    pick_h.event(egui::Event::PointerButton { pos: sq, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    pick_h.run_steps(4);
    assert_eq!(table_count_in(&pick_h), 1, "TableSizePicker inserted the table");
    let pick_ctx = pick_h.ctx.clone();
    assert!(pick_h.state().canvas.focused(&pick_ctx), "Insert › Table leaves focus on the page");
}

/// Multiple tables in one document can be selected by dragging across rows in the margin,
/// Shift+clicking move handles (forward or backward), or dragging down the selection bar from a
/// paragraph above, and `Ctrl+X` (`Event::Cut`) cuts all selected tables (#10118).
#[test]
fn multi_table_mouse_selection_and_ctrl_x_in_ui() {
    let mut h = eframe_with_clipboard(|| {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
        a.run("text.insert", json!({"text": "Intro"})).unwrap();
        a.run("text.newParagraph", json!({})).unwrap();
        a.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
        a.run("text.insert", json!({"text": "t1"})).unwrap();
        a.run("caret.docEnd", json!({})).unwrap();
        a.run("text.newParagraph", json!({})).unwrap();
        a.run("insert.table", json!({"rows": 2, "cols": 2})).unwrap();
        a.run("text.insert", json!({"text": "t2"})).unwrap();
        a.run("view.commentsPane", json!({"value": false})).unwrap();
        a
    });
    focus_page_in(&mut h);
    let tables: Vec<wordcraft_doc::Path> =
        h.state().session.doc.body.iter().enumerate().filter_map(|(i, b)| b.as_table().map(|_| wordcraft_doc::Path::top(i))).collect();
    assert_eq!(tables.len(), 2);
    let (t1, t2) = (tables[0].clone(), tables[1].clone());

    let t1_r0 = cell_of(&mut h, &t1, 0, 0);
    let t2_r1 = cell_of(&mut h, &t2, 1, 0);
    let t2_r0 = cell_of(&mut h, &t2, 0, 0);

    // 1. Left-margin drag from Table 1 row 0 into Table 2 row 1 -> Event::Cut removes both tables.
    let start = screen(&mut h, 20.0, t1_r0.y + t1_r0.h / 2.0);
    let end = screen(&mut h, 20.0, t2_r1.y + t2_r1.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    h.step();
    button(&h, start, true);
    h.step();
    h.event(egui::Event::PointerMoved(end));
    h.step();
    button(&h, end, false);
    h.run_steps(2);
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "left-margin drag across tables + Ctrl+X removes both");
    assert!(copied_text(&h).is_some_and(|t| t.contains("t1") && t.contains("t2")));

    // Undo restores both tables.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 2);

    // 2. Click Table 1 move handle, Shift+click Table 2 move handle -> Event::Cut removes both.
    let h1 = screen(&mut h, t1_r0.x - 6.0, t1_r0.y - 6.0);
    let h2 = screen(&mut h, t2_r0.x - 6.0, t2_r0.y - 6.0);
    h.event(egui::Event::PointerMoved(h1));
    h.step();
    button(&h, h1, true);
    h.step();
    button(&h, h1, false);
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.step();
    h.event(egui::Event::PointerMoved(h2));
    h.step();
    button(&h, h2, true);
    h.step();
    button(&h, h2, false);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(2);
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "Shift+click move handles T1 -> T2 + Ctrl+X removes both");

    // 3. Undo and reverse order: click Table 2 move handle, Shift+click Table 1 move handle -> Event::Cut removes both.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    h.event(egui::Event::PointerMoved(h2));
    h.step();
    button(&h, h2, true);
    h.step();
    button(&h, h2, false);
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    h.step();
    h.event(egui::Event::PointerMoved(h1));
    h.step();
    button(&h, h1, true);
    h.step();
    button(&h, h1, false);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(2);
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "Shift+click move handles T2 -> T1 + Ctrl+X removes both");

    // 4. Undo and drag from body selection bar ("Intro") through Table 1 and Table 2 -> Event::Cut removes Intro + both tables.
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    assert!(!crate::mini_toolbar::visible(h.state()), "no mini toolbar over a multi-table selection");
    let intro_c = h.state_mut().session.layout().caret(&wordcraft_doc::Pos::body(0, 0)).unwrap();
    let t2_r1_now = cell_of(&mut h, &t2, 1, 0);
    let above = screen(&mut h, 20.0, intro_c.top + intro_c.height / 2.0);
    let end = screen(&mut h, 20.0, t2_r1_now.y + t2_r1_now.h / 2.0);
    h.event(egui::Event::PointerMoved(above));
    h.step();
    button(&h, above, true);
    h.step();
    assert!(h.state().canvas.drag_selecting(), "dragging started in selection bar at {above:?}: sel={:?}", h.state().session.sel);
    for k in 1..=4 {
        h.event(egui::Event::PointerMoved(above + (end - above) * (k as f32 / 4.0)));
        h.step();
    }
    let sel_before_cut = h.state().session.sel.clone();
    button(&h, end, false);
    h.run_steps(2);
    assert!(h.state().session.sel.focus.path >= t2, "drag reached t2 ({t2:?}): before_release={sel_before_cut:?}, after={:?}", h.state().session.sel);
    h.event(egui::Event::Cut);
    h.run_steps(2);
    assert_eq!(table_count_in(&h), 0, "selection bar drag from above through both tables cuts both");
    assert!(!h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body).contains("Intro"));
}
