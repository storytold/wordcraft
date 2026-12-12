//! General hooks modules register with the engine (no module-specific logic here).

use std::sync::Mutex;

use crate::{CmdError, Session};

static ON_DOCUMENT_LOADED: Mutex<Vec<fn(&mut Session)>> = Mutex::new(Vec::new());
static ON_UPDATE_FIELDS: Mutex<Vec<fn(&mut Session) -> Result<(), CmdError>>> = Mutex::new(Vec::new());

/// The hooks registered now, copied out so none of the registry's lock is held while they run: a
/// hook may register another hook or run the same kind again (a field update from inside a field
/// update) without deadlocking on the registry.
fn registered<F: Copy>(registry: &Mutex<Vec<F>>) -> Vec<F> {
    registry.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Run after [`Session::set_document`] replaces the document (open, new, paste whole doc…) and
/// whenever another open document becomes the active one (a switch, a document opened or made
/// beside it, closing the active one). The session's export checks are cleared first, so a hook
/// registers the ones the active document needs.
pub fn register_on_document_loaded(f: fn(&mut Session)) {
    let mut hooks = ON_DOCUMENT_LOADED.lock().unwrap_or_else(|e| e.into_inner());
    hooks.push(f);
}

/// Run every registered document-loaded hook on `session`.
pub(crate) fn run_on_document_loaded(session: &mut Session) {
    for f in registered(&ON_DOCUMENT_LOADED) {
        f(session);
    }
}

/// Run at the end of [`crate::cmd::references::update_fields`] so optional modules can refresh
/// their own field results (dates and page numbers are handled in the engine).
pub fn register_on_update_fields(f: fn(&mut Session) -> Result<(), CmdError>) {
    let mut hooks = ON_UPDATE_FIELDS.lock().unwrap_or_else(|e| e.into_inner());
    hooks.push(f);
}

/// Run every registered update-fields hook on `session`; the first error stops the rest.
pub(crate) fn run_on_update_fields(session: &mut Session) -> Result<(), CmdError> {
    for f in registered(&ON_UPDATE_FIELDS) {
        f(session)?;
    }
    Ok(())
}

static ON_TEXT_AUTOFORMAT: Mutex<Vec<fn(&mut Session, &str) -> Result<bool, CmdError>>> = Mutex::new(Vec::new());

/// Run from [`crate::cmd::text::insert`] after built-in AutoFormat on a single typed character.
/// Return `Ok(true)` when the hook changed the document (undo is handled there).
pub fn register_on_text_autoformat(f: fn(&mut Session, &str) -> Result<bool, CmdError>) {
    let mut hooks = ON_TEXT_AUTOFORMAT.lock().unwrap_or_else(|e| e.into_inner());
    hooks.push(f);
}

/// Run the registered AutoFormat hooks on typed `text` until one changes the document; `true` when one did.
pub(crate) fn run_on_text_autoformat(session: &mut Session, text: &str) -> Result<bool, CmdError> {
    for f in registered(&ON_TEXT_AUTOFORMAT) {
        if f(session, text)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Serialises tests that register hooks: the registry is process-wide, so a test that needs to
/// see only its own hooks takes this lock and empties the registry around itself.
#[cfg(test)]
pub(crate) static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Empty every hook registry. Tests use it (under [`HOOK_TEST_LOCK`]) so a hook one test registers
/// can never run for another test's session; production never unregisters.
#[cfg(test)]
pub(crate) fn reset_for_test() {
    ON_DOCUMENT_LOADED.lock().unwrap_or_else(|e| e.into_inner()).clear();
    ON_TEXT_AUTOFORMAT.lock().unwrap_or_else(|e| e.into_inner()).clear();
    ON_UPDATE_FIELDS.lock().unwrap_or_else(|e| e.into_inner()).clear();
}
