use craft::behavior::editor::EditorInput;
use craft::behavior::intent::{MoveMods, NavMove};
use wordcraft_layout::hit::page_lines;

use super::pages::page_render_options;
use super::story::dims_body;
use super::{Color32, DocLayout, Hash, Hasher, PageBody, PlacedPage, Point, Pos, Pos2, StoryRef, ToolPass, WordApp, json, pos2};

/// Caret position on screen.
pub fn caret_screen(app: &mut WordApp) -> Option<(Pos2, f32)> {
    let l = app.session.layout();
    let c = l.caret_on(&app.session.sel.focus, app.session.page_hint)?;
    let placed = app.canvas.shown.pages.iter().find(|pl| pl.page == c.page)?;
    let p = placed.to_screen(craft::behavior::kurbo::Point::new(f64::from(c.x), f64::from(c.top)));
    Some((p, c.height.max(c.width) * placed.scale as f32))
}

/// The document position under screen point `p`, from the last pass's page placement.
pub fn pos_from_screen(app: &mut WordApp, p: Pos2) -> Option<Pos> {
    let (page, x, y) = super::input::page_of(&app.canvas.shown.pages, p)?;
    let story = app.session.sel.focus.story;
    app.session.layout().hit(page, x, y, story)
}

/// Page Up and Page Down step from the caret, which the wheel, a zoom or a resized window can leave outside the window.
/// Such a caret comes to the text in the middle of the window before the key runs, so the press goes on from what is on
/// screen and not from the page the caret was left on (#11755).
pub(super) fn bring_caret_for_page_key(app: &mut WordApp, body: &PageBody<'_>, pass: &ToolPass) {
    // Only the key alone: with Shift it extends the selection from its end, with Ctrl it finds the next match from there.
    // And only as the pass's first input: after another one the caret is where that put it.
    let Some(EditorInput::Move(key @ (NavMove::PageUp | NavMove::PageDown), MoveMods::PLAIN)) = pass.editor_input.first() else { return };
    // A header, a note or a text box does not go on in the window. In column mode the key extends the block from its end too;
    // any other block ends with the key, as a selection does. KeyTips and an equation keep their keys, and a caret that a
    // command has just moved has the view following it.
    if app.session.sel.focus.story != StoryRef::Body
        || app.session.column_mode
        || app.keytips_active
        || app.session.math.is_some()
        || app.canvas.scroll_to_caret
    {
        return;
    }
    let layout = app.session.layout();
    let Some(caret) = layout.caret_on(&app.session.sel.focus, app.session.page_hint) else { return };
    let window = body.view.rect;
    let in_window = |placed: &PlacedPage| {
        let y = |at: f32| placed.to_screen(Point::new(0.0, f64::from(at))).y;
        placed.page == caret.page && y(caret.top + caret.height) > window.min.y && y(caret.top) < window.max.y
    };
    if body.pages.iter().any(in_window) {
        return;
    }
    let middle = window.center().y;
    let away = |placed: &PlacedPage| (placed.rect.min.y - middle).max(middle - placed.rect.max.y);
    let Some(nearest) = body.pages.iter().min_by(|a, b| away(a).total_cmp(&away(b))) else { return };
    // Of pages side by side Page Down starts on the last and Page Up on the first, so the press leaves their row. The pages
    // of a row have their tops at one height, whatever their own heights are.
    let in_row = |placed: &&PlacedPage| (placed.rect.min.y - nearest.rect.min.y).abs() < 1.0;
    let down = *key == NavMove::PageDown;
    let placed = if down { body.pages.iter().rev().find(in_row) } else { body.pages.iter().find(in_row) };
    let Some(placed) = placed else { return };
    let middle = placed.to_page(pos2(0.0, middle)).y as f32;
    // The text on `page` nearest the middle, or the first line under a repeated table heading: in that heading the caret would
    // be on the table's first page.
    let text_on = |page: usize| {
        let laid = layout.pages.get(page)?;
        // The place at height `y`, if the caret stands on this page there.
        let stands = |y: f32| {
            let at = layout.hit(page, caret.x, y, StoryRef::Body)?;
            (layout.caret_on(&at, page)?.page == page).then(|| json!({"page": page, "x": caret.x, "y": y}))
        };
        // The middle counted from this page's top, with the pages one under the other.
        let y = middle + laid.h * (placed.page as f32 - page as f32);
        stands(y).or_else(|| page_lines(laid, StoryRef::Body).iter().find_map(|line| stands(line.top + 1.0)))
    };
    // A page can be without text, as the one that a section starting on an odd page leaves before it. Then comes the next page
    // the key's way that has some, and if none has, the nearest one the other way.
    let (before, after) = ((0..placed.page).rev(), placed.page + 1..layout.pages.len());
    let place = text_on(placed.page).or_else(|| if down { after.chain(before).find_map(text_on) } else { before.chain(after).find_map(text_on) });
    let Some(place) = place else { return };
    // Part of the key press: a macro being recorded takes the key alone.
    let recording = app.session.recording.take();
    let _ = app.session.run("caret.set", &place);
    app.session.recording = recording;
}

/// The caret colour that shows against `bg`: black or white, whichever contrasts more (WCAG
/// contrast ratio), as Word's caret inverts what lies under it (#299). A white caret on white
/// paper, or a black one on a dark page colour or highlight, would vanish.
pub(crate) fn caret_contrast(bg: wordcraft_doc::props::Rgb) -> Color32 {
    let lin = |v: u8| {
        let c = v as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    let l = 0.2126 * lin(bg.0) + 0.7152 * lin(bg.1) + 0.0722 * lin(bg.2);
    // Contrast with black (l + 0.05) / 0.05 against with white 1.05 / (l + 0.05).
    if (l + 0.05) * (l + 0.05) >= 0.05 * 1.05 { Color32::BLACK } else { Color32::WHITE }
}

/// The input method's cursor in its composition, in chars: the end of the range it reports, or the
/// end of the composition when it reports none. The range comes from the OS: it is clamped to the text.
pub(super) fn preedit_cursor_chars(text: &str, range: Option<&std::ops::Range<usize>>) -> usize {
    let n = text.chars().count();
    range.map_or(n, |r| r.end.min(n))
}

/// The caret colour at page point (`x`, `y`) of page `page`: [`caret_contrast`] of the paper,
/// shading or highlight there. Cached until the layout, the view or the point changes, so the
/// blink doesn't rebuild the page's draw list every frame.
pub(super) fn caret_color_at(
    app: &mut WordApp,
    layout: &std::sync::Arc<DocLayout>,
    page: usize,
    x: f32,
    y: f32,
    view: u64,
    dim_body: bool,
) -> Color32 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (std::sync::Arc::as_ptr(layout) as usize, page, x.to_bits(), y.to_bits(), view).hash(&mut h);
    let key = h.finish();
    if let Some((k, c)) = app.canvas.caret_bg
        && k == key
    {
        return c;
    }
    let Some(p) = layout.pages.get(page) else { return Color32::BLACK };
    let bg = wordcraft_render::background_at(&app.session.doc, p, &page_render_options(app, dim_body), x, y);
    let c = caret_contrast(bg);
    app.canvas.caret_bg = Some((key, c));
    c
}

/// The caret colour at page point (`x`, `y`) of page `page`, uncached: for a caret drawn while
/// dragging, such as an inline picture's insertion cursor.
pub(crate) fn caret_color_on(app: &WordApp, layout: &DocLayout, page: usize, x: f32, y: f32) -> Color32 {
    let Some(p) = layout.pages.get(page) else { return Color32::BLACK };
    caret_contrast(wordcraft_render::background_at(&app.session.doc, p, &page_render_options(app, dims_body(app, layout)), x, y))
}
