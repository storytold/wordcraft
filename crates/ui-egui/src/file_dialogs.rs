//! File dialogs (Open, Save As, Export, Insert/Change Picture) that don't freeze the window (#94).
//!
//! Every dialog is a ticket on the host's file service (`host.files().pick`). [`WordApp::logic`]
//! takes the answer on a later frame and finishes what the dialog was for (open the file, save
//! and carry on with a pending New/Open/Close, export, insert the picture). A service that
//! already holds the answer finishes the job inside the request. One dialog at a time: asking
//! for another while one is open does nothing.
//!
//! When no system dialog can open (a Linux desktop with neither a file chooser portal nor
//! zenity, #576) the service opens the framework's fallback chooser itself; the app only asks
//! for it by name with [`PickRequest::fallback`].

use std::collections::VecDeque;

#[cfg(not(target_arch = "wasm32"))]
use craft::host::PickKind;
use craft::host::{PickId, PickRequest, Picked};
use serde_json::{Value, json};

use crate::WordApp;

/// Most font files one Add Font pick tries; the rest of a bigger selection is skipped.
const MAX_FONTS_PER_PICK: usize = 2000;

/// Picture suffixes shared by native/web choosers, drop dispatch and copied-file paste.
pub const PICTURES: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "wmf", "emf"];
const DOCUMENTS: &[&str] =
    &["docx", "docm", "dotx", "dotm", "doc", "dot", "odt", "ott", "fodt", "rtf", "txt", "md", "html", "htm", "mht", "mhtml", "tex", "json", "xml"];

/// The file types Open offers, as (label, extensions; `*` is any file): pictures for Insert/Change
/// Picture, recipient lists for Select Recipients › Use an Existing List…, documents otherwise.
pub fn open_filters(purpose: &str) -> &'static [(&'static str, &'static [&'static str])] {
    match purpose {
        "picture" => &[("Pictures", PICTURES)],
        "font" => &[("Fonts", wordcraft_fonts::FONT_FILE_EXTS)],
        "sources" => &[("Word sources", &["xml"]), ("All files", &["*"])],
        "recipients" => &[("Recipient lists", wordcraft_engine::cmd::mailings::RECIPIENT_EXTENSIONS), ("All files", &["*"])],
        _ => &[("Documents", DOCUMENTS), ("Word document", &["docx"]), ("All files", &["*"])],
    }
}

/// Whether a file name has a picture suffix offered by the Insert/Change Picture chooser.
pub(crate) fn is_picture_name(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, ext)| PICTURES.iter().any(|known| known.eq_ignore_ascii_case(ext)))
}

/// `request` with the file types `open_filters` offers for `purpose`.
fn with_open_filters(mut request: PickRequest, purpose: &str) -> PickRequest {
    for (label, exts) in open_filters(purpose) {
        request = request.filter(tl!(label), exts);
    }
    request
}

/// Apply the selected local folder to document Open and the save/export of an unsaved document.
/// The file service keeps explicit and previously used folders ahead of this fallback.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn with_default_folder(req: PickRequest, saved: Option<&str>, has_path: bool) -> PickRequest {
    let applies = match (req.kind, req.purpose.as_str()) {
        (PickKind::Open, "document") => true,
        (PickKind::Save, "document" | "export") => !has_path,
        _ => false,
    };
    if applies
        && req.directory.is_none()
        && req.default_directory.is_none()
        && let Some(folder) = usable_default_location(saved)
    {
        return req.default_directory(folder);
    }
    req
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// How often this test thread asked whether the saved default folder is usable.
    pub(crate) static DEFAULT_FOLDER_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A setting read from disk may no longer name an existing local folder. Check the path's
/// shape before touching the filesystem, since a network path could make Windows authenticate.
#[cfg(not(target_arch = "wasm32"))]
fn usable_default_location(saved: Option<&str>) -> Option<std::path::PathBuf> {
    #[cfg(test)]
    DEFAULT_FOLDER_CHECKS.with(|checks| checks.set(checks.get() + 1));
    let folder = saved?.trim();
    wordcraft_engine::cmd::user_templates::check_dir(folder).ok()?;
    let path = std::path::Path::new(folder);
    path.is_dir().then(|| path.to_path_buf())
}

/// A path as the status line shows it: isolated in a right-to-left interface, unchanged otherwise.
fn interface_path(path: &str) -> String {
    let dir = if crate::i18n::current().rtl() { craft::i18n::Direction::Rtl } else { craft::i18n::Direction::Ltr };
    craft::i18n::path(path, dir)
}

/// The name an embedded file is downloaded under in the browser (#8823 review). A host page takes
/// a copy (`saveAs` false) under the document's own name as a Save of the document, so a file
/// named like the document (`Report.docx` inside `Report.docx`) goes out as
/// `Report (embedded).docx` rather than over it.
fn embedded_download_name(name: &str, document: Option<&std::path::Path>) -> String {
    let own = document.and_then(|p| p.file_name()).and_then(|n| n.to_str());
    if !own.is_some_and(|own| own.to_lowercase() == name.to_lowercase()) {
        return name.to_string();
    }
    let path = std::path::Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    // A file name, not display text: no bidi isolate marks around a right-to-left stem.
    let renamed = crate::i18n::fmt_plain(tl!("{name} (embedded)"), &[("name", stem)]);
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{renamed}.{ext}"),
        None => renamed,
    }
}

/// What to do with the path picked in a dialog.
pub(crate) enum AfterPick {
    /// Open the picked document from the window showing `document` ([`WordApp::open_file`]).
    OpenDocument { document: u64 },
    /// Insert the picked picture, or replace the pending Change Picture target.
    Picture,
    /// The Format Background pane's picture fill (a draft until Apply).
    BackgroundPicture,
    /// Insert the contents of the picked file at the caret.
    #[cfg(not(target_arch = "wasm32"))]
    Object { document: u64 },
    /// Save the document there, then carry on.
    SaveAs { after: AfterSave, document: u64 },
    /// Save a copy there in this format (`pdf`, `docx`, `png`…) for `document`.
    Export { ext: String, document: u64 },
    /// Write the PDF of these print settings there (File › Print › Save these pages as PDF).
    PrintPdf { settings: Value, document: u64 },
    /// Save this embedded object's file there (#8823), if the window still shows `document`. The
    /// bytes are taken when the dialog opens, so a selection change meanwhile can't swap the file.
    Embedded { document: u64, bytes: std::sync::Arc<Vec<u8>> },
    /// Load the picked CSV/TSV/text file or spreadsheet as the mail-merge recipients (#240, #334).
    Recipients,
    /// Add every picked font file (#582, #1789).
    Font,
    /// Import the picked Word bibliography file (`b:Sources`: Word's `Sources.xml`) into the
    /// document through Manage Sources (#2640).
    #[cfg(not(target_arch = "wasm32"))]
    Sources,
}

/// Whether exporting `ext` to `path` writes WordCraft's editable JSON: PNG and the XML formats
/// write their own type whatever the destination is named; `file.saveAs` follows the path's
/// extension otherwise.
fn export_writes_json(ext: &str, path: &str) -> bool {
    if matches!(ext, "png" | "xml" | crate::print_page::EXPORT_WORD_2003) {
        return false;
    }
    // The writer reads the name after the last separator and splits at the final dot, so a
    // dotfile such as `.json` is JSON too (`Path::extension` reports none for it).
    let file = path.rsplit(['/', '\\']).next().unwrap_or(path);
    file.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("json"))
}

/// What to do once Save As has written the document.
pub(crate) enum AfterSave {
    Nothing,
    /// The AutoSave switch asked for the save: turn AutoSave on.
    AutoSave,
    /// "Save changes?" answered Save: the command it held back (New, Open, Close…) lives in
    /// `closing` and runs once the document is safely written and is still the one asked about.
    Closing,
}

/// Holds requests in their opening order until the desktop can show each on its owner's window.
#[derive(Default)]
pub(crate) struct FilePanelQueue {
    waiting: VecDeque<u64>,
    active: Option<u64>,
}

enum FilePick {
    Queued(PickRequest),
    Submitted(PickId),
}

/// A dialog queued for, or submitted to, the file service.
pub(crate) struct PendingDialog {
    pick: FilePick,
    after: AfterPick,
    /// The Format Background pick this dialog answers, when it is that pick's. The draft is per
    /// window and reloads for the document it shows, so a picture picked for one document must
    /// not become another's draft after a switch (the answer is dropped when they differ), and it
    /// keeps the origin's own picture settings even when the draft has reloaded another's.
    background: Option<BackgroundPick>,
    /// The folders in force when it opened: an agent's, when its input or request asked
    /// ([`crate::agents`]). Its answer arrives on a later frame and is handled inside them, so a
    /// path an agent typed into the fallback chooser can't reach outside them.
    roots: Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>,
}

/// A Format Background picture pick's origin: the document whose pane opened the picker, and the
/// `(tile, transparency)` its picture draft had at that moment. Captured when the request starts,
/// because the draft can reload another document's fill while the picker is open.
#[derive(Clone, Debug)]
pub(crate) struct BackgroundPick {
    document: u64,
    /// The document's fill as it was when the picker opened: an answer whose fill has changed
    /// under it (a reload, another fill applied) is dropped rather than written into that fill.
    fill: u64,
    /// The pane's close count when the picker opened: a close ends the pick, whether or not the
    /// pane has been reopened by the time the answer is polled.
    closes: u32,
    /// The draft's picture placement (`v:fill/@type`) from when the picker opened, so an answer
    /// does not move a centered picture when only its transparency was being edited.
    fill_type: String,
    transparency: f32,
    /// The draft's reset counter when the picker opened: a reset since then ends the pick.
    epoch: u64,
}

/// How asking for a file went.
pub(crate) enum Asked {
    /// Another file dialog is still open; nothing happened.
    Busy,
    /// The service shows the dialog; the answer is handled on a later frame.
    Pending,
    /// The service answered on its first poll and the follow-up ran.
    Done(Result<Value, String>),
}

impl WordApp {
    /// Queue picks locally for a desktop host that parents panels by window.
    pub fn with_window_file_panels(mut self) -> Self {
        self.file_panel_queue = Some(FilePanelQueue::default());
        self
    }

    /// The owner of the current panel, or of the oldest request waiting to show.
    pub fn file_panel_owner(&mut self) -> Option<u64> {
        let queue = self.file_panel_queue.as_mut()?;
        if self.host.files().pending_pick().is_some() {
            return queue.active;
        }
        queue.active = None;
        while let Some(&owner) = self.file_panel_queue.as_ref()?.waiting.front() {
            if self.window_file_dialog_mut(owner).is_some_and(|dialog| matches!(dialog.pick, FilePick::Queued(_))) {
                return Some(owner);
            }
            self.file_panel_queue.as_mut()?.waiting.pop_front();
        }
        None
    }

    /// Submit the oldest queued pick for its owner. The desktop host chooses the panel's parent.
    pub fn submit_file_panel(&mut self, owner: u64) {
        let Some(queue) = self.file_panel_queue.as_mut() else { return };
        if queue.active.is_some() || queue.waiting.front() != Some(&owner) {
            return;
        }
        let Some(FilePick::Queued(request)) = self.window_file_dialog_mut(owner).map(|dialog| &dialog.pick) else { return };
        let request = request.clone();
        let id = self.host.files().pick(request);
        if let Some(dialog) = self.window_file_dialog_mut(owner) {
            dialog.pick = FilePick::Submitted(id);
        }
        if let Some(queue) = self.file_panel_queue.as_mut() {
            queue.waiting.pop_front();
            queue.active = Some(owner);
        }
    }

    /// Whether a file dialog is open (its answer hasn't arrived yet).
    pub fn file_dialog_open(&self) -> bool {
        self.file_dialog.is_some()
    }

    /// Forces the fallback chooser for every file dialog (`WORDCRAFT_FILE_DIALOG=builtin`).
    pub fn with_fallback_chooser(mut self, on: bool) -> Self {
        self.fallback_chooser = on;
        self
    }

    /// Ask the file service for a file and do `after` with the answer. Called in the pass of the
    /// user's gesture, since the browser's picker needs its activation. Ignored while another
    /// dialog is open.
    pub(crate) fn ask_file(&mut self, req: PickRequest, after: AfterPick) -> Asked {
        if self.file_dialog_open() {
            log::debug!("file dialog already open; ignoring {req:?}");
            self.status(tl!("A file dialog is already open."));
            return Asked::Busy;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let req = with_default_folder(req, self.session.prefs.default_file_location.as_deref(), self.session.path.is_some());
        let fallback = req.fallback || self.fallback_chooser;
        let request = req.fallback(fallback);
        let pick = if let Some(queue) = &mut self.file_panel_queue {
            queue.waiting.push_back(self.windows.shown());
            FilePick::Queued(request)
        } else {
            FilePick::Submitted(self.host.files().pick(request))
        };
        // The pick's origin is fixed now: the pane's draft may reload another document's fill
        // before the answer arrives.
        let background = matches!(after, AfterPick::BackgroundPicture).then(|| self.background_pick());
        self.file_dialog = Some(PendingDialog { pick, after, background, roots: wordcraft_engine::file_access::current() });
        // A service that answered at once is handled right away.
        self.poll_file_dialog().map_or(Asked::Pending, Asked::Done)
    }

    /// Pick up the answer of an open file dialog, if it has arrived (every frame, from `logic`),
    /// and finish what it was for. `None` while there is nothing to finish.
    pub(crate) fn poll_file_dialog(&mut self) -> Option<Result<Value, String>> {
        let FilePick::Submitted(id) = self.file_dialog.as_ref()?.pick else { return None };
        let picked = self.host.files().take_answer(id)?;
        let d = self.file_dialog.take()?;
        let background = d.background.clone();
        if matches!(d.after, AfterPick::Recipients) {
            self.recipient_list_pending = false;
        }
        let roots = d.roots.clone();
        wordcraft_engine::file_access::confine(roots.as_ref(), || {
            // The window may show another document than the one the Format Background picker was
            // opened for. Its draft now belongs to that document, so the stale answer is dropped
            // rather than written into it.
            let current_fill = self.fill_key();
            let stale = background.as_ref().is_some_and(|pick| {
                pick.document != self.session.document_id()
                    || pick.fill != current_fill
                    // The close is counted by the command that closed the pane, so a pick started
                    // before it is stale however the pane's draws fell.
                    || pick.closes != self.session.view.format_background_closes
                    // A reset of the draft since the pick opened ends it: the answer must not
                    // write its picture and placement into the reset draft.
                    || pick.epoch != self.background.epoch
                    || !self.session.view.format_background_pane
            });
            if stale {
                return Some(self.finish_pick(d.after, None, background));
            }
            self.finish_dialog(d, picked, background)
        })
    }

    /// Finishes what the dialog `d` was for with its answer `picked`.
    fn finish_dialog(&mut self, d: PendingDialog, picked: Picked, background: Option<BackgroundPick>) -> Option<Result<Value, String>> {
        match picked {
            Picked::Cancelled => Some(self.finish_pick(d.after, None, background)),
            Picked::Unavailable(cause) => {
                #[cfg(not(target_arch = "wasm32"))]
                self.status(craft::dialogs::ui::UnavailableWords::default().sentence(&cause));
                #[cfg(target_arch = "wasm32")]
                self.status(format!("No file dialog can open: {cause}"));
                Some(self.finish_pick(d.after, None, background))
            }
            Picked::Failed(reason) => {
                // A plain Save As has no prompt to carry the reason to and Backstage hides the
                // status bar, so the Save As page says it too.
                if matches!(d.after, AfterPick::SaveAs { after: AfterSave::Nothing, .. }) {
                    self.fail_save_as(&reason);
                } else {
                    self.status(reason);
                }
                Some(self.finish_pick(d.after, None, background))
            }
            Picked::Paths(paths) => {
                let paths = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                Some(self.finish_picks(d.after, paths, background))
            }
            Picked::Saved { path, .. } => Some(self.finish_picks(d.after, vec![path.to_string_lossy().into_owned()], background)),
            Picked::Contents(files) => Some(self.finish_contents(d.after, files, background)),
            // The page handed the save over as a download: the save finishes under that name, which
            // the engine answers with `downloaded`, and the document keeps the file it had.
            Picked::Downloaded(name) => Some(self.finish_pick(d.after, Some(name), background)),
        }
    }

    /// Treat the dialog the service is showing as cancelled, e.g. one that never showed up;
    /// returns the format of the export it was for, if any. `ui.fileBrowser` reuses it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn give_up_file_dialog(&mut self) -> Option<String> {
        let d = self.file_dialog.take()?;
        self.forget_file_pick(d.pick);
        let export = if let AfterPick::Export { ext, .. } = &d.after { Some(ext.clone()) } else { None };
        let _ = self.finish_pick(d.after, None, d.background);
        export
    }

    /// Whether the system picker is waiting for a file to insert with Insert Object.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn object_pick_pending(&self) -> bool {
        self.file_dialog.as_ref().is_some_and(|pending| matches!(pending.after, AfterPick::Object { .. }))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn forget_file_pick(&mut self, pick: FilePick) {
        match pick {
            FilePick::Submitted(id) => self.host.files().forget(id),
            FilePick::Queued(_) => {
                if let Some(queue) = &mut self.file_panel_queue {
                    queue.waiting.retain(|&owner| owner != self.windows.shown());
                }
            }
        }
    }

    /// Use the built-in chooser for the same insertion if the system picker is unavailable.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn recover_object_picker(&mut self, folder: Option<&str>) -> Option<Result<Value, String>> {
        if !self.object_pick_pending() {
            return None;
        }
        let pending = self.file_dialog.take()?;
        self.forget_file_pick(pending.pick);
        self.ui.backstage = false;
        let folder = folder.filter(|path| wordcraft_engine::file_access::check_read(path).is_ok());
        Some(wordcraft_engine::file_access::confine(pending.roots.as_ref(), || {
            let mut request = with_open_filters(PickRequest::open("object"), "document").fallback(true);
            if let Some(folder) = folder.filter(|path| wordcraft_engine::file_access::check_read(path).is_ok()) {
                request = request.directory(folder);
            }
            if let Asked::Done(Err(err)) = self.ask_file(request, pending.after) {
                return Err(err);
            }
            Ok(json!({"open": self.file_dialog_open()}))
        }))
    }

    /// Do what the dialog was for with the picked paths (none: the user cancelled). Only Add Font
    /// takes more than one; the others use the first.
    fn finish_picks(&mut self, after: AfterPick, picked: Vec<String>, background: Option<BackgroundPick>) -> Result<Value, String> {
        match after {
            AfterPick::Font if !picked.is_empty() => self.add_fonts(picked.into_iter().map(|p| (p.clone(), json!({"path": p}))).collect()),
            after => self.finish_pick(after, picked.into_iter().next(), background),
        }
    }

    /// Do what the dialog was for with files the host handed over as bytes (the browser's picker
    /// reads them: a name and the data, no path). Only Add Font takes more than one.
    fn finish_contents(&mut self, after: AfterPick, mut files: Vec<(String, Vec<u8>)>, background: Option<BackgroundPick>) -> Result<Value, String> {
        use wordcraft_engine::cmd::insert::base64_encode;
        if files.is_empty() {
            return self.finish_pick(after, None, background);
        }
        match after {
            AfterPick::Font => {
                let fonts = files.into_iter().map(|(name, bytes)| (name.clone(), json!({"name": name, "data": base64_encode(&bytes)}))).collect();
                self.add_fonts(fonts)
            }
            // The background picture's size limit must see the raw bytes: its own check runs
            // before anything is retained, and an accepted one stays raw until Apply encodes it.
            AfterPick::BackgroundPicture => {
                let (_, bytes) = files.swap_remove(0);
                self.background_picture_contents(bytes, background)
            }
            after => {
                let (name, bytes) = files.swap_remove(0);
                let data = base64_encode(&bytes);
                match after {
                    AfterPick::OpenDocument { .. } => {
                        let r = self.run("file.open", json!({"path": name, "data": data}));
                        self.ui.backstage = false;
                        r
                    }
                    AfterPick::Picture => self.insert_or_change_picture(json!({"data": data})),
                    AfterPick::Recipients => self.load_recipients(json!({"path": name, "data": data})),
                    _ => Err("this kind of pick answers with a path".into()),
                }
            }
        }
    }

    /// Add each picked font file, going on past the ones that fail, and say how it went in one
    /// status line (#1789). Each font is its display name and the `font.add` params that read it;
    /// one font keeps `font.add`'s own result and message.
    fn add_fonts(&mut self, mut fonts: Vec<(String, Value)>) -> Result<Value, String> {
        if fonts.len() == 1 {
            return self.run("font.add", fonts.remove(0).1);
        }
        let skipped = fonts.len().saturating_sub(MAX_FONTS_PER_PICK);
        fonts.truncate(MAX_FONTS_PER_PICK);
        let (mut added, mut failed) = (0usize, Vec::new());
        for (path, params) in fonts {
            match self.run("font.add", params) {
                Ok(_) => added += 1,
                Err(e) => {
                    log::warn!("couldn't add font {path}: {e}");
                    let name = std::path::Path::new(&path).file_name().map_or(path.clone(), |n| n.to_string_lossy().into_owned());
                    failed.push(name);
                }
            }
        }
        let n = added.to_string();
        let mut msg = if added == 1 { tl!("Added 1 font").to_string() } else { crate::i18n::fmt(tl!("Added {n} fonts"), &[("n", &n)]) };
        if !failed.is_empty() {
            let count = failed.len().to_string();
            let mut names = failed.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
            if failed.len() > 3 {
                let more = (failed.len() - 3).to_string();
                names = crate::i18n::fmt(tl!("{names} and {n} more"), &[("names", &names), ("n", &more)]);
            }
            msg = crate::i18n::fmt(tl!("{added}; {count} couldn't be read: {names}"), &[("added", &msg), ("count", &count), ("names", &names)]);
        }
        if skipped > 0 {
            let (n, max) = (skipped.to_string(), MAX_FONTS_PER_PICK.to_string());
            msg = crate::i18n::fmt(tl!("{added}; {n} skipped (limit {max})"), &[("added", &msg), ("n", &n), ("max", &max)]);
        }
        self.status(msg);
        Ok(json!({"added": added, "failed": failed, "skipped": skipped}))
    }

    /// Do what the dialog was for with the picked path (`None`: the user cancelled).
    /// `background` is the Format Background pick's origin, carried from when the request
    /// started; `None` for every other dialog, and for a pick made without a picker.
    pub(crate) fn finish_pick(&mut self, after: AfterPick, picked: Option<String>, background: Option<BackgroundPick>) -> Result<Value, String> {
        match after {
            AfterPick::OpenDocument { document } => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                let r = self.open_file(&path, Some(document));
                self.ui.backstage = false;
                r
            }
            AfterPick::Picture => {
                let Some(path) = picked else {
                    self.change_picture_target = None;
                    return Ok(json!({"cancelled": true}));
                };
                self.insert_or_change_picture(json!({"path": path}))
            }
            AfterPick::BackgroundPicture => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                // Read the picked file now, while the picker's folders are still in force: the
                // preview and Apply both use these bytes, so a path an agent chose can't be read
                // outside its roots on a later frame, and a file swapped after the preview can't
                // change what Apply embeds.
                let bytes = match wordcraft_engine::io::read_file_capped(&path, crate::paste_picture::MAX_FILE_BYTES, "image") {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        self.status(e.clone());
                        return Err(e);
                    }
                };
                // The picture settings from when the picker opened, not the draft's now: the pane
                // may have reloaded another document's fill while it was open.
                self.background_picture_contents(bytes, background)
            }
            #[cfg(not(target_arch = "wasm32"))]
            AfterPick::Object { document } => {
                self.canvas.focus_page_after_pass();
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                if document != self.session.document_id() {
                    let error = tl!("The document changed while the file dialog was open.").to_string();
                    self.status(error.clone());
                    return Err(error);
                }
                self.run("insert.object", json!({"path": path}))
            }
            AfterPick::Font => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                self.add_fonts(vec![(path.clone(), json!({"path": path}))])
            }
            #[cfg(not(target_arch = "wasm32"))]
            AfterPick::Sources => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                let before = self.session.doc.sources.len();
                let r = self.run("references.sources", json!({"import": path}));
                if r.is_ok() {
                    let added = self.session.doc.sources.len().saturating_sub(before);
                    let msg = match added {
                        0 => tl!("No new sources in that file").to_string(),
                        1 => tl!("Imported 1 source").to_string(),
                        n => crate::i18n::fmt(tl!("Imported {n} sources"), &[("n", &n.to_string())]),
                    };
                    self.status(msg);
                }
                r
            }
            AfterPick::Recipients => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                self.load_recipients(json!({"path": path}))
            }
            AfterPick::Embedded { document, bytes } => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                if document != self.session.document_id() {
                    let error = tl!("The document changed while the file dialog was open.").to_string();
                    self.status(error.clone());
                    return Err(error);
                }
                // The embedded file never replaces an open document, in this window or another:
                // that window would go on showing the document while its file held something else.
                if let Err(error) = wordcraft_engine::io::write_file_beside_open(&path, &bytes, &self.session.open_paths()) {
                    let error = if error == wordcraft_engine::io::OPEN_DOCUMENT_FILE {
                        tl!("That is an open document. Choose another name for the embedded file.").to_string()
                    } else {
                        error
                    };
                    self.status(error.clone());
                    return Err(error);
                }
                self.status(crate::i18n::fmt(tl!("Saved {path}"), &[("path", &interface_path(&path))]));
                Ok(json!({"saved": true, "path": path, "bytes": bytes.len()}))
            }
            AfterPick::Export { ext, document } => {
                let Some(path) = picked else {
                    // Cancelled: an earlier refusal is not news any more.
                    self.clear_export_error();
                    return Ok(json!({"cancelled": true}));
                };
                if document != self.session.document_id() {
                    return Err(self.fail_export(tl!("The document changed. Choose Export again to export the current document.").to_string()));
                }
                // A destination typed with a `.json` extension writes the editable, unprotected
                // JSON even when another format was chosen from the menu: confirm it for this
                // document and destination before writing.
                if self.session.password.is_some() && export_writes_json(&ext, &path) {
                    // Refuse a destination outside the picker's write roots before offering the
                    // unprotected-copy confirmation (the prompt defers the write to a later pass).
                    if let Err(error) = wordcraft_engine::file_access::check_write(&path) {
                        return Err(self.fail_export(error));
                    }
                    self.clear_export_error();
                    crate::dialogs::prompts::open_unprotected_json_export(self, ext, path);
                    return Ok(json!({"pending": "exportUnprotectedJson"}));
                }
                self.write_export(&ext, path)
            }
            AfterPick::PrintPdf { settings, document } => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                if document != self.session.document_id() {
                    return Err(self.fail_export(tl!("The document changed. Choose Print again to write the current document.").to_string()));
                }
                let mut params = settings;
                params["path"] = json!(path);
                let r = self.run("file.printPdf", params);
                if r.is_ok() {
                    self.status(crate::i18n::fmt(tl!("Exported {path}"), &[("path", &interface_path(&path))]));
                }
                r
            }
            AfterPick::SaveAs { after, document } => {
                // The document it was for may wait behind another one: it is shown and saved.
                if document != self.session.document_id() {
                    if !self.session.is_open(document) {
                        return Err("the document for this save has been closed".into());
                    }
                    self.show_document(document)?;
                }
                // The save's error, kept for the Save Changes prompt to explain (#1445). A plain
                // Save As (Backstage's Browse…, AutoSave) has no prompt to carry it to, so a
                // failed write would otherwise leave the Save As page with nothing to say why,
                // since its own render loop skips the status bar while Backstage is open.
                // `fail_save_as` reaches both.
                let result = picked.map(|path| self.run("file.save", json!({"path": path})));
                let saved = matches!(&result, Some(Ok(v)) if v.get("saved").and_then(Value::as_bool) == Some(true) || v.get("downloaded").is_some());
                if saved {
                    self.ui.backstage = false;
                    if let Some(ctx) = self.ctx.clone() {
                        self.canvas.focus_page(&ctx);
                    }
                    self.clear_save_as_error();
                }
                match after {
                    AfterSave::Nothing => {
                        if let Some(Err(error)) = &result {
                            self.fail_save_as(error);
                        }
                        Ok(json!({"saved": saved}))
                    }
                    AfterSave::AutoSave => {
                        if saved {
                            self.autosave_choice = None;
                            self.autosave = true;
                            self.session.autosave = true;
                        } else if let Some(Err(error)) = &result {
                            self.fail_save_as(error);
                        }
                        Ok(json!({"saved": saved}))
                    }
                    // PLAN(shell-w8): sh.A7 continue_after_save
                    AfterSave::Closing => self.continue_after_save(result, saved),
                }
            }
        }
    }

    /// File › Save As › Browse uses the host's save path.
    pub fn save_as_dialog(&mut self) {
        if !self.browser_saves() {
            let _ = self.save_as(AfterSave::Nothing);
            return;
        }

        // The browser's picker needs the document bytes with the request.
        match self.run("file.saveAs", json!({})) {
            Ok(_) => {
                self.clear_save_as_error();
                self.ui.backstage = false;
                self.canvas.focus_page_after_pass();
            }
            Err(error) => self.fail_save_as(&error),
        }
    }

    /// A plain Save As (Backstage's Browse…, AutoSave) failed to write: say so on the status bar,
    /// and on the Save As page, whose render loop skips the status bar while Backstage is open.
    fn fail_save_as(&mut self, error: &str) {
        self.status(error.to_string());
        self.backstage_state.save_as_error = Some(error.to_string());
    }

    /// Finish a radio export only for the document and revision shown in the confirmation.
    pub(crate) fn finish_radio_export(&mut self, document: u64, revision: u64, path: String) {
        if (self.session.document_id(), self.session.rev()) != (document, revision) {
            self.fail_export(tl!("The document changed. Choose Export again to confirm the current document.").to_string());
            return;
        }
        match self.run("file.saveAs", json!({"path": path, "copy": true, "flattenRadioControls": true})) {
            // The browser writes it later: its ticket owns the warning and reports it on delivery
            // (`settle_browser_export`), not this busy request.
            Ok(result) if result.get("pendingSave").is_some() => self.clear_export_error(),
            Ok(result) => {
                if let Some(warning) = result.get("warning").and_then(Value::as_str) {
                    let warning = tl!(warning).to_string();
                    self.export_error = warning.clone();
                    self.status_long(warning);
                    crate::announce::say(self, self.export_error.clone());
                } else {
                    self.clear_export_error();
                }
            }
            Err(error) => {
                self.fail_export(error);
            }
        }
    }

    /// An export failed or was refused: say so on the status bar and, for the Export page,
    /// there too, since Backstage's render loop skips the status bar (callers drop the result).
    /// Screen readers hear it through the polite live region: focus stays on the format button.
    fn fail_export(&mut self, error: String) -> String {
        self.status(error.clone());
        self.export_error = error.clone();
        crate::announce::say(self, error.clone());
        error
    }

    fn clear_export_error(&mut self) {
        self.export_error.clear();
    }

    fn export_finished(&mut self, path: &str, warning: Option<&str>) {
        if let Some(warning) = warning {
            let warning = tl!(warning).to_string();
            self.export_error = warning.clone();
            self.status_long(warning);
            crate::announce::say(self, self.export_error.clone());
        } else {
            self.clear_export_error();
            self.status(crate::i18n::fmt(tl!("Exported {path}"), &[("path", &interface_path(path))]));
        }
    }

    pub(crate) fn settle_browser_export(&mut self, name: &str, warning: Option<&str>, picked: Picked) {
        match picked {
            Picked::Saved { .. } | Picked::Downloaded(_) => self.export_finished(name, warning),
            Picked::Failed(error) | Picked::Unavailable(error) => {
                self.fail_export(crate::i18n::fmt(tl!("Couldn't download {name}: {error}"), &[("name", name), ("error", &error)]));
            }
            _ => self.clear_export_error(),
        }
    }

    /// Drop a Save As page error once a later attempt has actually saved.
    fn clear_save_as_error(&mut self) {
        self.backstage_state.clear_errors();
    }

    /// Ask where to save, save there, then do `after`.
    pub(crate) fn save_as(&mut self, after: AfterSave) -> Asked {
        let name = self.default_save_name();
        let mut req = PickRequest::save("document").file_name(name.clone()).save_as(true);
        req.filters = crate::save_types::save_filters(&name);
        let req = self.in_document_folder(req);
        self.ask_file(req, AfterPick::SaveAs { after, document: self.session.document_id() })
    }

    /// Save a document or an export next to the open file. Absolute paths also give a
    /// document opened as `one.docx` a usable parent (#4143, #7855).
    fn in_document_folder(&self, req: PickRequest) -> PickRequest {
        let opened = self.session.path.as_deref().and_then(|path| std::path::absolute(path).ok());
        match opened.as_deref().and_then(std::path::Path::parent) {
            Some(dir) if wordcraft_engine::file_access::check_read(&dir.to_string_lossy()).is_ok() => req.directory(dir),
            _ => req,
        }
    }

    /// The user templates folder (#2852): the one File › Options names, else the app's own.
    /// `None` on the web, which has no folders.
    pub fn user_templates_dir(&self) -> Option<std::path::PathBuf> {
        // The saved folder is checked again (the settings file may have been edited, the folder
        // removed): a network folder is never looked at, and one that's gone gives way to the
        // app's own.
        let saved = self.session.prefs.user_templates_folder.as_deref().map(str::trim).filter(|f| !f.is_empty());
        match saved {
            Some(f) if wordcraft_engine::cmd::user_templates::check_dir(f).is_ok() && std::path::Path::new(f).is_dir() => {
                Some(std::path::PathBuf::from(f))
            }
            Some(f) => {
                log::debug!("user templates folder {f:?} isn't usable; using the app's own");
                self.services.templates_dir.clone()
            }
            None => self.services.templates_dir.clone(),
        }
    }

    /// File › Save As › Save as Word Template (#2852): ask where to save a `.dotx`, starting in
    /// the user templates folder (the app's own is made on first use), then save there as Save As
    /// does. Returns the folder the dialog starts in.
    pub(crate) fn save_as_template_dialog(&mut self) -> Option<String> {
        let dir = self.user_templates_dir();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = &dir
            && !d.is_dir()
            && let Err(e) = std::fs::create_dir_all(d)
        {
            log::warn!("couldn't make the templates folder {}: {e}", d.display());
        }
        let dir = dir.filter(|d| d.is_dir());
        let name = format!("{}.dotx", self.title_stem());
        let mut req = PickRequest::save("template").file_name(name).save_as(true).filter(tl!("Word template"), &["dotx"]);
        if let Some(d) = &dir {
            req = req.directory(d.clone());
        }
        let after = AfterPick::SaveAs { after: AfterSave::Nothing, document: self.session.document_id() };
        let _ = self.ask_file(req, after);
        dir.map(|d| d.to_string_lossy().into_owned())
    }

    /// File › Export: save a copy in this format through the host's file service.
    pub(crate) fn export_dialog(&mut self, ext: &str) {
        self.clear_export_error();
        if self.browser_saves() && self.saves_in_flight.iter().any(|save| save.export_copy) {
            self.fail_export(tl!("An export is still in progress. Try again when it finishes.").to_owned());
            return;
        }
        self.export_now(ext);
    }

    /// Carry out an export the user chose: the browser's destination name is known now, so a
    /// protected document's JSON copy is confirmed before the host receives it; a native picker
    /// carries the document and destination to `finish_pick`, which confirms before writing.
    fn export_now(&mut self, ext: &str) {
        let document = self.session.document_id();
        let after = AfterPick::Export { ext: ext.to_string(), document };
        if self.browser_saves() {
            let file_ext = crate::print_page::export_file_ext(ext);
            let stem = self.title_stem();
            let mut name = format!("{stem}.{file_ext}");
            // A hosted save sends only a name and a Save As flag. Use a distinct name so an
            // export in the open document's format cannot overwrite that document on its host.
            let opened_name = self.session.path.as_deref().and_then(std::path::Path::file_name).and_then(std::ffi::OsStr::to_str);
            if opened_name.is_some_and(|opened| opened.eq_ignore_ascii_case(&name)) {
                name = format!("{stem} (1).{file_ext}");
            }
            if self.session.password.is_some() && export_writes_json(ext, &name) {
                crate::dialogs::prompts::open_unprotected_json_export(self, ext.to_owned(), name);
                return;
            }
            let _ = self.finish_pick(after, Some(name), None);
        } else {
            let _ = self.ask_file(self.export_request(ext), after);
        }
    }

    /// Write an export copy at `path` in the format `ext` chose.
    fn write_export(&mut self, ext: &str, mut path: String) -> Result<Value, String> {
        let r = if ext == "png" {
            self.run("file.exportPng", json!({"path": path, "copy": true}))
        } else if ext == "xml" || ext == crate::print_page::EXPORT_WORD_2003 {
            // The engine takes an explicit format only for an .xml path, and a system Save
            // dialog lets the user type any name: give it the extension
            // (`notes.docx` becomes `notes.xml`, `notes.v2` `notes.v2.xml`).
            let named = crate::print_page::export_name(&path, "xml");
            if named != path {
                path = named;
                // The dialog only confirmed the name it was given, not this one.
                if std::path::Path::new(&path).exists() {
                    // Callers drop the result, so say it where the person sees it.
                    return Err(self.fail_export(format!("{path} already exists; choose another name")));
                }
            }
            // Word XML even over a Word 2003 XML file, which a save by path would keep.
            let format = if ext == "xml" { wordcraft_engine::cmd::file::FORMAT_FLAT_OPC } else { crate::print_page::EXPORT_WORD_2003 };
            // An export is a copy: the document keeps its own file and changes (#6131).
            self.run("file.saveAs", json!({"path": path, "format": format, "copy": true}))
        } else {
            let suffix = std::path::Path::new(&path).extension().and_then(|ext| ext.to_str()).unwrap_or("");
            if wordcraft_engine::io::is_word_package(&suffix.to_ascii_lowercase()) && self.session.doc.has_radio_controls() {
                self.clear_export_error();
                crate::dialogs::prompts::open_radio_export(self, path);
                return Ok(json!({"pending": "exportRadioChoices"}));
            }
            // An export is a copy: the document keeps its own file and changes (#6131).
            self.run("file.saveAs", json!({"path": path, "copy": true}))
        };
        match &r {
            Ok(result) if result.get("pendingSave").is_some() => self.clear_export_error(),
            Ok(result) => self.export_finished(&path, result.get("warning").and_then(Value::as_str)),
            Err(e) => {
                self.fail_export(e.clone());
            }
        }
        r
    }

    /// Finish an explicit JSON export once the unprotected-copy confirmation was accepted for
    /// `document` and `path`.
    pub(crate) fn finish_unprotected_export(&mut self, document: u64, ext: &str, path: String) {
        if document != self.session.document_id() {
            self.fail_export(tl!("The document changed. Choose Export again to export the current document.").to_string());
            return;
        }
        let _ = self.write_export(ext, path);
    }

    /// The request that asks where to save a copy in export format `ext`: the format's name and type,
    /// so the chooser's type menu shows it. Also what Browse in WordCraft… asks again for a pending export.
    pub(crate) fn export_request(&self, ext: &str) -> PickRequest {
        let file_ext = crate::print_page::export_file_ext(ext).to_string();
        let name = format!("{}.{}", self.title_stem(), file_ext);
        let mut req = PickRequest::save("export").file_name(name).suggested_extension(file_ext.clone());
        if let Some(&(label, _)) = crate::print_page::EXPORT_FORMATS.iter().find(|&&(_, e)| e == ext) {
            req = req.filter(tl!(label), &[file_ext.as_str()]);
        }
        self.in_document_folder(req)
    }

    /// Save Embedded File As (#8823): ask where to save the file the selected embedded object
    /// holds, offering its own name (`oleObject1.xlsx`). `part` is the file the request was made
    /// for: when the selection has moved to another object since (a request a window handles
    /// when it next draws), nothing is offered rather than a different file.
    pub(crate) fn save_embedded_dialog(&mut self, part: Option<&str>) {
        match wordcraft_engine::cmd::objects::embedded_file(&self.session) {
            Ok(file) if part.is_some_and(|p| p != file.part) => {
                self.status(tl!("The selection changed before the embedded file could be saved. Select the object and try again."));
            }
            Ok(file) => self.save_embedded_file_dialog(file),
            // Engine messages are English; the catalog translates the ones it knows.
            Err(why) => self.status(tl!(why).to_string()),
        }
    }

    /// Ask where to save `file`, an embedded object's file taken earlier (the Open With / Save As
    /// question took it when it opened).
    pub(crate) fn save_embedded_file_dialog(&mut self, file: wordcraft_engine::cmd::objects::EmbeddedFile) {
        if self.browser_saves() {
            // The browser saves by downloading: the file goes out as a download under its own
            // name, and the document keeps its file and its saved state (`save_as` false).
            // `settle_saves` reports a download the page refuses.
            let name = embedded_download_name(&file.name, self.session.path.as_deref());
            let request = PickRequest::save("export").file_name(name.clone()).save_as(false);
            let ticket = self.host.files().save(request, file.bytes.to_vec());
            // A copy: it marks nothing saved and stamps nothing, so a refused download changes
            // nothing about the document.
            self.saves_in_flight.push(crate::SaveInFlight {
                ticket,
                name: name.clone(),
                document: self.session.document_id(),
                marked_saved: false,
                export_copy: false,
                rev: crate::save_state(&self.session),
                dirty_before: self.session.dirty,
                after_failed: false,
                written_rev: None,
                undo_stamp: None,
                embedded_file: true,
                warning: None,
            });
            self.status(crate::i18n::fmt(tl!("Downloading {name}"), &[("name", &name)]));
            return;
        }
        let name = file.name.as_str();
        let mut req = PickRequest::save("export").file_name(name.to_string());
        if let Some(ext) = std::path::Path::new(name).extension().and_then(|e| e.to_str()).filter(|e| !e.is_empty()) {
            req = req.suggested_extension(ext.to_string()).filter(tl!("Embedded file"), &[ext]);
        }
        let _ = self.ask_file(req, AfterPick::Embedded { document: self.session.document_id(), bytes: file.bytes });
    }

    /// File › Print › Save these pages as PDF: ask where, then write the pages the print
    /// settings choose.
    pub(crate) fn print_pdf_dialog(&mut self) {
        let name = format!("{}.pdf", self.title_stem());
        let settings = match self.print.pdf_params(crate::printing::printer_name(&self.printing.settings)) {
            Ok(settings) => settings,
            Err(error) => {
                self.status(error);
                return;
            }
        };
        let req = PickRequest::save("export").file_name(name).suggested_extension("pdf").filter(tl!("PDF"), &["pdf"]);
        let _ = self.ask_file(req, AfterPick::PrintPdf { settings, document: self.session.document_id() });
    }

    pub(crate) fn open_dialog(&mut self) {
        let req = with_open_filters(PickRequest::open("document"), "document");
        let _ = self.ask_file(req, AfterPick::OpenDocument { document: self.session.document_id() });
    }

    pub(crate) fn pick_picture(&mut self) {
        let req = with_open_filters(PickRequest::open("picture"), "picture");
        let _ = self.ask_file(req, AfterPick::Picture);
    }

    /// Pick the page background's picture (the Format Background pane's draft takes the picked file).
    pub(crate) fn pick_background_picture(&mut self) {
        let req = with_open_filters(PickRequest::open("picture"), "picture");
        let _ = self.ask_file(req, AfterPick::BackgroundPicture);
    }

    /// The Format Background pick the pane would start now: its document and the picture settings
    /// its draft has. A picker's answer carries the one from when it opened instead, since the
    /// draft can reload another document's fill in between.
    fn background_pick(&self) -> BackgroundPick {
        let (fill_type, transparency) = match &self.background.fill {
            crate::format_background::DraftFill::Picture { fill_type, transparency, .. } => (fill_type.clone(), *transparency),
            _ => ("frame".to_string(), 0.0),
        };
        BackgroundPick {
            document: self.session.document_id(),
            fill: self.fill_key(),
            closes: self.session.view.format_background_closes,
            fill_type,
            transparency,
            epoch: self.background.epoch,
        }
    }

    /// The background draft's picture from the picked bytes (a path pick read under the picker's
    /// roots, or the browser's bytes): the bytes are hashed once here, not on every repaint, kept
    /// raw until Apply encodes them, and refused past the picture size limit. `background` is
    /// the pick's origin from when the request started.
    fn background_picture_contents(&mut self, bytes: Vec<u8>, background: Option<BackgroundPick>) -> Result<Value, String> {
        if bytes.len() as u64 > crate::paste_picture::MAX_FILE_BYTES {
            self.status(tl!("The picture is larger than 200 MB."));
            return Err("the picture is larger than 200 MB".to_string());
        }
        let pick = background.unwrap_or_else(|| self.background_pick());
        let doc_id = self.session.document_id();
        let data_key = crate::format_background::picture_cache_key(Some(&bytes), &None, doc_id, |_| 0);
        self.background.fill = crate::format_background::DraftFill::Picture {
            media: None,
            data: Some(bytes),
            data_key,
            fill_type: pick.fill_type.clone(),
            transparency: pick.transparency,
        };
        // The pane reloads a draft whose document or fingerprint does not match the one it draws.
        self.background.bind_to_document(doc_id, &self.session.doc);
        // The pane's close count belongs to the document shown now: after a round trip A → B → A
        // the draft must not keep B's count and be discarded on A's next pane draw.
        self.background.closes = self.session.view.format_background_closes;
        Ok(json!({"pending": "formatBackground"}))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn pick_object(&mut self) -> Result<Value, String> {
        let req = with_open_filters(PickRequest::open("object"), "document");
        match self.ask_file(req, AfterPick::Object { document: self.session.document_id() }) {
            Asked::Pending => Ok(json!({"pending": "insertObject"})),
            Asked::Done(result) => result,
            Asked::Busy => Err(tl!("A file dialog is already open.").to_string()),
        }
    }

    /// Pick one or more font files to add (Add Font…).
    pub(crate) fn pick_font(&mut self) {
        let req = with_open_filters(PickRequest::open_many("font"), "font");
        let _ = self.ask_file(req, AfterPick::Font);
    }

    /// Request loading local system installed fonts (web: queryLocalFonts).
    pub(crate) fn load_system_fonts(&mut self) {
        if let Some(load) = &self.services.load_system_fonts {
            use wordcraft_engine::cmd::font::{font_key, missing_fonts};

            let layout = self.session.layout();
            let preferred = missing_fonts(&self.session.doc, &layout).into_iter().map(|missing| font_key(&missing.font)).collect();
            load(preferred);
        } else {
            self.status(tl!("All system fonts are already available."));
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod picture_dispatch_tests {
    use std::sync::Arc;

    use craft::host::{AppInfo, Host, Picked, ScriptedFiles};
    use craft::platform::open::{DroppedFile, FileIntake};

    use super::*;

    /// Pickers, drops and copied paths must agree on TIFF suffixes after the framework cutover.
    #[test]
    fn tiff_suffixes_dispatch_picked_and_dropped_images_and_copied_paths_as_pictures() {
        for ext in ["tif", "tiff", "TIF", "TIFF"] {
            let name = format!("scan.{ext}");
            // Routing depends on the supplied name; the insertion decoder probes these PNG bytes.
            let bytes = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
            let files = Arc::new(ScriptedFiles::held());
            let host = Host::builder(AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
            let session = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
            let mut app = WordApp::new(session, crate::Services::default()).with_host(Arc::new(host));
            let document = app.session.document_id();
            app.pick_picture();
            let request = files.requests().pop().unwrap();
            let extensions: Vec<_> = request.filters.iter().flat_map(|f| f.extensions.iter().map(String::as_str)).collect();
            assert!(extensions.contains(&"tif") && extensions.contains(&"tiff") && extensions.contains(&"png"));
            assert!(!extensions.contains(&"txt"));
            files.answer(Picked::Contents(vec![(name.clone(), bytes.clone())]));
            app.poll_file_dialog().unwrap().unwrap();
            assert_eq!(app.session.document_id(), document, "picker inserts into the current document: {ext}");
            let pictures = app.session.run("arrange.selectionPane", &json!({})).unwrap();
            assert_eq!(pictures.as_array().unwrap().len(), 1, "picker inserts a picture: {ext}");

            let (intake, sender) = FileIntake::new(craft::host::Wake::none());
            let services = crate::Services { intake: Some(intake), ..Default::default() };
            let mut dropped = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), services);
            let document = dropped.session.document_id();
            sender.dropped(vec![DroppedFile { path: None, name, bytes: Some(bytes.into()), handle: None }]);
            dropped.drain_inbox();
            assert_eq!(dropped.session.document_id(), document, "drop inserts into the current document: {ext}");
            let pictures = dropped.session.run("arrange.selectionPane", &json!({})).unwrap();
            assert_eq!(pictures.as_array().unwrap().len(), 1, "drop inserts a picture: {ext}");
            assert!(crate::paste_picture::names_picture_files(&format!("file:///tmp/scan.{ext}")));
        }
        assert!(!is_picture_name("notes.txt"));
    }

    /// An app over a file service that holds every pick until the test answers it.
    fn held_app() -> (WordApp, Arc<ScriptedFiles>) {
        let files = Arc::new(ScriptedFiles::held());
        let host = Host::builder(AppInfo { id: "wordcraft-test", name: "WordCraft", version: "0" }).files(files.clone()).build();
        let session = wordcraft_engine::Session::new(wordcraft_doc::Document::new());
        (WordApp::new(session, crate::Services::default()).with_host(Arc::new(host)), files)
    }

    /// The Format Background draft reloads for the document the window shows, so a picture the
    /// picker was opened for in one document must not land in another's draft after a switch.
    #[test]
    fn a_background_picture_picked_for_another_document_is_dropped() {
        let (mut app, files) = held_app();
        let picked_for = app.session.document_id();
        // The pick is made from an open Format Background pane, so the document-id check is
        // what drops the answer rather than the closed-pane guard.
        app.session.view.format_background_pane = true;
        app.pick_background_picture();
        // The answer is in the service's hands when the window moves to another document (the
        // backstage switches documents without touching the window's open dialog).
        let id = files.answer(Picked::Contents(vec![("picked.png".into(), b"not encoded".to_vec())])).expect("the picker is open");
        app.session.add_document(wordcraft_doc::Document::new());
        assert_ne!(app.session.document_id(), picked_for, "the window shows another document while the picker is open");
        assert_eq!(
            app.file_dialog.as_ref().and_then(|d| match d.pick {
                FilePick::Submitted(id) => Some(id),
                FilePick::Queued(_) => None,
            }),
            Some(id),
            "the background picker is still the window's dialog"
        );
        let before = app.background.fill.clone();
        let result = app.poll_file_dialog().expect("the answer is handled");
        assert!(result.is_ok(), "the stale answer is finished cleanly: {result:?}");
        assert_eq!(app.background.fill, before, "the stale pick did not become the shown document's draft");
    }

    /// The same pick on the document it was opened for still lands: the guard only drops a
    /// result from a document the window no longer shows.
    #[test]
    fn a_background_picture_picked_for_the_shown_document_lands_in_the_draft() {
        let (mut app, files) = held_app();
        // The pick is made from an open Format Background pane; the closed-pane guard only drops
        // answers whose pane was closed before they arrived.
        app.session.view.format_background_pane = true;
        app.pick_background_picture();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        files.answer(Picked::Contents(vec![("picked.png".into(), png)]));
        app.poll_file_dialog().unwrap().unwrap();
        assert!(
            matches!(app.background.fill, crate::format_background::DraftFill::Picture { ref data, .. } if data.is_some()),
            "the picked picture is the draft"
        );
    }
    /// A pick answered after Close must not populate a pane reopened before the answer is polled.
    /// The close is counted where it happens, so a close and a reopen queued before one draw (an
    /// automation can queue both) still end the pick: the visit counter and the open state alone
    /// would both match again by the time the answer arrives.
    #[test]
    fn a_background_picture_picked_before_a_close_is_dropped_even_if_the_pane_reopens() {
        let (mut app, files) = held_app();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        app.pick_background_picture();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        files.answer(Picked::Contents(vec![("picked.png".into(), png)]));
        // Close, then reopen, both before the answer is polled.
        app.run("view.formatBackgroundPane", json!({"value": false})).unwrap();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        let before = app.background.fill.clone();
        let visit = app.background.visit;
        let result = app.poll_file_dialog().expect("the answer is handled");
        assert!(result.is_ok(), "a pick from before the close is finished cleanly: {result:?}");
        assert!(app.session.view.format_background_pane, "the pane is open again when the answer arrives");
        assert_eq!(app.background.fill, before, "the pick started before the close did not become the reopened pane's draft");
        assert_eq!(app.background.visit, visit, "reopening has not reinitialized the draft yet");
    }

    /// A picture pick answered after Reset does not write its picture into the reset draft.
    #[test]
    fn a_background_picture_picked_before_a_reset_is_dropped() {
        let (mut app, files) = held_app();
        app.session.view.format_background_pane = true;
        app.pick_background_picture();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        files.answer(Picked::Contents(vec![("picked.png".into(), png)]));
        crate::format_background::reset(&mut app);
        let before = app.background.fill.clone();
        let result = app.poll_file_dialog().expect("the answer is handled");
        assert!(result.is_ok(), "a pick from before Reset is finished cleanly: {result:?}");
        assert_eq!(app.background.fill, before, "the pick from before Reset did not become the draft");
    }

    /// Forgetting the draft keeps the reset epoch: a pick opened after a Reset on this document
    /// is not cancelled by a round trip through another document.
    #[test]
    fn forgetting_the_draft_keeps_the_reset_epoch() {
        let (mut app, _) = held_app();
        app.background.epoch = 3;
        crate::format_background::forget(&mut app);
        assert_eq!(app.background.epoch, 3);
    }

    /// A picture accepted after the window went A → B → A keeps A's close count, so A's next pane
    /// draw does not immediately discard the accepted draft.
    #[test]
    fn a_background_picture_accepted_after_a_round_trip_keeps_the_close_count() {
        let (mut app, files) = held_app();
        let origin = app.session.document_id();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        app.session.add_document(wordcraft_doc::Document::new());
        let other = app.session.document_id();
        app.show_document(origin).unwrap();
        app.run("view.formatBackgroundPane", json!({"value": false})).unwrap();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        let origin_closes = app.session.view.format_background_closes;
        assert_eq!(origin_closes, 1);
        let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frames(&mut h, 2);
        assert_eq!(h.state().background.doc, origin);
        assert_eq!(h.state().background.closes, origin_closes);
        h.state_mut().pick_background_picture();
        // Show B and draw its open pane through the real pane host; its close count is 0.
        h.state_mut().show_document(other).unwrap();
        assert_eq!(h.state().session.view.format_background_closes, 0, "B's pane has never been closed");
        crate::test_harness::frames(&mut h, 2);
        h.state_mut().show_document(origin).unwrap();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        files.answer(Picked::Contents(vec![("picked.png".into(), png)]));
        h.state_mut().poll_file_dialog().unwrap().unwrap();
        assert_eq!(h.state().background.doc, origin);
        assert_eq!(h.state().background.closes, origin_closes, "the accepted pick binds the shown document's close count");
        assert!(
            matches!(h.state().background.fill, crate::format_background::DraftFill::Picture { ref data, .. } if data.is_some()),
            "the picked picture is the draft"
        );
    }

    /// The same pick with the pane still closed when the answer arrives is dropped as well.
    #[test]
    fn a_background_picture_picked_for_a_closed_pane_is_dropped() {
        let (mut app, files) = held_app();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        app.pick_background_picture();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        files.answer(Picked::Contents(vec![("picked.png".into(), png)]));
        app.run("view.formatBackgroundPane", json!({"value": false})).unwrap();
        let before = app.background.fill.clone();
        let result = app.poll_file_dialog().expect("the answer is handled");
        assert!(result.is_ok(), "a closed-pane pick is finished cleanly: {result:?}");
        assert_eq!(app.background.fill, before, "the answer was dropped while the pane was closed");
    }

    /// The pane's picture draft with these settings.
    fn picture_fill(fill_type: &str, transparency: f32) -> crate::format_background::DraftFill {
        crate::format_background::DraftFill::Picture {
            media: Some("draft.png".into()),
            data: None,
            data_key: None,
            fill_type: fill_type.into(),
            transparency,
        }
    }

    /// A pick keeps its own document's tile and transparency: the draft may have reloaded another
    /// document's fill while the picker was open, and the window can be back on the origin before
    /// the pane draws it again, so the answer carries the settings from when the request started.
    /// Both completion paths — the picked path and the browser's bytes — keep them.
    #[test]
    fn a_background_picture_pick_keeps_the_origin_documents_tile_and_transparency() {
        for bytes in [false, true] {
            let (mut app, files) = held_app();
            let origin = app.session.document_id();
            app.background.fill = picture_fill("tile", 0.4);
            app.session.view.format_background_pane = true;
            app.background.bind_to_document(origin, &app.session.doc);
            app.pick_background_picture();
            // The window shows another document and the pane reloads its fill: the opposite
            // settings, which a pick read at the answer would copy.
            app.session.add_document(wordcraft_doc::Document::from_text("Other"));
            let other = app.session.document_id();
            app.background.fill = picture_fill("frame", 0.0);
            app.background.bind_to_document(other, &app.session.doc);
            // Back to the origin before the answer arrives, and before the pane draws again.
            app.show_document(origin).expect("the origin is still open");
            let picked_path = std::env::temp_dir().join(format!("wordcraft-bg-origin-{}.png", std::process::id()));
            if bytes {
                files.answer(Picked::Contents(vec![("picked.png".into(), b"not encoded".to_vec())]));
            } else {
                std::fs::write(&picked_path, crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap()).unwrap();
                files.answer(Picked::Paths(vec![picked_path.to_string_lossy().into_owned().into()]));
            }
            app.poll_file_dialog().expect("the answer is handled").unwrap();
            if !bytes {
                let _ = std::fs::remove_file(&picked_path);
            }
            let crate::format_background::DraftFill::Picture { fill_type, transparency, .. } = app.background.fill else {
                panic!("the pick is the draft: {:?}", app.background.fill)
            };
            assert_eq!(
                (fill_type.as_str(), transparency),
                ("tile", 0.4),
                "the origin document's settings, not the other document's (bytes: {bytes})"
            );
            assert_eq!(app.background.doc, origin, "the draft is bound to the origin document (bytes: {bytes})");
        }
    }

    /// A path an agent's picker answered with is read while the picker's folders are in force: a
    /// file outside the read root is refused and never becomes the draft, a file inside it is read
    /// into the draft's bytes (so no later frame reads the path unconfined).
    #[test]
    fn a_background_picture_path_outside_the_pickers_read_root_is_refused() {
        use wordcraft_engine::file_access::{AutomationRoots, confine};
        let dir = std::env::temp_dir().join(format!("wordcraft-bg-roots-{}", std::process::id()));
        let (allowed, outside_dir) = (dir.join("allowed"), dir.join("outside"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&allowed).unwrap();
        std::fs::create_dir_all(&outside_dir).unwrap();
        let png = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        let inside = allowed.join("inside.png");
        let outside = outside_dir.join("outside.png");
        std::fs::write(&inside, &png).unwrap();
        std::fs::write(&outside, &png).unwrap();
        let roots = AutomationRoots::new(Some(&allowed), None).unwrap();
        let (mut app, files) = held_app();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        confine(roots.as_ref(), || app.pick_background_picture());
        files.answer(Picked::Paths(vec![outside.to_string_lossy().into_owned().into()]));
        let before = app.background.fill.clone();
        let refused = app.poll_file_dialog().expect("the answer is handled");
        assert!(refused.is_err(), "a path outside the picker's read root is refused: {refused:?}");
        assert_eq!(app.background.fill, before, "the refused path did not become the draft");
        confine(roots.as_ref(), || app.pick_background_picture());
        files.answer(Picked::Paths(vec![inside.to_string_lossy().into_owned().into()]));
        app.poll_file_dialog().expect("the answer is handled").expect("a path inside the root is accepted");
        assert!(
            matches!(app.background.fill, crate::format_background::DraftFill::Picture { ref data, .. } if data.is_some()),
            "the accepted picture is kept as the bytes read: {:?}",
            app.background.fill
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The file a path pick previews is the file Apply embeds: the bytes are read once at the pick,
    /// so a file changed afterwards does not silently replace the picture the person saw.
    #[test]
    fn a_background_picture_path_pick_binds_apply_to_the_bytes_it_read() {
        let dir = std::env::temp_dir().join(format!("wordcraft-bg-bytes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("paper.png");
        let shown = crate::paste_picture::png_from_rgba(4, 4, vec![200; 4 * 4 * 4]).unwrap();
        let later = crate::paste_picture::png_from_rgba(2, 2, vec![10; 2 * 2 * 4]).unwrap();
        std::fs::write(&path, &shown).unwrap();
        let (mut app, files) = held_app();
        app.run("view.formatBackgroundPane", json!({"value": true})).unwrap();
        app.pick_background_picture();
        files.answer(Picked::Paths(vec![path.to_string_lossy().into_owned().into()]));
        app.poll_file_dialog().expect("the answer is handled").unwrap();
        std::fs::write(&path, &later).unwrap();
        let params = app.background.params();
        let expected = wordcraft_engine::cmd::insert::base64_encode(&shown);
        assert_eq!(params.get("data").and_then(|d| d.as_str()), Some(expected.as_str()), "Apply uses the bytes the pick read");
        assert!(params.get("path").is_none(), "no deferred path read: {params}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
