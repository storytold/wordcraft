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
    /// Whether any of the document's picture data is too large to show, placed or not (an
    /// original kept for Reset Picture, a picture deleted that undo can bring back).
    media_too_large: bool,
    /// Documents whose bar was closed.
    dismissed: HashSet<u64>,
    /// The document and count last announced.
    announced: Option<(u64, usize)>,
}

/// Counts again when the document, its pictures' data or the limit changed, or, while it holds
/// picture data too large to show, after any edit (a deleted, reset or restored picture). Typing
/// in a document with no such data reads no picture.
fn refresh(app: &mut WordApp) {
    let s = &app.session;
    let budget = wordcraft_geom::decode_budget();
    let key = (s.document_id(), s.doc.media.len(), budget, s.rev());
    let rt = &app.too_large_rt;
    let data_changed = rt.key.is_none_or(|k| (k.0, k.1, k.2) != (key.0, key.1, key.2));
    if !data_changed && (!rt.media_too_large || rt.key.is_some_and(|k| k.3 == key.3)) {
        return;
    }
    let media_too_large = if data_changed {
        s.doc.media.values().any(|b| wordcraft_geom::picture::probe(b).is_ok_and(|p| !p.fits(budget)))
    } else {
        rt.media_too_large
    };
    let pictures = if media_too_large { wordcraft_engine::cmd::objects::too_large_pictures(s) } else { Vec::new() };
    let raisable = pictures.iter().all(|(_, _, f)| f.raisable);
    let rt = &mut app.too_large_rt;
    (rt.key, rt.count, rt.raisable, rt.media_too_large) = (Some(key), pictures.len(), raisable, media_too_large);
}

/// Whether the bar shows for the shown document: the `tooLargePictures` slot is visible only then.
pub(crate) fn offer(app: &mut WordApp) -> bool {
    if !app.has_document() {
        return false;
    }
    refresh(app);
    let shown = app.too_large_rt.count > 0 && !app.too_large_rt.dismissed.contains(&app.session.document_id());
    if !shown {
        // Gone, the bar is announced again when it comes back.
        app.too_large_rt.announced = None;
    }
    shown
}

fn message(count: usize) -> String {
    if count == 1 {
        tl!("1 picture is too large to show.").to_string()
    } else {
        crate::i18n::fmt(tl!("{count} pictures are too large to show."), &[("count", &count.to_string())]).to_string()
    }
}

/// Runs `picture.reduce` with `params` and says what it did, or why not, through the live region
/// (the pictures change away from the focus) and the status bar.
pub(crate) fn reduce(app: &mut WordApp, params: serde_json::Value) {
    let said = match app.run("picture.reduce", params) {
        Ok(r) => summary(&r),
        Err(e) => e.to_string(),
    };
    app.status(said.clone());
    crate::announce::say(app, said);
}

/// What a `picture.reduce` result says: the pictures reduced, then those that weren't and why.
fn summary(r: &serde_json::Value) -> String {
    let list = |k: &str| r[k].as_array().map_or(&[][..], Vec::as_slice);
    let done = match list("reduced") {
        [one] => {
            let (w, h) = (one["to"][0].to_string(), one["to"][1].to_string());
            crate::i18n::fmt(tl!("Picture reduced to {width} × {height} pixels"), &[("width", &w), ("height", &h)]).to_string()
        }
        [] => tl!("No picture needed reducing").to_string(),
        all => crate::i18n::fmt(tl!("Pictures reduced: {count}"), &[("count", &all.len().to_string())]).to_string(),
    };
    match list("skipped") {
        [] => done,
        skipped => {
            let reason = skipped[0]["reason"].as_str().unwrap_or_default();
            let count = skipped.len().to_string();
            crate::i18n::fmt(tl!("{done}. Not reduced: {count} ({reason})"), &[("done", &done), ("count", &count), ("reason", reason)]).to_string()
        }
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
        Some(0) => reduce(app, json!({"fit": true, "target": "tooLarge"})),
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

#[cfg(test)]
mod tests {
    use egui::accesskit::{Live, Role};
    use egui_kittest::kittest::{By, NodeT as _, Queryable};
    use serde_json::json;

    use crate::{Services, WordApp};

    /// A GIF that declares `w` × `h` pixels over an empty image, padded to a length such a GIF
    /// could plausibly have: too large to show at the default limit, and with no banded route.
    fn too_large_gif(w: u16, h: u16) -> Vec<u8> {
        let mut b = b"GIF89a".to_vec();
        b.extend(w.to_le_bytes().into_iter().chain(h.to_le_bytes()).chain([0xF7, 0, 0]));
        b.extend((0..=255u8).flat_map(|v| [v, v, v]));
        let blocks = (u64::from(w) * u64::from(h) * 4).div_ceil(16_384 * 255) + 1;
        b.extend([0x21, 0xFE]);
        for _ in 0..blocks {
            b.push(255);
            b.extend([b'.'; 255]);
        }
        b.extend([0, 0x2C, 0, 0, 0, 0]);
        b.extend(w.to_le_bytes().into_iter().chain(h.to_le_bytes()));
        b.extend([0, 8, 3, 0x00, 0x03, 0x02, 0, 0x3B]);
        b
    }

    fn live_text(h: &egui_kittest::Harness<'_, WordApp>) -> Vec<String> {
        h.query_all(By::new().predicate(|n| n.role() == Role::Label && n.data().live() == Some(Live::Polite)))
            .filter_map(|n| n.accesskit_node().value())
            .collect()
    }

    /// A reduction that left pictures out says how many and why, after what it did.
    #[test]
    fn a_partial_reduction_says_what_it_left_out() {
        let r = json!({"reduced": [{"to": [800, 600]}], "unchanged": 0, "skipped": [{"reason": "raise the limit first"}]});
        let said = super::summary(&r);
        assert!(said.starts_with("Picture reduced to") && said.contains("Not reduced: 1") && said.contains("raise the limit first"), "{said}");
    }

    /// The bar appears and is announced, the picture's node says it is too large to show, and
    /// Reduce them to show, from the keyboard, says why this one can't be.
    #[test]
    fn the_bar_is_announced_and_its_action_works_from_the_keyboard() {
        let mut a = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default());
        let data = wordcraft_engine::cmd::insert::base64_encode(&too_large_gif(8200, 8200));
        a.run("insert.picture", json!({"data": data})).unwrap();
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            a,
        );
        crate::test_harness::frames(&mut h, 4);
        assert!(live_text(&h).iter().any(|t| t == "1 picture is too large to show."), "{:?}", live_text(&h));
        assert!(h.query_all(By::new().role(Role::Image).label_contains("too large to show")).next().is_some(), "the picture's node says so");

        h.get_by_role_and_label(Role::Button, "Reduce them to show").focus();
        crate::test_harness::frames(&mut h, 1);
        h.key_press(egui::Key::Enter);
        crate::test_harness::frames(&mut h, 3);
        assert!(live_text(&h).iter().any(|t| t.contains("raise the limit")), "{:?}", live_text(&h));
    }
}
