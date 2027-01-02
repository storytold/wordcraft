//! `window.wordcraft`: the page command API (`craft-web-api`, storytold/craft-libs#413) over the
//! app's own control channel, the one the desktop control server drives (`docs/control-protocol.md`).
//!
//! The crate owns the JavaScript side (`request`, `execute`, `commands`, `docInspect`, `uiInspect`,
//! `screenshot`, as promises with a timeout). This module is WordCraft's part: a [`Request`] that
//! queues a [`ControlRequest`] for the app, which answers it on its next frame, and waits for the
//! reply. A call the page gave up on still runs when the app reaches it, as it does for a desktop
//! client that timed out.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use craft::automation::control::ControlRequest;
use craft::web_api::methods::Methods;
use craft::web_api::page::{PageApi, Request};
use serde_json::{Value, json};
use wasm_bindgen::{JsValue, closure::Closure};
use wasm_bindgen_futures::{JsFuture, future_to_promise};

/// The app id in `window.<app>`.
const APP: &str = "wordcraft";

/// How often a waiting call looks for the app's reply, in milliseconds (about a frame).
const POLL_MS: i32 = 16;

/// Put `window.wordcraft` on the page and return the queue the app drains each frame (hand it to
/// `ControlChannel::new`). An existing `window.wordcraft` keeps the functions it already has.
pub fn install(ctx: egui::Context, hosted: bool) -> Receiver<ControlRequest> {
    let (queue, requests) = channel::<ControlRequest>();
    let request: Request = Rc::new(move |method, params| {
        let params = super::page_params::control_params(&method, params);
        let (control, reply) = ControlRequest::new(method, params);
        if queue.send(control).is_err() {
            return Box::pin(async { json!({"ok": false, "error": "the app is not running"}) });
        }
        ctx.request_repaint();
        Box::pin(wait(reply))
    });
    if let Err(e) = Rc::new(PageApi::new(APP, Methods::default(), request.clone())).install() {
        log::warn!("couldn't install window.{APP}: {e:?}");
    } else if hosted && let Err(e) = install_picture(request) {
        log::warn!("couldn't install window.{APP}.insertPicture: {e:?}");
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

/// A same-origin host can pass binary data directly through the frame's page API.
/// Keep the existing transport and send only a fixed engine command.
fn install_picture(request: Request) -> Result<(), JsValue> {
    use super::page_params::{MAX_PICTURE_BYTES, inserted_media, picture_command};
    use craft::web_host::web::{BytesRefused, copy_bytes};
    use js_sys::{Error, Promise, Reflect, Uint8Array};

    let target = Reflect::get(&js_sys::global(), &JsValue::from_str(APP))?;
    let method = JsValue::from_str("insertPicture");
    if Reflect::has(&target, &method)? {
        return Ok(());
    }
    let pending = Rc::new(Cell::new(false));
    let insert = Closure::<dyn FnMut(Uint8Array, JsValue) -> Promise>::new(move |bytes: Uint8Array, mime: JsValue| {
        let reject = |msg: &str| Promise::reject(&Error::new(msg));
        if pending.get() {
            return reject("Wait for the previous picture insertion to finish");
        }
        let mime = if mime == JsValue::from_str("image/png") {
            "image/png"
        } else if mime == JsValue::from_str("image/jpeg") {
            "image/jpeg"
        } else {
            return reject("Expected image/png or image/jpeg");
        };
        let data = match copy_bytes(&bytes, MAX_PICTURE_BYTES) {
            Ok(data) => data,
            Err(BytesRefused::TooLarge { .. }) => return reject("Picture exceeds 8 MiB"),
            Err(_) => return reject("Expected a readable picture byte array"),
        };
        let params = match picture_command(mime, &data) {
            Ok(params) => params,
            Err(e) => return reject(e),
        };
        pending.set(true);
        let busy = pending.clone();
        let reply = request("engine.execute".into(), params);
        future_to_promise(async move {
            let response = reply.await;
            busy.set(false);
            inserted_media(&response).map(JsValue::from_str).map_err(|e| Error::new(e).into())
        })
    });
    if Reflect::set(&target, &method, &insert.into_js_value())? { Ok(()) } else { Err(Error::new("The page API is not writable").into()) }
}
