use craft::host::PickRequest;
#[cfg(not(target_arch = "wasm32"))]
use craft::platform::default_app::{DefaultApp, DefaultAppError};
use craft::quit::{CloseAnswer, CloseScope};

use super::command_board::command_enabled;
use super::{
    MAX_RECENT, SaveInFlight, Value, WordApp, applied_font, chrome, crop, dialogs, file_dialogs, i18n, json, keeps_everything, panes, printing,
    push_recent_font, system_clipboard, table_pen, theme, zotero,
};
use crate::{colors, paste_picture};

/// The document's own save stamps: zoom, last-modified-by, created, modified and revision.
type SaveStamps = (Option<wordcraft_doc::Zoom>, String, String, String, u32);

impl WordApp {
    /// Runs a command from a pointer gesture without automatically scrolling to the caret.
    /// Table and ruler gestures and picture or shape selection use this when the pointer
    /// already identifies the target.
    pub(crate) fn run_keep_view(&mut self, id: &str, params: Value) -> Result<Value, String> {
        self.canvas.keep_view = true;
        let r = self.run(id, params);
        self.canvas.keep_view = false;
        r
    }

    /// Run a command as the input method's own transaction while preserving every normal
    /// [`Self::run`] side effect (save prompts, clipboard, body-epoch tracking, status, …).
    ///
    /// The origin is restored on every return, including errors and nested commands.
    pub(crate) fn run_ime(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let previous = std::mem::replace(&mut self.ime_origin, true);
        let result = self.run(id, params);
        self.ime_origin = previous;
        result
    }

    /// Run a command the user asked for (ribbon, shortcut, Backstage, file drop). New, Open,
    /// Close, Envelopes, Labels and Finish & Merge on a document with unsaved changes first ask
    /// Save / Don't Save / Cancel, and the command runs once that is answered (`ui.saveChanges`).
    pub fn run(&mut self, id: &str, params: Value) -> Result<Value, String> {
        if id == "file.close"
            && let Some(result) = self.raise_closing()
        {
            return Ok(result);
        }
        if id == "ui.quit" {
            self.clear_command_targets(id);
            return Ok(json!({"quit": self.quit()}));
        }
        // Undo and Redo act on whole steps: a SmartArt typing run still open is folded into its one step first,
        // or Undo would take back only the last keystroke of it.
        if matches!(id, "edit.undo" | "edit.undoTo" | "edit.redo") {
            crate::dialogs_smart_art::close_typing_run(self);
        }
        // Comment text still being typed is written first, so a save or export has it and a
        // close, New or Open counts it as a change (#1348). A draft the document refuses is not
        // part of it: saving and exporting go on without it (the refusal stays on the status
        // line), and replacing the document asks Save / Don't Save / Cancel about it.
        let refused = if flushes_comment_drafts(id, &params) { panes::flush_comment_drafts(self).err() } else { None };
        // The host saves or closes the document as it stands, so after the draft is in it. A
        // draft the document refused is not in it: fall through to the unsaved-work guard.
        // The host saves or closes the document as it stands: its Visual Basic drafts are part of
        // it, so they are written (or refused) before the host is told (#8297).
        // Only the host-owned document's Close commits drafts before the host hook: another
        // document uses its ordinary Close, its Save / Don't Save / Cancel prompt and `force`.
        let host_owned = self.services.host.is_some() && self.services.host_document == Some(self.session.document_id());
        let host_commit = if id == "file.save" { self.services.host.is_some() } else { host_owned };
        if refused.is_none()
            && matches!(id, "file.save" | "file.close")
            && host_commit
            && let Err(e) = self.commit_vba_drafts()
        {
            self.status(e.clone());
            return Err(e);
        }
        if refused.is_none()
            && let Some(r) = self.host_command(id, &params)
        {
            return r;
        }
        // An add-in command run from the interface: its dialog or file comes after it (below).
        let plugin = (id == "plugins.run").then(|| params.get("plugin").and_then(Value::as_str).map(str::to_string)).flatten();
        if id == "file.recover" && params.as_object().is_none_or(|p| p.is_empty()) {
            self.ui.backstage = true;
            self.ui.backstage_page = "recover".into();
        }
        // A button whose command needs input the user hasn't given yet opens its dialog (#240).
        if let Some(name) = input_dialog(id, &params)
            && command_enabled(self, id)
        {
            let _ = dialogs::open(self, name, &params);
            return Ok(json!({"pending": name}));
        }
        // The same unsaved work the control channel's refusal covers, so the prompt and the
        // refusal can't drift apart (#3274).
        if (self.document_unsaved() || refused.is_some()) && discards_document(id, &params) && !self.closes_only_its_window(id, &params) {
            // PLAN: assumed shell-w8's `begin_closing(scope, documents, then, params) -> Result<Value, String>` opens the prompt.
            return self.begin_closing(CloseScope::Close, vec![self.session.document_id()], id.to_string(), params);
        }
        // All ordinary Paste controls use the same system clipboard formats.
        let mut params = params;
        let bitmap_if_empty = match system_clipboard::fill(self, id, &mut params) {
            system_clipboard::PasteFill::Continue => false,
            system_clipboard::PasteFill::BitmapIfEmpty => true,
            system_clipboard::PasteFill::Handled(result) => return result,
        };
        let applied = applied_font(id, &params);
        let previous = std::mem::replace(&mut self.user_origin, true);
        let r = if bitmap_if_empty { self.execute_command(id, params, true) } else { self.execute_user(id, params) };
        self.user_origin = previous;
        // A save error already on the status line is the reason to see; the refusal shows otherwise.
        if let (Some(e), true) = (refused, r.is_ok()) {
            self.status(e);
        }
        if let (Ok(_), Some(name)) = (&r, applied) {
            push_recent_font(&mut self.ui.font_picker.recent, &name);
        }
        if matches!(id, "insert.picture" | "insert.icon") {
            self.select_inserted_picture(&r);
        }
        // User proofing opens the persistent task pane; scripts keep structured results.
        // Right-click and Shift+F10 retain their compact suggestions menu.
        if matches!(id, "review.spelling" | "review.editor")
            && let Ok(v) = &r
        {
            self.spelling_review = Some(crate::proofing_pane::SpellingForm::new(self, v.clone()));
        }
        let mut r = system_clipboard::explain(self, id, r);
        if let (Some(plugin), Ok(v)) = (&plugin, &r)
            && let Err(e) = crate::plugin_ui::after_run(self, plugin, v)
        {
            r = Err(e);
        }
        // Check Accessibility shows its findings in the Accessibility pane, kept up to date there.
        if id == "file.accessibility" && r.is_ok() {
            self.session.view.accessibility_pane = true;
        }
        // Match Fields and Check for Errors show what they found.
        if let Ok(v) = &r {
            let _ = dialogs::merge_dialogs::report(self, id, v);
        }
        r
    }

    /// File › Export's `copy` (#6131) writes a copy and never the document's own file. A host
    /// page's Save writes the opened file under its own name and its flag can't say "copy", so a
    /// copy named like the opened file would overwrite it with unsaved text; and `password`
    /// changes the document's own later saves. Both are refused before anything is written.
    fn copy_save(&self, id: &str, name: &str, params: &Value) -> Result<bool, String> {
        let as_copy = params.get("copy").and_then(Value::as_bool) == Some(true);
        if !as_copy {
            return Ok(false);
        }
        let opened = self.session.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
        // Compare file names only: a copy given as a path still lands on the opened file's name.
        let copy_name = std::path::Path::new(name).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| name.to_string());
        if opened.as_deref() == Some(copy_name.as_str()) {
            return Err("a copy can't have the same name as the open document: choose another name".into());
        }
        if matches!(id, "file.save" | "file.saveAs") && params.get("password").is_some_and(|pw| !pw.is_null()) {
            return Err("`password` changes the document's own saves, so it can't come with `copy` (use file.encrypt)".into());
        }
        Ok(true)
    }

    /// A copy (File › Export, #6131) writes its bytes with fresh save stamps; the document's own
    /// are then put back, so its next Save still goes to the original file.
    fn restore_copy_stamps(&mut self, as_copy: bool, stamps: &SaveStamps) {
        if as_copy {
            let (zoom, by, created, modified, revision) = stamps;
            (
                self.session.doc.settings.zoom,
                self.session.doc.core.last_modified_by,
                self.session.doc.core.created,
                self.session.doc.core.modified,
                self.session.doc.core.revision,
            ) = (*zoom, by.clone(), created.clone(), modified.clone(), *revision);
        }
    }

    /// Run a command for a script or an agent (control channel, MCP bridge): never asks first.
    /// UI-level commands (`ui.*`) are handled here, the rest by the engine.
    pub fn execute(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let open_path = (id == "file.open").then(|| params.get("path").and_then(Value::as_str).map(str::to_string)).flatten();
        let password_retry = id == "file.open" && params.get("password").is_some();
        let deferred = if password_retry
            && let Some(path) = open_path.as_deref()
            && let Some(i) = match params.get("pluginOpenRequest").and_then(Value::as_u64) {
                Some(request) => self.plugin_open.iter().position(|d| d.request == request && d.path == path),
                None => (self.plugin_open.iter().filter(|d| d.path == path).count() == 1)
                    .then(|| self.plugin_open.iter().position(|d| d.path == path))
                    .flatten(),
            } {
            Some((i, self.plugin_open.remove(i)))
        } else {
            None
        };
        let r = self.execute_command(id, params, false);
        if let Some((i, d)) = deferred
            && open_path.as_deref() == Some(d.path.as_str())
        {
            match &r {
                Ok(v) => crate::plugin_ui::complete_deferred(self, d, v),
                Err(_) => self.plugin_open.insert(i.min(self.plugin_open.len()), d),
            }
        }
        r
    }

    /// Resolving a comment saves the text typed in an open edit of its thread first and flushes
    /// the thread's reply draft, but only after checking that the resolve target is valid (#9389).
    /// Drafts in other threads stay drafts (#9390). If saving the open edit is refused, the
    /// comment stays unresolved and the draft is kept.
    fn save_comment_drafts_before_resolve(&mut self, params: &Value) -> Result<(), String> {
        if let Ok(target) = wordcraft_engine::cmd::review::resolve_comment_target(&self.session, params) {
            panes::commit_open_comment_edit(self, target)?;
            let _ = panes::flush_resolved_reply_draft(self, target);
        }
        Ok(())
    }

    /// The IME state after a command: a composition belongs to the content it began in.
    fn interrupt_ime_after_replacement(&mut self, body_epoch: u64, math_session: Option<u64>, composing_before: bool) {
        if self.session.ime_body_epoch() != body_epoch {
            self.canvas.ime_interrupted_preedit |= composing_before;
            // The body (or the whole document) was replaced under the same id — setText, a
            // version restore, compare, Undo/Redo. A composition belongs to the old content:
            // drop its pre-edit and ask the platform to interrupt it, even when the new bounded
            // window happens to be identical.
            self.canvas.ime_preedit.clear();
            self.canvas.ime_preedit_range = None;
            self.canvas.ime_window_cache = None;
            self.canvas.ime_interrupt_now = true;
        }
        if self.session.math.as_ref().map(|m| m.session) != math_session {
            self.canvas.ime_interrupted_preedit |= composing_before;
            // Entering, leaving or replacing the edited equation changes the IME target's
            // replacement epoch under the same document id. The old composition belongs to a
            // tree this session no longer edits.
            self.canvas.ime_preedit.clear();
            self.canvas.ime_preedit_range = None;
            self.canvas.ime_interrupt_now = true;
        }
    }

    pub(crate) fn execute_command(&mut self, id: &str, params: Value, bitmap_if_empty: bool) -> Result<Value, String> {
        self.clear_command_targets(id);
        if let Some(error) = self.document_required_error(id) {
            return Err(error);
        }
        let forced = params.get("force").and_then(Value::as_bool) == Some(true);
        // Joining replaces the document (or opens another into the room): the engine sees only
        // the session's own dirty flag, so the interface's Visual Basic and comment drafts need
        // this preflight too. A discard the user authorized in the Share dialog allows it.
        if id == "collab.join" && params.as_object().is_some_and(|o| !o.is_empty()) && params.get("mode").and_then(Value::as_str) != Some("share") {
            let doc = self.session.document_id();
            // A join with `path` opens that file, and an open replaces only an untouched blank
            // document: a used or dirty current document is kept beside the joined one, so its
            // work is not at risk. When the current document is an untouched blank the open
            // would replace it, and interface-only drafts on it still need the consent.
            let path_backed = params.get("path").and_then(Value::as_str).is_some_and(|p| !p.trim().is_empty());
            let replaces = !path_backed || self.session.is_untouched_blank();
            let authorized = self.collab.join_discard.is_some_and(|(d, rev)| d == doc && rev == self.session.rev());
            if replaces && !authorized && (self.document_unsaved_by_id(doc) || self.document_has_comment_drafts(doc)) {
                return Err(
                    "the open document has unsaved changes (including Visual Basic or comment drafts): save them, or discard them before joining"
                        .into(),
                );
            }
        }
        if flushes_comment_drafts(id, &params)
            && let Err(e) = panes::flush_comment_drafts(self)
            && discards_document(id, &params)
            && !forced
            && !self.closes_only_its_window(id, &params)
        {
            return Err(e.to_string());
        }
        if matches!(
            id,
            "file.save"
                | "file.saveAs"
                | "file.saveTemplate"
                | "file.exportPdf"
                | "file.exportPng"
                | "file.print"
                | "file.printPdf"
                | "file.share"
                | "ui.print"
                | "ui.printSubmit"
        ) && let Err(e) = self.commit_vba_drafts()
        {
            return Err(e);
        }
        // A programmatic host Close commits this document's Visual Basic drafts first too, as
        // the interactive `run` path does (#8297).
        if id == "file.close"
            && self.services.host.is_some()
            && self.services.host_document == Some(self.session.document_id())
            && let Err(e) = self.commit_vba_drafts()
        {
            return Err(e);
        }
        if let Some(r) = self.host_command(id, &params) {
            return r;
        }
        if let Some(r) = self.ui_command(id, &params) {
            return r;
        }
        if id == "review.resolveComment" {
            self.save_comment_drafts_before_resolve(&params)?;
        }
        if id == "file.close" {
            return self.close_document(&params);
        }
        // `file.closeDocument` closes the document its `id` names (the active one by default):
        // the same unsaved work would go with it, so it needs the same explicit `force` (#3274).
        if id == "file.closeDocument"
            && let Some(e) = crate::control::close_refused(self, id, &params)
        {
            return Err(e.into());
        }
        if id == "file.autosave" {
            let r = self.set_autosave(&params);
            if let Err(e) = &r {
                self.status(e.clone());
            }
            return r;
        }
        if let Some(r) = table_pen::toggle(self, id, &params) {
            return r;
        }
        let ctx = self.ctx.clone();
        if let Some(r) = zotero::command(self, id, &params, ctx.as_ref()) {
            if let Err(e) = &r {
                self.status(e.clone());
            }
            return r;
        }
        // Web: saving and exporting become downloads.
        if self.browser_saves() && matches!(id, "file.save" | "file.saveAs" | "file.exportPdf" | "file.exportPng") {
            let name = params.get("path").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| self.web_save_name(id));
            // Inspect only the suffix bytes: no full-name allocation or UTF-8 slicing.
            let has_pdf_suffix = name.as_bytes().last_chunk::<4>().is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".pdf"));
            let name = if id == "file.exportPdf" && !has_pdf_suffix { format!("{name}.pdf") } else { name };
            // `copy` (File › Export, #6131) writes a copy: the document keeps its unsaved changes,
            // its name and its save stamps, as for a PDF.
            let as_copy = self.copy_save(id, &name, &params)?;
            // A save with a password encrypts this and later saves (`file.save`'s `password`).
            if matches!(id, "file.save" | "file.saveAs")
                && let Some(pw) = params.get("password").filter(|v| !v.is_null())
            {
                if !wordcraft_engine::io::can_encrypt(&name) || pw.as_str().is_none_or(str::is_empty) {
                    return Err("only Word documents (.docx, .docm, .dotx, .dotm) and OpenDocument text files (.odt, .ott) can be saved with a password, and it can't be empty".into());
                }
                self.session.run("file.encrypt", &json!({"password": pw})).map_err(|e| e.to_string())?;
            }
            // Like a failed native save, a failed serialization or delivery keeps the save stamps.
            let dirty_before = self.session.dirty;
            let before_stamp = (
                self.session.doc.settings.zoom,
                self.session.doc.core.last_modified_by.clone(),
                self.session.doc.core.created.clone(),
                self.session.doc.core.modified.clone(),
                self.session.doc.core.revision,
            );
            // A save is a save, download or not: advance the revision and modified stamp (#262).
            // A copy carries fresh stamps too, but the document's own are put back after.
            if matches!(id, "file.save" | "file.saveAs") {
                self.session.stamp_save();
            }
            // Word documents are encrypted with the document's password, if it has one.
            let password =
                if matches!(id, "file.save" | "file.saveAs") { self.session.password.as_ref().map(wordcraft_engine::Password::as_str) } else { None };
            let opts = wordcraft_engine::cmd::file::export_options(&self.session, &params);
            let bytes = match wordcraft_engine::io::save_bytes_with(&name, &self.session.doc, password, &opts) {
                Ok(bytes) => bytes,
                Err(error) => {
                    (
                        self.session.doc.settings.zoom,
                        self.session.doc.core.last_modified_by,
                        self.session.doc.core.created,
                        self.session.doc.core.modified,
                        self.session.doc.core.revision,
                    ) = before_stamp;
                    return Err(error);
                }
            };
            self.restore_copy_stamps(as_copy, &before_stamp);
            // An export is a copy, and so is a save in a format that doesn't keep everything (a
            // page image, plain text): the document itself still has unsaved changes.
            let marked_saved = matches!(id, "file.save" | "file.saveAs") && !as_copy && keeps_everything(&name);
            // The ticket's answer may be a failure: what the save stamped is put back then (`settle_saves`).
            // A copy already restored its stamps above, so settling it leaves the document's own stamps alone.
            let undo_stamp: Option<Box<dyn FnOnce(&mut wordcraft_engine::Session)>> =
                (matches!(id, "file.save" | "file.saveAs") && !as_copy).then(|| {
                    let dirty = dirty_before;
                    Box::new(move |session: &mut wordcraft_engine::Session| {
                        (
                            session.doc.settings.zoom,
                            session.doc.core.last_modified_by,
                            session.doc.core.created,
                            session.doc.core.modified,
                            session.doc.core.revision,
                        ) = before_stamp;
                        session.dirty = dirty;
                    }) as Box<dyn FnOnce(&mut wordcraft_engine::Session)>
                });
            // Save As tells the host page the document is now this file, which it only is when the
            // save marks it saved. A Save under a name the page never sent (an untitled document,
            // an imported .doc saved as .docx) is a new file too, never an overwrite.
            let opened_name = self.session.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().to_string());
            let new_file = id == "file.saveAs" || opened_name.as_deref() != Some(name.as_str());
            let len = bytes.len();
            // PLAN: assumed `self.host.files()` is the app's `craft::host::Files`.
            let request = PickRequest::save("document").file_name(name.clone()).save_as(marked_saved && new_file);
            let ticket = self.host.files().save(request, bytes);
            if marked_saved {
                self.session.dirty = false;
                // PLAN(shell-w8): `settle_saves` sets `session.path` when the answer's `records_file()` is true (S-L159).
            }
            // The browser's picker writes the file later (#1315): until it says how that went
            // (`settle_saves` reads the ticket), the document's save isn't confirmed.
            let document = self.session.document_id();
            let rev = self.session.rev();
            let pending = ticket.0;
            self.saves_in_flight.push(SaveInFlight { ticket, name: name.clone(), document, marked_saved, rev, undo_stamp });
            return Ok(json!({"downloaded": name, "bytes": len, "pendingSave": pending}));
        }
        let document = self.session.document_id();
        let body_epoch = self.session.ime_body_epoch();
        let math_session = self.session.math.as_ref().map(|m| m.session);
        let composing_before = !self.canvas.ime_preedit.is_empty();
        let old_path = self.session.path.clone();
        let r = if self.ime_origin { self.session.run_ime(id, &params) } else { self.session.run(id, &params) };
        // Only the engine's no-content result can fall back. Protection and insertion failures
        // still report their own error, and the empty paste did not create an undo step.
        if bitmap_if_empty
            && matches!(&r, Err(wordcraft_engine::CmdError::ClipboardEmpty))
            && let Some(clip) = system_clipboard::handle(self)
            && let Some(png) = paste_picture::bitmap_png(&clip).inspect_err(|e| self.status(e.clone()))?
        {
            return paste_picture::insert_bitmap(self, &png);
        }
        let r = r.map_err(|e| e.to_string());
        self.interrupt_ime_after_replacement(body_epoch, math_session, composing_before);
        // Copy and Cut put what they took on the system clipboard, whichever control ran them
        // (the ribbon, a context menu, the native menu, or the Cmd+C/X event). Only the key event
        // used to write it, so a Cut button deleted the words without copying them.
        if matches!(id, "edit.copy" | "edit.cut")
            && let Ok(v) = &r
            && let Some(ctx) = &ctx
        {
            // Its HTML too when it has some (an equation as MathML, #816).
            crate::system_clipboard::put_result(self, ctx, v);
        }
        // Another document is shown (not when Open only showed its picker): the window's state
        // for the one it showed is put aside.
        if self.session.document_id() != document {
            // A requested New/Open wins over the asynchronous startup recovery scan.
            // Older copies remain available through File > Recover.
            self.recovery_seen = true;
            self.sync_document();
        }
        if let Ok(v) = &r {
            self.note_file_on_disk(id, &params, v);
        }
        // A Markdown file edited in the formatted view was written out again, not kept as it was.
        if let Ok(v) = &r
            && matches!(id, "file.save" | "file.saveAs")
            && v.get("rewritten").and_then(Value::as_bool) == Some(true)
        {
            self.status_long(tl!("Saved. Edits in the formatted view meant writing the Markdown out again, so its own layout wasn't kept."));
        }
        // A renamed file is the same file: AutoSave keeps covering it, and Recent drops the old name.
        if r.is_ok()
            && id == "file.rename"
            && let Some(old) = old_path.filter(|old| self.session.path.as_ref() != Some(old))
        {
            if self.autosave_path.as_ref() == Some(&old) {
                self.autosave_path = self.session.path.clone();
            }
            if self.read_from.as_ref() == Some(&old) {
                self.read_from = self.session.path.clone();
            }
            let old = old.to_string_lossy();
            self.ui.recent.retain(|r| *r != old);
        }
        if let Ok(v) = &r {
            self.keep_web_font(id, &params, v);
        }
        self.after_command(id);
        panes::after_comment_command(self, id, r.is_ok());
        if let Err(e) = &r {
            self.status(e.clone());
        }
        r
    }

    /// Web: store a font added from bytes, or forget the removed ones ([`Services::store_font`]).
    fn keep_web_font(&self, id: &str, params: &Value, result: &Value) {
        match id {
            "font.add" => {
                if let (Some(store), Some(file), Some(data)) =
                    (&self.services.store_font, result.get("file").and_then(Value::as_str), params.get("data").and_then(Value::as_str))
                    && let Some(bytes) = wordcraft_engine::cmd::insert::base64_decode(data)
                {
                    store(file, &bytes);
                }
            }
            "font.remove" => {
                if let Some(forget) = &self.services.forget_font {
                    for f in result.get("removed").and_then(Value::as_array).into_iter().flatten() {
                        if let Some(file) = f.get("file").and_then(Value::as_str) {
                            forget(file);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// User commands can ask for a supported Save As target or an opening password (#55).
    /// Scripts and agents use [`WordApp::execute`], which never opens these dialogs.
    pub(crate) fn execute_user(&mut self, id: &str, params: Value) -> Result<Value, String> {
        // Legacy Word files are import-only (#2445). Only a user's implicit Save asks for
        // a supported target; scripts and explicitly supplied paths keep their normal errors.
        if id == "file.save"
            && params.get("path").and_then(Value::as_str).is_none()
            && self.has_document()
            && self.legacy_word_path()
            && !self.browser_saves()
        {
            return match self.save_as(file_dialogs::AfterSave::Nothing) {
                file_dialogs::Asked::Done(r) => r,
                file_dialogs::Asked::Pending => Ok(json!({"pending": "saveAs"})),
                file_dialogs::Asked::Busy => Ok(json!({"saved": false})),
            };
        }
        // Opening a file, or a new document from a template, reads a file that may be protected.
        let retry = matches!(id, "file.open" | "file.newFromTemplate").then(|| params.clone());
        let retry_path = retry.clone();
        let r = self.execute(id, params);
        if let (Err(e), Some(params)) = (&r, retry)
            && wordcraft_engine::io::needs_password(e)
        {
            let path = params.get("path").and_then(Value::as_str).unwrap_or("");
            let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| path.to_string());
            dialogs::prompts::open_password(self, &name, id, params);
            return Ok(json!({"pending": "password"}));
        }
        // Whoever asked, a failed open names the file and the cause (#1103).
        if let (Err(e), Some(params)) = (&r, retry_path) {
            let path = params.get("path").and_then(Value::as_str).unwrap_or("");
            self.report_open_failure(path, e);
        }
        r
    }

    /// [`WordApp::execute_user`] for a command a prompt or a finished save held back. A failed
    /// open also leaves Backstage, whose list isn't where that failure gets shown (#1103); a
    /// direct open from Recent keeps File open and reports there instead (#2938).
    pub(crate) fn execute_held_back(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let r = self.execute_user(id, params);
        if r.is_err() && id == "file.open" {
            self.ui.backstage = false;
        }
        r
    }

    /// Which file on disk the document is in, after `file.save`, `file.saveAs` or `file.open`.
    fn note_file_on_disk(&mut self, id: &str, params: &Value, v: &Value) {
        // A save makes the file eligible for AutoSave without changing the document's switch choice.
        if matches!(id, "file.save" | "file.saveAs")
            && v.get("saved").and_then(Value::as_bool) == Some(true)
            && v.get("path").and_then(Value::as_str).map(std::path::Path::new) == self.session.path.as_deref()
        {
            self.autosave_path = self.session.path.clone();
            self.read_from = self.session.path.clone();
        }
        // A file read from disk may have AutoSave turned on for it; one opened from bytes only
        // names a file it never read.
        // `file.open` without a path only asks for the picker, and `data` that isn't a string is
        // ignored (the file is read from disk).
        if id == "file.open" && params.get("path").and_then(Value::as_str).is_some() && v.get("alreadyOpen").and_then(Value::as_bool) == Some(false) {
            self.read_from = if params.get("data").and_then(Value::as_str).is_some() { None } else { self.session.path.clone() };
        }
    }

    fn after_command(&mut self, id: &str) {
        self.canvas.glide.restart(craft::platform::clock::monotonic_ms());
        if id == "view.outline" {
            self.ui.nav_tab = "headings".into();
        }
        if matches!(id, "view.readColumnWidth" | "view.readTextSize" | "view.readLineSpacing") {
            self.canvas.read_force_reflow = true;
        }
        if id == "view.readMode" {
            self.canvas.read_first_visible = None;
        }
        // Drawing leaves the caret where it was: following it would pull the view off the ink.
        // Pointer gestures using `run_keep_view` also keep the view in place. A caret in an empty
        // story (a footer just made) also spans the whole story: it isn't a selection of it, and
        // the view follows it. Saving, exporting, printing, the document's properties and File ›
        // Options move neither the caret nor the text, so the view stays where the user is
        // reading (#3864); AutoSave runs its save on the session and never gets here.
        let file_keeps_view = matches!(
            id,
            "file.save"
                | "file.saveAs"
                | "file.saveTemplate"
                | "file.exportPdf"
                | "file.exportPng"
                | "file.printPdf"
                | "file.print"
                | "file.printMarkup"
                | "file.properties"
                | "file.info"
                | "file.rename"
                | "file.privacy"
                | "file.privacyOptions"
                | "file.setAuthor"
                | "file.compatibility"
                | "file.encrypt"
                | "file.share"
                | "file.options"
        );
        if (self.session.selects_whole_story() && !self.session.sel.is_collapsed()) || id == "select.all" || self.canvas.keep_view {
            self.canvas.scroll_to_caret = false;
        } else if !file_keeps_view && !["ui.", "view.", "document.", "format.state", "draw."].iter().any(|p| id.starts_with(p)) {
            self.canvas.scroll_to_caret = true;
        }
        // A command that changes nothing and only asks for its dialog (Font Dialog, Zoom, Page Setup…) opens it for a
        // script too, as production did: the dialog is what the script asked for. A command that changes the document
        // and lacked its input (Insert Icon without an `id`) gives a script its data and opens nothing.
        let launcher = self.session.registry.get(id).is_some_and(|spec| !spec.mutates);
        let origin = self.user_origin;
        self.user_origin = origin || launcher;
        for req in std::mem::take(&mut self.session.ui_requests) {
            self.handle_request(&req);
        }
        self.user_origin = origin;
        // The open document goes to the front of the recent list after every command. The recent
        // commands (`ui.recentRemove`, `ui.recentClear`) return from `ui_command` before this
        // runs, so taking a document off the list is never undone by the re-add (#2716).
        if let Some(p) = self.session.path.as_ref().map(|p| p.to_string_lossy().to_string())
            && self.ui.recent.first() != Some(&p)
        {
            self.ui.recent.retain(|r| *r != p);
            self.ui.recent.insert(0, p);
            self.ui.recent.truncate(MAX_RECENT);
        }
        if !self.session.status.is_empty() {
            // Engine messages are English; the catalog translates the ones it knows.
            let s = std::mem::take(&mut self.session.status);
            let s = tl!(&s).to_string();
            self.status(s);
        }
        if matches!(id, "table.deleteTable")
            || (self.canvas.table_tool == Some(crate::table_pen::TableTool::Erase) && self.session.sel.focus.path.cell().is_none())
        {
            crate::table_pen::stop(self);
        }
    }

    /// Requests commands make of the UI (open a dialog…).
    pub(crate) fn handle_request(&mut self, req: &Value) {
        // Made for a document that isn't shown (an agent's command run there): its window handles
        // it when it draws.
        if let Some(document) = req.get("document").and_then(Value::as_u64)
            && document != self.session.document_id()
        {
            let app_wide = req.get("interfaceTheme").is_some() || req.get("toggle").and_then(Value::as_str) == Some("interfaceTheme");
            if app_wide || req.get("close").is_some() || !self.queue_for_window(document, req) {
                self.handle_request_for(document, req);
            }
            return;
        }
        // Ctrl+F: type straight into the Navigation pane's search box (#712).
        if req.get("focus").and_then(Value::as_str) == Some("navSearch") {
            self.nav_search_focus = true;
            self.ui.nav_tab = "results".into();
        }
        // #1861: the registered Interface Theme command drives the same setting as Options.
        if let Some(name) = req.get("interfaceTheme").and_then(Value::as_str)
            && let Some(a) = theme::Appearance::from_code(name)
        {
            self.ui.theme = a;
        }
        if req.get("toggle").and_then(Value::as_str) == Some("interfaceTheme") {
            self.ui.theme = if self.ui_is_dark() { theme::Appearance::Light } else { theme::Appearance::Dark };
        }
        // An add-in's web page (`plugins.openHomepage`); only web links get this far.
        if let Some(url) = req.get("openUrl").and_then(Value::as_str) {
            self.canvas.open_url = Some(url.to_string());
        }
        if let Some(what) = req.get("open").and_then(Value::as_str) {
            match what {
                "openFile" => self.open_dialog(),
                "saveAs" => {
                    self.save_as_dialog();
                }
                "exportPdf" => self.export_dialog("pdf"),
                "exportPng" => self.export_dialog("png"),
                "insertPicture" => self.pick_picture(),
                "addFont" => self.pick_font(),
                "loadSystemFonts" => self.load_system_fonts(),
                "print" => {
                    self.ui.backstage = true;
                    self.ui.backstage_page = "print".into();
                }
                "options" => {
                    self.ui.backstage = true;
                    self.ui.backstage_page = "options".into();
                    if let Some(pane) = req.get("pane").and_then(Value::as_str) {
                        self.ui.options_pane = pane.into();
                    }
                }
                // Programmatic calls never open dialogs: a script or an agent gets the command's data (a command
                // with no input lists what it would ask for) and no dialog is left open behind it.
                "pasteSpecial" if self.user_origin => {
                    let _ = dialogs::open(self, "pasteSpecial", req);
                }
                "newWindow" => self.new_window(),
                "pasteSpecial" => {}
                other if self.user_origin => {
                    let _ = dialogs::open(self, other, &json!({}));
                }
                _ => {}
            }
        }
        if req.get("close").is_some() {
            self.quit_requested = true;
        }
        crate::windows::arrange::request(self, req);
        // An Office add-in's command: its task pane, or a function in its hidden page.
        if let Some(p) = req.get("officePane") {
            let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            crate::office_pane::open(self, &s("plugin"), &s("title"), &s("url"), p.get("pane").and_then(Value::as_str));
        }
        if let Some(p) = req.get("officeFunction") {
            let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            crate::office_pane::run_function(self, &s("plugin"), &s("url"), &s("function"), &s("control"));
        }
        // A word from a command for the status bar (Save turning a .docx with macros into a .docm).
        if let Some(text) = req.get("status").and_then(Value::as_str) {
            self.status(text.to_string());
        }
    }

    /// A request made for document `document`, which isn't shown and which no other window
    /// handles: the interface theme is the app's and changes; Close closes that document if it
    /// has nothing unsaved; the rest (dialogs, panes, focus, scrolling) are about a window's page
    /// and are dropped, as no window shows the document.
    fn handle_request_for(&mut self, document: u64, req: &Value) {
        let theme_only = req.get("interfaceTheme").is_some() || req.get("toggle").and_then(Value::as_str) == Some("interfaceTheme");
        if theme_only {
            let mut req = req.clone();
            if let Some(o) = req.as_object_mut() {
                o.remove("document");
            }
            self.handle_request(&req);
            return;
        }
        if req.get("close").is_some() {
            let dirty = self.session.documents().iter().any(|d| d.id == document && d.dirty);
            if dirty {
                log::warn!("not closing document {document}: it has unsaved changes");
            } else if let Err(e) = self.session.close_document(document) {
                log::warn!("closing document {document}: {e}");
            }
            self.sync_document();
            return;
        }
        log::warn!("dropped a request for document {document}, which no window shows: {req}");
    }

    /// Commands that live in the UI layer.
    /// Save and Close when the page embedding the app owns the document ([`crate::Services::host`]):
    /// handed to it, never asking about unsaved changes (the live room keeps every edit).
    fn host_command(&mut self, id: &str, p: &Value) -> Option<Result<Value, String>> {
        let request = match id {
            // The host's Save carries no arguments: a save with a path, a copy, a password or a
            // document of its own is the document's own save path, which checks them and can
            // refuse (#8297).
            "file.save" if p.as_object().is_none_or(|o| o.is_empty()) => crate::HostRequest::Save,
            // `save: true` asks for save-before-close; the host hook cannot await that order.
            "file.close" if p.get("save").and_then(Value::as_bool) == Some(true) => return None,
            "file.close" => crate::HostRequest::Close,
            _ => return None,
        };
        let host = self.services.host.as_ref()?;
        // The page owns the document it opened; after File › New or an opened/dropped document,
        // Save and Close use the normal document path instead of a closed room (#8297).
        if self.services.host_document != Some(self.session.document_id()) {
            return None;
        }
        host(request);
        Some(Ok(json!({"host": if request == crate::HostRequest::Save { "save" } else { "close" }})))
    }

    pub(crate) fn ui_command(&mut self, id: &str, p: &Value) -> Option<Result<Value, String>> {
        let s = |k: &str| p.get(k).and_then(Value::as_str);
        Some(Ok(match id {
            "ui.checkForUpdates" | "help.checkForUpdates" => {
                crate::updates_ui::check(self);
                Value::Null
            }
            "ui.tab" => {
                let tab = s("tab").unwrap_or("Home").to_string();
                if tab == "File" {
                    self.ui.backstage = true;
                } else {
                    self.ui.tab = tab;
                    self.ui.backstage = false;
                }
                json!({"tab": self.ui.tab})
            }
            "ui.backstage" => {
                self.ui.backstage = p.get("value").and_then(Value::as_bool).unwrap_or(!self.ui.backstage);
                if let Some(pg) = s("page") {
                    self.ui.backstage_page = pg.into();
                }
                if let Some(pane) = s("pane") {
                    self.ui.options_pane = pane.into();
                }
                json!({"backstage": self.ui.backstage})
            }
            "ui.dialog" if s("name") == Some("colors") => {
                // The font colour's More Colors… (#606); `tab`: standard or custom.
                let _ = colors::open(self, "colors", p);
                json!({"dialog": "colors"})
            }
            // Developer › Ribbon Buttons with a macro picked (`macro`), as the Macros window's Add to Ribbon.
            "ui.dialog" if s("name") == Some("ribbonButtons") => {
                if self.dialog.as_ref().is_some_and(|d| d.dirty_vba()) {
                    json!({"dialog": self.dialog.as_ref().map(|d| d.name())})
                } else {
                    let macro_name = s("macro").map(str::to_string);
                    let plugin = s("plugin").map(str::to_string);
                    let d = crate::dialogs_developer::buttons_dialog(self, macro_name.as_deref(), plugin.as_deref());
                    self.dialog = Some(crate::office_dialog::OfficeDialog::Developer(d));
                    json!({"dialog": "ribbonButtons"})
                }
            }
            "ui.dialog" => {
                let name = s("name").unwrap_or("");
                let opened = dialogs::open(self, name, p);
                json!({"dialog": opened.map(|_| name)})
            }
            "ui.closeDialog" => {
                // PLAN: assumed `dialogs::host::close_all(&mut WordApp, &Context)` (dg.A1).
                if let Some(ctx) = self.ctx.clone()
                    && let Err(e) = dialogs::host::close_all(self, &ctx)
                {
                    return Some(Err(e));
                }
                json!({})
            }
            "ui.changePicture" => {
                let Some(media) = self.selected_picture_media() else {
                    return Some(Err("select a picture first".into()));
                };
                self.change_picture_target = Some(media);
                self.pick_picture();
                json!({"pending": self.change_picture_target.is_some()})
            }
            // The page's context menu at the caret, as Shift+F10 or the Menu key opens it (#821).
            "ui.contextMenu" => {
                // PLAN(canvas-w16): `ContextAsk` lands in `canvas/context_menu.rs` (cv.A6, S-L131).
                self.canvas.context_request = Some(crate::canvas::context_menu::ContextAsk::AtCaret);
                if let Some(ctx) = self.ctx.clone() {
                    self.canvas.focus_page(&ctx);
                }
                json!({"pending": "contextMenu"})
            }
            "ui.paneDock" => return Some(panes::dock_command(self, p)),
            "ui.collapseRibbon" => {
                self.ui.ribbon_collapsed = !self.ui.ribbon_collapsed;
                json!({"collapsed": self.ui.ribbon_collapsed})
            }
            "ui.focusRibbon" => {
                // Focus's "⋯" (#1678): `value` true drops the ribbon down over the page, false
                // puts it away; no value toggles it. Outside Focus there is no ribbon to drop:
                // it stays put away.
                let focus = chrome::Screen::of(&self.session.view) == chrome::Screen::Focus;
                match p.get("value") {
                    None => self.ribbon_dropped = focus && !self.ribbon_dropped,
                    Some(Value::Bool(on)) => self.ribbon_dropped = focus && *on,
                    Some(_) => return Some(Err("`value` must be true or false".into())),
                }
                json!({"focusRibbon": self.ribbon_dropped})
            }
            "ui.quickAccessToolbar" => {
                // Hide Quick Access Toolbar (its menu) and Show Quick Access Toolbar (the ribbon's
                // right-click menu, Customize Ribbon), #1945: `value` true shows the toolbar in
                // the title bar, false hides it; no value toggles it.
                match p.get("value") {
                    None => self.ui.quick_access_toolbar = !self.ui.quick_access_toolbar,
                    Some(Value::Bool(on)) => self.ui.quick_access_toolbar = *on,
                    Some(_) => return Some(Err("`value` must be true or false".into())),
                }
                json!({"quickAccessToolbar": self.ui.quick_access_toolbar})
            }
            "ui.keytips" => {
                if let Some(v) = p.get("value") {
                    let Some(enabled) = v.as_bool() else { return Some(Err("`value` must be a boolean".into())) };
                    self.ui.keytips_enabled = enabled;
                }
                json!({"enabled": self.ui.keytips_enabled})
            }
            "ui.dark" => {
                // A manual Light/Dark switch (toggles what is shown when no value is given).
                let dark = p.get("value").and_then(Value::as_bool).unwrap_or(!self.ui_is_dark());
                self.ui.theme = if dark { theme::Appearance::Dark } else { theme::Appearance::Light };
                json!({"dark": dark, "theme": self.ui.theme.code()})
            }
            "ui.theme" => {
                // `light`, `dark` or `system` (follow the OS appearance); no value reads it.
                if let Some(v) = s("value") {
                    match theme::Appearance::from_code(v) {
                        Some(a) => self.ui.theme = a,
                        None => return Some(Err(format!("unknown theme {v:?}; use light, dark or system"))),
                    }
                }
                json!({"theme": self.ui.theme.code(), "dark": self.ui_is_dark()})
            }
            // The chord Mod+Shift+0 is this command's default; the keymap decides a user's binding.
            "ui.resetInterfaceSize" => return self.ui_command("ui.interfaceSize", &json!({"value": "auto"})),
            "ui.interfaceSize" => {
                // `auto` (the display scale the system reports) or an absolute size in percent,
                // 50–300 (clamped); no value reads it. `percent` in the result is the size the
                // interface is drawn at. Document zoom is `view.zoom` and stays as it is.
                if let Some(v) = p.get("percent").or_else(|| p.get("value")) {
                    let size = match v.as_str() {
                        Some(a) if a.trim().eq_ignore_ascii_case("auto") => Some(theme::InterfaceSize::AUTO),
                        Some(t) => t.trim().trim_end_matches('%').trim().parse::<f64>().ok().and_then(theme::InterfaceSize::from_percent),
                        None => v.as_f64().and_then(theme::InterfaceSize::from_percent),
                    };
                    match size {
                        Some(size) => {
                            self.ui.interface_size = size;
                            self.legacy_interface_size = None;
                        }
                        None => {
                            return Some(Err(format!(
                                "`percent` must be \"auto\" or a finite number (clamped between {} and {})",
                                theme::InterfaceSize::MIN,
                                theme::InterfaceSize::MAX
                            )));
                        }
                    }
                }
                let size = self.ui.interface_size;
                json!({"auto": size.is_auto(), "percent": size.drawn_percent_within(self.native_scale, self.auto_scale_limit)})
            }
            "ui.animations" => {
                // `system` (follow the system's animation setting), `on` or `off`; no value reads
                // it. `enabled` is what that comes to now, `system` what the system reports.
                if let Some(v) = s("value") {
                    match theme::Animations::from_code(v) {
                        Some(a) => self.ui.animations = a,
                        None => return Some(Err(format!("unknown animations setting {v:?}; use system, on or off"))),
                    }
                }
                json!({"animations": self.ui.animations.code(), "enabled": self.animations_on(), "system": self.system_animations()})
            }
            "ui.statusCount" => {
                // `words` (the default), `characters` or `charactersNoSpaces`: what the status
                // bar's live count shows; no value reads it (#2797).
                if let Some(v) = s("value") {
                    match crate::StatusCount::from_code(v) {
                        Some(c) => self.ui.status_count = c,
                        None => return Some(Err(format!("unknown status count {v:?}; use words, characters or charactersNoSpaces"))),
                    }
                }
                json!({"statusCount": self.ui.status_count.code()})
            }
            "ui.scrollSpeed" => {
                // `slow`, `normal` (the default) or `fast`: mouse-wheel scroll speed (#6146);
                // no value reads it.
                if let Some(v) = s("value") {
                    match crate::scroll::ScrollSpeed::from_code(v) {
                        Some(s) => self.ui.scroll_speed = s,
                        None => return Some(Err(format!("unknown scroll speed {v:?}; use slow, normal or fast"))),
                    }
                }
                json!({"scrollSpeed": self.ui.scroll_speed.code(), "factor": self.ui.scroll_speed.wheel_factor()})
            }
            "ui.touchpadScrollSpeed" => {
                // `slow`, `normal` (the default) or `fast`: touchpad scroll speed on Wayland (#6146);
                // no value reads it.
                if let Some(v) = s("value") {
                    match crate::scroll::ScrollSpeed::from_code(v) {
                        Some(s) => self.ui.touchpad_scroll_speed = s,
                        None => return Some(Err(format!("unknown touchpad scroll speed {v:?}; use slow, normal or fast"))),
                    }
                }
                json!({"touchpadScrollSpeed": self.ui.touchpad_scroll_speed.code(), "factor": self.ui.touchpad_scroll_speed.touchpad_factor()})
            }
            "ui.language" => {
                // `auto` (follow the system) or a language code; anything else is an error.
                if let Some(v) = s("value") {
                    match i18n::normalize_pref(v) {
                        // `frame_input` applies the preference at the next frame.
                        Some(code) => self.ui.language = code.to_string(),
                        None => {
                            let codes: Vec<&str> = i18n::Lang::all().map(i18n::Lang::code).collect();
                            return Some(Err(format!("unknown language `{v}`; use auto or one of {}", codes.join(", "))));
                        }
                    }
                }
                let lang = i18n::Lang::from_pref(&self.ui.language);
                json!({"language": self.ui.language, "effective": lang.code(), "available": i18n::Lang::all().map(|l| json!({"code": l.code(), "name": l.name()})).collect::<Vec<_>>()})
            }
            "ui.recoveryDiscard" => {
                if let Some(answer) = s("answer") {
                    let Some(id) = dialogs::prompts::pending_discard_recovery(self) else {
                        return Some(Err("no recovery discard is pending".into()));
                    };
                    let Some(ctx) = self.ctx.clone() else {
                        return Some(Err("no window to answer in".into()));
                    };
                    // PLAN: assumed `StandardPrompt` and `PromptChoice` live under `craft::ui::panels::dialog`.
                    match answer {
                        "cancel" => {
                            self.dialog_host.cancel_by_id(&ctx, id);
                        }
                        "discard" => {
                            if let Some(prompt) = self.dialog_host.get_mut_by_id::<dialogs::host::Keyed<craft::ui::dialog::StandardPrompt>>(id) {
                                prompt.inner_mut().set_choice(craft::ui::dialog::PromptChoice::Proceed);
                            }
                            self.dialog_host.confirm_by_id(&ctx, id);
                        }
                        _ => return Some(Err("`answer` must be discard or cancel".into())),
                    }
                    json!({"answered": answer})
                } else {
                    let Some(id) = s("id") else {
                        return Some(Err("`id` is required".into()));
                    };
                    let Some(info) = self.session.recovery_documents().into_iter().find(|d| d.id == id) else {
                        return Some(Err("no such recovery copy".into()));
                    };
                    dialogs::prompts::open_discard_recovery(self, &info.id, &info.name);
                    json!({"pending": "discardRecovery"})
                }
            }
            "ui.saveChanges" => {
                let answer = match s("answer") {
                    Some("save") => CloseAnswer::Save,
                    Some("dontSave") => CloseAnswer::DontSave,
                    Some("cancel") => CloseAnswer::Cancel,
                    _ => return Some(Err("`answer` must be save, dontSave or cancel".into())),
                };
                return Some(self.answer_save_changes(answer));
            }
            // Programmatic calls (`execute`, control channel, MCP) never open the Save prompt:
            // unsaved work needs `{"force": true}`, as `app.quit` does (#8709, #8793).
            // The app menu's Quit (⌘Q) runs through `WordApp::run`, which calls `self.quit()`.
            "ui.quit" => {
                if let Some(e) = crate::control::quit_refused(self, p) {
                    return Some(Err(e.into()));
                }
                self.quit_requested = true;
                json!({"quit": true})
            }
            "ui.openFileDialog" => {
                self.open_dialog();
                json!({})
            }
            // File › Save As › Save as Word Template (#2852): the Save dialog for a .dotx, in the
            // user templates folder. Opens system UI, like `ui.openFileDialog`.
            "ui.saveAsTemplate" => {
                let dir = self.save_as_template_dialog();
                json!({"dir": dir})
            }
            // The built-in file browser (#576), for when the system's file dialog doesn't show up
            // (desktop only): `purpose` is document (default), picture, recipients, save or export. A system
            // dialog still waiting for an answer is given up as cancelled.
            #[cfg(not(target_arch = "wasm32"))]
            "ui.fileBrowser" => {
                return Some(self.ask_file_browser(s("purpose").unwrap_or("document"), s("folder")));
            }
            // Mailings › Select Recipients › Use an Existing List…: pick a CSV/TSV/text file and
            // load it as the mail-merge recipients. Opens system UI, like `ui.openFileDialog`.
            "ui.openRecipientList" => {
                self.pick_recipient_list();
                // Pending while the host's picker is still open; a service that answers at once has loaded the list.
                self.recipient_list_pending = self.file_dialog_open();
                json!({"pending": self.recipient_list_pending})
            }
            // Native printing submits the selected queue on a worker; the browser owns its dialog.
            "ui.printSettings" => {
                let discover = self.services.print.as_ref().map(craft::print::spool::Spool::discoverer);
                return Some(printing::settings(&mut self.printing, p, discover.as_ref()));
            }
            "ui.printPage" => return Some(printing::print_page(self, p)),
            "ui.print" | "ui.printSubmit" => return Some(self.print_to_system(p)),
            "ui.printCancel" => return Some(printing::cancel(self)),
            // File › Options › General › Make WordCraft the default… changes the user's system
            // default apps (Linux) or opens system settings (Windows), so only a click on that
            // button does it ([`WordApp::make_default_app`]); scripts, the control channel and
            // MCP get an error.
            "ui.makeDefaultApp" => {
                return Some(Err(
                    "making WordCraft the default app needs a click in File › Options › General; scripts and agents can't change system defaults"
                        .into(),
                ));
            }
            "ui.discord" => {
                self.canvas.open_url = Some("https://discord.gg/artcraft".into());
                json!({})
            }
            "ui.caretAnimation" => {
                // File › Options › Advanced › Animation: `value` true or false turns the caret's
                // glide and fading blink on or off; no value reads it.
                match p.get("value") {
                    None => {}
                    Some(Value::Bool(on)) => self.ui.caret_animation = *on,
                    Some(_) => return Some(Err("`value` must be true or false".into())),
                }
                json!({"caretAnimation": self.ui.caret_animation})
            }
            "ui.alignmentGuides" => {
                // File › Options › Advanced › Editing: `value` true or false turns snapping to
                // alignment guides while moving pictures and shapes on or off; no value reads it.
                match p.get("value") {
                    None => {}
                    Some(Value::Bool(on)) => self.ui.alignment_guides = *on,
                    Some(_) => return Some(Err("`value` must be true or false".into())),
                }
                json!({"alignmentGuides": self.ui.alignment_guides})
            }
            "ui.citations.provider" => {
                // Citations › Provider: the citation provider. Zotero is the only one for now, so
                // choosing it changes nothing (no setting is stored, no undo step); when a second
                // provider arrives its choice goes in the preferences.
                match p.get("value").and_then(Value::as_str) {
                    Some("zotero") => json!({"provider": "zotero"}),
                    _ => return Some(Err("`value` must be \"zotero\", the only citation provider".into())),
                }
            }
            "ui.startScreen" => {
                // File › Options › General › Start-up (#766): `value` true or false turns showing
                // File › Home at start-up on or off; no value reads it.
                match p.get("value") {
                    None => {}
                    Some(Value::Bool(on)) => self.ui.start_screen = *on,
                    Some(_) => return Some(Err("`value` must be true or false".into())),
                }
                json!({"startScreen": self.ui.start_screen})
            }
            "ui.recentRemove" => {
                // Backstage ▸ Home/Open ▸ Recent: take one document off the list (Word's context
                // menu Remove). The path must be an entry that is on the list (#2716).
                let Some(path) = p.get("path").and_then(Value::as_str) else {
                    return Some(Err("`path` must name a document on the recent list".into()));
                };
                let resolved = crate::prefs::expand_recent_path(path);
                let before = self.ui.recent.len();
                self.ui.recent.retain(|r| r != path && r != &resolved);
                if self.ui.recent.len() == before {
                    return Some(Err(format!("`{path}` is not on the recent list")));
                }
                let saved = self.flush_prefs();
                if !matches!(saved, Some(Err(_))) {
                    let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(path.to_string());
                    self.status(i18n::fmt(tl!("Removed {name} from the recent list"), &[("name", &name)]));
                }
                let mut r = json!({"removed": 1, "recent": self.ui.recent});
                add_saved(&mut r, saved);
                r
            }
            "ui.recentClear" => {
                // Clear the whole list, as Word's registry clear does for recent documents (#2716).
                let removed = self.ui.recent.len();
                self.ui.recent.clear();
                let saved = self.flush_prefs();
                if !matches!(saved, Some(Err(_))) {
                    self.status(i18n::fmt(tl!("Removed {count} documents from the recent list"), &[("count", &removed.to_string())]));
                }
                let mut r = json!({"removed": removed, "recent": self.ui.recent});
                add_saved(&mut r, saved);
                r
            }
            "ui.displayServer" => {
                // File › Options › Advanced › Linux display server (#2184): `value` `auto`,
                // `wayland` or `x11`; no value reads it. The desktop app reads it at the next launch.
                match p.get("value") {
                    None => {}
                    Some(v) => match v.as_str().and_then(crate::DisplayServer::from_code) {
                        Some(d) => self.ui.display_server = d,
                        None => return Some(Err(format!("unknown display server {v}; use auto, wayland or x11"))),
                    },
                }
                json!({"displayServer": self.ui.display_server.code()})
            }
            // Shape Format › Text › Create Link: the next click on an empty text box links the
            // selected box to it (`shape.link` with that box as the target); Esc cancels.
            // Picture Format › Size › Crop: crop mode on the selected picture, or off (`crop`).
            "ui.crop" => match crop::toggle(self) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            },
            "ui.linkTextBox" => {
                let from = wordcraft_engine::cmd::objects::text_box_target(&self.session).filter(|_| command_enabled(self, "shape.link"));
                let Some((pos, _)) = from else { return Some(Err("select a text box that isn't linked yet first".into())) };
                self.canvas.link_from = Some(pos);
                self.status(tl!("Click the empty text box the text should continue in (Esc cancels)"));
                json!({"pending": "link"})
            }
            _ => return None,
        }))
    }

    /// Submit the selected print job; the implementation lives beside its localized controls.
    fn print_to_system(&mut self, p: &Value) -> Result<Value, String> {
        self.print_document = Some(self.session.document_id());
        printing::submit(self, p)
    }

    /// File › Options › General › Make WordCraft the default…: hand over to the host's
    /// [`Services::make_default_app`] and say in the status bar what happened. An error when the
    /// host has no hook (web, macOS). Only the button calls this: it is deliberately not a
    /// command, so nothing programmatic (control channel, MCP, macros) can change system defaults.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn make_default_app(&mut self) -> Result<Value, String> {
        let Some(hook) = self.services.make_default_app.as_ref() else {
            return Err("WordCraft can't change the default apps here; use your system's settings".into());
        };
        match hook() {
            Ok(DefaultApp::SettingsOpened) => {
                self.status(tl!("In Default apps, choose WordCraft for the document types you want it to open."));
                Ok(json!({"settingsOpened": true}))
            }
            Ok(DefaultApp::MadeDefault) => {
                self.status(tl!("WordCraft is now the default app for Word documents."));
                Ok(json!({"default": true}))
            }
            Err(e) => {
                log::warn!("make default app: {e:?}");
                let detail = match &e {
                    DefaultAppError::Failed(text) | DefaultAppError::SettingsFailed(text) => text.as_str(),
                    _ => "",
                };
                let msg = match e.text() {
                    Some(text) => i18n::fmt(tl!(text.english), &[("app", "WordCraft"), ("error", detail)]),
                    None => i18n::fmt(tl!("Couldn't make WordCraft the default: {error}"), &[("error", detail)]),
                };
                self.status(msg.clone());
                Err(msg)
            }
        }
    }

    /// The picker request for a mail-merge recipient list.
    fn recipients_request() -> PickRequest {
        PickRequest::open("recipients").filter("Recipient lists", &["csv", "tsv", "txt", "xlsx", "xls", "ods"])
    }

    /// Pick a recipient list; on the web the file arrives through the host's picker.
    fn pick_recipient_list(&mut self) {
        let _ = self.ask_file(Self::recipients_request(), file_dialogs::AfterPick::Recipients);
    }

    /// `ui.fileBrowser`: the in-app chooser for `purpose` (document, picture, recipients, save,
    /// export), even when a system dialog was asked for and never showed up (it is given up as
    /// cancelled). `folder` is where it starts, when it lies inside the automation folder.
    #[cfg(not(target_arch = "wasm32"))]
    fn ask_file_browser(&mut self, purpose: &str, folder: Option<&str>) -> Result<Value, String> {
        // An export that was waiting on the system dialog keeps its format.
        let pending = self.give_up_file_dialog();
        let document = self.session.document_id();
        // PLAN: the picture request's file filters come from `ask_file`'s own entry (shell-w9).
        let (request, after) = match purpose {
            "picture" => (PickRequest::open("picture"), file_dialogs::AfterPick::Picture),
            "recipients" => (Self::recipients_request(), file_dialogs::AfterPick::Recipients),
            "save" => {
                // The same request as Browse…, with the save types of the name.
                let name = self.default_save_name();
                let mut request = PickRequest::save("document").file_name(name.clone()).save_as(true);
                request.filters = crate::save_types::save_filters(&name);
                (request, file_dialogs::AfterPick::SaveAs { after: file_dialogs::AfterSave::Nothing, document })
            }
            "export" => {
                let ext = pending.unwrap_or_else(|| "pdf".into());
                let file_ext = crate::print_page::export_file_ext(&ext).to_string();
                let mut request =
                    PickRequest::save("export").file_name(format!("{}.{}", self.title_stem(), file_ext)).suggested_extension(file_ext.clone());
                // The chosen format's type, so the chooser's type menu shows it (as `export_dialog` does).
                if let Some(&(label, _)) = crate::print_page::EXPORT_FORMATS.iter().find(|&&(_, e)| e == ext) {
                    request = request.filter(tl!(label), &[file_ext.as_str()]);
                }
                (request, file_dialogs::AfterPick::Export { ext })
            }
            _ => (PickRequest::open("document"), file_dialogs::AfterPick::OpenDocument { document }),
        };
        let request = request.fallback(true);
        let inside_roots = |dir: &std::path::PathBuf| wordcraft_engine::file_access::check_read(&dir.to_string_lossy()).is_ok();
        let request = match folder.map(std::path::PathBuf::from).filter(inside_roots) {
            Some(dir) => request.directory(dir),
            None => request,
        };
        if let file_dialogs::Asked::Done(Err(e)) = self.ask_file(request, after) {
            return Err(e);
        }
        Ok(json!({"open": self.file_dialog_open()}))
    }

    /// Load mail-merge recipients and say how many there are. A workbook with several sheets
    /// shows Select Table to choose one first (#334).
    pub(crate) fn load_recipients(&mut self, params: Value) -> Result<Value, String> {
        let r = self.run("mailings.recipients", params.clone());
        if let Ok(v) = &r
            && v.get("chooseSheet").and_then(Value::as_bool) == Some(true)
        {
            let sheets = v
                .get("sheets")
                .and_then(Value::as_array)
                .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
                .unwrap_or_default();
            let _ = dialogs::merge_dialogs::open_select_table(self, sheets, params);
        } else if let Ok(v) = &r {
            let records = v.get("records").and_then(Value::as_u64).unwrap_or(0).to_string();
            self.status(i18n::fmt(tl!("Recipients: {count}"), &[("count", &records)]));
        }
        r
    }

    fn clear_command_targets(&mut self, id: &str) {
        // A pending Change Picture only survives until the next action (#147).
        if !matches!(id, "ui.changePicture" | "picture.change" | "insert.picture") {
            self.change_picture_target = None;
        }
        if !matches!(id, "ui.openRecipientList" | "mailings.recipients") {
            self.recipient_list_pending = false;
        }
    }

    fn document_required_error(&mut self, id: &str) -> Option<String> {
        // No document open (#1129): only the commands that open or create one, Help, and settings.
        if self.has_document() || works_without_document(id) {
            return None;
        }
        let error = tl!("No document is open. Create a document or open one first.").to_string();
        self.status(error.clone());
        Some(error)
    }
}

/// The dialog a user-run command opens when it lacks the input it needs (scripts and agents get
/// the command's own error or default instead): Select Recipients and Edit Recipient List without
/// data, Insert Merge Field without a field, Find Recipient without text, the If and Skip
/// Record If rules (or Rules with no rule at all) without a field, Finish & Merge and Print
/// Documents without records, Table Properties without settings, Symbol and Field without a
/// character or code, and Enclose Characters without a shape.
fn input_dialog(id: &str, params: &Value) -> Option<&'static str> {
    input_dialog_mailings(id, params)
        .or_else(|| input_dialog_insert(id, params))
        .or_else(|| input_dialog_table(id, params))
        .or_else(|| input_dialog_references(id, params))
        .or_else(|| input_dialog_other(id, params))
}

fn has_value(params: &Value, key: &str) -> bool {
    params.get(key).is_some_and(|value| !value.is_null())
}

fn no_settings(params: &Value) -> bool {
    params.as_object().is_none_or(|fields| fields.is_empty())
}

fn input_dialog_mailings(id: &str, params: &Value) -> Option<&'static str> {
    match id {
        "mailings.rules" if !has_value(params, "field") => match params.get("rule").and_then(Value::as_str).map(str::to_ascii_uppercase).as_deref() {
            None | Some("IF") => Some("ruleIf"),
            Some("SKIPIF") => Some("ruleSkipIf"),
            _ => None,
        },
        "mailings.recipients" if !["csv", "path", "data", "rows"].into_iter().any(|key| has_value(params, key)) => Some("recipientList"),
        "mailings.editRecipients" if !has_value(params, "rows") => Some("recipientList"),
        "mailings.insertField" if !has_value(params, "field") => Some("insertMergeField"),
        "mailings.findRecipient" if !has_value(params, "text") => Some("findRecipient"),
        "mailings.finish" if !["path", "records", "from", "to"].into_iter().any(|key| has_value(params, key)) => Some("mergeRecords"),
        "mailings.printDocuments" if !["records", "from", "to"].into_iter().any(|key| has_value(params, key)) => Some("printRecords"),
        "mailings.envelopes" if no_settings(params) => Some("envelopes"),
        "mailings.labels" if no_settings(params) => Some("labels"),
        _ => None,
    }
}

fn input_dialog_insert(id: &str, params: &Value) -> Option<&'static str> {
    match id {
        "insert.symbol" if !has_value(params, "char") => Some("symbol"),
        // Insert › Icons without an icon opens the picker (#309); a script gets the library list.
        "insert.icon" if !has_value(params, "id") => Some("icons"),
        "insert.field" if !has_value(params, "instr") => Some("field"),
        "insert.smartArt" if !has_value(params, "layout") && !has_value(params, "items") => Some("insertSmartArt"),
        "insert.chart" if !has_value(params, "type") && !has_value(params, "data") => Some("insertChart"),
        "chart.type" if !has_value(params, "type") => Some("changeChartType"),
        "chart.editData" if !["data", "categories", "series"].into_iter().any(|key| has_value(params, key)) => Some("chartData"),
        "insert.bookmark" | "insert.deleteBookmark" if !has_value(params, "name") => Some("bookmark"),
        "format.enclose" if params.get("shape").is_none() => Some("enclose"),
        "insert.crossReference" if !has_value(params, "target") => Some("crossReference"),
        _ => None,
    }
}

fn input_dialog_table(id: &str, params: &Value) -> Option<&'static str> {
    match id {
        "table.properties" if no_settings(params) => Some("tableProperties"),
        "table.cellMargins" if no_settings(params) => Some("tableCellMargins"),
        "table.formula" if !has_value(params, "formula") => Some("tableFormula"),
        "table.sort" if no_settings(params) => Some("tableSort"),
        "table.split" if no_settings(params) => Some("splitCells"),
        "table.fromText" if no_settings(params) => Some("textToTable"),
        "table.toText" if no_settings(params) => Some("tableToText"),
        "para.tabs" if no_settings(params) => Some("tabs"),
        "para.borders" if no_settings(params) => Some("borders"),
        "design.pageBorders" if no_settings(params) => Some("pageBorders"),
        _ => None,
    }
}

fn input_dialog_references(id: &str, params: &Value) -> Option<&'static str> {
    match id {
        "references.noteOptions" if no_settings(params) => Some("noteOptions"),
        "references.caption" if no_settings(params) => Some("caption"),
        "references.index" if no_settings(params) => Some("index"),
        "references.tableOfFigures" if no_settings(params) => Some("tableOfFigures"),
        "references.markEntry" if !has_value(params, "entry") => Some("markEntry"),
        "references.sources" if no_settings(params) => Some("sourceManager"),
        "references.citation" if !has_value(params, "tag") && !has_value(params, "source") => Some("createSource"),
        _ => None,
    }
}

fn input_dialog_other(id: &str, params: &Value) -> Option<&'static str> {
    match id {
        "file.rename" if !has_value(params, "name") => Some("renameDocument"),
        "file.encrypt" if params.get("password").is_none() => Some("encryptPassword"),
        "file.protect" | "review.restrict" if no_settings(params) => Some("restrictEditing"),
        "fields.setCode" if !has_value(params, "code") => Some("editFieldCode"),
        "picture.size" if no_settings(params) => Some("pictureSize"),
        "list.define" if params.get("levels").is_none() => Some("defineList"),
        "review.trackingOptions" if no_settings(params) => Some("trackChangesOptions"),
        "review.compare" if !has_value(params, "path") && !has_value(params, "text") => Some("compare"),
        "review.combine" if !has_value(params, "path") && !has_value(params, "text") => Some("combine"),
        "review.wordCount" if no_settings(params) => Some("wordCount"),
        "review.language" if no_settings(params) => Some("language"),
        "tools.autocorrect" if no_settings(params) => Some("autoCorrect"),
        "tools.templates" => Some("templates"),
        // Macros without a name to run, define or delete shows its dialog (#4327); scripts get the list.
        "tools.macros" if !["run", "define", "delete"].into_iter().any(|key| has_value(params, key)) => Some("macros"),
        "styles.organizer" if !has_value(params, "path") => Some("organizer"),
        "developer.properties" if no_settings(params) => Some("controlProperties"),
        _ => None,
    }
}

/// The result fields of a command that saves the preferences at once: `saved` is true when the
/// write worked, false with `saveError` when it failed (the change still holds for this run) and
/// null when the host has no preferences hook or wrote nothing.
fn add_saved(r: &mut Value, saved: Option<Result<(), String>>) {
    r["saved"] = match &saved {
        None => Value::Null,
        Some(res) => json!(res.is_ok()),
    };
    if let Some(Err(e)) = saved {
        r["saveError"] = json!(e);
    }
}

/// Commands that work while no document is open (#1129): opening or creating one, closing the
/// window, Help, adding fonts (a font file dropped on the empty window), and the settings (File ›
/// Options, the view and interface preferences it sets, AutoCorrect Options, Customize Ribbon and
/// Keyboard).
/// Everything else needs a document, `ui.*` included: only the interface commands listed here
/// (tabs, Backstage, dialogs, appearance, opening files) work without one.
pub(crate) fn works_without_document(id: &str) -> bool {
    matches!(
        id,
        "file.new"
            | "file.newFromTemplate"
            | "file.listTemplates"
            | "file.open"
            | "file.close"
            | "file.options"
            | "file.setAuthor"
            | "font.add"
            | "font.list"
            | "font.remove"
            | "readAloud.speed"
            | "readAloud.skipCitations"
            | "tools.autocorrect"
            | "tools.customizeKeyboard"
            | "tools.customizeRibbon"
            | "view.darkMode"
            | "view.paperColor"
            | "view.textSmoothing"
            | "view.marks"
            | "view.ruler"
            | "view.numeral"
            | "ui.tab"
            | "ui.backstage"
            | "ui.dialog"
            | "ui.closeDialog"
            | "ui.collapseRibbon"
            | "ui.quickAccessToolbar"
            | "ui.keytips"
            | "ui.dark"
            | "ui.theme"
            | "ui.interfaceSize"
            | "ui.resetInterfaceSize"
            | "ui.animations"
            | "ui.language"
            | "ui.saveChanges"
            | "ui.quit"
            | "ui.openFileDialog"
            | "ui.printCancel"
            | "ui.fileBrowser"
            | "ui.makeDefaultApp"
            | "ui.discord"
            | "ui.caretAnimation"
            | "ui.startScreen"
            | "ui.citations.provider"
            | "ui.recentRemove"
            | "ui.recentClear"
            | "ui.displayServer"
            | "ui.statusCount"
            | "ui.scrollSpeed"
            | "ui.touchpadScrollSpeed"
            | "ui.checkForUpdates"
    ) || id.starts_with("help.")
}

/// Commands that save, export, print, send or replace the document, and add-in commands: comment
/// text still being typed is written before them (#1348). An add-in's own edit is then the later
/// undo step, so a failed open's rollback takes back the add-in's edit, not the comment (#8297).
fn flushes_comment_drafts(id: &str, params: &Value) -> bool {
    matches!(
        id,
        "file.save"
            | "file.saveAs"
            | "file.saveTemplate"
            | "file.open"
            | "file.exportPdf"
            | "file.exportPng"
            | "file.print"
            | "file.printPdf"
            | "file.share"
            | "ui.print"
            | "ui.printSubmit"
            | "plugins.run"
    ) || discards_document(id, params)
}

/// User commands that close the shown document: Close. New, Open, restoring a recovered copy,
/// Envelopes, Labels, Finish & Merge and Print Documents open their document beside it (Open and restoring
/// replace only an untouched blank document, which has nothing to lose).
pub(crate) fn discards_document(id: &str, _params: &Value) -> bool {
    id == "file.close"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogs::dialogs_developer::{DevDialog, Editor};
    use crate::office_dialog::OfficeDialog;
    use wordcraft_engine::Session;

    /// Two deferred opens of one protected file: a retry carrying its request id completes its
    /// own deferred dialog and removes only that entry.
    #[test]
    fn a_password_retry_completes_the_deferred_open_it_names() {
        let dir = std::env::temp_dir().join(format!("wordcraft-deferred-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("locked.docx");
        let mut saved = Session::new(wordcraft_doc::Document::from_text("Locked away"));
        saved.run("file.save", &json!({"path": path.to_string_lossy(), "password": "sesame"})).unwrap();
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Open")), crate::Services::default());
        let open = |title: &str| {
            json!({
                "open": {"path": path.to_string_lossy()},
                "dialog": {"title": title, "kind": "message", "command": "go"}
            })
        };
        let _ = crate::plugin_ui::after_run(&mut app, "org.wordcraft.deferred-test", &open("First"));
        let _ = crate::plugin_ui::after_run(&mut app, "org.wordcraft.deferred-test", &open("Second"));
        assert_eq!(app.plugin_open.len(), 2, "both opens wait on their password");
        let (first, second) = (app.plugin_open[0].request, app.plugin_open[1].request);
        let r = app.execute("file.open", json!({"path": path.to_string_lossy(), "password": "sesame", "pluginOpenRequest": first}));
        assert!(r.is_ok(), "{r:?}");
        assert_eq!(app.plugin_open.len(), 1, "only the retried request is removed");
        assert_eq!(app.plugin_open[0].request, second);
        let Some(OfficeDialog::Plugin(d)) = &app.dialog else { panic!("the first deferred dialog shows") };
        assert_eq!(d.dialog.title, "First");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A programmatic Join refuses while the interface holds a dirty Visual Basic draft, keeping
    /// the document and the editor; an explicit discard consent lets it proceed.
    #[test]
    fn a_programmatic_join_is_refused_while_a_vba_draft_is_unsaved() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Keep me")), crate::Services::default());
        app.session.collab_serve_in_memory("fake");
        app.session.dirty = false;
        let doc = app.session.document_id();
        app.dialog = Some(OfficeDialog::Developer(DevDialog::VisualBasic(Editor {
            modules: vec![("Module1".into(), "module".into(), "old".into())],
            current: 0,
            dirty: true,
            text: "new".into(),
            document: Some(doc),
            ..Default::default()
        })));
        let params = json!({"plugin": "fake", "room": "fake:join", "mode": "join"});
        let err = app.execute("collab.join", params.clone()).expect_err("a dirty VBA draft is unsaved work");
        assert!(err.contains("unsaved changes"), "{err}");
        assert_eq!(app.session.document_id(), doc, "the document is preserved");
        assert!(matches!(&app.dialog, Some(OfficeDialog::Developer(DevDialog::VisualBasic(e))) if e.dirty), "the draft is preserved");
        app.collab.join_discard = Some((doc, app.session.rev()));
        assert!(app.execute("collab.join", params).is_ok(), "the authorized discard allows the join");
    }

    /// A join with `path` opens that file beside a used or dirty current document, keeping its
    /// unsaved work: the preflight must not refuse a file-backed join for that document.
    #[test]
    fn a_file_backed_join_keeps_a_dirty_current_document() {
        let dir = std::env::temp_dir().join(format!("wordcraft-join-path-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("room.docx");
        let mut saved = Session::new(wordcraft_doc::Document::from_text("Room document"));
        saved.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Keep me")), crate::Services::default());
        app.session.collab_serve_in_memory("fake");
        app.session.dirty = true;
        let doc = app.session.document_id();
        let joined = app.execute("collab.join", json!({"plugin": "fake", "room": "fake:join", "mode": "join", "path": path.to_string_lossy()}));
        assert!(joined.is_ok(), "{joined:?}");
        assert!(app.session.is_open(doc), "the dirty document stays open beside the joined one");
        app.session.activate(doc).unwrap();
        assert_eq!(app.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Keep me");
        assert!(app.session.dirty, "its unsaved state is kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opening a file into an untouched blank replaces it: a Visual Basic draft on that blank
    /// still refuses the path-backed join until the user consents to discarding it.
    #[test]
    fn a_file_backed_join_refuses_to_replace_a_blank_with_a_vba_draft() {
        let dir = std::env::temp_dir().join(format!("wordcraft-join-path-blank-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("room.docx");
        let mut saved = Session::new(wordcraft_doc::Document::from_text("Room document"));
        saved.run("file.save", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::new()), crate::Services::default());
        app.session.collab_serve_in_memory("fake");
        assert!(app.session.is_untouched_blank());
        let doc = app.session.document_id();
        app.dialog = Some(OfficeDialog::Developer(DevDialog::VisualBasic(Editor {
            modules: vec![("Module1".into(), "module".into(), "old".into())],
            current: 0,
            dirty: true,
            text: "new".into(),
            document: Some(doc),
            ..Default::default()
        })));
        let params = json!({"plugin": "fake", "room": "fake:join", "mode": "join", "path": path.to_string_lossy()});
        let err = app.execute("collab.join", params).expect_err("replacing the blank would lose the draft");
        assert!(err.contains("unsaved changes"), "{err}");
        assert_eq!(app.session.document_id(), doc);
        assert!(app.session.is_untouched_blank(), "the blank is preserved");
        assert!(matches!(&app.dialog, Some(OfficeDialog::Developer(DevDialog::VisualBasic(e))) if e.dirty), "the draft is preserved");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A document the host doesn't own closes through its ordinary Save / Don't Save / Cancel
    /// prompt and forced close; its dirty VBA draft no longer blocks the pre-delegation commit.
    #[test]
    fn a_non_host_documents_close_shows_its_prompt_and_can_be_forced() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Host")), crate::Services::default());
        app.windows.single();
        app.services.host = Some(Box::new(|_| {}));
        let host = app.session.document_id();
        app.services.host_document = Some(host);
        app.run("file.new", json!({})).unwrap();
        let other = app.session.document_id();
        assert_ne!(other, host);
        app.dialog = Some(OfficeDialog::Developer(DevDialog::VisualBasic(Editor {
            modules: vec![("Module1".into(), "module".into(), "old".into())],
            current: 0,
            dirty: true,
            text: "new".into(),
            document: Some(other),
            ..Default::default()
        })));
        let r = app.run("file.close", json!({}));
        assert!(r.is_ok(), "ordinary Close is not blocked by the non-host document's VBA draft: {r:?}");
        assert!(app.closing.is_some(), "Close shows its Save / Don't Save / Cancel prompt");
        let r = app.run("ui.saveChanges", json!({"answer": "dontSave"}));
        assert!(r.is_ok(), "Don't Save closes the document: {r:?}");
        assert!(!app.session.is_open(other), "the forced close closed the non-host document");
        assert!(app.session.is_open(host));
    }

    /// An add-in command writes a pending comment draft before the add-in runs, so the add-in's
    /// own edit is the later undo step: a failed open's rollback undoes the add-in's edit, not
    /// the comment (#8297).
    #[test]
    fn an_add_in_command_writes_a_pending_comment_draft_first() {
        let mut app = WordApp::new(Session::new(wordcraft_doc::Document::from_text("Hello")), crate::Services::default());
        app.session.run("review.newComment", &json!({"text": "Original"})).unwrap();
        let id = *app.session.doc.comments.keys().next().expect("the comment");
        crate::panes::set_comment_draft(&mut app, id, "Edited comment text".into());
        let _ = app.run("plugins.run", json!({"plugin": "org.wordcraft.not-loaded", "command": "go"}));
        assert!(app.canvas.comment_draft_id.is_none(), "the pending draft was written before the add-in could edit");
        let part = app.session.doc.comments.get(&id).expect("the comment").part;
        let text = app.session.doc.plain_text(wordcraft_doc::StoryRef::Part(part));
        assert_eq!(text, "Edited comment text", "the comment holds the draft");
    }
}
