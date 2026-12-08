//! Whether the command running on this thread was asked for by automation: an MCP client
//! (`wordcraft-cli mcp`, headless or in the open window), a program on the app's
//! control channel (the web app's `window.wordcraft` page API uses it too), or the commands of
//! `wordcraft-cli run` (`--cmd`, `--script`). The person at the keyboard is not automation.
//!
//! An agent can be steered by text in the very document it edits, so a few things the person may
//! do are refused from automation. Today that is attaching a template that isn't a file on this
//! computer (#6101): Word fetches the attached template when it opens the document, and a
//! template on another machine makes the recipient's computer connect there, which can leak
//! their Windows (NTLM) credentials. [`crate::Session::run`] holds every command automation runs
//! to that, whatever its own checks.

use std::cell::{Cell, RefCell};

thread_local! {
    /// Whether this thread runs a command for automation.
    static AUTOMATION: Cell<bool> = const { Cell::new(false) };
    /// The attached templates of the files automation read by their path in the current scope
    /// ([`note_file_template`]).
    static FILE_TEMPLATES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Puts the previous state back when dropped (also when `f` panics). Leaving the outermost
/// scope forgets the templates noted in it.
struct Restore(bool);

impl Drop for Restore {
    fn drop(&mut self) {
        AUTOMATION.with(|a| a.set(self.0));
        if !self.0 {
            FILE_TEMPLATES.with(|t| t.borrow_mut().clear());
        }
    }
}

/// Run `f` as automation: the commands it runs on this thread are automation's.
pub fn from_automation<T>(f: impl FnOnce() -> T) -> T {
    let _restore = Restore(AUTOMATION.with(|a| a.replace(true)));
    f()
}

/// Note, from automation, the template a document read from a file by its path is attached
/// to: the file is the person's, so its template may stay ([`from_file`]).
pub(crate) fn note_file_template(template: Option<&str>) {
    if let Some(t) = template
        && active()
    {
        FILE_TEMPLATES.with(|f| {
            let mut f = f.borrow_mut();
            if !f.iter().any(|x| x == t) {
                f.push(t.to_string());
            }
        });
    }
}

/// Whether a file automation read by its path in this scope is attached to `template`.
pub(crate) fn from_file(template: &str) -> bool {
    FILE_TEMPLATES.with(|f| f.borrow().iter().any(|x| x == template))
}

/// Whether this thread runs a command for automation ([`from_automation`]).
pub fn active() -> bool {
    AUTOMATION.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scope_ends_with_the_call_and_nests() {
        assert!(!active());
        from_automation(|| {
            assert!(active());
            from_automation(|| assert!(active()));
            assert!(active(), "an inner scope keeps the outer one");
        });
        assert!(!active());
    }

    #[test]
    fn templates_read_from_files_are_noted_for_the_scope_only() {
        const T: &str = r"\\host\share\T.dotx";
        note_file_template(Some(T));
        assert!(!from_file(T), "not noted outside automation");
        from_automation(|| {
            note_file_template(Some(T));
            from_automation(|| assert!(from_file(T)));
            assert!(from_file(T), "an inner scope keeps them");
        });
        assert!(!from_file(T), "forgotten when the scope ends");
    }

    #[test]
    fn the_scope_ends_when_the_call_panics() {
        let r = std::panic::catch_unwind(|| from_automation(|| panic!("in the call")));
        assert!(r.is_err());
        assert!(!active());
    }
}
