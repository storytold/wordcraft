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

/// The kinds of file Open With… offers: documents, spreadsheets, presentations, PDF and text, in
/// formats that can't hold macros. Programs, scripts and every format that can hold macros (the
/// macro-enabled and older binary Office formats, OpenDocument files) are only saved, never handed
/// on: the check is by name, and those formats may run code whatever their name says.
const OPENABLE: [&str; 7] = ["xlsx", "docx", "pptx", "csv", "rtf", "txt", "pdf"];

/// Whether Open With… offers a file called `name`: a plain file name (no folder, not hidden) of
/// a kind in [`OPENABLE`].
pub(crate) fn openable(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', ':']) {
        return false;
    }
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|ext| OPENABLE.iter().any(|ok| ok.eq_ignore_ascii_case(ext)))
}

/// Why Open With… can't open a file called `name` here, or `None` when it can: no chooser on this
/// system, a kind of file that is only saved, or (for an agent's request) a temporary folder
/// outside the folders it may write in. Checked when Open With is asked for, so a request that
/// is refused says so in its result.
pub(crate) fn open_with_refusal(name: &str) -> Option<String> {
    if !AVAILABLE {
        return Some(tl!("Opening embedded files isn't available on this system yet. Save a copy instead.").to_string());
    }
    if !openable(name) {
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
    std::fs::OpenOptions::new().write(true).create_new(true).open(&path).and_then(|mut f| std::io::Write::write_all(&mut f, bytes))?;
    Ok(path)
}

/// Shows the system's app chooser for `path` off the UI thread (it waits for the user, and a
/// D-Bus call can wait seconds for a portal that never answers); the receiver gets how it went.
/// `parent` names the window to open the chooser over ([`WordApp::set_chooser_parents`]). When
/// the answer comes, `wake` (the window that asked) is redrawn, so a failure shows at once rather
/// than when the user next touches the window.
fn start(path: PathBuf, parent: String, wake: Option<(egui::Context, egui::ViewportId)>) -> Receiver<Result<(), String>> {
    let (tx, rx) = channel();
    let answer = move |tx: &Sender<Result<(), String>>, result: Result<(), String>| {
        let _ = tx.send(result);
        if let Some((ctx, viewport)) = &wake {
            ctx.request_repaint_of(*viewport);
        }
    };
    let spawned = std::thread::Builder::new().name("open-with".into()).spawn({
        let (tx, answer) = (tx.clone(), answer.clone());
        move || answer(&tx, show_chooser(&path, &parent))
    });
    if let Err(e) = spawned {
        answer(&tx, Err(e.to_string()));
    }
    rx
}

/// Linux: the desktop portal's OpenURI.OpenFile with `ask`, which always shows the chooser
/// instead of opening the file in the default app. Returns when the user has picked an app or
/// closed the chooser, or with an error when the portal stops before answering.
///
/// The portal answers with a `Response` signal on the request object it returns, under this
/// connection's own request path. Everything the connection receives is read from one stream
/// made before anything is asked, so the answer can't be missed, and the connection stays open
/// until it comes: a portal closes the requests, and so the chooser, of a caller that has left
/// the bus. The bus also says when the portal itself leaves it (it crashed or was restarted), so
/// the wait never outlives the portal. `parent` (`x11:<id>`, or empty) makes the chooser a
/// dialog of that window, so the window manager puts it in front.
#[cfg(target_os = "linux")]
fn show_chooser(path: &Path, parent: &str) -> Result<(), String> {
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicU64, Ordering};
    use zbus::MatchRule;
    use zbus::message::Type;
    use zbus::zvariant::{Fd, OwnedObjectPath, OwnedValue, Value};
    const PORTAL: &str = "org.freedesktop.portal.Desktop";
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let error = |e: zbus::Error| e.to_string();
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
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
    let options: HashMap<&str, Value> = HashMap::from([("ask", Value::from(true)), ("handle_token", Value::from(token.as_str()))]);
    let reply = connection
        .call_method(
            Some(PORTAL),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.OpenURI"),
            "OpenFile",
            &(parent, Fd::from(&file), options),
        )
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
                // 0: an app was picked; 1: the user closed the chooser; anything else: it failed.
                return match code {
                    0 | 1 => Ok(()),
                    _ => Err("the app chooser reported an error".into()),
                };
            }
            Some("NameOwnerChanged") => {
                let (name, _, owner): (String, String, String) = message.body().deserialize().map_err(error)?;
                if name == PORTAL && owner.is_empty() {
                    return Err("the app chooser's service stopped".into());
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
        if let Some(why) = open_with_refusal(&file.name) {
            return refuse(self, why);
        }
        let root = std::env::temp_dir();
        let path = match write_copy(&root, &file.name, &file.bytes) {
            Ok(path) => path,
            Err(e) => return refuse(self, crate::i18n::fmt(tl!("Couldn't make a copy to open: {error}"), &[("error", &e.to_string())])),
        };
        let wake = self.ctx.clone().map(|ctx| (ctx, self.window_viewport(self.windows.shown()).unwrap_or(egui::ViewportId::ROOT)));
        self.open_with.push(start(path, self.chooser_parent(), wake));
        self.status(tl!("Choose an app to open the file with."));
        Ok(())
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
mod tests {
    use super::*;

    #[test]
    fn only_documents_are_offered() {
        for ok in ["oleObject1.xlsx", "Budget.XLSX", "notes.pdf", "Report.docx"] {
            assert!(openable(ok), "{ok}");
        }
        // Formats that can hold macros are only saved (#8823 review).
        for no in ["macros.xlsm", "old.xls", "old.doc", "old.ppt", "calc.ods", "text.odt"] {
            assert!(!openable(no), "{no}");
        }
        for no in ["setup.exe", "run.bat", "script.sh", "noextension", ".hidden.xlsx", "../up.xlsx", "a\\b.xlsx", "C:x.xlsx", ""] {
            assert!(!openable(no), "{no}");
        }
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
}
