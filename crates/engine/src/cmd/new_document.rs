//! The template for new documents (#3813): one of the user's own `.dotx` or `.dotm` files that
//! File › New › Blank document and start-up make documents from, content and all, in place of the
//! plain blank document. `Prefs::new_document_template` names it; `file.options`
//! `newDocumentTemplate` sets it and forgets it.
//!
//! It is apart from the Normal template ([`crate::normal_template`], ADR 0002), which WordCraft
//! writes itself and which holds formatting only. This file is the user's: it is only ever read.
//! Where a blank document is a stand-in rather than one the user asked for (behind the Start
//! screen, after the last document closes, an empty file), it stays the plain one.

use std::panic::{AssertUnwindSafe, catch_unwind};

use serde_json::json;
use wordcraft_doc::Document;

use super::file::{based_on, read_document};
use super::options::{expand_home, home_dir};
use crate::{CmdError, Session};

/// Longest path taken, in characters.
const MAX_PATH_CHARS: usize = 4096;

/// Check that `path` may name the template: a full local path to a `.dotx` or `.dotm`. Looks at
/// the text alone, never at the disk: even asking whether a file on another machine exists would
/// make Windows authenticate to that host.
fn check_path(path: &str) -> Result<(), CmdError> {
    let refuse = |why: &str| Err(CmdError::Params(format!("`newDocumentTemplate` {why}")));
    if path.chars().count() > MAX_PATH_CHARS || path.chars().any(char::is_control) {
        return refuse("isn't a file path");
    }
    if super::templates::is_network_path(path) {
        return refuse("can't be on a network folder");
    }
    if !std::path::Path::new(path).is_absolute() {
        return refuse(&format!("{path:?} isn't a full path"));
    }
    if !super::user_templates::is_template_name(path) {
        return refuse("must be a Word template (.dotx or .dotm)");
    }
    Ok(())
}

/// The document the template at `path` makes.
fn read_template(s: &mut Session, path: &str) -> Result<Document, CmdError> {
    check_path(path)?;
    let (mut doc, _) = read_document(s, path, &json!({}))?;
    based_on(&mut doc, path);
    Ok(doc)
}

/// The `newDocumentTemplate` setting: `auto` (or nothing) forgets it; otherwise the full path, or
/// one starting with `~/`, of a template that opens now without a password.
pub(super) fn template_setting(s: &mut Session, f: &str) -> Result<Option<String>, CmdError> {
    let f = f.trim();
    if f.is_empty() || f.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    let path = expand_home("newDocumentTemplate", f, home_dir().as_deref())?.to_string_lossy().into_owned();
    read_template(s, &path)?;
    Ok(Some(path))
}

impl Session {
    /// Open the document new documents start from, beside the open ones or, with `replace`, in
    /// the active one's place: made from the template for new documents (#3813) when one is
    /// chosen, else [`Session::normal_document`]. A template that can't be read (moved, damaged,
    /// now protected) gives the plain document and a status message. Either way the document is
    /// untitled and unchanged, so closing it asks nothing and opening a file replaces it.
    pub fn open_new_document(&mut self, replace: bool) {
        let made = self.prefs.new_document_template.clone().and_then(|path| {
            // Start-up is outside `Session::run`, so a panic in a reader is caught here: it must
            // not keep the app from starting (as for the Normal template).
            let read =
                catch_unwind(AssertUnwindSafe(|| read_template(self, &path))).unwrap_or_else(|_| Err(CmdError::Failed("reading it panicked".into())));
            read.inspect_err(|e| {
                log::warn!("template for new documents {path:?} unreadable: {e}");
                self.status = "Your template couldn't be opened, so this document is blank. See File › Options › General.".into();
            })
            .ok()
        });
        let from_template = made.is_some();
        let doc = match made {
            Some(doc) => doc,
            None => self.normal_document(),
        };
        if replace {
            self.set_document(doc);
        } else {
            self.add_document(doc);
        }
        self.from_new_template = from_template;
    }
}
