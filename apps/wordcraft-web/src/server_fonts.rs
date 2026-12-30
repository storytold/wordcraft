//! Fonts the site's admin publishes next to the app ("server fonts").
//!
//! At start-up the web shell fetches `fonts/manifest.json`, relative to the page like every other
//! URL (so it works at a domain root, under a prefix or from a CDN bucket), then downloads each
//! font it lists from the same folder and adds it to the font database like a font the user
//! picked with Add Font. No manifest (a 404) means no server fonts, silently. There is no server
//! side code: the admin uploads font files and edits the manifest. Format and hosting notes:
//! `packaging/web/README.md`; a sample: `packaging/web/fonts/manifest.json`.
//!
//! This file holds the manifest rules, which are plain Rust and tested natively; the fetching is
//! wasm only.

use std::collections::HashSet;

/// Where the manifest is, relative to the page. Listed font files are relative to its folder.
#[cfg(target_arch = "wasm32")]
pub const MANIFEST_URL: &str = "fonts/manifest.json";
/// Most fonts one manifest may list; the rest are ignored.
pub const MAX_ENTRIES: usize = 200;
/// Most font bytes loaded from one manifest (wasm memory is small).
pub const MAX_TOTAL_BYTES: usize = 256 << 20;
/// Largest manifest read.
#[cfg(target_arch = "wasm32")]
const MAX_MANIFEST_BYTES: usize = 1 << 20;

/// What the server fonts have downloaded so far. Every byte received counts, whether or not the
/// file turns out to be usable, so a list of oversized or broken files can't download without end.
#[derive(Default)]
pub struct Budget {
    used: usize,
}

impl Budget {
    /// The most the next file may be: the per-file cap, or what is left of the total.
    pub fn file_limit(&self) -> usize {
        wordcraft_fonts::MAX_FONT_FILE_BYTES.min(MAX_TOTAL_BYTES.saturating_sub(self.used))
    }

    /// Count `bytes` received.
    pub fn spend(&mut self, bytes: usize) {
        self.used = self.used.saturating_add(bytes);
    }

    /// Whether a file of `len` bytes, refused for its size, ends the loading: it is within the
    /// per-file cap, so it is the total that ran out. A file over the per-file cap is only skipped.
    pub fn ends_at(&self, len: usize) -> bool {
        len > self.file_limit() && len <= wordcraft_fonts::MAX_FONT_FILE_BYTES
    }
}

/// Why a manifest couldn't be used.
#[derive(Debug, PartialEq, Eq)]
pub enum ManifestError {
    /// Not JSON, or not the shape described in the README.
    Invalid(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self::Invalid(why) = self;
        write!(f, "invalid server font manifest: {why}")
    }
}

/// The font files a manifest lists (paths relative to the manifest's folder), in order, without
/// duplicates and without entries that aren't plain relative font file paths. The skipped ones
/// come back in the second list with the reason, for the log.
///
/// The manifest is `{"fonts": [...]}`; each entry is a file name (`"Battambang.ttf"`) or an
/// object with a `file` member (`{"file": "Battambang.ttf"}`), which leaves room for more members.
pub fn parse_manifest(text: &str) -> Result<(Vec<String>, Vec<(String, String)>), ManifestError> {
    let json: serde_json::Value = serde_json::from_str(text).map_err(|e| ManifestError::Invalid(e.to_string()))?;
    let list = json.get("fonts").and_then(|f| f.as_array()).ok_or_else(|| ManifestError::Invalid("expected {\"fonts\": [...]}".into()))?;
    let (mut files, mut skipped, mut seen) = (Vec::new(), Vec::new(), HashSet::new());
    for entry in list {
        let name = match entry {
            serde_json::Value::String(s) => Some(s.as_str()),
            serde_json::Value::Object(o) => o.get("file").and_then(|f| f.as_str()),
            _ => None,
        };
        let Some(name) = name else {
            skipped.push((entry.to_string(), "not a file name or an object with \"file\"".to_string()));
            continue;
        };
        if let Err(why) = check_path(name) {
            skipped.push((name.to_string(), why.to_string()));
        } else if files.len() >= MAX_ENTRIES {
            skipped.push((name.to_string(), format!("more than {MAX_ENTRIES} fonts")));
        } else if seen.insert(name.to_string()) {
            files.push(name.to_string());
        }
    }
    Ok((files, skipped))
}

/// A listed file must stay inside the fonts folder: relative, no `..`, no scheme or query, and
/// named like a font file.
fn check_path(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains(':') || name.contains('?') || name.contains('#') {
        return Err("must be a relative path inside the fonts folder");
    }
    if name.split('/').any(|part| part.is_empty() || part == "." || part == "..") {
        return Err("must not contain empty, . or .. parts");
    }
    if name.chars().any(char::is_control) {
        return Err("contains a control character");
    }
    if !wordcraft_fonts::is_font_file_name(name) {
        return Err("not a font file name (ttf, otf, ttc, otc, woff, woff2)");
    }
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub use fetch::load_all;

#[cfg(target_arch = "wasm32")]
mod fetch {
    use wasm_bindgen::JsCast as _;
    use wasm_bindgen::JsValue;

    use super::{Budget, MANIFEST_URL, MAX_MANIFEST_BYTES, MAX_TOTAL_BYTES, parse_manifest};

    /// GET `url` (relative to the page); `Ok(None)` for a 404.
    async fn get(url: &str) -> Result<Option<web_sys::Response>, String> {
        let window = web_sys::window().ok_or("no window")?;
        let response = wasm_bindgen_futures::JsFuture::from(window.fetch_with_str(url)).await.map_err(|e| format!("{e:?}"))?;
        let response: web_sys::Response = response.dyn_into().map_err(|_| "not a response".to_string())?;
        if response.status() == 404 {
            return Ok(None);
        }
        if !response.ok() {
            return Err(format!("HTTP {}", response.status()));
        }
        Ok(Some(response))
    }

    /// `path` with each part percent-encoded (file names may hold spaces).
    fn encode(path: &str) -> String {
        path.split('/').map(|part| String::from(js_sys::encode_uri_component(part))).collect::<Vec<_>>().join("/")
    }

    /// The body length the server declares (`Content-Length`), if any.
    fn declared_len(response: &web_sys::Response) -> Option<usize> {
        response.headers().get("content-length").ok().flatten().and_then(|v| v.trim().parse().ok())
    }

    /// Stop downloading a body that won't be used.
    fn discard(response: &web_sys::Response) {
        if let Some(body) = response.body() {
            drop(body.cancel());
        }
    }

    /// The body, read chunk by chunk and given up on once it passes `limit` bytes, so a server
    /// that declares no length (or a false one) can't fill wasm memory. `Ok(None)` when it is
    /// over the limit. `received` counts what arrived either way.
    async fn bytes_of(response: &web_sys::Response, limit: usize, received: &mut usize) -> Result<Option<Vec<u8>>, JsValue> {
        let Some(body) = response.body() else {
            return Ok(Some(Vec::new()));
        };
        let reader: web_sys::ReadableStreamDefaultReader = body.get_reader().dyn_into().map_err(JsValue::from)?;
        let mut bytes = Vec::new();
        loop {
            let step = wasm_bindgen_futures::JsFuture::from(reader.read()).await?;
            if js_sys::Reflect::get(&step, &JsValue::from_str("done"))?.is_truthy() {
                return Ok(Some(bytes));
            }
            let chunk: js_sys::Uint8Array = js_sys::Reflect::get(&step, &JsValue::from_str("value"))?.dyn_into()?;
            let len = chunk.length() as usize;
            *received = received.saturating_add(len);
            if bytes.len().saturating_add(len) > limit {
                drop(reader.cancel());
                return Ok(None);
            }
            bytes.extend_from_slice(&chunk.to_vec());
        }
    }

    /// Fetch the manifest and add every font it lists to the font database (each checked like
    /// one the user picked; a font that fails is logged and skipped), repainting as fonts arrive:
    /// the app lays out again when fonts change.
    pub fn load_all(ctx: egui::Context) {
        wasm_bindgen_futures::spawn_local(async move {
            let text = match get(MANIFEST_URL).await {
                Ok(Some(response)) => bytes_of(&response, MAX_MANIFEST_BYTES, &mut 0).await.ok().flatten().and_then(|b| String::from_utf8(b).ok()),
                Ok(None) => return,
                Err(e) => {
                    log::warn!("server fonts: {MANIFEST_URL}: {e}");
                    return;
                }
            };
            let Some(text) = text else {
                log::warn!("server fonts: couldn't read {MANIFEST_URL}");
                return;
            };
            let (files, skipped) = match parse_manifest(&text) {
                Ok(parsed) => parsed,
                Err(e) => {
                    log::warn!("server fonts: {e}");
                    return;
                }
            };
            for (name, why) in skipped {
                log::warn!("server fonts: skipped {name:?}: {why}");
            }
            let folder = MANIFEST_URL.rsplit_once('/').map_or("", |(dir, _)| dir);
            let (mut budget, mut added) = (Budget::default(), 0usize);
            for file in files {
                let url = format!("{folder}/{}", encode(&file));
                let response = match get(&url).await {
                    Ok(Some(response)) => response,
                    Ok(None) => {
                        log::warn!("server fonts: {file:?} is listed but not on the server");
                        continue;
                    }
                    Err(e) => {
                        log::warn!("server fonts: {file:?}: {e}");
                        continue;
                    }
                };
                let limit = budget.file_limit();
                let mut received = 0;
                // `Err` holds the size of a file over the limit. A size the server declares is
                // checked before any of the body is read; what arrives is held to the same limit.
                let read = match declared_len(&response).filter(|&n| n > limit) {
                    Some(n) => {
                        discard(&response);
                        Err(n)
                    }
                    None => match bytes_of(&response, limit, &mut received).await {
                        Ok(Some(bytes)) => Ok(bytes),
                        Ok(None) => Err(limit.saturating_add(1)),
                        Err(e) => {
                            budget.spend(received);
                            log::warn!("server fonts: couldn't read {file:?}: {e:?}");
                            continue;
                        }
                    },
                };
                // Asked before this file is counted: was there room for it?
                let ends = read.as_ref().err().is_some_and(|&len| budget.ends_at(len));
                budget.spend(received);
                let bytes = match read {
                    Ok(bytes) => bytes,
                    Err(_) if ends => {
                        log::warn!("server fonts: stopped at {file:?}: more than {} MB in all", MAX_TOTAL_BYTES >> 20);
                        break;
                    }
                    Err(_) => {
                        log::warn!("server fonts: {file:?} is too large; skipped");
                        continue;
                    }
                };
                match wordcraft_fonts::FontDb::global().install_font(&file, &bytes) {
                    Ok(_) => {
                        added += 1;
                        ctx.request_repaint();
                    }
                    Err(wordcraft_fonts::UserFontError::AlreadyAvailable(_)) => {}
                    Err(e) => log::warn!("server fonts: {file:?} skipped: {e}"),
                }
            }
            log::info!("server fonts: {added} added");
            ctx.request_repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(text: &str) -> Vec<String> {
        parse_manifest(text).map(|(f, _)| f).unwrap_or_default()
    }

    #[test]
    fn reads_names_and_objects_in_order_without_duplicates() {
        let text = r#"{"fonts": ["A.ttf", {"file": "sub/B.woff2", "note": "x"}, "A.ttf"]}"#;
        assert_eq!(files(text), ["A.ttf", "sub/B.woff2"]);
    }

    #[test]
    fn skips_paths_that_leave_the_folder() {
        let text = r#"{"fonts": ["../A.ttf", "/etc/A.ttf", "https://x.test/A.ttf", "a\\b.ttf", "a/../b.ttf", "a//b.ttf", "A.ttf?x", "A.txt", "", 7, {"nofile": 1}, "ok.otf"]}"#;
        let (good, skipped) = parse_manifest(text).unwrap_or_default();
        assert_eq!(good, ["ok.otf"]);
        assert_eq!(skipped.len(), 11);
    }

    #[test]
    fn caps_the_number_of_fonts() {
        let list: Vec<String> = (0..MAX_ENTRIES + 5).map(|i| format!("\"f{i}.ttf\"")).collect();
        let (good, skipped) = parse_manifest(&format!("{{\"fonts\": [{}]}}", list.join(","))).unwrap_or_default();
        assert_eq!((good.len(), skipped.len()), (MAX_ENTRIES, 5));
    }

    #[test]
    fn rejects_other_shapes() {
        for text in ["", "[]", "{}", r#"{"fonts": "A.ttf"}"#, "not json"] {
            assert!(parse_manifest(text).is_err(), "{text}");
        }
        assert_eq!(parse_manifest(r#"{"fonts": []}"#), Ok((Vec::new(), Vec::new())));
    }

    #[test]
    fn budget_counts_every_byte_and_ends_when_the_total_runs_out() {
        let cap = wordcraft_fonts::MAX_FONT_FILE_BYTES;
        let mut budget = Budget::default();
        // With room left, a file over the per-file cap is skipped, not the end.
        assert_eq!(budget.file_limit(), cap);
        assert!(!budget.ends_at(cap + 1));
        // Bytes of rejected files count too.
        budget.spend(MAX_TOTAL_BYTES - 10);
        assert_eq!(budget.file_limit(), 10);
        assert!(!budget.ends_at(10));
        assert!(budget.ends_at(11));
        assert!(!budget.ends_at(cap + 1));
        budget.spend(usize::MAX);
        assert_eq!(budget.file_limit(), 0);
        assert!(budget.ends_at(1));
    }
}
