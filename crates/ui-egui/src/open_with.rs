//! Open With… for the file an embedded object holds (#8823): a workbook in a Word document opens
//! in the app the user picks in the system's own chooser.
//!
//! A document can't launch anything by itself (see `canvas::links::is_followable_link`); here the
//! user asks to open the file and then picks the app, so nothing the document names runs. The
//! file is written to a private temporary folder under its own name, then handed to the system's
//! app chooser: the desktop portal's `OpenURI.OpenFile` with `ask` on Linux, `OpenWith.exe` on
//! Windows. Elsewhere there is no chooser to hand it to, and the user saves a copy instead.
//!
//! The copy stays in the temporary folder: WordCraft can't tell when the other app is done
//! with it, and the system clears the folder in time.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use wordcraft_engine::cmd::objects::EmbeddedFile;

use crate::WordApp;

/// Whether this system has an app chooser to hand a file to.
pub(crate) const AVAILABLE: bool = cfg!(any(target_os = "linux", windows));

/// The kinds of file Open With… offers: documents, spreadsheets, presentations, rich text and
/// plain text, in formats that can't hold macros. Programs, scripts and every format that can hold
/// macros or scripts (the macro-enabled and older binary Office formats, OpenDocument files, PDF)
/// are only saved, never handed on. The name alone doesn't decide: see [`openable`].
const OPENABLE: [&str; 6] = ["xlsx", "docx", "pptx", "csv", "rtf", "txt"];

/// Whether Open With… offers a file called `name` holding `bytes`: a plain file name (no folder,
/// not hidden) of a kind in [`OPENABLE`], whose content is that kind of file. The name is whatever
/// the document's author chose, so the bytes are checked too: an older binary Office file (which
/// can hold macros) named `data.docx`, or a zip with a macro project or an OpenDocument file named
/// `data.xlsx`, is only saved. An app that opens files by their content would otherwise open it as what it is.
pub(crate) fn openable(name: &str, bytes: &[u8]) -> bool {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
        return false;
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    let ext = ext.to_ascii_lowercase();
    if !OPENABLE.contains(&ext.as_str()) {
        return false;
    }
    match ext.as_str() {
        "xlsx" | "docx" | "pptx" => is_macro_free_package(&ext, bytes),
        "rtf" => bytes.starts_with(b"{\\rtf"),
        "csv" | "txt" => is_plain_text(bytes),
        _ => false,
    }
}

/// An Office Open XML package of the kind `ext` names, with no macro project, Excel 4 macro sheet or
/// macro-enabled content, and not an OpenDocument file too. The names of a zip's entries are stored
/// unencoded in its headers, so the markers are looked for in the bytes without opening the archive,
/// and found in a header the archive's directory doesn't list as well.
fn is_macro_free_package(ext: &str, bytes: &[u8]) -> bool {
    const REFUSED: [&[u8]; 5] = [b"vbaProject", b"vbaData", b"macrosheets", b"macroEnabled", b"META-INF/manifest.xml"];
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    bytes.starts_with(b"PK\x03\x04") && !REFUSED.iter().any(|m| has(m)) && main_part_is(ext, bytes) == Some(true)
}

/// Whether the package's main part, the one its root relationships name, exists and is declared as
/// the main part of an `ext` file (#11440). `None` when that can't be read, or when the archive is
/// ambiguous: two entries with one name, or entries that mark an OpenDocument file, which an app
/// that goes by content would open as that, macros included.
fn main_part_is(ext: &str, bytes: &[u8]) -> Option<bool> {
    const MAX_PART: u64 = 4 * 1024 * 1024;
    let expected = match ext {
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml",
        _ => return None,
    };
    let mut zip = craft_zip::Archive::open(bytes, craft_zip::Limits { max_entries: 20_000, max_total_bytes: 2 * MAX_PART }).ok()?;
    let foreign = |name: &str| {
        let name = name.to_ascii_lowercase();
        name == "mimetype" || name.starts_with("meta-inf/") || name.starts_with("basic/")
    };
    if zip.has_duplicate_names() || zip.has_traversal_component() || zip.names().any(|n| foreign(&n)) {
        return None;
    }
    let mut xml = |name: &str| {
        let part = zip.read(name, MAX_PART).ok()??;
        craft_xml::Options { doctype: craft_xml::Doctype::Reject, ..craft_xml::Options::local().strict() }.parse(&part).ok()
    };
    let rels = xml("_rels/.rels")?;
    let types = xml("[Content_Types].xml")?;
    let mut mains = rels.children("Relationship").filter(|r| r.attr("Type").is_some_and(|t| t.ends_with("/officeDocument")));
    let (main, None) = (mains.next()?, mains.next()) else { return None };
    if main.attr("TargetMode").is_some_and(|m| m.eq_ignore_ascii_case("External")) {
        return None;
    }
    let target = main.attr("Target")?;
    let part = target.strip_prefix('/').unwrap_or(target);
    if !zip.contains(part) {
        return None;
    }
    // A part's own declaration (`Override`) goes before the one for its extension (`Default`).
    let declared = |element: &'static str, key: &'static str, value: &str| -> Vec<&str> {
        let same = |e: &&craft_xml::El| e.attr(key).is_some_and(|k| k.trim_start_matches('/').eq_ignore_ascii_case(value));
        types.children(element).filter(same).map(|e| e.attr("ContentType").unwrap_or_default()).collect()
    };
    let mut kinds = declared("Override", "PartName", part);
    if kinds.is_empty() {
        kinds = declared("Default", "Extension", Path::new(part).extension()?.to_str()?);
    }
    Some(!kinds.is_empty() && kinds.iter().all(|k| k.eq_ignore_ascii_case(expected)))
}

/// Text, not a binary file with a text name: no NUL bytes (every older binary Office file and zip
/// has them), except in UTF-16 text, which starts with its byte order mark. Nor SYLK, a text
/// spreadsheet format that can hold macro formulas and that a spreadsheet app reads by its
/// content, whatever the name: it starts with `ID;`.
fn is_plain_text(bytes: &[u8]) -> bool {
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    let start = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes).trim_ascii_start();
    !bytes.contains(&0) && !start.get(..3).is_some_and(|s| s.eq_ignore_ascii_case(b"ID;"))
}

/// Why Open With… can't open `file` here, or `None` when it can: no chooser on this system, a kind
/// of file that is only saved, or (for an agent's request) a temporary folder outside the folders
/// it may write in. Checked when Open With is asked for, so a request that is refused says so in
/// its result.
pub(crate) fn open_with_refusal(file: &EmbeddedFile) -> Option<String> {
    if !AVAILABLE {
        return Some(tl!("Opening embedded files isn't available on this system yet. Save a copy instead.").to_string());
    }
    if !openable(&file.name, &file.bytes) {
        return Some(tl!("This kind of file can only be saved, not opened from the document.").to_string());
    }
    // The copy is a write like any other: an agent's request may only write inside its folders.
    wordcraft_engine::file_access::check_write(&std::env::temp_dir().to_string_lossy()).err()
}

/// Writes `bytes` as `name` in a new folder of its own under `root` that only this user can read,
/// and returns the file's path. The folder is new every time, so nothing already there is reused.
pub(crate) fn write_copy(root: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or_default();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = root.join(format!("wordcraft-embedded-{}-{stamp}-{n}", std::process::id()));
    #[cfg(unix)]
    let builder = {
        let mut builder = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
    };
    #[cfg(not(unix))]
    let builder = std::fs::DirBuilder::new();
    // `create`, not `create_all`: the folder must be new, not one someone else made first.
    builder.create(&dir)?;
    let path = dir.join(name);
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    if cfg!(windows) {
        mark_from_internet(&path)?;
    }
    std::io::Write::write_all(&mut file, bytes)?;
    Ok(path)
}

/// What Windows keeps beside a file that came from the internet: zone 3. Apps then open it in
/// their protected, read-only mode and ask before loading anything it links to.
const FROM_THE_INTERNET: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

/// Windows: marks the copy as coming from the internet (the `Zone.Identifier` stream of the file).
/// The embedded file's own origin isn't known: it was written by whoever made the document, so the
/// copy is never treated as a local file the user made. It's an error when the marker can't be
/// written (a file system without streams): the copy is then not handed on.
fn mark_from_internet(path: &Path) -> std::io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    std::fs::write(stream, FROM_THE_INTERNET)
}

/// Ask the desktop off the UI thread. A D-Bus call can wait for the user or a slow portal. When
/// the answer comes, `wake` (the window that asked) is redrawn, so a failure shows at once rather
/// than when the user next touches the window.
fn start(
    wake: Option<(egui::Context, egui::ViewportId)>,
    work: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Receiver<Result<(), String>> {
    let (tx, rx) = channel();
    let answer = move |tx: &Sender<Result<(), String>>, result: Result<(), String>| {
        let _ = tx.send(result);
        if let Some((ctx, viewport)) = &wake {
            ctx.request_repaint_of(*viewport);
        }
    };
    let spawned = std::thread::Builder::new().name("open-with".into()).spawn({
        let (tx, answer) = (tx.clone(), answer.clone());
        move || answer(&tx, work())
    });
    if let Err(e) = spawned {
        answer(&tx, Err(e.to_string()));
    }
    rx
}

#[cfg(target_os = "linux")]
enum Request {
    ChooseApp,
    Email,
}

#[cfg(target_os = "linux")]
fn show_chooser(path: &Path, parent: &str) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    portal(&file, parent, Request::ChooseApp)
}

/// Linux: ask the desktop to show an app chooser or open an email draft (#6052).
/// Both calls return a request handle and complete via the same Response signal.
///
/// The portal answers with a `Response` signal on the request object it returns, under this
/// connection's own request path. Everything the connection receives is read from one stream
/// made before anything is asked, so the answer can't be missed, and the connection stays open
/// until it comes: a portal closes the requests, and so the chooser, of a caller that has left
/// the bus. The bus also says when the portal itself leaves it (it crashed or was restarted), so
/// the wait never outlives the portal. `parent` (`x11:<id>`, or empty) makes the chooser a
/// dialog of that window, so the window manager puts it in front.
#[cfg(target_os = "linux")]
fn portal(file: &std::fs::File, parent: &str, action: Request) -> Result<(), String> {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zbus::MatchRule;
    use zbus::message::Type;
    use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let error = |e: zbus::Error| e.to_string();
    let connection = zbus::blocking::Connection::session().map_err(error)?;
    let sender = connection.unique_name().map(|n| n.as_str().trim_start_matches(':').replace('.', "_")).ok_or("no name on the session bus")?;
    let token = format!("wordcraft{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    // One stream, read until the answer comes, so no queue of its own fills up meanwhile.
    let incoming = zbus::blocking::MessageIterator::from(&connection);
    let bus = zbus::blocking::fdo::DBusProxy::new(&connection).map_err(error)?;
    let requests = format!("/org/freedesktop/portal/desktop/request/{sender}");
    let response = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .and_then(|b| b.member("Response"))
        .and_then(|b| b.path_namespace(requests.as_str()))
        .map_err(error)?
        .build();
    let portal_left = MatchRule::builder()
        .msg_type(Type::Signal)
        .sender("org.freedesktop.DBus")
        .and_then(|b| b.interface("org.freedesktop.DBus"))
        .and_then(|b| b.member("NameOwnerChanged"))
        .and_then(|b| b.arg(0, PORTAL))
        .map_err(error)?
        .build();
    bus.add_match_rule(response).map_err(|e| e.to_string())?;
    bus.add_match_rule(portal_left).map_err(|e| e.to_string())?;
    const DESKTOP: &str = "/org/freedesktop/portal/desktop";
    let mut options = HashMap::from([("handle_token", Value::from(token.as_str()))]);
    let reply = match action {
        Request::ChooseApp => {
            options.insert("ask", Value::from(true));
            connection.call_method(Some(PORTAL), DESKTOP, Some("org.freedesktop.portal.OpenURI"), "OpenFile", &(parent, Fd::from(file), options))
        }
        Request::Email => {
            // ComposeEmail takes an array of file descriptors. No recipient or message comes from the document.
            options.insert("attachment_fds", Value::from(vec![Fd::from(file)]));
            connection.call_method(Some(PORTAL), DESKTOP, Some("org.freedesktop.portal.Email"), "ComposeEmail", &(parent, options))
        }
    }
    .map_err(error)?;
    // The request the portal made: where its answer comes from (an older portal may not follow
    // the token, but still makes it under this connection's request path).
    let request: OwnedObjectPath = reply.body().deserialize().map_err(error)?;
    for message in incoming {
        let message = message.map_err(error)?;
        let header = message.header();
        if header.message_type() != Type::Signal {
            continue;
        }
        match header.member().map(|m| m.as_str()) {
            Some("Response") if header.path().is_some_and(|p| p.as_str() == request.as_str()) => {
                let (code, _): (u32, HashMap<String, OwnedValue>) = message.body().deserialize().map_err(error)?;
                // 0: success, 1: cancelled by the user, anything else: failure.
                return match code {
                    0 | 1 => Ok(()),
                    _ => Err("the desktop portal reported an error".into()),
                };
            }
            Some("NameOwnerChanged") => {
                let (name, _, owner): (String, String, String) = message.body().deserialize().map_err(error)?;
                if name == PORTAL && owner.is_empty() {
                    return Err("the desktop portal stopped".into());
                }
            }
            _ => {}
        }
    }
    Err("the portal closed without answering".into())
}

/// Windows: the system's own "How do you want to open this file?" window.
#[cfg(windows)]
fn show_chooser(path: &Path, _parent: &str) -> Result<(), String> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
    let chooser = Path::new(&root).join("System32").join("OpenWith.exe");
    std::process::Command::new(chooser).arg(path).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(not(any(target_os = "linux", windows)))]
fn show_chooser(_path: &Path, _parent: &str) -> Result<(), String> {
    Err("this system has no app chooser WordCraft can use".into())
}

impl WordApp {
    /// Open With…: writes `file` to a private temporary folder and shows the system's app
    /// chooser for it. Says why in the status bar when it can't.
    pub(crate) fn open_embedded_with(&mut self, file: EmbeddedFile) -> Result<(), String> {
        let refuse = |app: &mut Self, why: String| {
            app.status(why.clone());
            Err(why)
        };
        if let Some(why) = open_with_refusal(&file) {
            return refuse(self, why);
        }
        let root = std::env::temp_dir();
        let path = match write_copy(&root, &file.name, &file.bytes) {
            Ok(path) => path,
            Err(e) => return refuse(self, crate::i18n::fmt(tl!("Couldn't make a copy to open: {error}"), &[("error", &e.to_string())])),
        };
        let wake = self.ctx.clone().map(|ctx| (ctx, self.window_viewport(self.windows.shown()).unwrap_or(egui::ViewportId::ROOT)));
        let parent = self.chooser_parent();
        self.open_with.push(start(wake, move || show_chooser(&path, &parent)));
        self.status(tl!("Choose an app to open the file with."));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn saved_attachment(&self) -> Option<(&Path, wordcraft_engine::io::FileStamp)> {
        if !self.has_document() || self.browser_saves() || self.document_unsaved() || self.document_has_comment_drafts(self.session.document_id()) {
            return None;
        }
        Some((self.session.path.as_deref()?, self.session.disk_stamp?))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn email_attachment(&mut self) -> Result<(), String> {
        if self.backstage_state.email.is_some() {
            return Err(tl!("Opening an email draft…").to_owned());
        }
        let (path, stamp) = self.saved_attachment().ok_or_else(|| tl!("Save the document before attaching it to an email.").to_owned())?;
        let path = path.to_owned();
        let parent = self.chooser_parent();
        let roots = wordcraft_engine::file_access::current();
        let wake = self.ctx.clone().map(|ctx| (ctx, self.window_viewport(self.windows.shown()).unwrap_or(egui::ViewportId::ROOT)));
        self.export_error.clear();
        self.backstage_state.email = Some(start(wake, move || {
            let file = wordcraft_engine::file_access::confine(roots.as_ref(), || wordcraft_engine::io::open_saved_file(&path, stamp))?;
            portal(&file, &parent, Request::Email)
        }));
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn poll_email(&mut self) {
        let Some(rx) = &self.backstage_state.email else { return };
        let result = match rx.try_recv() {
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err(tl!("No response").to_string()),
            Ok(result) => result,
        };
        self.backstage_state.email = None;
        if let Err(error) = result {
            let message = crate::i18n::fmt(tl!("Couldn’t open an email draft ({error})."), &[("error", &error)]);
            self.export_error = message.clone();
            self.status(message);
        }
    }

    /// The desktop host's name for each window, by viewport, for the app chooser to open over
    /// (`x11:<id>` on X11); set every frame.
    pub fn set_chooser_parents(&mut self, parents: Vec<(egui::ViewportId, String)>) {
        self.chooser_parents = parents;
    }

    /// The name of the window being drawn, for the chooser to open over; empty when the host
    /// gave none (Wayland, the web), and the system then places the chooser itself.
    pub(crate) fn chooser_parent(&self) -> String {
        let viewport = self.window_viewport(self.windows.shown()).unwrap_or(egui::ViewportId::ROOT);
        self.chooser_parents.iter().find(|(v, _)| *v == viewport).map(|(_, name)| name.clone()).unwrap_or_default()
    }

    /// Per frame, in each window: report the choosers it started that couldn't be shown, and
    /// forget the ones that are done.
    pub(crate) fn poll_open_with(&mut self) {
        #[cfg(target_os = "linux")]
        self.poll_email();
        let mut failed = Vec::new();
        self.open_with.retain(|rx| match rx.try_recv() {
            Err(TryRecvError::Empty) => true,
            Ok(Ok(())) | Err(TryRecvError::Disconnected) => false,
            Ok(Err(e)) => {
                failed.push(e);
                false
            }
        });
        // Failures that arrive together share one message, so a later one doesn't hide the first.
        if !failed.is_empty() {
            let error = failed.join("; ");
            self.status(crate::i18n::fmt(tl!("Couldn't show the app chooser ({error}). Use Save As instead."), &[("error", &error)]));
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A zip of `entries`, stored, so a test sees what a search of the raw bytes would.
    fn zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = craft_zip::Writer::new();
        for (name, text) in entries {
            zip.add(name, text.as_bytes(), craft_zip::Compression::Stored).unwrap();
        }
        zip.finish().unwrap()
    }

    /// The smallest package that is what `ext` (`xlsx`, `docx` or `pptx`) says, then `extra` entries.
    pub(crate) fn package(ext: &str, extra: &[(&str, &str)]) -> Vec<u8> {
        let (part, kind) = match ext {
            "xlsx" => ("xl/workbook.xml", "spreadsheetml.sheet"),
            "docx" => ("word/document.xml", "wordprocessingml.document"),
            _ => ("ppt/presentation.xml", "presentationml.presentation"),
        };
        let types = format!(
            r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types"><Default Extension="xml" ContentType="application/xml"/><Override PartName="/{part}" ContentType="application/vnd.openxmlformats-officedocument.{kind}.main+xml"/></Types>"#
        );
        let rels = format!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="{part}"/></Relationships>"#
        );
        let mut entries = vec![("[Content_Types].xml", types.as_str()), ("_rels/.rels", rels.as_str()), (part, "<main/>")];
        entries.extend_from_slice(extra);
        zip(&entries)
    }

    #[test]
    fn only_documents_are_offered() {
        for (ok, ext) in [("oleObject1.xlsx", "xlsx"), ("Budget.XLSX", "xlsx"), ("Report.docx", "docx"), ("deck.pptx", "pptx")] {
            assert!(openable(ok, &package(ext, &[])), "{ok}");
        }
        assert!(openable("notes.txt", b"plain text"));
        assert!(openable("list.csv", b"a,b\n1,2\n"));
        assert!(openable("wide.txt", b"\xFF\xFEh\0i\0"));
        // A CSV that starts with an "ID" column is still text; SYLK (`ID;`) is not offered.
        assert!(openable("ids.csv", b"ID,name\n1,a\n"));
        assert!(openable("letter.rtf", b"{\\rtf1\\ansi hello}"));
        // Formats that can hold macros or scripts are only saved (#8823 review).
        let workbook = package("xlsx", &[]);
        for no in ["macros.xlsm", "old.xls", "old.doc", "old.ppt", "calc.ods", "text.odt", "notes.pdf"] {
            assert!(!openable(no, &workbook), "{no}");
        }
        for no in ["setup.exe", "run.bat", "script.sh", "noextension", ".hidden.xlsx", "../up.xlsx", "a\\b.xlsx", "C:x.xlsx", ""] {
            assert!(!openable(no, &workbook), "{no}");
        }
    }

    /// The name is the author's choice, so the bytes decide (#8823 review): an older binary file or
    /// a macro-enabled package under a safe name is only saved.
    #[test]
    fn a_file_is_offered_only_if_its_bytes_are_what_its_name_says() {
        let binary_office = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1\0\0\0\0 macros";
        for name in ["data.docx", "data.xlsx", "data.pptx", "data.rtf", "data.txt", "data.csv"] {
            assert!(!openable(name, binary_office), "{name}");
        }
        assert!(!openable("data.xlsx", &package("xlsx", &[("xl/vbaProject.bin", "")])));
        assert!(!openable("data.xlsx", &package("xlsx", &[("xl/macrosheets/sheet1.xml", "")])));
        assert!(!openable("data.docx", &zip(&[("word/document.xml", "<main/>")])));
        assert!(!openable("data.docx", &package("xlsx", &[])), "a workbook is not a document");
        assert!(!openable("data.rtf", &package("docx", &[])));
        assert!(!openable("data.docx", b"just text"));
        assert!(!openable("data.pdf", b"%PDF-1.7"));
        for sylk in [&b"ID;PWXL;N;E\nC;X1;Y1;K\"x\"\nE\n"[..], b"\xEF\xBB\xBFid;P\n", b"\n ID;P\n"] {
            assert!(!openable("data.csv", sylk) && !openable("data.txt", sylk));
        }
    }

    /// #11440: an OpenDocument file, which can hold Basic macros, is only saved under an Office name,
    /// whether it carries a decoy `[Content_Types].xml` or all of a real package's parts.
    #[test]
    fn an_opendocument_file_under_an_office_name_is_only_saved() {
        let marks = [
            ("mimetype", "application/vnd.oasis.opendocument.spreadsheet"),
            ("META-INF/manifest.xml", "<manifest/>"),
            ("Basic/Standard/Module1.xba", "<module/>"),
        ];
        for ext in ["xlsx", "docx", "pptx"] {
            let name = format!("oleObject1.{ext}");
            let mut decoy = marks.to_vec();
            decoy.extend([("content.xml", "<content/>"), ("[Content_Types].xml", "anything")]);
            assert!(!openable(&name, &zip(&decoy)), "{name}: decoy");
            // Without the marks, the decoy is still not a package of the kind the name says.
            assert!(!openable(&name, &zip(&decoy[marks.len()..])), "{name}: unmarked decoy");
            for mark in marks {
                assert!(!openable(&name, &package(ext, &[mark])), "{name}: {}", mark.0);
            }
        }
    }

    /// The main part's type may be declared for its extension instead of for the part, as some
    /// writers do; a declared main part that isn't in the package is no main part.
    #[test]
    fn the_main_part_is_found_through_the_package_relationships() {
        let types =
            r#"<Types><Default Extension="xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/></Types>"#;
        let rels = r#"<Relationships><Relationship Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="/xl/workbook.xml"/></Relationships>"#;
        let parts = [("[Content_Types].xml", types), ("_rels/.rels", rels), ("xl/workbook.xml", "<main/>")];
        assert!(openable("data.xlsx", &zip(&parts)));
        assert!(!openable("data.xlsx", &zip(&parts[..2])));
    }

    #[test]
    fn a_copy_goes_in_a_new_private_folder_under_its_own_name() {
        let root = std::env::temp_dir().join(format!("wc-open-with-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let first = write_copy(&root, "oleObject1.xlsx", b"workbook").unwrap();
        let second = write_copy(&root, "oleObject1.xlsx", b"another").unwrap();
        assert_eq!(first.file_name(), second.file_name());
        assert_ne!(first.parent(), second.parent(), "each copy gets a folder of its own");
        assert_eq!(std::fs::read(&first).unwrap(), b"workbook");
        assert_eq!(std::fs::read(&second).unwrap(), b"another");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(first.parent().unwrap()).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "other users can't look in the folder");
        }
        std::fs::remove_dir_all(root).ok();
    }

    /// #8823 review: on Windows the copy carries the internet-zone marker, so the app that opens
    /// it treats it as the untrusted file it is (the marker is the stream's text).
    #[test]
    fn a_copy_is_marked_as_from_the_internet() {
        let root = std::env::temp_dir().join(format!("wc-open-with-zone-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let copy = write_copy(&root, "oleObject1.xlsx", b"workbook").unwrap();
        if cfg!(windows) {
            let mut stream = copy.as_os_str().to_owned();
            stream.push(":Zone.Identifier");
            let marker = std::fs::read_to_string(stream).unwrap();
            assert_eq!(marker, FROM_THE_INTERNET);
            assert!(marker.contains("ZoneId=3"));
        }
        assert_eq!(std::fs::read(&copy).unwrap(), b"workbook");
        std::fs::remove_dir_all(root).ok();
    }
}
