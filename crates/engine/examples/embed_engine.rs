//! A small Rust front end without a window. Run with
//! `cargo run --locked -p wordcraft-engine --example embed_engine`.

use serde_json::json;
use wordcraft_engine::doc::{Document, StoryRef};
use wordcraft_engine::{Session, io, render};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut session = Session::new(Document::from_text("Café hours"));
    let pixels_per_point = 1.5;

    // Simulate a click at the end of the line. A window would supply page-relative
    // pixel coordinates after accounting for the page origin and scrolling.
    let layout = session.layout();
    let end = layout.caret(&session.doc.end_of(StoryRef::Body)).ok_or("no caret on the page")?;
    let x = end.x * pixels_per_point;
    let y = (end.top + end.height / 2.0) * pixels_per_point;
    let hit = layout.hit(end.page, x / pixels_per_point, y / pixels_per_point, StoryRef::Body).ok_or("no text at the click")?;
    session.run("caret.set", &json!({"pos": hit}))?;

    // Keep the session across events so the selection and undo history survive.
    session.run("text.insert", &json!({"text": " have changed"}))?;
    session.run("edit.undo", &json!({}))?;
    if session.doc.plain_text(StoryRef::Body) != "Café hours" {
        return Err("undo did not restore the original text".into());
    }
    session.run("edit.redo", &json!({}))?;

    // The old layout describes the page before the edit. Paint from the current one.
    let layout = session.layout();
    let caret = layout.caret(&session.sel.focus).ok_or("no caret after editing")?;
    let page = layout.pages.get(caret.page).ok_or("missing caret page")?;
    let image = render::render_page(&session.doc, page, pixels_per_point, &render::RenderOptions::default());
    println!("Page {} is {} × {} pixels", caret.page + 1, image.width, image.height);

    // The host owns storage. The name chooses the codec and no file is written.
    let bytes = io::save_bytes("hours.docx", &session.doc)?;
    let reopened = io::open_bytes("hours.docx", &bytes)?;
    let text = reopened.plain_text(StoryRef::Body);
    if text != "Café hours have changed" {
        return Err("unexpected text after editing and reopening the document".into());
    }
    println!("{text}");
    Ok(())
}
