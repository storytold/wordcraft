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
        // Insert › Text from File: a Word document first, any file second.
        "textFromFile" => &[("Word document", &["docx"]), ("All files", &["*"])],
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

/// A Drawing Canvas member picked on its own when the Text from File picker
/// opened, with the canvas's members as they then were. The pick itself is
/// only an index (`CanvasMember`) and members carry no stable identity (a
/// new shape's drawing id is 0, a picture is only its media key), so the
/// captured sequence is the identity check: if an earlier member is removed
/// while the picker waits, that index slides onto another member — even one
/// of the same kind, which structural comparison alone cannot tell apart —
/// and restoring it would aim Delete at that member instead. The captured
/// pick comes back only while the sequence still proves the member at its
/// index is the captured one; a property-only edit (a resize, a recolour)
/// does not drop it (#8843 review).
pub(crate) struct CapturedMember {
    member: wordcraft_engine::cmd::canvas::CanvasMember,
    obj: wordcraft_doc::para::InlineObject,
    children: Vec<wordcraft_doc::para::GroupChild>,
}

/// Whether two canvas members have the same structural identity (what the
/// member is), as opposed to its mutable properties (size, fill, outline):
/// resizing or recolouring a member keeps this, while a member of another
/// kind, another picture or another diagram does not. On its own this is
/// not identity — two plain rectangles share it — so
/// [`captured_member_intact`] also checks the captured sequence around the
/// member.
fn same_member(a: &wordcraft_doc::para::InlineObject, b: &wordcraft_doc::para::InlineObject) -> bool {
    use wordcraft_doc::para::InlineObject as O;
    match (a, b) {
        (O::Image { media: x, .. }, O::Image { media: y, .. }) => x == y,
        (O::Graphic { graphic: x, .. }, O::Graphic { graphic: y, .. }) => std::sync::Arc::ptr_eq(x, y) || x == y,
        (O::Shape { kind: kx, story: sx, freeform: fx, extra: ex, .. }, O::Shape { kind: ky, story: sy, freeform: fy, extra: ey, .. }) => {
            kx == ky
                && sx == sy
                && ex.id == ey.id
                && match (fx, fy) {
                    (None, None) => true,
                    (Some(x), Some(y)) => std::sync::Arc::ptr_eq(x, y),
                    _ => false,
                }
        }
        _ => a == b,
    }
}

/// Whether the member at the captured index is still the captured member,
/// judged by the canvas's member sequence as a whole. Members have no
/// stable identity to compare, so the sequence has to prove it:
///
/// - every other member exactly as captured: only the captured member may
///   have had a property-only edit (a resize, a recolour, a move);
/// - the same members in the same order with the captured one untouched:
///   other members may have had property-only edits;
/// - members only added or removed after the captured one, with it and
///   everything before it untouched: its index never shifted.
///
/// Anything else — an earlier member removed so the index slid onto a
/// same-kind member, the captured member itself removed, a combination the
/// sequence cannot tell from those — drops the pick, leaving the whole
/// canvas selected rather than aiming Delete at the wrong member. Members
/// that are identical in every property and position remain
/// indistinguishable, which is behaviourally the same target.
fn captured_member_intact(captured: &CapturedMember, children: &[wordcraft_doc::para::GroupChild]) -> bool {
    let index = captured.member.index;
    let (Some(before), Some(was), Some(after)) = (captured.children.get(..index), captured.children.get(index), captured.children.get(index + 1..))
    else {
        return false;
    };
    let Some(now) = children.get(index) else { return false };
    if !same_member(&captured.obj, &now.obj) {
        return false;
    }
    let before_exact = children.get(..index) == Some(before);
    if before_exact && children.get(index + 1..) == Some(after) {
        return true;
    }
    if now != was {
        return false;
    }
    if children.len() == captured.children.len() {
        return children.iter().zip(&captured.children).all(|(a, b)| same_member(&a.obj, &b.obj));
    }
    if !before_exact {
        return false;
    }
    let Some(rest) = children.get(index + 1..) else { return false };
    let (short, long) = if rest.len() < after.len() { (rest, after) } else { (after, rest) };
    let mut long = long.iter();
    short.iter().all(|child| long.any(|other| other == child))
}

/// What to do with the path picked in a dialog.
pub(crate) enum AfterPick {
    /// Open the picked document from the window showing `document` ([`WordApp::open_file`]).
    OpenDocument { document: u64 },
    /// Insert the picked picture, or replace the pending Change Picture target.
    Picture,
    /// Insert the contents of the picked file at the caret.
    #[cfg(not(target_arch = "wasm32"))]
    Object { document: u64 },
    /// Insert the picked document at the selection captured when the picker was asked
    /// for (`sel`): the picker is asynchronous, so the caret may have moved meanwhile.
    /// `document` is the document that asked (#4769): the pick is dropped if another
    /// document replaced it while the picker was open. `column` is the column (block)
    /// selection the picker opened with, if there was one: a caret move while it is
    /// open drops the block, so the corners alone would read as a stream selection
    /// and the insert would delete text outside the rectangle (#8843 review).
    /// `column_mode` is captured with it: switching the mode on while the picker
    /// waits must not make the restored stream selection extend on the next caret
    /// move, and switching it off must not lose a mode the pick opened with.
    /// `member` is the Drawing Canvas member picked on its own when the picker
    /// opened, if there was one: picking a member does not move `sel`, so
    /// without capturing it an interim pick would survive the restore and the
    /// insert would fail on a member the user never had selected (#8843 review).
    /// It carries the canvas's member sequence too, so a pick whose index
    /// slid onto another member while the picker waited is dropped, not
    /// restored.
    /// `math` is the equation editing session open when the picker was asked
    /// for, by its stable token: an equation inserted at the captured caret
    /// while the picker waits sits at the same position, so position alone
    /// cannot tell the pick's own session from an interim one (#8843 review).
    TextFromFile {
        document: u64,
        sel: wordcraft_engine::Selection,
        column: Option<Box<wordcraft_engine::ColumnBlock>>,
        column_mode: bool,
        member: Option<Box<CapturedMember>>,
        math: Option<u64>,
    },
    /// Save the document there, then carry on.
    SaveAs { after: AfterSave, document: u64 },
    /// Save a copy there in this format (`pdf`, `docx`, `png`…).
    Export { ext: String },
    /// Write the PDF of these print settings there (File › Print › Save these pages as PDF).
    PrintPdf { document: u64, settings: Value },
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
    /// The folders in force when it opened: an agent's, when its input or request asked
    /// ([`crate::agents`]). Its answer arrives on a later frame and is handled inside them, so a
    /// path an agent typed into the fallback chooser can't reach outside them.
    roots: Option<std::sync::Arc<wordcraft_engine::file_access::AutomationRoots>>,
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
        if matches!(after, AfterPick::OpenDocument { .. }) {
            // A retry retires the old notice even if the new picker is cancelled.
            self.backstage_state.browse_error = None;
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
        self.file_dialog = Some(PendingDialog { pick, after, roots: wordcraft_engine::file_access::current() });
        // A service that answered at once is handled right away.
        self.poll_file_dialog().map_or(Asked::Pending, Asked::Done)
    }

    /// Pick up the answer of an open file dialog, if it has arrived (every frame, from `logic`),
    /// and finish what it was for. `None` while there is nothing to finish.
    pub(crate) fn poll_file_dialog(&mut self) -> Option<Result<Value, String>> {
        let FilePick::Submitted(id) = self.file_dialog.as_ref()?.pick else { return None };
        let picked = self.host.files().take_answer(id)?;
        let d = self.file_dialog.take()?;
        if matches!(d.after, AfterPick::Recipients) {
            self.recipient_list_pending = false;
        }
        let roots = d.roots.clone();
        wordcraft_engine::file_access::confine(roots.as_ref(), || self.finish_dialog(d, picked))
    }

    /// Finishes what the dialog `d` was for with its answer `picked`.
    fn finish_dialog(&mut self, d: PendingDialog, picked: Picked) -> Option<Result<Value, String>> {
        match picked {
            Picked::Cancelled => Some(self.finish_pick(d.after, None)),
            Picked::Unavailable(cause) => {
                #[cfg(not(target_arch = "wasm32"))]
                self.status(craft::dialogs::ui::UnavailableWords::default().sentence(&cause));
                #[cfg(target_arch = "wasm32")]
                self.status(format!("No file dialog can open: {cause}"));
                Some(self.finish_pick(d.after, None))
            }
            Picked::Failed(reason) => {
                // A plain Save As has no prompt to carry the reason to and Backstage hides the
                // status bar, so the Save As page says it too.
                if matches!(d.after, AfterPick::SaveAs { after: AfterSave::Nothing, .. }) {
                    self.fail_save_as(&reason);
                } else {
                    self.status(reason);
                }
                Some(self.finish_pick(d.after, None))
            }
            Picked::Paths(paths) => {
                let paths = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                Some(self.finish_picks(d.after, paths))
            }
            Picked::Saved { path, .. } => Some(self.finish_picks(d.after, vec![path.to_string_lossy().into_owned()])),
            Picked::Contents(files) => Some(self.finish_contents(d.after, files)),
            // The page handed the save over as a download: the save finishes under that name, which
            // the engine answers with `downloaded`, and the document keeps the file it had.
            Picked::Downloaded(name) => Some(self.finish_pick(d.after, Some(name))),
        }
    }

    /// Treat the dialog the service is showing as cancelled, e.g. one that never showed up;
    /// returns the format of the export it was for, if any. `ui.fileBrowser` reuses it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn give_up_file_dialog(&mut self) -> Option<String> {
        let d = self.file_dialog.take()?;
        self.forget_file_pick(d.pick);
        let export = if let AfterPick::Export { ext } = &d.after { Some(ext.clone()) } else { None };
        let _ = self.finish_pick(d.after, None);
        export
    }

    /// Whether the system picker is waiting for a file to insert (Insert Object or
    /// Text from File), as the `ui.fileBrowser` purpose that continues it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn insert_pick_pending(&self) -> Option<&'static str> {
        match self.file_dialog.as_ref()?.after {
            AfterPick::Object { .. } => Some("object"),
            AfterPick::TextFromFile { .. } => Some("textFromFile"),
            _ => None,
        }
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
    /// The pending follow-up is kept as it was — a Text from File pick keeps the selection
    /// it captured — and the request keeps that pick's purpose and file types.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn recover_insert_picker(&mut self, folder: Option<&str>) -> Option<Result<Value, String>> {
        let (purpose, filters) = match self.file_dialog.as_ref()?.after {
            AfterPick::Object { .. } => ("object", "document"),
            AfterPick::TextFromFile { .. } => ("textFromFile", "textFromFile"),
            _ => return None,
        };
        let pending = self.file_dialog.take()?;
        self.forget_file_pick(pending.pick);
        self.ui.backstage = false;
        let folder = folder.filter(|path| wordcraft_engine::file_access::check_read(path).is_ok());
        Some(wordcraft_engine::file_access::confine(pending.roots.as_ref(), || {
            let mut request = with_open_filters(PickRequest::open(purpose), filters).fallback(true);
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
    fn finish_picks(&mut self, after: AfterPick, picked: Vec<String>) -> Result<Value, String> {
        match after {
            AfterPick::Font if !picked.is_empty() => self.add_fonts(picked.into_iter().map(|p| (p.clone(), json!({"path": p}))).collect()),
            after => self.finish_pick(after, picked.into_iter().next()),
        }
    }

    /// Do what the dialog was for with files the host handed over as bytes (the browser's picker
    /// reads them: a name and the data, no path). Only Add Font takes more than one.
    fn finish_contents(&mut self, after: AfterPick, mut files: Vec<(String, Vec<u8>)>) -> Result<Value, String> {
        use wordcraft_engine::cmd::insert::base64_encode;
        if files.is_empty() {
            return self.finish_pick(after, None);
        }
        match after {
            AfterPick::Font => {
                let fonts = files.into_iter().map(|(name, bytes)| (name.clone(), json!({"name": name, "data": base64_encode(&bytes)}))).collect();
                self.add_fonts(fonts)
            }
            after => {
                let (name, bytes) = files.swap_remove(0);
                let data = base64_encode(&bytes);
                match after {
                    AfterPick::OpenDocument { .. } => {
                        let r = self.run("file.open", json!({"path": name, "data": data}));
                        self.finish_document_pick(&name, r)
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

    /// A picked path or named bytes failed to open with no document (#1464): there is no status
    /// bar. Keep Browse and the reason together, also when Browse came from the empty window.
    fn finish_document_pick(&mut self, path: &str, result: Result<Value, String>) -> Result<Value, String> {
        if let Err(error) = &result
            && !self.has_document()
        {
            self.ui.backstage = true;
            self.ui.backstage_page = "open".into();
            self.backstage_state.open_error = None;
            self.backstage_state.browse_error = Some(Self::open_failure_message(path, error));
        } else {
            self.ui.backstage = false;
        }
        result
    }

    /// Do what the dialog was for with the picked path (`None`: the user cancelled).
    pub(crate) fn finish_pick(&mut self, after: AfterPick, picked: Option<String>) -> Result<Value, String> {
        match after {
            AfterPick::OpenDocument { document } => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                let r = self.open_file(&path, Some(document));
                self.finish_document_pick(&path, r)
            }
            AfterPick::Picture => {
                let Some(path) = picked else {
                    self.change_picture_target = None;
                    return Ok(json!({"cancelled": true}));
                };
                self.insert_or_change_picture(json!({"path": path}))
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
            AfterPick::TextFromFile { document, sel, column, column_mode, member, math } => {
                // The picker was asynchronous: only insert if the document that asked
                // for it is still the one open (#4769), and put the caret back where it
                // was when the user asked for a file, clamped to the document as it is
                // now, before running the command — and on cancel too, so a cancelled
                // pick leaves the selection exactly as it was. Focus returns to the
                // page first, as the Object pick does, so typing after the picker
                // closes reaches the document instead of the Object menu button.
                self.canvas.focus_page_after_pass();
                if !self.has_document() || self.session.document_id() != document {
                    return Ok(json!({"cancelled": true}));
                }
                self.restore_captured_selection(&sel, &column, column_mode, &member, math);
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                self.run("insert.textFromFile", json!({"path": path}))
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
            AfterPick::Export { ext } => {
                let Some(mut path) = picked else {
                    // Cancelled: an earlier refusal is not news any more.
                    self.clear_export_error();
                    return Ok(json!({"cancelled": true}));
                };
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
                    Ok(_) => self.export_finished(&path),
                    Err(e) => {
                        self.fail_export(e.clone());
                    }
                }
                r
            }
            AfterPick::PrintPdf { document, settings } => {
                let Some(path) = picked else { return Ok(json!({"cancelled": true})) };
                if document != self.session.document_id() {
                    let error = tl!("The document changed while the file dialog was open.").to_string();
                    self.status(error.clone());
                    return Err(error);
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
            Ok(result) => {
                self.clear_export_error();
                if let Some(warning) = result.get("warning").and_then(Value::as_str) {
                    self.status_long(tl!(warning));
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

    fn export_finished(&mut self, path: &str) {
        self.clear_export_error();
        self.status(crate::i18n::fmt(tl!("Exported {path}"), &[("path", &interface_path(path))]));
    }

    pub(crate) fn settle_browser_export(&mut self, name: &str, picked: Picked) {
        match picked {
            Picked::Saved { .. } | Picked::Downloaded(_) => self.export_finished(name),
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
        let after = AfterPick::Export { ext: ext.to_string() };
        if self.browser_saves() {
            if self.saves_in_flight.iter().any(|save| save.export_copy) {
                self.fail_export(tl!("An export is still in progress. Try again when it finishes.").to_owned());
                return;
            }
            let file_ext = crate::print_page::export_file_ext(ext);
            let stem = self.title_stem();
            let mut name = format!("{stem}.{file_ext}");
            // A hosted save sends only a name and a Save As flag. Use a distinct name so an
            // export in the open document's format cannot overwrite that document on its host.
            let opened_name = self.session.path.as_deref().and_then(std::path::Path::file_name).and_then(std::ffi::OsStr::to_str);
            if opened_name.is_some_and(|opened| opened.eq_ignore_ascii_case(&name)) {
                name = format!("{stem} (1).{file_ext}");
            }
            let _ = self.finish_pick(after, Some(name));
        } else {
            let _ = self.ask_file(self.export_request(ext), after);
        }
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
        let _ = self.pick_print_pdf();
    }

    pub(crate) fn pick_print_pdf(&mut self) -> Result<Value, String> {
        let name = format!("{}.pdf", self.title_stem());
        let mut settings = match self.print.pdf_params(crate::printing::printer_name(&self.printing.settings)) {
            Ok(settings) => settings,
            Err(error) => {
                self.status(error.clone());
                return Err(error);
            }
        };
        // Print Markup is a print setting too: keep the choice the dialog opened with, so a
        // later change can't put tracked changes or comments into a copy asked for without them.
        settings["markup"] = json!(self.session.prefs.print_markup);
        let req = PickRequest::save("export").file_name(name).suggested_extension("pdf").filter(tl!("PDF"), &["pdf"]);
        match self.ask_file(req, AfterPick::PrintPdf { document: self.session.document_id(), settings }) {
            Asked::Pending => Ok(json!({"pending": "printPdf"})),
            Asked::Done(result) => result,
            Asked::Busy => Err(tl!("A file dialog is already open.").to_string()),
        }
    }

    pub(crate) fn open_dialog(&mut self) {
        let req = with_open_filters(PickRequest::open("document"), "document");
        let _ = self.ask_file(req, AfterPick::OpenDocument { document: self.session.document_id() });
    }

    pub(crate) fn pick_picture(&mut self) {
        let req = with_open_filters(PickRequest::open("picture"), "picture");
        let _ = self.ask_file(req, AfterPick::Picture);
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

    /// Put the selection back where it was when a file picker was asked for, clamped
    /// to the document as it is now (the document may have changed while the picker
    /// was open, so a stored path is never trusted blindly). A column (block)
    /// selection comes back with it, but only when the captured selection had one
    /// and its corners are still the restored selection: `column_segments` only
    /// trusts a block whose corners are the selection, so a block from another
    /// selection stays inert. A block made while the picker was open is dropped
    /// here, so a stream or caret selection captured at the pick is not treated
    /// as a block when the picker closes. If clamping moved a captured block's
    /// corners, the block is gone but its stream range must not take its place:
    /// inserting over that range would delete text outside the rectangle, so the
    /// selection falls back to a caret at the block's top-left corner. Column mode
    /// is restored with the block: it is separate state, and leaving an interim
    /// mode on would make the next caret move extend the restored selection. A
    /// mode whose block no longer matches the clamped selection is dropped with
    /// the block. An equation editing session is kept only when it is the one
    /// the picker opened with (`math`, by its stable token) and still belongs
    /// to the restored caret: one started while the picker was open — even at
    /// the captured caret itself — would otherwise take the next typed
    /// character instead of the restored body caret. The
    /// Drawing Canvas member target is restored outright, like the column
    /// block: picking a member does not move the selection, so an interim pick
    /// would otherwise survive and aim Delete (or block the insert) at one
    /// member of a canvas captured whole. A captured member is kept only while
    /// the canvas's member sequence still proves its index names the member
    /// it was captured with, so a canvas that changed under the picker — an
    /// earlier member removed, sliding the index onto another member, even
    /// one of the same kind — does not resurrect a stale target; a
    /// property-only edit (a resize, a recolour) keeps it.
    pub(crate) fn restore_captured_selection(
        &mut self,
        sel: &wordcraft_engine::Selection,
        column: &Option<Box<wordcraft_engine::ColumnBlock>>,
        column_mode: bool,
        member: &Option<Box<CapturedMember>>,
        math: Option<u64>,
    ) {
        self.session.sel = wordcraft_engine::Selection { anchor: self.session.doc.clamp(&sel.anchor), focus: self.session.doc.clamp(&sel.focus) };
        self.session.column = column.as_deref().filter(|c| c.sel == self.session.sel).cloned();
        if self.session.column.is_none()
            && let Some(block) = column.as_deref().filter(|c| c.sel == *sel)
        {
            let at = block.segments.first().map(|(start, _)| start.clone()).unwrap_or_else(|| sel.ordered().0);
            self.session.sel = wordcraft_engine::Selection::caret(self.session.doc.clamp(&at));
        }
        self.session.column_mode = column_mode && self.session.column.is_some();
        if self.session.math.as_ref().is_some_and(|m| Some(m.session) != math || !self.session.sel.is_collapsed() || m.at != self.session.sel.focus) {
            self.session.math = None;
        }
        self.session.member = member.as_deref().map(|c| c.member.clone());
        if let Some(c) = member.as_deref() {
            let intact = wordcraft_engine::cmd::canvas::selected_member(&self.session).is_some()
                && wordcraft_engine::cmd::canvas::selected_canvas(&self.session).is_some_and(
                    |(_, canvas)| matches!(canvas, wordcraft_doc::para::InlineObject::Group { children, .. } if captured_member_intact(c, children)),
                );
            if !intact {
                self.session.member = None;
            }
        }
    }

    /// Insert › Text › Object › Text from File: ask for a document and insert it at
    /// the selection captured here. The host picker answers through the same
    /// [`AfterPick::TextFromFile`] follow-up on desktop (a path) and on the web
    /// (the file's bytes), so no pending flag is needed.
    pub(crate) fn pick_text_from_file(&mut self) -> Asked {
        let document = self.session.document_id();
        let sel = self.session.sel.clone();
        let column = self.session.column.clone().map(Box::new);
        let column_mode = self.session.column_mode;
        let member = match (
            &self.session.member,
            wordcraft_engine::cmd::canvas::selected_member(&self.session),
            wordcraft_engine::cmd::canvas::selected_canvas(&self.session),
        ) {
            (Some(m), Some((_, _, obj)), Some((_, wordcraft_doc::para::InlineObject::Group { children, .. }))) => {
                Some(Box::new(CapturedMember { member: m.clone(), obj: obj.clone(), children: children.clone() }))
            }
            _ => None,
        };
        let math = self.session.math.as_ref().map(|m| m.session);
        let req = with_open_filters(PickRequest::open("textFromFile"), "textFromFile");
        self.ask_file(req, AfterPick::TextFromFile { document, sel, column, column_mode, member, math })
    }

    /// Pick one or more font files to add (Add Font…; web: it arrives through the inbox).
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
}
