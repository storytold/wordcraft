//! Where MCP tool calls end up: a control-channel method call.

use serde_json::Value;

#[cfg(not(target_arch = "wasm32"))]
mod remote;
#[cfg(not(target_arch = "wasm32"))]
pub use remote::Remote;

/// Something that answers control-channel methods (`engine.execute`, `document.inspect`,
/// `ui.pointer`, `ui.render`, …). See `wordcraft_ui_egui::control` for the full list.
pub trait Backend {
    /// Call one method. `Ok` carries the `result`, `Err` the error message.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// True when a real UI is attached (`ui.screenshot`, `ui.click`, dialogs… work).
    fn has_ui(&self) -> bool;
    /// Short human description ("headless", "connected to 127.0.0.1:7981").
    fn describe(&self) -> String;
    /// The `agent_folders` tool's answer: `read_folder` and `write_folder`, each a path or `null`
    /// (`craft::control::agents::folders_answer`). With multiple folders the singular fields name
    /// the first pair and `read_folders` and `write_folders` list all of them.
    fn agent_folders(&mut self) -> Result<Value, String> {
        Err("this session has no agent folders".into())
    }
}
