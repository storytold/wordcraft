//! The bar under the ribbon when the document has pictures too large to show within the picture
//! memory limit (File › Options › Advanced): "2 pictures are too large to show." with Reduce them
//! to show (`picture.reduce`, each to the size that shows), Raise the limit… (when the highest
//! limit would show them all) and a close button that hides it until the document is reopened.
//! It is announced through the live region when it appears.

use std::collections::HashSet;

use craft::theme::variant::Tone;
use craft::ui::contract::{BodyCx, Props as _, Show as _};
use craft::ui::notices::{Notice, NoticeAction};
use egui::Ui;
use serde_json::json;

use crate::WordApp;

/// What the bar knows of the shown document.
#[derive(Default)]
pub(crate) struct Runtime {
    /// What the count was taken for: the document, its pictures' data, the limit and its edit.
    key: Option<(u64, usize, u64, u64)>,
    /// Pictures too large to show, and whether raising the limit would show them all.
    count: usize,
    raisable: bool,
    /// Documents whose bar was closed.
    dismissed: HashSet<u64>,
    /// The document and count last announced.
    announced: Option<(u64, usize)>,
}

/// Counts again when the document, its pictures' data or the limit changed, or, while there is
/// something to show, after any edit (a deleted or reset picture). Typing in a document with
/// nothing to show reads no picture.
fn refresh(app: &mut WordApp) {
    let s = &app.session;
    let key = (s.document_id(), s.doc.media.len(), wordcraft_geom::decode_budget(), s.rev());
    let rt = &app.too_large_rt;
    let stale = match rt.key {
        None => true,
        Some(k) => (k.0, k.1, k.2) != (key.0, key.1, key.2) || (rt.count > 0 && k.3 != key.3),
    };
    if !stale {
        return;
    }
    let pictures = wordcraft_engine::cmd::objects::too_large_pictures(s);
    let raisable = pictures.iter().all(|(_, _, f)| f.raisable);
    let rt = &mut app.too_large_rt;
    (rt.key, rt.count, rt.raisable) = (Some(key), pictures.len(), raisable);
}

/// Whether the bar shows for the shown document: the `tooLargePictures` slot is visible only then.
pub(crate) fn offer(app: &mut WordApp) -> bool {
    if !app.has_document() {
        return false;
    }
    refresh(app);
    app.too_large_rt.count > 0 && !app.too_large_rt.dismissed.contains(&app.session.document_id())
}

fn message(count: usize) -> String {
    if count == 1 {
        tl!("1 picture is too large to show.").to_string()
    } else {
        crate::i18n::fmt(tl!("{count} pictures are too large to show."), &[("count", &count.to_string())]).to_string()
    }
}

/// The bar.
pub(crate) fn bar(ui: &mut Ui, _cx: &mut BodyCx<'_>, app: &mut WordApp) {
    if !offer(app) {
        return;
    }
    let (document, count, raisable) = (app.session.document_id(), app.too_large_rt.count, app.too_large_rt.raisable);
    let text = message(count);
    if app.too_large_rt.announced != Some((document, count)) {
        app.too_large_rt.announced = Some((document, count));
        crate::announce::say(app, text.clone());
    }
    let mut notice =
        Notice::new(Tone::Warn, text).dismiss().id_salt("tooLargePictures").action(NoticeAction::new(tl!("Reduce them to show").to_string()));
    if raisable {
        notice = notice.action(NoticeAction::new(tl!("Raise the limit…").to_string()));
    }
    let out = notice.show(ui);
    match out.action {
        Some(0) => match app.run("picture.reduce", json!({"fit": true, "target": "tooLarge"})) {
            Ok(r) => {
                let done = r["reduced"].as_array().map_or(0, Vec::len).to_string();
                crate::announce::say(app, crate::i18n::fmt(tl!("Pictures reduced to show: {count}"), &[("count", &done)]).to_string());
            }
            Err(e) => app.status(e),
        },
        Some(1) => {
            if let Err(e) = app.run("file.options", json!({"pane": "advanced"})) {
                app.status(e);
            }
        }
        _ => {}
    }
    if out.dismissed {
        app.too_large_rt.dismissed.insert(document);
    }
}
