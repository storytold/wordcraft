//! Fonts the user added in the browser (#582), kept in IndexedDB (`localStorage` holds about
//! 5 MB, less than one CJK font) so they are there again after a reload. Every failure is logged
//! and skipped: a font that can't be stored still works for the session.

use wasm_bindgen::JsCast as _;
use wasm_bindgen::JsValue;
use wasm_bindgen::closure::Closure;
use web_sys::{IdbDatabase, IdbKeyRange, IdbRequest, IdbTransactionMode};
use wordcraft_fonts::UserFontError;

use crate::stored_fonts;

const DB_NAME: &str = "wordcraft";
const STORE: &str = "fonts";
const KEY_BATCH: usize = 32;

fn js(e: JsValue) -> String {
    format!("{e:?}")
}

/// Wait for an IndexedDB request; its result.
async fn done(req: &IdbRequest) -> Result<JsValue, String> {
    // Keep ownership of both callbacks so the one that never fires is also released.
    let mut handlers = None;
    let promise = js_sys::Promise::new(&mut |resolve: js_sys::Function, reject: js_sys::Function| {
        let ok_req = req.clone();
        let ok = Closure::once(move || {
            let _ = resolve.call1(&JsValue::NULL, &ok_req.result().unwrap_or(JsValue::UNDEFINED));
        });
        let err = Closure::once(move || {
            let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("IndexedDB request failed"));
        });
        req.set_onsuccess(Some(ok.as_ref().unchecked_ref()));
        req.set_onerror(Some(err.as_ref().unchecked_ref()));
        handlers = Some((ok, err));
    });
    let result = wasm_bindgen_futures::JsFuture::from(promise).await.map_err(js);
    req.set_onsuccess(None);
    req.set_onerror(None);
    drop(handlers);
    result
}

/// The database, with its font store made on first use.
async fn open() -> Result<IdbDatabase, String> {
    let factory = web_sys::window().ok_or("no window")?.indexed_db().map_err(js)?.ok_or("IndexedDB is unavailable")?;
    let req = factory.open_with_u32(DB_NAME, 1).map_err(js)?;
    let upgrade_req = req.clone();
    let upgrade = Closure::<dyn FnMut()>::new(move || {
        if let Ok(db) = upgrade_req.result().and_then(|r| r.dyn_into::<IdbDatabase>())
            && !db.object_store_names().contains(STORE)
            && let Err(e) = db.create_object_store(STORE)
        {
            log::error!("couldn't make the font store: {e:?}");
        }
    });
    req.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    let db = done(&req).await;
    req.set_onupgradeneeded(None);
    drop(upgrade);
    db?.dyn_into::<IdbDatabase>().map_err(js)
}

async fn store_async(name: String, bytes: Vec<u8>) -> Result<(), String> {
    let db = open().await?;
    let store = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js)?.object_store(STORE).map_err(js)?;
    let req = store.put_with_key(&js_sys::Uint8Array::from(bytes.as_slice()), &JsValue::from_str(&name)).map_err(js)?;
    done(&req).await.map(|_| ())
}

async fn forget_async(name: String) -> Result<(), String> {
    let db = open().await?;
    let store = db.transaction_with_str_and_mode(STORE, IdbTransactionMode::Readwrite).map_err(js)?.object_store(STORE).map_err(js)?;
    let req = store.delete(&JsValue::from_str(&name)).map_err(js)?;
    done(&req).await.map(|_| ())
}

/// Keep `bytes` (a font file as the user gave it) under `name` (its stored file name).
pub fn store(name: &str, bytes: &[u8]) {
    let (name, bytes) = (name.to_string(), bytes.to_vec());
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = store_async(name.clone(), bytes).await {
            log::error!("couldn't keep the font {name} for the next visit: {e}");
        }
    });
}

/// Forget the font stored under `name`.
pub fn forget(name: &str) {
    let name = name.to_string();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(e) = forget_async(name.clone()).await {
            log::error!("couldn't forget the stored font {name}: {e}");
        }
    });
}

/// Add every stored font to the font database (each checked like a new one; one that fails is
/// logged and skipped), then repaint: the app lays out again when fonts change.
pub fn load_all(ctx: egui::Context) {
    wasm_bindgen_futures::spawn_local(async move {
        let r: Result<(), String> = async {
            let db = open().await?;
            stored_fonts::scan(
                KEY_BATCH,
                async |after| read_keys(&db, after).await,
                async |key: &JsValue| {
                    let Some(name) = key.as_string() else { return Ok(()) };
                    load_one(&db, key, &name).await.map_err(str::to_owned)
                },
                |page, index, error| log::warn!("stored font entry {index} on page {page} skipped: {error}"),
            )
            .await
        }
        .await;
        if let Err(e) = r {
            log::warn!("could not finish loading stored fonts: {e}");
        }
        ctx.request_repaint();
    });
}

/// Get a bounded page of keys, without materializing any values.
async fn read_keys(db: &IdbDatabase, after: Option<&JsValue>) -> Result<Vec<JsValue>, String> {
    let store = db.transaction_with_str(STORE).map_err(js)?.object_store(STORE).map_err(js)?;
    // Advance by the actual IndexedDB key, including any non-string key we skipped.
    let query = match after {
        Some(key) => IdbKeyRange::lower_bound_with_open(key, true).map_err(js)?.into(),
        None => JsValue::UNDEFINED,
    };
    let request = store.get_all_keys_with_key_and_limit(&query, KEY_BATCH as u32).map_err(js)?;
    let keys = done(&request).await?.dyn_into::<js_sys::Array>().map_err(js)?;
    Ok(keys.iter().collect())
}

/// Read one value in its own transaction so an aborted read cannot stop later fonts.
async fn load_one(db: &IdbDatabase, key: &JsValue, name: &str) -> Result<(), &'static str> {
    let transaction = db.transaction_with_str(STORE).map_err(|_| "could not start a read transaction")?;
    let store = transaction.object_store(STORE).map_err(|_| "could not open the font store")?;
    let request = store.get(key).map_err(|_| "could not request the entry")?;
    let value = done(&request).await.map_err(|_| "could not read the entry")?;
    let bytes = value.dyn_into::<js_sys::Uint8Array>().map_err(|_| "entry is not a byte array")?;
    // IndexedDB materializes this value, but oversized values never get copied to Rust.
    if bytes.length() as usize > wordcraft_fonts::MAX_FONT_FILE_BYTES {
        return Err("file is too large");
    }
    wordcraft_fonts::FontDb::global().install_font(name, &bytes.to_vec()).map(|_| ()).map_err(install_error)
}

/// Log the reason without embedding file names, font metadata or arbitrary JavaScript values.
fn install_error(error: UserFontError) -> &'static str {
    match error {
        UserFontError::Empty => "file is empty",
        UserFontError::TooLarge { .. } => "file is too large",
        UserFontError::NotAFont => "file is not a supported font",
        UserFontError::BadWebFont(_) => "web font could not be decoded",
        UserFontError::Unusable(_) => "font has no usable face",
        UserFontError::AlreadyAvailable(_) => "font faces are already available",
        UserFontError::TooMany => "added font limit reached",
        UserFontError::NotUserFont(_) | UserFontError::RemoveFailed { .. } => "could not install the font",
    }
}
