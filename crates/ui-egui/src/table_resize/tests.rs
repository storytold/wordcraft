use super::*;
// Frames go through the app's own input hook (`embed::before_input`), as in the app: the runtime's hit sizes and
// the command catalog come from it, and without them the thin border parts are never hit.
use crate::test_harness::AppFrames as _;

pub(crate) type H = egui_kittest::Harness<'static, WordApp>;

/// The whole window with a 2×3 table whose first cell's text is selected, and a clipboard that a test can read.
pub(crate) fn table_window() -> H {
    table_window_stepping(0.25)
}

/// The same, each step `dt` seconds apart (short enough for a double-click: 1/60).
pub(crate) fn table_window_stepping(dt: f32) -> H {
    table_window_with(dt, crate::test_harness::install_spec())
}

pub(crate) fn table_window_with(dt: f32, spec: craft::ui::InstallSpec) -> H {
    use craft::platform::clipboard::{Clipboard, MemoryClipboard};
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    a.run("text.insert", json!({"text": "Product"})).unwrap();
    a.run("select.text", json!({"text": "Product"})).unwrap();
    let spec = move || spec.clipboard(Clipboard::new(MemoryClipboard::default()));
    let mut h = crate::test_harness::builder_with(spec).with_size(egui::vec2(1440.0, 900.0)).with_step_dt(dt).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    for _ in 0..6 {
        h.app_frame();
    }
    h
}

/// Cell (`row`, `cell`)'s rect in page points.
pub(crate) fn cell(h: &mut H, row: usize, cell: usize) -> wordcraft_geom::Rect {
    h.state_mut().session.layout().pages[0]
        .items
        .iter()
        .find_map(|it| match it {
            wordcraft_layout::Placed::Cell { rect, row: r, cell: c, .. } if *r == row && *c == cell => Some(*rect),
            _ => None,
        })
        .unwrap()
}

pub(crate) fn screen(h: &mut H, x: f32, y: f32) -> Pos2 {
    crate::canvas::page_to_screen(h.state_mut(), 0, x, y).unwrap()
}

/// A primary button event carrying the modifiers held, as platforms send it.
pub(crate) fn button(h: &H, at: Pos2, pressed: bool) {
    let modifiers = h.ctx.input(|i| i.modifiers);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
}

pub(crate) fn steps(h: &mut H, n: usize) {
    for _ in 0..n {
        h.app_frame();
    }
}

/// Held by a test while its harness renders through wgpu: two devices drawing at once crash
/// Windows' software rasterizer (WARP, `d3d10warp.dll`), which is what a machine without a GPU
/// or a remote session gets, so those tests take turns.
pub(crate) fn gpu_turn() -> std::sync::MutexGuard<'static, ()> {
    static GPU: std::sync::Mutex<()> = std::sync::Mutex::new(());
    GPU.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The system cursor the last pass settled on, `None` for the default arrow or a painted cursor.
fn resize_cursor_now(h: &H) -> Option<CursorIcon> {
    match craft::ui::runtime::cursor::current(&h.ctx) {
        Some(craft::behavior::Cursor::System(icon)) => Some(icon),
        _ => None,
    }
}

/// A real mouse drag of a column border: the resize arrow on hover, a preview and no change
/// while dragging, then one undo step on release, the selection untouched.
#[test]
fn dragging_a_column_border_with_the_mouse_is_one_undo_step() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    let sel = h.state().session.sel.clone();
    let depth = h.state().session.undo_depth();
    let start = screen(&mut h, a.right(), a.y + a.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    assert_eq!(resize_cursor_now(&h), Some(CursorIcon::ResizeColumn), "the resize arrow over the border");
    button(&h, start, true);
    h.app_frame();
    // 30 page points to the right, in a few moves.
    let end = screen(&mut h, a.right() + 30.0, a.y + a.h / 2.0);
    for k in 1..=5 {
        h.event(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 5.0)));
        h.app_frame();
    }
    assert!(h.state().canvas.table_resize.is_some(), "a drag is in progress");
    assert_eq!(h.state().session.undo_depth(), depth, "nothing is written while dragging");
    assert_eq!(cell(&mut h, 0, 0), a, "the table waits for the release");
    button(&h, end, false);
    steps(&mut h, 3);
    assert!(h.state().canvas.table_resize.is_none());
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step for the drag");
    let (a1, b1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    assert!((a1.w - (a.w + 30.0)).abs() < 1.0, "{a:?} → {a1:?}");
    assert!((b1.w - (b.w - 30.0)).abs() < 1.0, "{b:?} → {b1:?}");
    assert_eq!(h.state().session.sel, sel, "the selection is kept");
    assert!(h.state_mut().session.undo());
    assert_eq!(cell(&mut h, 0, 0), a);
}

/// #1738: releasing a column-border drag leaves the view where it is, not scrolled back to
/// the caret; typing afterwards still follows the caret.
#[test]
fn dragging_a_column_border_keeps_the_view_where_it_is() {
    let mut h = table_window();
    let a = cell(&mut h, 0, 0);
    let start = screen(&mut h, a.right(), a.y + a.h / 2.0);
    let end = screen(&mut h, a.right() + 30.0, a.y + a.h / 2.0);
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    button(&h, start, true);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    steps(&mut h, 2);
    h.state_mut().canvas.scroll_to_caret = false;
    let depth = h.state().session.undo_depth();
    button(&h, end, false);
    h.app_frame();
    assert_eq!(h.state().session.undo_depth(), depth + 1, "the drag was applied");
    assert!(!h.state().canvas.scroll_to_caret, "the resize scrolled to the caret");
    h.state_mut().run("text.insert", json!({"text": "x"})).unwrap();
    assert!(h.state().canvas.scroll_to_caret, "typing still brings the caret into view");
}

/// The access node of the framework ruler's marker or splitter named `label` nearest to screen point `near`: the
/// rect a user grabs.
fn ruler_marker(h: &H, label: &str, near: Pos2) -> Rect {
    use egui_kittest::kittest::Queryable;
    h.query_all_by_label(label).map(|n| n.rect()).min_by(|p, q| p.center().distance(near).total_cmp(&q.center().distance(near))).expect(label)
}

/// A real mouse drag from `from` to `to` (screen points), in a few moves.
fn drag(h: &mut H, from: Pos2, to: Pos2) {
    h.event(egui::Event::PointerMoved(from));
    h.app_frame();
    button(h, from, true);
    h.app_frame();
    for k in 1..=5 {
        h.event(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 5.0)));
        h.app_frame();
    }
    button(h, to, false);
    steps(h, 3);
}

/// #49: with the caret in the table, a column marker on the horizontal ruler drags its border,
/// in one undo step; only the column left of it changes and the columns right of it move
/// along, as on Word's ruler. The marker follows the drag.
#[test]
fn a_column_marker_on_the_ruler_moves_the_columns_right_of_it() {
    let mut h = table_window();
    let (a, b, c) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    let depth = h.state().session.undo_depth();
    let near = screen(&mut h, a.right(), a.y);
    let start = ruler_marker(&h, "Table Column Width", near).center();
    assert!((start.x - near.x).abs() < 0.5, "a marker over the first column border");
    let end = start + egui::vec2(screen(&mut h, a.right() + 30.0, a.y).x - near.x, 0.0);
    // The framework ruler snaps a dragged marker to its step; Alt drags it free, so the border lands where the pointer is.
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    for k in 1..=5 {
        h.event(egui::Event::PointerMoved(start + (end - start) * (k as f32 / 5.0)));
        h.app_frame();
    }
    // The pointer stays put for two more frames: the framework's marker (and its access node) settle on the pointer's
    // last position a frame after it arrives.
    steps(&mut h, 2);
    assert!((ruler_marker(&h, "Table Column Width", end).center().x - end.x).abs() < 1.0, "the marker follows the pointer");
    assert_eq!(h.state().session.undo_depth(), depth, "nothing is written while dragging");
    button(&h, end, false);
    steps(&mut h, 3);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step for the drag");
    let (a1, b1, c1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    assert!((a1.w - (a.w + 30.0)).abs() < 1.0, "{a:?} → {a1:?}");
    assert!((b1.w - b.w).abs() < 0.5 && (c1.w - c.w).abs() < 0.5, "the columns right of it keep their widths");
    assert!((c1.right() - (c.right() + 30.0)).abs() < 1.0, "and move along, so the table is wider");
}

/// The first internal ruler marker of a row whose first cell spans two columns still
/// drags the grid line at the right of that merged cell (#8787).
#[test]
fn dragging_the_ruler_marker_after_a_merged_cell_resizes_its_grid_column() {
    let mut h = table_window();
    for c in 0..2 {
        let rect = cell(&mut h, 0, c);
        h.state_mut().run("caret.set", json!({"page": 0, "x": rect.x + rect.w / 2.0, "y": rect.y + rect.h / 2.0, "extend": c != 0})).unwrap();
    }
    h.state_mut().run("table.merge", json!({})).unwrap();
    let merged = cell(&mut h, 0, 0);
    let y = merged.y + merged.h / 2.0;
    h.state_mut().run("caret.set", json!({"page": 0, "x": merged.x + merged.w / 2.0, "y": y})).unwrap();
    steps(&mut h, 2);

    let focus = &h.state().session.sel.focus;
    let (path, row, _) = focus.path.cell().unwrap();
    assert_eq!(row, 0, "the ruler must follow the merged row");
    let story = focus.story;
    let grid = |h: &H| h.state().session.doc.table(story, &path).unwrap().grid.clone();
    let before = grid(&h);
    let mut expected: [f32; 3] = std::array::from_fn(|c| cell(&mut h, 1, c).w);
    let delta = 18.0;
    expected[1] += delta;
    let depth = h.state().session.undo_depth();

    let layout = h.state_mut().session.layout();
    let row = super::ruler_row(h.state(), &layout, 0).unwrap();
    assert_eq!(row.borders.iter().map(|&(line, _)| line).collect::<Vec<_>>(), [0, 2, 3]);
    let at = (merged.right(), y);
    let to = (at.0 + delta, y);
    let mods = super::mods_now(&h.ctx);
    // Using the first internal marker's ordinal instead of its grid line drops the drag.
    assert!(super::ruler_params(h.state_mut(), &layout, 0, Edge::Column(1), at, to, mods).is_none());

    let near = screen(&mut h, at.0, y);
    let start = ruler_marker(&h, "Table Column Width", near).center();
    assert!((start.x - near.x).abs() < 0.5, "the marker is at the merged cell's right border");
    let end = start + egui::vec2(screen(&mut h, to.0, y).x - near.x, 0.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    drag(&mut h, start, end);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));

    assert_eq!(h.state().session.undo_depth(), depth + 1, "the drag commits one resize");
    let after = grid(&h);
    assert_eq!(after.len(), expected.len());
    for (column, (actual, expected)) in after.into_iter().zip(expected).enumerate() {
        assert!((actual - expected).abs() < 1.0, "column {column}: expected {expected}, got {actual}");
    }
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(grid(&h), before, "Undo restores all three original grid widths");
    assert_eq!(h.state().session.undo_depth(), depth);
}

/// With Shift a column marker on the ruler works the other way round, as on Word's ruler: the
/// neighbour on the right makes up the difference, so the table keeps its width.
#[test]
fn a_shift_drag_on_the_ruler_trades_width_with_the_neighbour() {
    let mut h = table_window();
    let (a, b, c) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    let near = screen(&mut h, a.right(), a.y);
    let start = ruler_marker(&h, "Table Column Width", near).center();
    let end = start + egui::vec2(screen(&mut h, a.right() + 30.0, a.y).x - near.x, 0.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
    drag(&mut h, start, end);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let (a1, b1, c1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    assert!((a1.w - (a.w + 30.0)).abs() < 1.0, "{a:?} → {a1:?}");
    assert!((b1.w - (b.w - 30.0)).abs() < 1.0, "{b:?} → {b1:?}");
    assert!((c1.w - c.w).abs() < 0.5 && (c1.right() - c.right()).abs() < 1.0, "the table keeps its width");
}

/// #49: a row marker on the vertical ruler drags that row's bottom border: the row gets taller,
/// in one undo step.
#[test]
fn a_row_marker_on_the_ruler_sets_the_row_height() {
    let mut h = table_window();
    let a = cell(&mut h, 0, 0);
    let depth = h.state().session.undo_depth();
    let near = screen(&mut h, a.x, a.bottom());
    let start = ruler_marker(&h, "Table Row Border", near).center();
    assert!((start.y - near.y).abs() < 0.5, "a marker at the first row's bottom");
    let end = start + egui::vec2(0.0, screen(&mut h, a.x, a.bottom() + 20.0).y - near.y);
    // Alt drags the grip free of the ruler's snap step, so the row grows by exactly the drag.
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    drag(&mut h, start, end);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step for the drag");
    let a1 = cell(&mut h, 0, 0);
    assert!((a1.h - (a.h + 20.0)).abs() < 1.0, "{a:?} → {a1:?}");
}

/// #49: in a cell the ruler's indents are the cell's: the left-indent marker sits where the
/// cell's text starts (its box less its margins), and dragging it 18 points indents the
/// paragraph 18 points.
#[test]
fn in_a_cell_the_ruler_measures_indents_from_its_text() {
    let mut h = table_window();
    let b = cell(&mut h, 0, 1);
    // Into the second cell: its text starts far from the page's left margin.
    let inside = screen(&mut h, b.x + b.w / 2.0, b.y + b.h / 2.0);
    h.event(egui::Event::PointerMoved(inside));
    h.app_frame();
    button(&h, inside, true);
    h.app_frame();
    button(&h, inside, false);
    steps(&mut h, 3);
    assert_eq!(h.state().session.sel.focus.path.cell().map(|(_, r, cl)| (r, cl)), Some((0, 1)));
    let layout = h.state_mut().session.layout();
    // PLAN: assumed `crate::canvas::rulers::text_area(app: &WordApp, layout: &DocLayout, page: usize) -> Option<(f32, f32)>` (canvas-w15)
    let (left, w): (f32, f32) = crate::canvas::rulers::text_area(h.state(), &layout, 0).unwrap();
    assert!((left - (b.x + 5.4)).abs() < 0.01 && (w - (b.w - 10.8)).abs() < 0.01, "the cell less its margins: {left}, {w}");
    // The left-indent marker is at the text's start, found through its access node.
    let near = screen(&mut h, left, b.y);
    let marker = ruler_marker(&h, "Hanging Indent", near).center();
    assert!((marker.x - near.x).abs() < 1.0, "the indent marker sits at the cell text's start");
    let start = marker;
    let end = start + egui::vec2(screen(&mut h, left + 18.0, b.y).x - near.x, 0.0);
    drag(&mut h, start, end);
    let focus = h.state().session.sel.focus.clone();
    assert_eq!(h.state().session.doc.para_at(&focus).and_then(|p| p.props.indent_left), Some(18.0));
}

/// With Ctrl held, the change of a dragged column border is shared by the columns right of
/// it, so the table keeps its width.
#[test]
fn a_ctrl_drag_shares_the_change_among_the_columns_right_of_it() {
    let mut h = table_window();
    let (a, b, c) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    drag(&mut h, start, end);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let (a1, b1, c1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1), cell(&mut h, 0, 2));
    assert!((a1.w - (a.w + 30.0)).abs() < 1.0, "{a:?} → {a1:?}");
    assert!((b1.w - (b.w - 15.0)).abs() < 1.0 && (c1.w - (c.w - 15.0)).abs() < 1.0, "{b1:?} {c1:?}");
    assert!((c1.right() - c.right()).abs() < 1.0, "the table keeps its width");
}

/// #10118: a drag of a column border leaves the keyboard on the page, so what is typed next goes on in the text.
#[test]
fn typing_goes_on_after_a_column_border_drag() {
    let mut h = table_window();
    h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
    let a = cell(&mut h, 0, 0);
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
    drag(&mut h, start, end);
    assert!(cell(&mut h, 0, 0).w > a.w, "the column is wider");
    h.event(egui::Event::Text("s".into()));
    h.app_frame();
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert_eq!(text.split('\t').next(), Some("Products"));
}

/// #10118: text typed while a border is held ends the drag with its preview, so the release does not look the border
/// up again in the changed document. The text goes in, and the release changes no width.
#[test]
fn typing_while_a_border_is_held_ends_the_drag() {
    let mut h = table_window();
    h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
    let a = cell(&mut h, 0, 0);
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    button(&h, start, true);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    steps(&mut h, 2);
    assert!(h.state().canvas.table_resize.is_some(), "a drag is in progress");
    h.event(egui::Event::Text("s".into()));
    h.app_frame();
    assert!(h.state().canvas.table_resize.is_none(), "the typed text ended the drag");
    let text = h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body);
    assert!(text.contains('s'), "the text went in");
    let depth = h.state().session.undo_depth();
    button(&h, end, false);
    steps(&mut h, 3);
    assert_eq!(h.state().session.undo_depth(), depth, "the release applied no resize");
}

/// #10118: Tab, Shift+Tab, an arrow key or Select All while a border is held ends the drag too: each can move the
/// selection, which picks the rows the release resizes, and Tab in the last cell adds a row.
#[test]
fn a_key_that_moves_the_selection_while_a_border_is_held_ends_the_drag() {
    use egui::{Key, Modifiers};
    for (modifiers, key) in
        [(Modifiers::NONE, Key::Tab), (Modifiers::SHIFT, Key::Tab), (Modifiers::NONE, Key::ArrowDown), (Modifiers::COMMAND, Key::A)]
    {
        let mut h = table_window();
        h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
        let a = cell(&mut h, 0, 0);
        let y = a.y + a.h / 2.0;
        let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
        h.event(egui::Event::PointerMoved(start));
        steps(&mut h, 2);
        button(&h, start, true);
        h.app_frame();
        h.event(egui::Event::PointerMoved(end));
        steps(&mut h, 2);
        assert!(h.state().canvas.table_resize.is_some(), "a drag is in progress");
        h.key_press_modifiers(modifiers, key);
        h.app_frame();
        assert!(h.state().canvas.table_resize.is_none(), "{modifiers:?} {key:?} ended the drag");
        button(&h, end, false);
        steps(&mut h, 3);
        assert_eq!(cell(&mut h, 0, 0).w, a.w, "{modifiers:?} {key:?}: the release applied no resize");
    }
}

/// #10118: one pass can bring the key and the release, and the borders take the release first. Tab before it still ends
/// the drag; Tab after it leaves the resize as it was made.
#[test]
fn tab_and_the_release_of_a_border_in_one_pass_count_in_their_order() {
    for tab_first in [true, false] {
        let mut h = table_window();
        let a = cell(&mut h, 0, 0);
        let y = a.y + a.h / 2.0;
        let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
        h.event(egui::Event::PointerMoved(start));
        steps(&mut h, 2);
        button(&h, start, true);
        h.app_frame();
        h.event(egui::Event::PointerMoved(end));
        steps(&mut h, 2);
        let modifiers = egui::Modifiers::NONE;
        let mut batch = [
            egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers },
            egui::Event::PointerButton { pos: end, button: egui::PointerButton::Primary, pressed: false, modifiers },
        ];
        if !tab_first {
            batch.reverse();
        }
        // Not through `event`, which runs a frame for each.
        h.input_mut().events.extend(batch);
        steps(&mut h, 3);
        assert_eq!(cell(&mut h, 0, 0).w > a.w, !tab_first, "Tab first: {tab_first}");
    }
}

/// #10118: a border drag ended by a key still leaves the press held; its release clears it, so the next border drag
/// starts and resizes.
#[test]
fn a_border_drag_starts_after_a_key_ended_the_held_one() {
    let mut h = table_window();
    h.state_mut().run("select.collapse", json!({"end": true})).unwrap();
    let a = cell(&mut h, 0, 0);
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    button(&h, start, true);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    steps(&mut h, 2);
    h.key_press_modifiers(egui::Modifiers::NONE, egui::Key::Tab);
    h.app_frame();
    assert!(h.state().canvas.table_resize.is_none(), "Tab ended the drag");
    steps(&mut h, 2);
    button(&h, end, false);
    steps(&mut h, 3);
    assert_eq!(cell(&mut h, 0, 0).w, a.w, "the release applied no resize");
    let a = cell(&mut h, 0, 0);
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 30.0, y));
    drag(&mut h, start, end);
    assert!(cell(&mut h, 0, 0).w > a.w + 20.0, "the next border drag resized the column");
}

/// The table's left edge, under the resize arrow just outside it, drags the table in; the
/// first column makes up the difference. The horizontal ruler has a marker on it too.
#[test]
fn the_left_edge_drags_the_table_in_and_has_a_ruler_marker() {
    let mut h = table_window();
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.x - 1.5, y), screen(&mut h, a.x + 20.0, y));
    h.event(egui::Event::PointerMoved(start));
    steps(&mut h, 2);
    assert_eq!(resize_cursor_now(&h), Some(CursorIcon::ResizeColumn), "the resize arrow on the left edge");
    drag(&mut h, start, end);
    let (a1, b1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    assert!((a1.x - (a.x + 21.5)).abs() < 1.0 && (a1.right() - a.right()).abs() < 0.5, "{a:?} → {a1:?}");
    assert!((b1.x - b.x).abs() < 0.5 && (b1.w - b.w).abs() < 0.5, "{b:?} → {b1:?}");
    let near = screen(&mut h, a1.x, a1.y);
    let marker = ruler_marker(&h, "Table Column Width", near).center();
    assert!((marker.x - near.x).abs() < 0.5, "a marker on the left edge");
    let back = marker - egui::vec2(near.x - screen(&mut h, a.x, a1.y).x, 0.0);
    drag(&mut h, marker, back);
    assert!((cell(&mut h, 0, 0).x - a.x).abs() < 1.0, "the marker drags it back out");
}

/// The corner handle's resize arrow runs out from the corner it is at: the bottom-right one, or a
/// right-to-left table's bottom-left one.
#[test]
fn the_handles_arrow_runs_out_from_its_corner() {
    let mut h = table_window();
    let handle = table_resize::HANDLE / 2.0 + 1.0;
    let a = cell(&mut h, 1, 2);
    let at = screen(&mut h, a.right() + handle, a.bottom() + handle);
    h.event(egui::Event::PointerMoved(at));
    steps(&mut h, 2);
    let ltr = resize_cursor_now(&h);
    assert!(ltr.is_some(), "an arrow over the handle");
    h.state_mut().run("table.rtl", json!({"value": true})).unwrap();
    steps(&mut h, 2);
    // Now the last cell is drawn on the left.
    let a = cell(&mut h, 1, 2);
    let at = screen(&mut h, a.x - handle, a.bottom() + handle);
    h.event(egui::Event::PointerMoved(at));
    steps(&mut h, 2);
    let rtl = resize_cursor_now(&h);
    assert!(rtl.is_some() && rtl != ltr, "the other diagonal: {ltr:?}, {rtl:?}");
}

/// A cell selected with a click along its left edge: dragging its right border with the
/// mouse moves it in that cell's row only (#962).
#[test]
fn a_selected_cells_border_drags_in_its_row_only() {
    let mut h = table_window();
    let (above, b, c) = (cell(&mut h, 0, 1), cell(&mut h, 1, 1), cell(&mut h, 1, 2));
    let y = b.y + b.h / 2.0;
    let at = screen(&mut h, b.x + 4.5, y);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    button(&h, at, true);
    h.app_frame();
    button(&h, at, false);
    steps(&mut h, 2);
    assert_eq!(h.state().session.cell_range().map(|r| (r.rows, r.cols)), Some(((1, 1), (1, 1))), "the cell is selected");
    let (start, end) = (screen(&mut h, b.right(), y), screen(&mut h, b.right() + 30.0, y));
    drag(&mut h, start, end);
    let (b1, c1) = (cell(&mut h, 1, 1), cell(&mut h, 1, 2));
    assert!((b1.w - (b.w + 30.0)).abs() < 1.0 && (c1.w - (c.w - 30.0)).abs() < 1.0, "{b1:?} {c1:?}");
    assert!((cell(&mut h, 0, 1).right() - above.right()).abs() < 0.5, "the first row keeps its border");
}

/// Clicks inside a cell still place the caret (the border doesn't steal them), and Esc drops a
/// drag without changing anything.
#[test]
fn clicks_in_cells_still_move_the_caret_and_esc_cancels_a_drag() {
    let mut h = table_window();
    let c = cell(&mut h, 1, 1);
    let at = screen(&mut h, c.x + c.w / 2.0, c.y + c.h / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    button(&h, at, true);
    h.app_frame();
    button(&h, at, false);
    steps(&mut h, 3);
    let focus = &h.state().session.sel.focus;
    assert_eq!(focus.path.cell().map(|(_, r, cl)| (r, cl)), Some((1, 1)), "the caret went into the clicked cell");
    let table = h.state().session.doc.body.iter().find_map(|b| b.as_table()).cloned();
    let depth = h.state().session.undo_depth();
    let a = cell(&mut h, 0, 0);
    let start = screen(&mut h, a.x + a.w / 2.0, a.bottom());
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    let end = start + egui::vec2(0.0, 40.0);
    h.event(egui::Event::PointerMoved(end));
    h.app_frame();
    assert!(h.state().canvas.table_resize.is_some(), "the row border is being dragged");
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: Default::default() });
    h.app_frame();
    button(&h, end, false);
    steps(&mut h, 3);
    assert_eq!(h.state().session.undo_depth(), depth, "Esc cancelled it");
    assert_eq!(h.state().session.doc.body.iter().find_map(|b| b.as_table()).cloned(), table);
}

/// A double-click on a column border fits the column left of it to its text, the next
/// column keeping its width and moving along (the table narrows, as in Word), in one undo
/// step.
#[test]
fn double_clicking_a_column_border_fits_the_column() {
    let mut h = table_window_stepping(1.0 / 60.0);
    let (a, b) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    let depth = h.state().session.undo_depth();
    let at = screen(&mut h, a.right(), a.y + a.h / 2.0);
    h.event(egui::Event::PointerMoved(at));
    h.app_frame();
    for _ in 0..2 {
        button(&h, at, true);
        h.app_frame();
        button(&h, at, false);
        h.app_frame();
    }
    steps(&mut h, 2);
    let (a1, b1) = (cell(&mut h, 0, 0), cell(&mut h, 0, 1));
    assert!(a1.w < a.w - 40.0, "{a:?} → {a1:?}");
    assert!((b1.w - b.w).abs() < 1.0 && (b1.x - b.x - (a1.w - a.w)).abs() < 1.0, "the next column keeps its width and moves along");
    assert_eq!(h.state().session.undo_depth(), depth + 1, "one undo step");
}

/// The widths Alt shows on the ruler are in the File › Options unit, written the region's way:
/// centimetres with a decimal comma in Brazil, not inches (#5231).
#[test]
fn alt_column_widths_are_in_the_regions_unit() {
    let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    a.session.system_region = wordcraft_engine::Region::from_tag("pt-BR");
    a.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).with_step_dt(0.25).build_ui_state(
        |ui, app: &mut WordApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        a,
    );
    steps(&mut h, 2);
    let a = cell(&mut h, 0, 0);
    let y = a.y + a.h / 2.0;
    let (start, end) = (screen(&mut h, a.right(), y), screen(&mut h, a.right() + 18.0, y));
    h.event(egui::Event::PointerMoved(start));
    h.app_frame();
    button(&h, start, true);
    h.app_frame();
    h.event(egui::Event::PointerMoved(end));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.app_frame();
    let layout = h.state_mut().session.layout();
    let w = super::widths(h.state(), &h.ctx, &layout, 0);
    let want = h.state().session.format_length(w[0].1);
    assert!(want.ends_with(" cm") && want.contains(','), "{want}");
    fn texts(s: &egui::Shape, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            _ => {}
        }
    }
    let mut shown = Vec::new();
    h.output().shapes.iter().for_each(|s| texts(&s.shape, &mut shown));
    assert!(shown.contains(&want), "{want} not among {shown:?}");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    button(&h, end, false);
    h.app_frame();
}

/// A lower-row canvas drag previews the caret row's own borders and Alt widths before
/// committing the same resize. A merged cell spans the dragged line, hiding that line.
#[test]
fn canvas_column_drag_keeps_ruler_feedback_on_caret_row_grid_lines() {
    for merged in [false, true] {
        let mut h = table_window();
        if merged {
            for c in 0..2 {
                let b = cell(&mut h, 0, c);
                h.state_mut().run("caret.set", json!({"page": 0, "x": b.x + b.w / 2.0, "y": b.y + b.h / 2.0, "extend": c != 0})).unwrap();
            }
            h.state_mut().run("table.merge", json!({})).unwrap();
        }
        let first = cell(&mut h, 0, 0);
        h.state_mut().run("caret.set", json!({"page": 0, "x": first.x + first.w / 2.0, "y": first.y + first.h / 2.0})).unwrap();
        steps(&mut h, 2);
        let count = if merged { 2 } else { 3 };
        let mut borders = vec![first.x];
        borders.extend((0..count).map(|c| cell(&mut h, 0, c).right()));
        let (left, right) = (cell(&mut h, 1, 0), cell(&mut h, 1, 1));
        let y = left.y + left.h / 2.0;
        let start = screen(&mut h, left.right(), y);
        let end = screen(&mut h, left.right() + 18.0, y);
        let depth = h.state().session.undo_depth();

        h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
        h.event(egui::Event::PointerMoved(start));
        steps(&mut h, 2);
        button(&h, start, true);
        for (pointer, delta) in [(start, 0.0), (end, 18.0)] {
            h.event(egui::Event::PointerMoved(pointer));
            steps(&mut h, 2);
            assert!(h.state().canvas.table_resize.is_some());
            assert_eq!(h.state().session.sel.focus.path.cell().map(|(_, row, _)| row), Some(0));
            assert_eq!(h.state().session.undo_depth(), depth);
            let expected = |i: usize| borders[i] + if !merged && i == 1 { delta } else { 0.0 };
            for i in 0..borders.len() {
                let at = screen(&mut h, expected(i), first.y);
                let mark = ruler_marker(&h, "Table Column Width", at).center();
                assert!((mark.x - at.x).abs() < 1.0, "merged={merged}, delta={delta}, border {i}: {mark:?} vs {at:?}");
            }
            let layout = h.state_mut().session.layout();
            let widths = super::widths(h.state(), &h.ctx, &layout, 0);
            assert_eq!(widths.len(), count);
            for (i, &(mid, width)) in widths.iter().enumerate() {
                assert!((mid - (expected(i) + expected(i + 1)) / 2.0).abs() < 0.5, "{widths:?}");
                assert!((width - (expected(i + 1) - expected(i))).abs() < 0.5, "{widths:?}");
            }
        }

        button(&h, end, false);
        steps(&mut h, 3);
        assert_eq!(h.state().session.undo_depth(), depth + 1);
        assert!((cell(&mut h, 1, 0).w - (left.w + 18.0)).abs() < 0.5);
        assert!((cell(&mut h, 1, 1).w - (right.w - 18.0)).abs() < 0.5);
        if merged {
            assert!((cell(&mut h, 0, 0).w - first.w).abs() < 0.5);
        }
    }
}

/// Alt while a column border is dragged reports each column's width on the ruler, as it is
/// going to be (#7586).
#[test]
fn alt_shows_the_column_widths_while_dragging() {
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Default::default());
    app.run("insert.table", json!({"rows": 2, "cols": 3})).unwrap();
    let layout = app.session.layout();
    let cell_rect = |c| {
        layout.pages[0]
            .items
            .iter()
            .find_map(|it| match it {
                wordcraft_layout::Placed::Cell { rect, row: 0, cell, .. } if *cell == c => Some(*rect),
                _ => None,
            })
            .unwrap()
    };
    let (a, b) = (cell_rect(0), cell_rect(1));
    let y = a.y + a.h / 2.0;
    let target = table_resize::resize_target(&layout, &app.session.doc, 0, a.right(), y, 1.0).unwrap();
    app.canvas.table_resize = Some(ResizeDrag { page: 0, from: (a.right(), y), to: (a.right() + 18.0, y), target, ruler: false });
    let ctx = egui::Context::default();
    assert!(super::widths(&app, &ctx, &layout, 0).is_empty(), "not without Alt");
    ctx.input_mut(|i| i.modifiers = egui::Modifiers::ALT);
    let w = super::widths(&app, &ctx, &layout, 0);
    assert_eq!(w.len(), 3, "{w:?}");
    assert!((w[0].1 - (a.w + 18.0)).abs() < 0.5 && (w[1].1 - (b.w - 18.0)).abs() < 0.5, "{w:?}");
    app.canvas.table_resize = None;
    assert!(super::widths(&app, &ctx, &layout, 0).is_empty(), "gone with the drag");
}
