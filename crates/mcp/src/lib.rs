//! WordCraft's MCP server (Model Context Protocol, JSON-RPC 2.0 over stdio).
//!
//! Two backends: [`Headless`] runs an in-process editing session (no window); [`Live`] sends each
//! tool call to the open WordCraft window while the ArtCraft Launcher's switch lets agents use it
//! (through [`backend::Remote`], the app's control channel), so agents can also click, type and
//! screenshot the real UI, and otherwise to a headless session.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod backend;
#[cfg(not(target_arch = "wasm32"))]
pub mod live;
pub mod server;
pub mod tools;

pub use backend::Backend;
#[cfg(not(target_arch = "wasm32"))]
pub use backend::Remote;
#[cfg(not(target_arch = "wasm32"))]
pub use live::{Live, LiveConfig};
pub use server::Server;

use std::sync::Arc;

use serde_json::{Value, json};
use wordcraft_engine::Session;
use wordcraft_engine::file_access::{self, AutomationRoots};

/// Methods that need the desktop app.
pub const NEEDS_APP: &str = "needs the open WordCraft window: turn on AI agents in ArtCraft Launcher › Settings › AI agents, open WordCraft, and use plain `wordcraft-cli mcp` (without --headless)";

/// An in-process session.
pub struct Headless {
    pub session: Session,
    roots: Option<Arc<AutomationRoots>>,
}

impl Headless {
    /// Confine every file the session's commands read and write to `roots`
    /// (`wordcraft-cli mcp --automation-read-root … --automation-write-root …`).
    pub fn with_automation_roots(mut self, roots: Option<Arc<AutomationRoots>>) -> Self {
        self.roots = roots;
        self
    }

    /// The folders the session's commands are confined to, if any.
    pub fn automation_roots(&self) -> Option<&Arc<AutomationRoots>> {
        self.roots.as_ref()
    }

    /// Answer `method`; a document method addressed to another open document (`doc`) runs on
    /// that document, and the active one stays active.
    fn answer(&mut self, method: &str, mut params: Value) -> Result<Value, String> {
        if !DOC_METHODS.contains(&method) {
            return answer_on(&mut self.session, method, params);
        }
        let doc = doc_param(&params)?;
        if let Some(o) = params.as_object_mut() {
            o.remove("doc");
        }
        match doc {
            None => answer_on(&mut self.session, method, params),
            Some(id) => self.session.with_document(id, |s| answer_on(s, method, params)).map_err(|e| e.to_string())?,
        }
    }
}

/// The methods that work on one document, and so take `doc`: the id of the open document to work
/// on (`view.switchWindows` lists them), the active one when absent.
pub const DOC_METHODS: &[&str] = &["engine.execute", "command", "document.inspect", "ui.render", "render.page"];

/// The document a request addresses with `doc`: `None` (absent or null) is the active document.
/// Anything but a whole number from 0 up is an error; whether it names an open document is for
/// the session to say.
pub fn doc_param(params: &Value) -> Result<Option<u64>, String> {
    match params.get("doc") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_u64().map(Some).ok_or_else(|| "`doc` must be the id of an open document (list_documents lists them)".to_string()),
    }
}

fn answer_on(session: &mut Session, method: &str, params: Value) -> Result<Value, String> {
    match method {
        "engine.execute" | "command" => {
            let id = params.get("command").and_then(Value::as_str).ok_or("missing `command`")?.to_string();
            let p = params.get("params").cloned().filter(|v| !v.is_null()).unwrap_or(json!({}));
            session.run(&id, &p).map_err(|e| e.to_string())
        }
        "engine.commands" => Ok(session.registry.describe()),
        "document.inspect" => session.run("document.inspect", &params).map_err(|e| e.to_string()),
        "ui.parity" => Ok(wordcraft_engine::catalog::parity(&session.registry)),
        "ui.render" | "render.page" => {
            let page = params.get("page").and_then(Value::as_u64).unwrap_or(1).max(1);
            let page = usize::try_from(page).unwrap_or(usize::MAX).saturating_sub(1);
            let scale = params.get("scale").and_then(Value::as_f64).unwrap_or(1.0).clamp(0.1, 4.0) as f32;
            let l = session.layout();
            let pg = l.pages.get(page).ok_or_else(|| format!("no page {}", page.saturating_add(1)))?;
            let img = wordcraft_render::render_page(&session.doc, pg, scale, &Default::default());
            let png = img.to_png();
            Ok(json!({"png": wordcraft_engine::cmd::insert::base64_encode(&png), "width": img.width, "height": img.height, "pages": l.pages.len()}))
        }
        m if m.starts_with("ui.") => Err(format!("`{m}` {NEEDS_APP}")),
        other => session.run(other, &params).map_err(|e| e.to_string()),
    }
}

impl Default for Headless {
    fn default() -> Self {
        Headless { session: Session::new(wordcraft_doc::Document::new()), roots: None }
    }
}

impl Backend for Headless {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        let roots = self.roots.clone();
        file_access::confine(roots.as_ref(), || self.answer(method, params))
    }
    fn has_ui(&self) -> bool {
        false
    }
    fn describe(&self) -> String {
        "headless session (no window)".into()
    }
    fn agent_folders(&mut self) -> Result<Value, String> {
        let roots = self.roots.as_deref();
        let read: Vec<_> = roots.into_iter().flat_map(AutomationRoots::read_roots).map(std::path::Path::to_string_lossy).collect();
        let write: Vec<_> = roots.into_iter().flat_map(AutomationRoots::write_roots).map(std::path::Path::to_string_lossy).collect();
        let mut answer = json!({"read_folder": read.first(), "write_folder": write.first()});
        if read.len() > 1 || write.len() > 1 {
            answer["read_folders"] = json!(read);
            answer["write_folders"] = json!(write);
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests;
