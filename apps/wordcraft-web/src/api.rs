//! `window.wordcraft`: the page command API (`craft-web-api`, storytold/craft-libs#413) over the
//! app's own control channel, the one the desktop control server drives (`docs/control-protocol.md`).
//!
//! The crate owns the JavaScript side (`request`, `execute`, `commands`, `docInspect`, `uiInspect`,
//! `screenshot`, as promises with a timeout). This module is WordCraft's part: a [`Request`] that
//! queues a [`ControlRequest`] for the app and waits for the reply. A visible page answers on its
//! next frame. A call the page gave up on still runs when the app reaches it, as it does for a desktop
//! client that timed out.

use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use craft::automation::control::ControlRequest;
use craft::web_api::methods::Methods;
use craft::web_api::page::{PageApi, Request};
use serde_json::{Value, json};
use wasm_bindgen_futures::JsFuture;

/// The app id in `window.<app>`.
const APP: &str = "wordcraft";

/// How often a waiting call looks for the app's reply, in milliseconds (about a frame).
const POLL_MS: i32 = 16;

/// Put `window.wordcraft` on the page and return the queue the app drains each frame (hand it to
/// `ControlChannel::new`). An existing `window.wordcraft` keeps the functions it already has.
pub fn install(ctx: egui::Context, run_hidden: impl Fn(&egui::Context) + 'static) -> Receiver<ControlRequest> {
    let (queue, requests) = channel::<ControlRequest>();
    let request: Request = Rc::new(move |method, params| {
        let params = super::page_params::control_params(&method, params);
        let (control, reply) = ControlRequest::new(method, params);
        if queue.send(control).is_err() {
            return Box::pin(async { json!({"ok": false, "error": "the app is not running"}) });
        }
        ctx.request_repaint();
        // A hidden tab can have neither frames nor timely timers. Drain the same FIFO
        // here, so wait's first try_recv sees a document reply before it ever sleeps.
        if web_sys::window().and_then(|w| w.document()).is_some_and(|doc| doc.hidden()) {
            run_hidden(&ctx);
        }
        Box::pin(wait(reply))
    });
    if let Err(e) = Rc::new(PageApi::new(APP, Methods::default(), request)).install() {
        log::warn!("couldn't install window.{APP}: {e:?}");
    }
    requests
}

/// The app's reply, polled about once a frame.
async fn wait(reply: Receiver<Value>) -> Value {
    loop {
        match reply.try_recv() {
            Ok(reply) => return reply,
            Err(TryRecvError::Empty) => sleep(POLL_MS).await,
            Err(TryRecvError::Disconnected) => return json!({"ok": false, "error": "the app dropped the request"}),
        }
    }
}

async fn sleep(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(window) = web_sys::window() {
            let _ = window.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(promise).await;
}
